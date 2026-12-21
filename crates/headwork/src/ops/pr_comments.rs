//! Reading the comments the user leaves on a task's pull request (`docs/internals.md`, "PR comments"): the tick's
//! `pr_comments` stage. Shadow: it records and counts, and delivers nothing.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};
use headwork_adapters::git::{
    COMMENTS_BATCH, GitHost, GitHostError, PrActivity, PrComment, number_of_url, repo_url_of,
};
use headwork_adapters::host::{Key, SurfaceId};
use headwork_core::backlog::{BacklogActor, BacklogOwner, DEFAULT_CHILD_KIND, MoveVia};
use headwork_core::config::PrCommentsConfig;
use headwork_core::pr_comments::{
    CommentKind, Counting, Delivered, EVENT_PR_COMMENT_FOLLOWUP, EVENT_PR_COMMENT_HELD, counting,
};
use headwork_core::pr_comments::{DeliveredVia, EVENT_PR_COMMENT_RELAUNCH, takes_comments};
use headwork_core::watch;
use headwork_core::{Actor, MachineMode, TaskState};
use headwork_store::{
    ItemPlan, ItemShape, PolledPr, PrCommentRow, SeenComment, Settled, Store, TaskId,
};

use super::backlog::{AddRequest, add_item_for, planned_item_project, planned_item_request};
use super::epic::spawn_with_brief;
use super::resume::TaskOutcome;
use super::{Env, park};

/// What the stage could not read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// The `tick-error` key.
    pub key: String,
    /// The task it is about, when it is about one.
    pub task: Option<TaskId>,
    /// What went wrong.
    pub message: String,
}

/// What one run recorded.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Polled {
    /// The reads that failed.
    pub failures: Vec<Failure>,
    /// The comments that were new and count.
    pub counted: usize,
}

/// The logins whose comments count: the configured ones, else the signed-in account's, asked of the host once and kept.
fn users(
    store: &mut Store,
    git: &dyn GitHost,
    config: &PrCommentsConfig,
) -> Result<Vec<String>, Failure> {
    let failed = |message: String| Failure {
        key: "pr-comments:user".to_owned(),
        task: None,
        message,
    };
    if !config.users.is_empty() {
        return Ok(config.users.clone());
    }
    if let Some(login) = store.gh_login().map_err(|e| failed(e.to_string()))? {
        return Ok(vec![login]);
    }
    let login = git.current_user().map_err(|e| failed(e.to_string()))?;
    let login = login.trim();
    if login.is_empty() {
        return Err(failed("the host named no signed-in account".to_owned()));
    }
    store
        .set_gh_login(login)
        .map_err(|e| failed(e.to_string()))?;
    Ok(vec![login.to_owned()])
}

/// A pull request whose comments are to be read, one per URL.
struct Wanted {
    url: String,
    number: i64,
}

fn failure_of(pr: &PolledPr, message: &str) -> Failure {
    Failure {
        key: format!("pr-comments:{}:{}", pr.task.0, pr.url),
        task: Some(pr.task),
        message: message.to_owned(),
    }
}

/// Decides each comment of a pull request, in the order it was read: whether it counts as the user speaking to the agent.
///
/// A review thread comment inherits the address of its thread when an earlier comment of the thread counts (an inherited
/// one included, so a chain of plain replies counts) or is headwork's own, and the address of its review when the review's
/// body counts. Conversation comments and review bodies never inherit. `own` says, for each comment, whether headwork
/// posted it.
pub(crate) fn decide(
    comments: &[PrComment],
    own: &[bool],
    users: &[String],
    prefixes: &[String],
) -> Vec<Counting> {
    let mut addressed_reviews: BTreeSet<&str> = BTreeSet::new();
    let mut open_threads: BTreeSet<&str> = BTreeSet::new();
    let mut verdicts = Vec::with_capacity(comments.len());
    for (comment, own) in comments.iter().zip(own) {
        let inherits = comment.kind == CommentKind::Thread
            && (comment
                .thread_id
                .as_deref()
                .is_some_and(|thread| open_threads.contains(thread))
                || comment
                    .review_id
                    .as_deref()
                    .is_some_and(|review| addressed_reviews.contains(review)));
        let verdict = counting(
            &comment.author,
            &comment.body,
            users,
            *own,
            prefixes,
            inherits,
        );
        if verdict == Counting::Counts && comment.kind == CommentKind::Review {
            addressed_reviews.insert(&comment.id);
        }
        if let Some(thread) = comment.thread_id.as_deref()
            && (verdict == Counting::Counts || verdict == Counting::Own)
        {
            open_threads.insert(thread);
        }
        verdicts.push(verdict);
    }
    verdicts
}

