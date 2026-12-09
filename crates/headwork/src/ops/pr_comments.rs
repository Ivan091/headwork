//! Reading the comments the user leaves on a task's pull request (`docs/internals.md`, "PR comments"): the tick's
//! `pr_comments` stage. Shadow: it records and counts, and delivers nothing.

use std::collections::BTreeMap;

use anyhow::Result;
use headwork_adapters::git::{GitHost, PrComment};
use headwork_adapters::host::{Key, SurfaceId};
use headwork_core::Actor;
use headwork_core::config::PrCommentsConfig;
use headwork_core::pr_comments::{Delivered, counting};
use headwork_core::pr_comments::{DeliveredVia, takes_comments};
use headwork_core::watch;
use headwork_store::{PrCommentRow, SeenComment, Store, TaskId};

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

/// Reads the comments of every pull request in the window and stores them.
///
/// The window is every open pull request and every merged or closed one within `after_merge_days`,
/// whatever its task's state. Each new comment that counts is logged as `pr-comment-seen`.
///
/// A pull request two tasks record is read once and stored under both. A failing read is a [`Failure`], and the rest
/// are still read.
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
    let mut fetched: BTreeMap<String, Result<Vec<PrComment>, String>> = BTreeMap::new();
    for pr in prs {
        let read = fetched
            .entry(pr.url.clone())
            .or_insert_with(|| git.pr_comments(&pr.url).map_err(|error| error.to_string()));
        let comments = match read {
            Ok(comments) => comments,
            Err(message) => {
                polled.failures.push(Failure {
                    key: format!("pr-comments:{}:{}", pr.task.0, pr.url),
                    task: Some(pr.task),
                    message: message.clone(),
                });
                continue;
            }
        };
        for comment in comments.iter() {
            let own = store.comment_is_own(pr.pr_id, &comment.id)?;
            let verdict = counting(&comment.author, &comment.body, &users, own);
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
                counting: verdict,
            };
            if store.record_pr_comment(pr.pr_id, &seen, actor)? {
                polled.counted += 1;
            }
        }
    }
    Ok(polled)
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
            continue;
        }
        let Some(session) = store
            .session_of(id)?
            .filter(|session| park::session_alive(env.home, session))
        else {
            continue;
        };
        let Some(surface) = session
            .host_surface
            .as_deref()
            .map(|s| SurfaceId(s.to_owned()))
        else {
            continue;
        };
        let failed = |message: String| Failure {
            key: format!("pr-comment-line:{}", session.id),
            task: Some(id),
            message,
        };
        match env.host.read_screen(&surface, 60) {
            Ok(screen) if watch::idle_prompt(&screen) => {}
            Ok(_) => continue,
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