fn record_comments(
    store: &mut Store,
    pr: &PolledPr,
    comments: &[PrComment],
    (users, prefixes): (&[String], &[String]),
    actor: Actor,
) -> Result<usize> {
    let mut own = Vec::with_capacity(comments.len());
    for comment in comments {
        own.push(store.comment_is_own(pr.pr_id, &comment.id)?);
    }
    let verdicts = decide(comments, &own, users, prefixes);
    let mut counted = 0;
    for (comment, verdict) in comments.iter().zip(verdicts) {
        let seen = SeenComment {
            gh_id: &comment.id,
            database_id: comment.database_id,
            kind: comment.kind,
            thread_id: comment.thread_id.as_deref(),
            resolved: comment.resolved,
            author: &comment.author,
            body: &comment.body,
            path: comment.path.as_deref(),
            line: comment.line,
            created_at: &comment.created_at,
            edited_at: comment.edited_at.as_deref(),
            review_id: comment.review_id.as_deref(),
            counting: verdict,
        };
        if store.record_pr_comment(pr.pr_id, &seen, actor)? {
            counted += 1;
        }
    }
    Ok(counted)
}

/// The oldest time the listing of one repository has to reach: the oldest stamp of its window, or the repository's
/// `watermark` (the newest time its last fully successful listing and reads saw, less the overlap) when that is newer; none
/// when a pull request was never read, so the whole history is listed until it has been.
fn listing_floor(rows: &[&PolledPr], watermark: Option<&str>) -> Option<String> {
    let mut floor: Option<&str> = None;
    for pr in rows {
        let mark = pr.comments_updated_at.as_deref()?;
        if floor.is_none_or(|floor| mark < floor) {
            floor = Some(mark);
        }
    }
    match (floor, watermark) {
        (Some(floor), Some(watermark)) if watermark > floor => Some(watermark.to_owned()),
        (floor, _) => floor.map(str::to_owned),
    }
}

/// Reads the comments of the pull requests in the window that need it and stores them (`docs/internals.md`, "PR comments").
///
/// The window is every open pull request and every merged or closed one within `after_merge_days`, whatever its task's
/// state. Per repository one listing says which of them changed since their comments were last read (the host's
/// `updatedAt` against the stored stamp); only those are read, up to 20 to a request. A pull request with no stamp is read, and the whole
/// window once a day. A closed task's row the host contradicts is settled first
/// (`pr-state-settled`) and leaves the window when its pull request is over. Each new comment that counts is logged as
/// `pr-comment-seen`.
///
/// A pull request two tasks record is read once and stored under both. A failing listing or read is a [`Failure`], leaves
/// the stamps of what it could not read, and the rest are still read.
///
/// # Errors
///
/// Fails when the store fails.
pub fn poll(
    store: &mut Store,
    git: &dyn GitHost,
    config: &PrCommentsConfig,
    actor: Actor,
) -> Result<Polled> {
    let mut polled = Polled::default();
    let prs = store.prs_to_poll(config.after_merge_days)?;
    if prs.is_empty() {
        return Ok(polled);
    }
    let users = match users(store, git, config) {
        Ok(users) => users,
        Err(failure) => {
            polled.failures.push(failure);
            return Ok(polled);
        }
    };
    let daily = store.pr_window_due()?;
    let mut by_repo: BTreeMap<Option<String>, Vec<&PolledPr>> = BTreeMap::new();
    for pr in &prs {
        by_repo.entry(repo_url_of(&pr.url)).or_default().push(pr);
    }
    let mut reads = Reads::default();
    let mut listings = list_repos(store, git, &by_repo, daily, &mut reads, &mut polled)?;
    for (repo, rows) in &by_repo {
        let listed = repo
            .as_ref()
            .and_then(|repo| listings.remove(repo))
            .unwrap_or_default();
        read_repo(
            store,
            git,
            config,
            (repo.as_deref(), rows),
            &listed,
            daily,
            &mut reads,
            actor,
        )?;
    }
    let mut clean = polled.failures.is_empty();
    for pr in &prs {
        let Some(read) = reads.fetched.get(&pr.url) else {
            continue;
        };
        match read {
            Ok(comments) => {
                polled.counted +=
                    record_comments(store, pr, comments, (&users, &config.agent_prefixes), actor)?;
                let seen: Vec<&str> = comments.iter().map(|comment| comment.id.as_str()).collect();
                store.reconcile_pr_comments(pr.pr_id, &seen, actor)?;
                if let Some(Some(mark)) = reads.stamps.get(&pr.url) {
                    store.set_comments_stamp(&pr.url, mark)?;
                }
            }
            Err(message) => {
                clean = false;
                polled.failures.push(failure_of(pr, message));
            }
        }
    }
    for (repo, newest) in &reads.listed {
        let Some(repo) = repo else {
            continue;
        };
        let rows = by_repo
            .get(&Some(repo.clone()))
            .map_or(&[][..], Vec::as_slice);
        let failed = rows
            .iter()
            .any(|pr| matches!(reads.fetched.get(&pr.url), Some(Err(_))));
        let read = rows
            .iter()
            .filter_map(|pr| reads.stamps.get(&pr.url).and_then(Option::as_deref));
        if !failed && let Some(newest) = read.chain(newest.as_deref()).max() {
            store.set_listing_watermark(repo, newest)?;
        }
    }
    if daily && clean {
        store.mark_pr_window_read()?;
    }
    Ok(polled)
}

/// What the reads of one poll came back with, by pull request URL.
#[derive(Default)]
struct Reads {
    fetched: BTreeMap<String, Result<Vec<PrComment>, String>>,
    stamps: BTreeMap<String, Option<String>>,
    listed: BTreeMap<Option<String>, Option<String>>,
}

/// Lists every repository of the window: the first page of each in one request, and a repository whose first page does not
/// reach its floor alone, page by page. A repository whose listing fails is a [`Failure`] and is left out of the answer.
fn list_repos(
    store: &Store,
    git: &dyn GitHost,
    by_repo: &BTreeMap<Option<String>, Vec<&PolledPr>>,
    daily: bool,
    reads: &mut Reads,
    polled: &mut Polled,
) -> Result<BTreeMap<String, BTreeMap<i64, PrActivity>>> {
    let mut asked: Vec<(&str, Option<String>)> = Vec::new();
    for (repo, rows) in by_repo {
        let Some(repo) = repo else {
            continue;
        };
        let watermark = if daily {
            None
        } else {
            store.listing_watermark(repo)?
        };
        asked.push((repo, listing_floor(rows, watermark.as_deref())));
    }
    let mut listings = BTreeMap::new();
    if asked.is_empty() {
        return Ok(listings);
    }
    let request: Vec<(&str, Option<&str>)> = asked
        .iter()
        .map(|(repo, floor)| (*repo, floor.as_deref()))
        .collect();
    let mut answers = git.pr_activity_first(&request).into_iter();
    for (repo, floor) in &asked {
        let answer = answers
            .next()
            .unwrap_or_else(|| {
                Err(GitHostError::Failed {
                    command: "api graphql".to_owned(),
                    message: "the host gave no answer for the repository".to_owned(),
                })
            })
            .and_then(|page| {
                let reaches = page.more
                    && page.list.last().is_some_and(|last| {
                        floor
                            .as_deref()
                            .is_none_or(|floor| last.updated_at.as_str() >= floor)
                    });
                if reaches {
                    git.pr_activity(repo, floor.as_deref())
                } else {
                    Ok(page.list)
                }
            });
        match answer {
            Ok(list) => {
                let newest = list.iter().map(|a| a.updated_at.clone()).max();
                reads.listed.insert(Some((*repo).to_owned()), newest);
                listings.insert(
                    (*repo).to_owned(),
                    list.into_iter()
                        .map(|activity| (activity.number, activity))
                        .collect(),
                );
            }
            Err(error) => polled.failures.push(Failure {
                key: format!("pr-comments:list:{repo}"),
                task: None,
                message: error.to_string(),
            }),
        }
    }
    Ok(listings)
}

/// Settles, picks and reads the pull requests of one repository (`None`: URLs of no known repository, read one by one),
/// `listed` being what its listing found.
#[expect(
    clippy::too_many_arguments,
    reason = "one step of poll, with the state it fills"
)]
fn read_repo(
    store: &mut Store,
    git: &dyn GitHost,
    config: &PrCommentsConfig,
    (repo, rows): (Option<&str>, &[&PolledPr]),
    listed: &BTreeMap<i64, PrActivity>,
    daily: bool,
    reads: &mut Reads,
    actor: Actor,
) -> Result<()> {
    let mut wanted: Vec<Wanted> = Vec::new();
    for pr in rows {
        let number = number_of_url(&pr.url);
        let activity = number.and_then(|number| listed.get(&number));
        if pr.task_closed
            && let Some(activity) = activity
        {
            let host = Settled {
                state: &activity.state,
                merged_at: activity.merged_at.as_deref(),
                closed_at: activity.closed_at.as_deref(),
            };
            if store.settle_pr(pr.pr_id, pr.task, &host, actor)?
                && !store.pr_in_window(pr.pr_id, config.after_merge_days)?
            {
                continue;
            }
        }
        if reads.fetched.contains_key(&pr.url) || wanted.iter().any(|w| w.url == pr.url) {
            continue;
        }
        let Some(number) = number else {
            reads.fetched.insert(
                pr.url.clone(),
                git.pr_comments(&pr.url).map_err(|error| error.to_string()),
            );
            continue;
        };
        let changed = match (&pr.comments_updated_at, activity) {
            (None, _) => true,
            (Some(stamp), Some(activity)) => activity.updated_at.as_str() > stamp.as_str(),
            (Some(_), None) => false,
        };
        if changed || daily {
            wanted.push(Wanted {
                url: pr.url.clone(),
                number,
            });
        }
    }
    if let Some(repo) = repo {
        read_batches(git, repo, &wanted, listed, reads);
    }
    Ok(())
}

fn read_batches(
    git: &dyn GitHost,
    repo: &str,
    wanted: &[Wanted],
    listed: &BTreeMap<i64, PrActivity>,
    reads: &mut Reads,
) {
    for chunk in wanted.chunks(COMMENTS_BATCH) {
        let numbers: Vec<i64> = chunk.iter().map(|w| w.number).collect();
        match git.pr_comments_many(repo, &numbers) {
            Ok(answers) => {
                for want in chunk {
                    let answer = answers.iter().find(|answer| answer.number == want.number);
                    let mark = answer
                        .and_then(|answer| answer.updated_at.clone())
                        .or_else(|| listed.get(&want.number).map(|a| a.updated_at.clone()));
                    let result = answer
                        .and_then(|answer| answer.comments.clone())
                        .ok_or(())
                        .or_else(|()| {
                            git.pr_comments(&want.url)
                                .map_err(|error| error.to_string())
                        });
                    reads.stamps.insert(want.url.clone(), mark);
                    reads.fetched.insert(want.url.clone(), result);
                }
            }
            Err(error) => {
                for want in chunk {
                    reads
                        .fetched
                        .insert(want.url.clone(), Err(error.to_string()));
                }
            }
        }
    }
}

/// A stored comment as it is handed to the agent.
#[must_use]
pub fn delivery(row: &PrCommentRow) -> Delivered<'_> {
    Delivered {
        id: row.id,
        pr: row.pr_number,
        author: &row.author,
        body: &row.body,
        path: row.path.as_deref(),
        line: row.line,
        thread: row.thread_id.as_deref(),
    }
}

/// The comments over as blocks, separated by blank lines, for a refusal or a wait's output.
#[must_use]
pub fn describe(rows: &[PrCommentRow]) -> String {
    rows.iter()
        .map(|row| delivery(row).block())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The longest body, in characters, [`prompt_line`] quotes of one comment.
const PROMPT_BODY_CHARS: usize = 200;

/// The sentence a launch prompt adds for the undelivered comments of the task: each one's pull request, row id (the id
/// `pr_reply` takes), author and a cut of its body. Empty when there are none.
#[must_use]
pub fn prompt_line(rows: &[PrCommentRow]) -> String {
    if rows.is_empty() {
        return String::new();
    }
    let entries: Vec<String> = rows
        .iter()
        .map(|row| {
            let flat = row.body.split_whitespace().collect::<Vec<_>>().join(" ");
            let body = if flat.chars().count() > PROMPT_BODY_CHARS {
                let cut: String = flat.chars().take(PROMPT_BODY_CHARS).collect();
                format!("{cut}...")
            } else {
                flat
            };
            format!(
                "PR #{} comment from {} (pr_reply {}): {body}",
                row.pr_number, row.author, row.id
            )
        })
        .collect();
    format!(
        "The user commented on your pull request and the comments were not delivered yet: {}. They reach you in full when \
         you stop; answer each with pr_reply.",
        entries.join(" | ")
    )
}

/// The most lines one tick types into one pane.
const MAX_LINES: usize = 5;

/// What one run of [`type_new`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Typed {
    /// How many comments were typed and marked delivered.
    pub typed: usize,
    /// The reads and sends that failed.
    pub failures: Vec<Failure>,
}

/// The most characters of a draft a `pr-comment-held` event quotes.
const DRAFT_CHARS: usize = 60;

/// Why a waiting comment was not typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeldReason {
    State,
    NoSession,
    SessionEnded,
    NoSurface,
    Busy,
    Draft,
    NoPrompt,
}

impl HeldReason {
    const fn word(self) -> &'static str {
        match self {
            Self::State => "state",
            Self::NoSession => "no-session",
            Self::SessionEnded => "session-ended",
            Self::NoSurface => "no-surface",
            Self::Busy => "busy",
            Self::Draft => "draft",
            Self::NoPrompt => "no-prompt",
        }
    }
}

/// Logs `pr-comment-held` for the task's waiting comments, unless its newest such event already names the same reason
/// and the same comments.
fn hold(store: &Store, id: TaskId, actor: Actor, reason: HeldReason, detail: &str) -> Result<()> {
    let comments: Vec<i64> = store
        .new_pr_comments(id)?
        .iter()
        .map(|comment| comment.id)
        .collect();
    if comments.is_empty() {
        return Ok(());
    }
    if let Some(last) = store.last_task_event_data(id, EVENT_PR_COMMENT_HELD)?
        && last.get("reason").and_then(serde_json::Value::as_str) == Some(reason.word())
        && last.get("comments") == Some(&serde_json::json!(comments))
    {
        return Ok(());
    }
    let data =
        serde_json::json!({ "comments": comments, "reason": reason.word(), "detail": detail });
    store.append_event(actor, Some(id), None, EVENT_PR_COMMENT_HELD, &data)?;
    Ok(())
}

/// Types each new counting comment of a task whose session is idle at its prompt.
///
/// One line each, `headwork: PR #N comment from <user>: <body> (pr_reply <id>)`; the comment is marked delivered once
/// the line is in the pane (also when Enter then fails, so it is never typed twice) and `pr-comment-delivered` is
/// logged.
///
/// A task that takes no comments, has no live session or surface, or shows no idle prompt keeps its comments for the
/// Stop hook, a wait or a later tick. A pane that cannot be read or typed into is a [`Failure`] and the others are still
/// tried.
///
/// # Errors
///
/// Fails when the store fails.
pub fn type_new(store: &mut Store, env: &Env<'_>, actor: Actor) -> Result<Typed> {
    let mut done = Typed::default();
    for id in store.tasks_with_new_pr_comments()? {
        let task = store.task(id)?;
        if !takes_comments(task.state, &task.kind) {
            let detail = if task.kind == headwork_core::REVIEW_KIND {
                "review".to_owned()
            } else {
                task.state.to_string()
            };
            hold(store, id, actor, HeldReason::State, &detail)?;
            continue;
        }
        let Some(session) = store.session_of(id)? else {
            hold(store, id, actor, HeldReason::NoSession, "")?;
            continue;
        };
        if !park::session_alive(env.home, &session) {
            hold(store, id, actor, HeldReason::SessionEnded, "")?;
            continue;
        }
        let Some(surface) = session
            .host_surface
            .as_deref()
            .map(|s| SurfaceId(s.to_owned()))
        else {
            hold(store, id, actor, HeldReason::NoSurface, "")?;
            continue;
        };
        let failed = |message: String| Failure {
            key: format!("pr-comment-line:{}", session.id),
            task: Some(id),
            message,
        };
        match env.host.read_screen(&surface, 60) {
            Ok(screen) => match watch::prompt_state(&screen) {
                watch::PromptState::Idle => {}
                watch::PromptState::Busy => {
                    let phrase = watch::busy_phrase(&screen).unwrap_or_default();
                    hold(store, id, actor, HeldReason::Busy, phrase)?;
                    continue;
                }
                watch::PromptState::Draft(text) => {
                    let cut: String = text.chars().take(DRAFT_CHARS).collect();
                    hold(store, id, actor, HeldReason::Draft, &cut)?;
                    continue;
                }
                watch::PromptState::Absent | watch::PromptState::Trust => {
                    hold(store, id, actor, HeldReason::NoPrompt, "")?;
                    continue;
                }
            },
            Err(error) => {
                done.failures.push(failed(error.to_string()));
                continue;
            }
        }
        let mut comments = store.new_pr_comments(id)?;
        comments.truncate(MAX_LINES);
        for comment in comments {
            if let Err(error) = env
                .host
                .send_text(&surface, &delivery(&comment).typed_line())
            {
                done.failures.push(failed(error.to_string()));
                break;
            }
            let entered = env.host.send_key(&surface, Key::Enter);
            store.mark_pr_comments_delivered(
                std::slice::from_ref(&comment),
                DeliveredVia::Line,
                Some(&session.id),
                actor,
            )?;
            done.typed += 1;
            if let Err(error) = entered {
                done.failures.push(failed(format!(
                    "the comment line was typed but Enter failed: {error}"
                )));
                break;
            }
        }
    }
    Ok(done)
}

/// What one run of [`relaunch_ended`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Relaunched {
    /// The tasks whose session was started again.
    pub tasks: Vec<TaskId>,
    /// The relaunches that failed.
    pub failures: Vec<Failure>,
}

/// Starts a new session for each task that was in review when its session ended, while its pull request is still open and
/// a counting comment waits for it.
///
/// A session the user ended leaves its task `interrupted` (it was `in_review`), and the tick's auto-resume leaves it
/// alone. A comment on its pull request is a request to the agent, so the task resumes as `launch --fresh` does: the
/// brief, the recap if any, and the comments in the first prompt. It is capped: once per burst of comments, and
/// `[pr_comments] relaunch_per_day` times a day for one task. Each relaunch is logged as `pr-comment-relaunch`. A task in
/// any other state (parked, dropped, closed, working) is left alone, and so is every task while the machine is not in
/// normal mode.
///
/// # Errors
///
/// Fails when the store fails.
pub fn relaunch_ended(
    store: &mut Store,
    env: &Env<'_>,
    config: &PrCommentsConfig,
    actor: Actor,
) -> Result<Relaunched> {
    let mut done = Relaunched::default();
    let machine = store.machine_mode()?;
    if machine != MachineMode::Normal {
        return Ok(done);
    }
    for id in store.tasks_with_new_pr_comments()? {
        let task = store.task(id)?;
        if task.state != TaskState::Interrupted
            || task.state_before_park != Some(TaskState::InReview)
            || task.kind == headwork_core::REVIEW_KIND
        {
            continue;
        }
        if !store.task_has_open_pr(id)?
            || !store.pr_comment_relaunch_allowed(id, config.relaunch_per_day)?
            || store.room_refusal(id)?.is_some()
        {
            continue;
        }
        let ids: Vec<i64> = store
            .new_pr_comments(id)?
            .iter()
            .map(|comment| comment.id)
            .collect();
        let resumed = super::resume::resume_interrupted(store, env, &task, machine)?;
        let detail = serde_json::json!({ "comments": ids, "outcome": resumed.outcome });
        match resumed.outcome {
            TaskOutcome::Fresh { .. } => {
                store.append_event(actor, Some(id), None, EVENT_PR_COMMENT_RELAUNCH, &detail)?;
                done.tasks.push(id);
            }
            TaskOutcome::Failed { error } => {
                store.append_event(actor, Some(id), None, EVENT_PR_COMMENT_RELAUNCH, &detail)?;
                done.failures.push(Failure {
                    key: format!("pr-comment-relaunch:{}", task.name),
                    task: Some(id),
                    message: error,
                });
            }
            TaskOutcome::Skipped { .. } | TaskOutcome::Dropped { .. } => {}
        }
    }
    Ok(done)
}

/// What one run of [`follow_up`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FollowedUp {
    /// The follow-up items filed.
    pub filed: Vec<i64>,
    /// How many comments were handed to a follow-up task.
    pub routed: usize,
    /// The follow-ups that failed.
    pub failures: Vec<Failure>,
}

/// The one-line text of a follow-up item: the comment quoted and the pull request named.
fn followup_text(first: &PrCommentRow) -> String {
    let flat = first.body.split_whitespace().collect::<Vec<_>>().join(" ");
    let quote: String = flat.chars().take(FOLLOWUP_QUOTE_CHARS).collect();
    let dots = if flat.chars().count() > FOLLOWUP_QUOTE_CHARS {
        "..."
    } else {
        ""
    };
    format!(
        "Answer the user's comment on {}: \"{quote}{dots}\"",
        first.pr_url
    )
}

/// The longest quote of the comment in a follow-up item's text.
const FOLLOWUP_QUOTE_CHARS: usize = 160;

/// The brief of a follow-up task: the comments in full, and how to answer them.
fn followup_brief(url: &str, old: &str, rows: &[PrCommentRow]) -> String {
    let mut brief = format!(
        "Goal: the user commented on {url}, a pull request of the closed task `{old}`. Fix what the comment asks, or answer it.\n\
         \n\
         What to do:\n\
         - Work on a new branch and open a new pull request; the old pull request is over and the old task stays closed.\n\
         - Answer each comment below with `pr_reply <comment id>`, naming your pull request or commit. Never resolve a \
         thread.\n\
         \n\
         The comments:\n\n"
    );
    brief.push_str(&describe(rows));
    brief.push('\n');
    brief
}

/// Files and starts a follow-up backlog item for each pull request whose counting comments nobody handles: the pull
/// request is merged or closed and its task is closed.
///
/// One item per pull request while one is open: later comments go to that item's task. The item is in the task's project,
/// quotes the comment and names the pull request, carries a brief, and starts as an ordinary item spawn; the comments are
/// then routed to the new task, so its `pr_reply` reaches them. A closed task is never reopened. Each filed item is logged
/// as `pr-comment-followup`.
///
/// # Errors
///
/// Fails when the store fails.
pub fn follow_up(store: &mut Store, env: &Env<'_>, actor: Actor) -> Result<FollowedUp> {
    let mut done = FollowedUp::default();
    let mut by_pr: BTreeMap<String, Vec<PrCommentRow>> = BTreeMap::new();
    for row in store.orphaned_pr_comments()? {
        by_pr.entry(row.pr_url.clone()).or_default().push(row);
    }
    for (url, rows) in by_pr {
        match follow_up_one(store, env, actor, &url, &rows) {
            Ok(Some(Handled::Filed(item, routed))) => {
                done.filed.push(item);
                done.routed += routed;
            }
            Ok(Some(Handled::Routed(routed))) => done.routed += routed,
            Ok(None) => {}
            Err(error) => done.failures.push(Failure {
                key: format!("pr-comment-followup:{url}"),
                task: rows.first().map(|row| row.task),
                message: format!("{error:#}"),
            }),
        }
    }
    Ok(done)
}

enum Handled {
    Filed(i64, usize),
    Routed(usize),
}

fn follow_up_one(
    store: &mut Store,
    env: &Env<'_>,
    actor: Actor,
    url: &str,
    rows: &[PrCommentRow],
) -> Result<Option<Handled>> {
    if let Some(item) = store.pr_followup_item(url)? {
        let item = store.backlog_item(item)?;
        if item.draft.status.is_open() {
            return match &item.task {
                Some(task) if task.is_live() => {
                    store.route_pr_comments(rows, TaskId(task.id), actor)?;
                    Ok(Some(Handled::Routed(rows.len())))
                }
                Some(task) => anyhow::bail!(
                    "the follow-up item #{} has no live task (task {} is {}); start it again or cancel it",
                    item.id,
                    task.name,
                    task.state
                ),
                None => {
                    let plan = store.backlog_plan(item.id)?;
                    let brief = plan.brief.clone().unwrap_or_default();
                    let spawned = spawn_followup(store, env, &item, &plan, &brief)?;
                    store.route_pr_comments(rows, spawned.task.id, actor)?;
                    Ok(Some(Handled::Routed(rows.len())))
                }
            };
        }
    }
    let first = rows.first().context("a pull request with no comments")?;
    let old = store.task(first.task)?;
    let project = old.project().to_string();
    planned_item_project(env.config, &project)?;
    let old_item = store
        .backlog_items_of_task(old.id)?
        .first()
        .map(|item| item.id);
    let mut notes = vec![format!(
        "Follow-up of pull request {url} of task {}",
        old.name
    )];
    notes.extend(old_item.map(|id| format!("Follows #{id}")));
    let brief = followup_brief(url, &old.name.to_string(), rows);
    let request = AddRequest {
        project,
        text: followup_text(first),
        title: Some(format!("Answer the comment on PR #{}", first.pr_number)),
        section: None,
        owner: Some(BacklogOwner::Agent),
        not_before: None,
        due: None,
        notes,
        shape: ItemShape {
            plan: ItemPlan {
                brief: Some(brief.clone()),
                task_kind: Some(DEFAULT_CHILD_KIND.to_owned()),
                review: Some(0),
                ..ItemPlan::default()
            },
            ..ItemShape::default()
        },
    };
    let item = add_item_for(store, env, &request, BacklogActor::Headwork, None)?;
    let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
    store.append_event(
        actor,
        Some(old.id),
        None,
        EVENT_PR_COMMENT_FOLLOWUP,
        &serde_json::json!({ "pr": url, "item": item.id, "comments": ids }),
    )?;
    let plan = store.backlog_plan(item.id)?;
    let spawned = spawn_followup(store, env, &item, &plan, &brief)?;
    store.route_pr_comments(rows, spawned.task.id, actor)?;
    Ok(Some(Handled::Filed(item.id, rows.len())))
}

fn spawn_followup(
    store: &mut Store,
    env: &Env<'_>,
    item: &headwork_core::backlog::BacklogItem,
    plan: &ItemPlan,
    brief: &str,
) -> Result<super::backlog::LinkedSpawn> {
    let task = planned_item_request(store, env, item, plan)?;
    spawn_with_brief(store, env, task, brief, (item.id, None, MoveVia::Spawn))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn users() -> Vec<String> {
        vec!["me".to_owned()]
    }

    fn prefixes() -> Vec<String> {
        vec!["agent:".to_owned()]
    }

    fn remark(id: &str, author: &str, body: &str) -> PrComment {
        PrComment {
            id: id.to_owned(),
            database_id: None,
            kind: CommentKind::Issue,
            thread_id: None,
            resolved: false,
            author: author.to_owned(),
            body: body.to_owned(),
            path: None,
            line: None,
            created_at: String::new(),
            edited_at: None,
            review_id: None,
        }
    }

    fn inline(id: &str, author: &str, body: &str, thread: &str, review: &str) -> PrComment {
        PrComment {
            kind: CommentKind::Thread,
            thread_id: Some(thread.to_owned()),
            review_id: Some(review.to_owned()),
            ..remark(id, author, body)
        }
    }

    fn review(id: &str, body: &str) -> PrComment {
        PrComment {
            kind: CommentKind::Review,
            ..remark(id, "me", body)
        }
    }

    fn decided(comments: &[PrComment]) -> Vec<Counting> {
        let own = vec![false; comments.len()];
        decide(comments, &own, &users(), &prefixes())
    }

    #[test]
    fn an_addressed_root_makes_plain_replies_count_in_a_chain() {
        let verdicts = decided(&[
            review("R1", ""),
            inline("C1", "me", "agent: fix this", "T", "R1"),
            inline("C2", "me", "and this", "T", "R1"),
            inline("C3", "me", "thanks", "T", "R1"),
        ]);
        assert_eq!(verdicts[1..], [Counting::Counts; 3]);
    }

    #[test]
    fn an_own_reply_makes_later_plain_replies_count() {
        let comments = [
            inline("C1", "me", "plain root", "T", "R1"),
            inline("C2", "me", "agent reply", "T", "R1"),
            inline("C3", "me", "plain answer", "T", "R1"),
        ];
        let verdicts = decide(&comments, &[false, true, false], &users(), &prefixes());
        assert_eq!(
            verdicts,
            [Counting::Unaddressed, Counting::Own, Counting::Counts]
        );
    }

    #[test]
    fn a_thread_of_teammates_and_plain_replies_stays_unaddressed() {
        let verdicts = decided(&[
            inline("C1", "mate", "agent: not yours", "T", "R1"),
            inline("C2", "me", "plain", "T", "R1"),
            inline("C3", "me", "plain again", "T", "R1"),
        ]);
        assert_eq!(
            verdicts,
            [
                Counting::Stranger,
                Counting::Unaddressed,
                Counting::Unaddressed
            ]
        );
    }

    #[test]
    fn an_addressed_review_body_makes_its_inline_comments_count() {
        let verdicts = decided(&[
            review("R1", "agent: please go through these"),
            inline("C1", "me", "this one", "T1", "R1"),
            inline("C2", "me", "that one", "T2", "R1"),
            inline("C3", "me", "another review", "T3", "R2"),
        ]);
        assert_eq!(
            verdicts,
            [
                Counting::Counts,
                Counting::Counts,
                Counting::Counts,
                Counting::Unaddressed
            ]
        );
    }

    #[test]
    fn an_addressed_inline_comment_under_a_plain_review_counts_on_its_own() {
        let verdicts = decided(&[
            review("R1", "a review"),
            inline("C1", "me", "agent: this one", "T1", "R1"),
            inline("C2", "me", "plain", "T2", "R1"),
        ]);
        assert_eq!(
            verdicts,
            [
                Counting::Unaddressed,
                Counting::Counts,
                Counting::Unaddressed
            ]
        );
    }

    #[test]
    fn a_plain_conversation_comment_after_an_addressed_one_stays_unaddressed() {
        let verdicts = decided(&[
            remark("I1", "me", "agent: do it"),
            remark("I2", "me", "and also"),
        ]);
        assert_eq!(verdicts, [Counting::Counts, Counting::Unaddressed]);
    }

    #[test]
    fn a_conversation_reply_to_an_agent_post_does_not_inherit() {
        let comments = [
            remark("I1", "me", "posted by headwork"),
            remark("I2", "me", "thanks"),
        ];
        let verdicts = decide(&comments, &[true, false], &users(), &prefixes());
        assert_eq!(verdicts, [Counting::Own, Counting::Unaddressed]);
    }
}
