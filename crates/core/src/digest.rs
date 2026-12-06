//! The "Needs you" digest (`docs/backlog.md`): what waits on the user, as at most ten lines.
//!
//! The builder is pure. The binary gathers the [`Facts`] from the store; ages arrive in seconds and the clock as
//! [`Facts::today`], so the same facts always give the same digest.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::FindingId;
use crate::backlog::{BacklogDate, BacklogItem, BacklogOwner, LinkedTask};
use crate::config::UnsettledFallback;
use crate::guard::ask::plain_label;
use crate::kanban::{item_stage, stage_name};
use crate::names::kept_text;

/// The header of a digest that holds lines.
pub const HEADER: &str = "Needs you";

/// The heading over the decisions the tick made for the user.
pub const DECIDED_HEADER: &str = "Decided for you";

/// The most decisions the digest lists; the rest are counted.
pub const MAX_DECIDED: usize = 4;

/// The most tasks the `merged for you` headline lists before it counts the rest.
pub const MAX_MERGED: usize = 8;

/// The heading over the results staged overnight that wait for the user's review.
pub const MORNING_HEADER: &str = "Morning review";

/// The most batched asks the digest lists; the rest are counted.
pub const MAX_MORNING: usize = 4;

/// The most lines a digest holds under `Needs you`, header included.
pub const MAX_LINES: usize = 10;

const TEXT_LIMIT: usize = 80;
const PREVIEW_LIMIT: usize = 120;
const ASK_LIMIT: usize = 60;
const SECONDS_PER_MINUTE: u64 = 60;
const SECONDS_PER_HOUR: u64 = 3600;
const SECONDS_PER_DAY: u64 = 86_400;
const HOURS_BEFORE_DAYS: u64 = 48;

/// An ask that waits on the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskFact {
    /// The ask's id.
    pub id: i64,
    /// The task's name; none for an ask of the orchestrator.
    pub task: Option<String>,
    /// The question.
    pub question: String,
    /// Seconds since it was asked.
    pub waiting_s: u64,
}

/// A `Review` ask batched for the morning (`docs/decisions/2026-11-29-morning-review-batch.md`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MorningFact {
    /// The ask's id.
    pub id: i64,
    /// The ask's kind (`review`).
    pub kind: String,
    /// The task's name; none for an ask of the orchestrator.
    pub task: Option<String>,
    /// The question.
    pub question: String,
    /// The options, in order.
    pub options: Vec<String>,
    /// The task's reported pull request URLs.
    pub urls: Vec<String>,
    /// The newest file the task's session sent with `SendUserFile` before the ask.
    pub preview: Option<String>,
    /// Seconds since it was asked.
    pub waiting_s: u64,
}

/// A `Review` ask that ended without an answer, so the user never saw the result it held.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LostFact {
    /// The ask's id.
    pub id: i64,
    /// The task's name; none for an ask of the orchestrator.
    pub task: Option<String>,
    /// The question.
    pub question: String,
    /// Seconds the ask waited before it ended.
    pub waited_s: u64,
    /// Why it ended, in words.
    pub reason: String,
}

/// A migration note that waits for this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteFact {
    /// `<source>/<id>`.
    pub address: String,
    /// The note's title.
    pub title: String,
}

/// A task whose pull requests wait for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrFact {
    /// The task's name.
    pub task: String,
    /// Its open pull requests.
    pub urls: Vec<String>,
}

/// A task that closed without the user's go because it was clean.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosedFact {
    /// The task's name.
    pub task: String,
    /// Its pull requests.
    pub urls: Vec<String>,
    /// The id of the event that recorded the close; a larger one is newer.
    pub seq: i64,
    /// The task's last report, the outcome the line shows.
    pub outcome: Option<String>,
}

/// A task that merges its own pull requests (`merge: auto`) and had some merged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergedFact {
    /// The task's name.
    pub task: String,
    /// Its merged pull requests, in the order they merged.
    pub urls: Vec<String>,
    /// The id of the newest merge event; a larger one is newer.
    pub seq: i64,
    /// The task's last report, the outcome the line shows.
    pub outcome: Option<String>,
}

/// A tick finding that stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindingFact {
    /// The rule's word.
    pub kind: String,
    /// The task's name, when the finding is about one.
    pub task: Option<String>,
    /// Seconds since it was first seen.
    pub open_s: u64,
    /// The cause and the next action of a `stuck` finding, one line.
    pub why: Option<String>,
}

/// Who made a decision the digest lists.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DecidedBy {
    /// The tick, after a `Dispute` ask nobody answered in time: what events older builds wrote.
    #[default]
    Timeout,
    /// The reviewer kept the finding against the lead's dispute.
    Reviewer,
    /// The reviewer accepted a dispute on a citation it confirmed.
    Cited,
}

/// A disputed finding settled without the user: by the reviewer's keep or confirmed citation, or, in events older builds
/// wrote, by the tick after an unanswered `Dispute` ask.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecidedFact {
    /// The review.
    pub review: i64,
    /// The implementing lead's task name.
    pub lead: String,
    /// The finding's number.
    pub finding: i64,
    /// The finding's summary.
    pub summary: String,
    /// The outcome: kept (the lead fixes it) or accepted.
    pub fallback: UnsettledFallback,
    /// Minutes the ask waited; 0 where no ask was made.
    #[serde(default)]
    pub waited_min: u64,
    /// Who decided.
    #[serde(default)]
    pub by: DecidedBy,
    /// The `file:line` a cited accept rests on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<String>,
}

/// A done item whose result the user has not looked at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreadFact {
    /// The item's id.
    pub item: i64,
    /// The item's title.
    pub title: String,
    /// The kind word of the result: `report`, `plan` or `decision`.
    pub kind: String,
    /// Seconds since the result was stored.
    pub age_s: u64,
}

/// Everything a digest is built from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    /// Today on this machine's clock.
    pub today: BacklogDate,
    /// The asks that wait.
    pub asks: Vec<AskFact>,
    /// The `Review` asks batched for the morning; not in `asks`.
    pub morning: Vec<MorningFact>,
    /// The `Review` asks that ended unanswered, newly lost.
    pub lost: Vec<LostFact>,
    /// The backlog items, in any state.
    pub backlog_items: Vec<BacklogItem>,
    /// The migration notes that wait.
    pub notes: Vec<NoteFact>,
    /// The tasks whose pull requests wait.
    pub prs: Vec<PrFact>,
    /// The standing findings.
    pub findings: Vec<FindingFact>,
    /// The disputes settled for the user by the fallback.
    pub decided: Vec<DecidedFact>,
    /// The tasks closed for the user, which the digest tells once and drops after a day.
    pub closed: Vec<ClosedFact>,
    /// The pull requests merged for the user by tasks with `merge: auto`, told once and dropped after a day.
    pub merged: Vec<MergedFact>,
    /// The backlog changes `backlog refine --apply` made in the last day, one line each: `#<item>: <what changed>`.
    pub refined: Vec<String>,
    /// The days without a logged refinement when none was logged within them (`[backlog] refine_days`); none when one was.
    pub refine_due_days: Option<u32>,
    /// The done items whose result waits unread, in any order.
    pub unread: Vec<UnreadFact>,
    /// Hours a finding must stand before it is listed.
    pub finding_hours: u32,
}

/// The digest: its lines in order, and how many more did not fit.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Digest {
    /// The lines shown, without the header and the closing "more" line.
    pub lines: Vec<String>,
    /// How many items did not fit.
    pub more: usize,
    /// The decisions made for the user, listed under their own heading.
    pub decided: Vec<String>,
    /// The batched `Review` asks, listed under their own heading above `Needs you`.
    pub morning: Vec<String>,
    /// How many batched asks wait, those cut from `morning` included.
    pub morning_total: usize,
}

impl Digest {
    /// Whether nothing waits on the user.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.lines.is_empty() && self.decided.is_empty() && self.morning.is_empty()
    }

    /// The digest as text: the header and a bullet per line; empty when there is nothing.
    #[must_use]
    pub fn render(&self) -> String {
        if self.is_empty() {
            return String::new();
        }
        let mut text = String::new();
        if !self.morning.is_empty() {
            let _ = writeln!(text, "{MORNING_HEADER} ({})", self.morning_total);
            for line in &self.morning {
                let _ = writeln!(text, "- {line}");
            }
        }
        if !self.lines.is_empty() {
            let _ = writeln!(text, "{HEADER}");
            for line in &self.lines {
                let _ = writeln!(text, "- {line}");
            }
            if self.more > 0 {
                let _ = writeln!(text, "... and {} more: headwork digest", self.more);
            }
        }
        if !self.decided.is_empty() {
            let _ = writeln!(text, "{DECIDED_HEADER}");
            for line in &self.decided {
                let _ = writeln!(text, "- {line}");
            }
        }
        text
    }
}

impl Digest {
    /// The digest as text of at most `room` bytes: whole when it fits, else with fewer lines and a longer "more" line,
    /// else a one-line count, else nothing.
    #[must_use]
    pub fn render_within(&self, room: usize) -> String {
        let full = self.render();
        if full.len() <= room {
            return full;
        }
        if !self.decided.is_empty() {
            let count = self.decided.len();
            let mut brief = Self {
                lines: self.lines.clone(),
                more: self.more,
                decided: vec![format!("{count} decision(s) made for you: headwork digest")],
                morning: self.morning.clone(),
                morning_total: self.morning_total,
            };
            if brief.render().len() <= room {
                return brief.render();
            }
            brief.decided.clear();
            if brief.render().len() <= room {
                return brief.render();
            }
        }
        for keep in (1..self.lines.len()).rev() {
            let shorter = Self {
                lines: self.lines.iter().take(keep).cloned().collect(),
                more: self.more + self.lines.len() - keep,
                decided: Vec::new(),
                morning: self.morning.clone(),
                morning_total: self.morning_total,
            };
            let text = shorter.render();
            if text.len() <= room {
                return text;
            }
        }
        let count = format!(
            "{HEADER}: {} waiting, run `headwork digest`\n",
            self.lines.len() + self.more + self.decided.len() + self.morning_total
        );
        if count.len() <= room {
            count
        } else {
            String::new()
        }
    }
}

/// `text` cut to `limit` characters on its first line, with `...` when something was cut.
#[must_use]
pub fn shorten(text: &str, limit: usize) -> String {
    let first = text.lines().next().unwrap_or_default().trim();
    let cut = first.chars().count() > limit || text.trim().lines().count() > 1;
    let kept: String = first.chars().take(limit).collect();
    if cut {
        format!("{}...", kept.trim_end())
    } else {
        kept
    }
}

/// A span as the digest says it: `5m`, `3h` or `2d`.
#[must_use]
pub fn age(seconds: u64) -> String {
    if seconds < SECONDS_PER_HOUR {
        format!("{}m", seconds / SECONDS_PER_MINUTE)
    } else if seconds < HOURS_BEFORE_DAYS * SECONDS_PER_HOUR {
        format!("{}h", seconds / SECONDS_PER_HOUR)
    } else {
        format!("{}d", seconds / SECONDS_PER_DAY)
    }
}

fn ask_line(ask: &AskFact) -> String {
    format!(
        "ask {} {}: {} (waiting {})",
        ask.id,
        ask.task.as_deref().unwrap_or("orchestrator"),
        shorten(&ask.question, ASK_LIMIT),
        age(ask.waiting_s)
    )
}

fn lost_line(ask: &LostFact) -> String {
    format!(
        "lost review {} {}: {} (waited {}, ended: {})",
        ask.id,
        ask.task.as_deref().unwrap_or("orchestrator"),
        shorten(&ask.question, ASK_LIMIT),
        age(ask.waited_s),
        ask.reason
    )
}

fn morning_line(ask: &MorningFact) -> String {
    let prs = if ask.urls.is_empty() {
        "no pull request".to_owned()
    } else {
        ask.urls.join(" ")
    };
    format!(
        "{} {} {}: {}; {prs}; preview {}; on Good: {} (waiting {})",
        ask.kind,
        ask.id,
        ask.task.as_deref().unwrap_or("orchestrator"),
        clean_line(&ask.question, ASK_LIMIT).unwrap_or_default(),
        ask.preview
            .as_deref()
            .and_then(|path| clean_line(path, PREVIEW_LIMIT))
            .unwrap_or_else(|| "none sent".to_owned()),
        after_good(&ask.options),
        age(ask.waiting_s)
    )
}

/// The first line of `text` that holds anything once [`kept_text`] has dropped its unsafe characters, cut like any other
/// text to `limit`; none when no line does.
fn clean_line(text: &str, limit: usize) -> Option<String> {
    text.lines()
        .find_map(|line| kept_text(line, usize::MAX))
        .map(|line| shorten(&line, limit))
}

/// What the option labelled `Good` says to do.
///
/// That is its label without the `Good`, the separator and the recommended mark; `see the question` when no option is
/// labelled `Good` or none says more. `Good` is the whole first word of the label, so `Goodbye` and `Goodness me` are not it.
#[must_use]
pub fn after_good(options: &[String]) -> String {
    options
        .iter()
        .find_map(|label| {
            let plain = plain_label(label);
            let head = plain.get(..4)?;
            let rest = plain.get(4..)?;
            if !head.eq_ignore_ascii_case("good") || rest.starts_with(char::is_alphanumeric) {
                return None;
            }
            Some(
                rest.trim_matches(|c: char| c.is_whitespace() || ",:;-".contains(c))
                    .to_owned(),
            )
        })
        .and_then(|rest| clean_line(&rest, TEXT_LIMIT))
        .unwrap_or_else(|| "see the question".to_owned())
}

/// The blocked items that wait on the user: a decision to make, a task lost, work left partial, a dependency cancelled.
/// A block on an event or on a dependency that is not done waits on something else; a paused item, or one behind a paused
/// dependency, was put off by the user on purpose and waits on nobody.
fn blocked_for_user(backlog_items: &[BacklogItem]) -> Vec<&BacklogItem> {
    let mut blocked: Vec<&BacklogItem> = backlog_items
        .iter()
        .filter(|item| {
            item.draft
                .status
                .block()
                .is_some_and(|block| block.reason.waits_on_user())
        })
        .collect();
    blocked.sort_by_key(|item| (item.position, item.id));
    blocked
}

fn staged(item: &BacklogItem, line: String) -> String {
    match item_stage(item) {
        Some(stage) => format!("[{}] {line}", stage_name(stage)),
        None => line,
    }
}

fn blocked_line(item: &BacklogItem) -> String {
    let text = shorten(&item.draft.text, TEXT_LIMIT);
    let Some(block) = item.draft.status.block() else {
        return staged(item, format!("backlog #{}: {text}", item.id));
    };
    let note = block
        .note
        .as_deref()
        .map(|note| format!(" - {}", shorten(note, TEXT_LIMIT)))
        .unwrap_or_default();
    staged(
        item,
        format!("blocked #{} ({}): {text}{note}", item.id, block.reason),
    )
}

fn dated_backlog_items(
    backlog_items: &[BacklogItem],
    today: &BacklogDate,
    blocked: &[i64],
) -> Vec<(BacklogDate, i64, String)> {
    let mut dated: Vec<(BacklogDate, i64, String)> = backlog_items
        .iter()
        .filter(|item| {
            item.draft.status.is_open()
                && !item.draft.status.is_paused()
                && !item.task.as_ref().is_some_and(LinkedTask::is_live)
                && !blocked.contains(&item.id)
        })
        .filter_map(|item| {
            let text = shorten(&item.draft.text, TEXT_LIMIT);
            match (&item.draft.due, &item.draft.not_before) {
                (Some(due), _) if due <= today => Some((
                    due.clone(),
                    item.id,
                    staged(item, format!("backlog #{}: {text} (due {due})", item.id)),
                )),
                (_, Some(from)) if from <= today => Some((
                    from.clone(),
                    item.id,
                    staged(item, format!("backlog #{}: {text} (from {from})", item.id)),
                )),
                _ => None,
            }
        })
        .collect();
    dated.sort();
    dated
}

fn user_items<'a>(
    backlog_items: &'a [BacklogItem],
    today: &BacklogDate,
    listed: &[i64],
) -> Vec<&'a BacklogItem> {
    let mut rest: Vec<&BacklogItem> = backlog_items
        .iter()
        .filter(|item| {
            item.draft.status.is_open()
                && !item.draft.status.is_paused()
                && item.draft.owner == BacklogOwner::User
                && !item.task.as_ref().is_some_and(LinkedTask::is_live)
                && !listed.contains(&item.id)
                && item
                    .draft
                    .not_before
                    .as_ref()
                    .is_none_or(|from| from <= today)
        })
        .collect();
    rest.sort_by_key(|item| (item.position, item.id));
    rest
}

/// The ids of the backlog items that wait on the user, in the digest's order.
///
/// Those due or started come first, then the blocked ones that need the user, then the other open items of the user that no
/// live task holds and are not held back by a
/// `not_before` date. The digest and the dashboard both use this, so they never disagree.
#[must_use]
pub fn waiting_items(backlog_items: &[BacklogItem], today: &BacklogDate) -> Vec<i64> {
    let blocked: Vec<i64> = blocked_for_user(backlog_items)
        .into_iter()
        .map(|item| item.id)
        .collect();
    let mut ids: Vec<i64> = dated_backlog_items(backlog_items, today, &blocked)
        .into_iter()
        .map(|(_, id, _)| id)
        .collect();
    ids.extend(blocked);
    let rest: Vec<i64> = user_items(backlog_items, today, &ids)
        .into_iter()
        .map(|item| item.id)
        .collect();
    ids.extend(rest);
    ids
}

fn shows_at_once(kind: &str) -> bool {
    [
        FindingId::GateHeldLong,
        FindingId::GateStarved,
        FindingId::MergedIdle,
    ]
    .iter()
    .any(|rule| rule.as_str() == kind)
}

/// Builds the digest from `facts`.
///
/// Asks come oldest first, then backlog items due or started, blocked items that need a decision or a respawn, migration
/// notes, pull requests, findings open long enough
/// (gate findings, a stale holder or a starved wait, at once),
/// and the other open items of the user, trimmed to [`MAX_LINES`] with a closing line for the rest.
#[must_use]
pub fn build(facts: &Facts) -> Digest {
    let mut asks: Vec<&AskFact> = facts.asks.iter().collect();
    asks.sort_by_key(|ask| (std::cmp::Reverse(ask.waiting_s), ask.id));
    let mut lines: Vec<String> = asks.into_iter().map(ask_line).collect();
    lines.extend(facts.lost.iter().map(lost_line));
    let blocked = blocked_for_user(&facts.backlog_items);
    let blocked_ids: Vec<i64> = blocked.iter().map(|item| item.id).collect();
    let dated = dated_backlog_items(&facts.backlog_items, &facts.today, &blocked_ids);
    let mut listed: Vec<i64> = dated.iter().map(|(_, id, _)| *id).collect();
    listed.extend(&blocked_ids);
    lines.extend(dated.into_iter().map(|(_, _, line)| line));
    lines.extend(blocked.into_iter().map(blocked_line));
    lines.extend(facts.notes.iter().map(|note| {
        format!(
            "migration note {}: {}",
            note.address,
            shorten(&note.title, TEXT_LIMIT)
        )
    }));
    lines.extend(
        facts
            .prs
            .iter()
            .map(|pr| format!("pr {}: {}", pr.task, pr.urls.join(" "))),
    );
    let threshold = u64::from(facts.finding_hours) * SECONDS_PER_HOUR;
    let mut findings: Vec<&FindingFact> = facts
        .findings
        .iter()
        .filter(|finding| finding.open_s >= threshold || shows_at_once(&finding.kind))
        .collect();
    findings.sort_by_key(|finding| std::cmp::Reverse(finding.open_s));
    lines.extend(findings.into_iter().map(|finding| {
        let why = finding
            .why
            .as_deref()
            .map_or_else(String::new, |cause| format!(": {cause}"));
        format!(
            "finding {} {} (open {}){why}",
            finding.kind,
            finding.task.as_deref().unwrap_or("-"),
            age(finding.open_s)
        )
    }));
    let mut unread: Vec<&UnreadFact> = facts.unread.iter().collect();
    unread.sort_by_key(|fact| (fact.age_s, fact.item));
    lines.extend(unread.into_iter().map(|fact| {
        format!(
            "unread #{} {}: {} {}",
            fact.item,
            shorten(&fact.title, TEXT_LIMIT),
            fact.kind,
            age(fact.age_s)
        )
    }));
    let rest = user_items(&facts.backlog_items, &facts.today, &listed);
    lines.extend(rest.into_iter().map(|item| {
        staged(
            item,
            format!(
                "backlog #{}: {}",
                item.id,
                shorten(&item.draft.text, TEXT_LIMIT)
            ),
        )
    }));
    lines.extend(merged_lines(&facts.merged, &facts.closed));
    lines.extend(
        facts
            .refined
            .iter()
            .map(|refined| format!("refined for you {refined}")),
    );
    lines.extend(facts.refine_due_days.map(|days| {
        format!("backlog refine due (none in {days} days): headwork backlog refine --json")
    }));
    let mut morning: Vec<String> = facts
        .morning
        .iter()
        .take(MAX_MORNING)
        .map(morning_line)
        .collect();
    let cut = facts.morning.len().saturating_sub(MAX_MORNING);
    if cut > 0 {
        morning.push(format!("... and {cut} more to review: headwork digest"));
    }
    let mut digest = trim(lines, morning.len() + usize::from(!morning.is_empty()));
    digest.morning_total = facts.morning.len();
    digest.morning = morning;
    let decided = decided_lines(&facts.decided);
    let rest = decided.len().saturating_sub(MAX_DECIDED);
    digest.decided = decided.into_iter().take(MAX_DECIDED).collect();
    if rest > 0 {
        digest.decided.push(format!(
            "... and {rest} more decided for you: headwork digest"
        ));
    }
    digest
}

/// The headline: one `merged for you <task>: <urls> - <outcome>` line per task that merged or closed without the user,
/// newest first, at most [`MAX_MERGED`] and a count for the rest.
fn merged_lines(merged: &[MergedFact], closed: &[ClosedFact]) -> Vec<String> {
    let mut tasks: Vec<(i64, &str, Vec<&str>, Option<&str>)> = Vec::new();
    let facts = merged
        .iter()
        .map(|fact| (&fact.task, &fact.urls, fact.seq, &fact.outcome))
        .chain(
            closed
                .iter()
                .map(|fact| (&fact.task, &fact.urls, fact.seq, &fact.outcome)),
        );
    for (task, urls, seq, outcome) in facts {
        let at = tasks
            .iter()
            .position(|known| known.1 == task)
            .unwrap_or_else(|| {
                tasks.push((seq, task, Vec::new(), None));
                tasks.len() - 1
            });
        let entry = &mut tasks[at];
        entry.0 = entry.0.max(seq);
        for url in urls {
            if !entry.2.contains(&url.as_str()) {
                entry.2.push(url);
            }
        }
        entry.3 = entry.3.or(outcome.as_deref());
    }
    tasks.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    let rest = tasks.len().saturating_sub(MAX_MERGED);
    let mut lines: Vec<String> = tasks
        .into_iter()
        .take(MAX_MERGED)
        .map(|(_, task, urls, outcome)| {
            let links = if urls.is_empty() {
                "no pull request".to_owned()
            } else {
                urls.join(" ")
            };
            let outcome = outcome
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map_or_else(|| "no report".to_owned(), |text| shorten(text, TEXT_LIMIT));
            format!("merged for you {task}: {links} - {outcome}")
        })
        .collect();
    if rest > 0 {
        lines.push(format!("... and {rest} more merged for you: headwork log"));
    }
    lines
}

fn decided_lines(decided: &[DecidedFact]) -> Vec<String> {
    let mut lines = Vec::new();
    let mut grouped: Vec<(i64, &str)> = Vec::new();
    for fact in decided {
        if fact.by == DecidedBy::Reviewer {
            let key = (fact.review, fact.lead.as_str());
            if grouped.contains(&key) {
                continue;
            }
            grouped.push(key);
            let findings: Vec<String> = decided
                .iter()
                .filter(|other| {
                    other.by == DecidedBy::Reviewer && (other.review, other.lead.as_str()) == key
                })
                .map(|other| other.finding.to_string())
                .collect();
            lines.push(reviewer_kept_line(fact, &findings));
        } else {
            lines.push(decided_line(fact));
        }
    }
    lines
}

fn reopen_command(findings: &[String]) -> String {
    format!("headwork review reopen {}", findings.join(" "))
}

fn reviewer_kept_line(fact: &DecidedFact, findings: &[String]) -> String {
    let (noun, pronoun) = if findings.len() == 1 {
        ("finding", "it")
    } else {
        ("findings", "them")
    };
    format!(
        "Review {} of {}: {noun} {} kept by the reviewer; {} fixes {pronoun}; to reverse: {}",
        fact.review,
        fact.lead,
        findings.join(", "),
        fact.lead,
        reopen_command(findings)
    )
}

fn decided_line(decided: &DecidedFact) -> String {
    if decided.by == DecidedBy::Cited {
        return format!(
            "Review {} of {}: finding {} ({}) accepted on {}'s citation {}; to reverse: {}",
            decided.review,
            decided.lead,
            decided.finding,
            shorten(&decided.summary, TEXT_LIMIT),
            decided.lead,
            decided.citation.as_deref().unwrap_or("(none given)"),
            reopen_command(&[decided.finding.to_string()])
        );
    }
    let what = match decided.fallback {
        UnsettledFallback::Accept => "dropped",
        UnsettledFallback::Keep => "kept",
    };
    format!(
        "review {} of {}: {what} finding {} ({}) after {}m with no answer; to reverse: {}",
        decided.review,
        decided.lead,
        decided.finding,
        shorten(&decided.summary, TEXT_LIMIT),
        decided.waited_min,
        reopen_command(&[decided.finding.to_string()])
    )
}

fn trim(mut lines: Vec<String>, taken: usize) -> Digest {
    let room = (MAX_LINES - 1).saturating_sub(taken).max(2);
    if lines.len() <= room {
        return Digest {
            lines,
            ..Digest::default()
        };
    }
    let shown = room - 1;
    let more = lines.len() - shown;
    lines.truncate(shown);
    Digest {
        lines,
        more,
        ..Digest::default()
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;
    use crate::backlog::{BacklogDraft, LinkedTask};
    use crate::backlog::{BacklogStatus, BlockReason};
    use crate::vocabulary::TaskState;

    fn date(text: &str) -> BacklogDate {
        BacklogDate::parse(text).unwrap()
    }

    fn item(id: i64, text: &str, owner: BacklogOwner) -> BacklogItem {
        BacklogItem {
            id,
            position: id,
            task: None,
            kind: crate::backlog::ItemKind::Item,
            parent: None,
            deps: Vec::new(),
            night_ok: false,
            groomed: false,
            results_read_at: None,
            title: String::new(),
            draft: BacklogDraft {
                project: "demo".to_owned(),
                section: None,
                text: text.to_owned(),
                notes: Vec::new(),
                status: BacklogStatus::Backlog,
                owner,
                added: None,
                not_before: None,
                due: None,
                done_on: None,
                done_note: None,
            },
        }
    }

    fn ask(id: i64, task: Option<&str>, question: &str, waiting_s: u64) -> AskFact {
        AskFact {
            id,
            task: task.map(str::to_owned),
            question: question.to_owned(),
            waiting_s,
        }
    }

    fn facts() -> Facts {
        Facts {
            today: date("2026-11-26"),
            asks: Vec::new(),
            morning: Vec::new(),
            lost: Vec::new(),
            backlog_items: Vec::new(),
            notes: Vec::new(),
            prs: Vec::new(),
            findings: Vec::new(),
            decided: Vec::new(),
            closed: Vec::new(),
            merged: Vec::new(),
            refined: Vec::new(),
            refine_due_days: None,
            unread: Vec::new(),
            finding_hours: 3,
        }
    }

    fn unread(item: i64, age_s: u64) -> UnreadFact {
        UnreadFact {
            item,
            title: format!("Explore {item}"),
            kind: "report".to_owned(),
            age_s,
        }
    }

    #[test]
    fn an_unread_result_is_a_line_with_its_kind_and_age_newest_first() {
        let mut waiting = facts();
        waiting.unread = vec![
            unread(7, 3 * SECONDS_PER_DAY),
            unread(9, 2 * SECONDS_PER_HOUR),
        ];
        let digest = build(&waiting);
        assert_eq!(
            digest.lines,
            vec![
                "unread #9 Explore 9: report 2h".to_owned(),
                "unread #7 Explore 7: report 3d".to_owned()
            ]
        );
    }

    #[test]
    fn unread_results_stay_inside_the_ten_line_cap() {
        let mut waiting = facts();
        waiting.unread = (1..=15).map(|item| unread(item, 60)).collect();
        let digest = build(&waiting);
        assert!(
            digest.lines.len() < MAX_LINES,
            "lines {}",
            digest.lines.len()
        );
        assert!(digest.more > 0, "the rest is counted");
    }

    fn morning(id: i64, options: &[&str]) -> MorningFact {
        MorningFact {
            id,
            kind: "review".to_owned(),
            task: Some("me-studio/render-runs".to_owned()),
            question: "Ship the Dismiss button?".to_owned(),
            options: options.iter().map(|option| (*option).to_owned()).collect(),
            urls: vec!["https://github.com/o/r/pull/133".to_owned()],
            preview: Some("/tmp/dismiss.png".to_owned()),
            waiting_s: 8 * 3600,
        }
    }

    #[test]
    fn batched_reviews_have_their_own_heading_above_the_plain_asks() {
        let mut given = facts();
        given.morning.push(morning(
            554,
            &["Good, merge and deploy (Recommended)", "Drop it"],
        ));
        given.asks.push(ask(9, Some("demo"), "Which colour?", 60));
        let digest = build(&given);
        assert_eq!(digest.morning_total, 1, "counted");
        assert_eq!(
            digest.morning[0],
            concat!(
                "review 554 me-studio/render-runs: Ship the Dismiss button?; https://github.com/o/r/pull/133; ",
                "preview /tmp/dismiss.png; on Good: merge and deploy (waiting 8h)"
            ),
            "the line"
        );
        let text = digest.render();
        assert!(
            text.starts_with(
                "Morning review (1)
- review 554"
            ),
            "{text}"
        );
        assert!(
            text.contains(
                "Needs you
- ask 9 demo"
            ),
            "{text}"
        );
        assert!(
            text.find("Morning review").unwrap() < text.find("Needs you").unwrap(),
            "above"
        );
    }

    #[test]
    fn a_preview_path_is_one_short_line() {
        let mut fact = morning(1, &["Good, merge", "Drop"]);
        fact.preview = Some(format!("/tmp/a.png\n- ask 9 injected{}", "x".repeat(300)));
        let line = morning_line(&fact);
        assert!(!line.contains('\n'), "{line}");
        assert!(line.contains("preview /tmp/a.png;"), "{line}");
        fact.preview = Some(format!("/tmp/\t{}", "y".repeat(300)));
        let line = morning_line(&fact);
        assert!(!line.contains('\t') && line.len() < 400, "{line}");
    }

    #[test]
    fn digest_text_loses_bidi_overrides_zero_width_characters_and_line_separators() {
        let mut fact = morning(1, &["Good, merge\u{202E}it\u{200B}now", "Drop"]);
        fact.question = "Ship\u{2066} it\u{2028}now?".to_owned();
        fact.preview = Some("/tmp/\u{202E}a\u{200B}.png\u{FEFF}".to_owned());
        let line = morning_line(&fact);
        assert!(
            line.contains("Ship itnow?; https://github.com/o/r/pull/133; preview /tmp/a.png; on Good: mergeitnow "),
            "{line}"
        );
        assert!(!line.chars().any(crate::names::is_unsafe_char), "{line}");
    }

    #[test]
    fn a_preview_of_nothing_visible_is_none_sent() {
        for preview in ["", "  \n ", "\u{202E}\u{200B}"] {
            let mut fact = morning(1, &["Good, merge", "Drop"]);
            fact.preview = Some(preview.to_owned());
            assert!(
                morning_line(&fact).contains("preview none sent;"),
                "{preview:?}"
            );
        }
    }

    #[test]
    fn a_preview_takes_the_first_non_empty_line() {
        let mut fact = morning(1, &["Good, merge", "Drop"]);
        fact.preview = Some("\n  \n/tmp/b.png\n/tmp/c.png".to_owned());
        let line = morning_line(&fact);
        assert!(line.contains("preview /tmp/b.png;"), "{line}");
    }

    #[test]
    fn a_closing_paren_of_the_action_stays() {
        let options = vec!["Good, merge (squash)".to_owned(), "Drop".to_owned()];
        assert_eq!(after_good(&options), "merge (squash)");
    }

    #[test]
    fn the_action_after_good_comes_from_the_good_option() {
        let cases: [(&[&str], &str); 8] = [
            (&["1. Good, ship it (Recommended)", "Drop"], "ship it"),
            (&["Drop", "Good: merge #5"], "merge #5"),
            (&["Good", "Drop"], "see the question"),
            (&["Ship it", "Drop"], "see the question"),
            (&["Goodness me", "Drop"], "see the question"),
            (&["Goodbye, drop it", "Drop"], "see the question"),
            (&["Good (Recommended)", "Drop"], "see the question"),
            (&["2) good - ship", "Drop"], "ship"),
        ];
        for (options, expected) in cases {
            let options: Vec<String> = options.iter().map(|option| (*option).to_owned()).collect();
            assert_eq!(after_good(&options), expected, "{options:?}");
        }
    }

    #[test]
    fn batched_reviews_count_against_the_line_budget_and_are_capped() {
        let mut given = facts();
        for id in 0..6 {
            given.morning.push(morning(id, &["Good, merge", "Drop"]));
        }
        for id in 0..12 {
            given.asks.push(ask(100 + id, Some("demo"), "q", 60));
        }
        let digest = build(&given);
        assert_eq!(digest.morning_total, 6, "all counted");
        assert_eq!(digest.morning.len(), MAX_MORNING + 1, "four and a count");
        assert!(
            digest.morning[MAX_MORNING].contains("2 more"),
            "{:?}",
            digest.morning
        );
        assert_eq!(
            digest.render().lines().count(),
            MAX_LINES,
            "the two headings and their lines share the budget"
        );
    }

    #[test]
    fn a_decision_made_for_the_user_is_listed_under_its_own_heading_with_how_to_reverse_it() {
        let mut given = facts();
        given.decided.push(DecidedFact {
            review: 7,
            lead: "demo-lead".to_owned(),
            finding: 3,
            summary: "The cache never expires".to_owned(),
            fallback: UnsettledFallback::Keep,
            waited_min: 60,
            by: DecidedBy::Timeout,
            citation: None,
        });
        let digest = build(&given);
        assert!(!digest.is_empty(), "a decision is something to read");
        let text = digest.render();
        assert!(
            text.starts_with(
                "Decided for you
- review 7 of demo-lead: kept finding 3"
            ),
            "{text}"
        );
        assert!(text.contains("after 60m with no answer"), "{text}");
        assert!(
            text.contains("to reverse: headwork review reopen 3"),
            "{text}"
        );
        given.decided[0].fallback = UnsettledFallback::Accept;
        let text = build(&given).render();
        assert!(
            text.contains("dropped finding 3")
                && text.contains("to reverse: headwork review reopen 3"),
            "{text}"
        );
    }

    fn decided(review: i64, finding: i64, by: DecidedBy, citation: Option<&str>) -> DecidedFact {
        DecidedFact {
            review,
            lead: "demo-lead".to_owned(),
            finding,
            summary: "wrong layer".to_owned(),
            fallback: if by == DecidedBy::Cited {
                UnsettledFallback::Accept
            } else {
                UnsettledFallback::Keep
            },
            waited_min: 0,
            by,
            citation: citation.map(str::to_owned),
        }
    }

    #[test]
    fn reviewer_keeps_of_one_review_share_a_line_and_a_cited_accept_has_its_own() {
        let mut given = facts();
        given.decided = vec![
            decided(12, 30, DecidedBy::Reviewer, None),
            decided(12, 33, DecidedBy::Cited, Some("brief.md:4")),
            decided(12, 31, DecidedBy::Reviewer, None),
        ];
        let digest = build(&given);
        assert_eq!(digest.decided.len(), 2, "{:?}", digest.decided);
        assert_eq!(
            digest.decided[0],
            concat!(
                "Review 12 of demo-lead: findings 30, 31 kept by the reviewer; demo-lead fixes them; ",
                "to reverse: headwork review reopen 30 31"
            )
        );
        assert_eq!(
            digest.decided[1],
            concat!(
                "Review 12 of demo-lead: finding 33 (wrong layer) accepted on demo-lead's citation brief.md:4; ",
                "to reverse: headwork review reopen 33"
            )
        );
    }

    #[test]
    fn an_old_event_without_the_new_fields_reads_as_a_timeout() {
        let fact: DecidedFact = serde_json::from_str(
            r#"{"review":1,"lead":"l","finding":2,"summary":"s","fallback":"keep"}"#,
        )
        .unwrap();
        assert_eq!(fact.by, DecidedBy::Timeout);
        assert_eq!(fact.waited_min, 0);
        assert_eq!(fact.citation, None);
    }

    #[test]
    fn many_decisions_are_capped_and_give_way_to_needs_you_lines_in_a_small_room() {
        let mut given = facts();
        given.asks.push(ask(1, Some("demo-a"), "Pick one", 60));
        for finding in 1..=7 {
            given.decided.push(DecidedFact {
                review: 1,
                lead: "demo-lead".to_owned(),
                finding,
                summary: "wrong layer".to_owned(),
                fallback: UnsettledFallback::Keep,
                waited_min: 60,
                by: DecidedBy::Timeout,
                citation: None,
            });
        }
        let digest = build(&given);
        assert_eq!(digest.decided.len(), MAX_DECIDED + 1, "four and a count");
        assert!(
            digest.decided[MAX_DECIDED].contains("3 more"),
            "{:?}",
            digest.decided
        );
        let room = digest.lines.iter().map(String::len).sum::<usize>() + 80;
        let text = digest.render_within(room);
        assert!(
            text.contains("ask 1 demo-a"),
            "the Needs you line stays: {text}"
        );
        assert!(
            text.contains("decision(s) made for you"),
            "the decisions shrink to a count: {text}"
        );
    }

    #[test]
    fn nothing_waiting_gives_an_empty_digest() {
        let digest = build(&facts());
        assert!(digest.is_empty(), "no lines");
        assert_eq!(digest.render(), "", "no text");
    }

    #[test]
    fn each_kind_has_its_line_shape_in_order() {
        let mut facts = facts();
        facts.asks = vec![
            ask(8, Some("demo-new"), "Close?", 600),
            ask(3, None, "Pick one", 3 * 3600 + 5),
        ];
        let mut due = item(1, "Pay the invoice", BacklogOwner::User);
        due.draft.due = Some(date("2026-11-20"));
        let mut from = item(2, "Start the survey", BacklogOwner::Agent);
        from.draft.not_before = Some(date("2026-11-26"));
        let mut future = item(3, "Later thing", BacklogOwner::User);
        future.draft.not_before = Some(date("2026-12-01"));
        let plain = item(4, "Review the draft", BacklogOwner::User);
        let agent = item(5, "Agent chore", BacklogOwner::Agent);
        facts.backlog_items = vec![plain, future, from, due, agent];
        facts.notes = vec![NoteFact {
            address: "demo/2026-11-26-x".into(),
            title: "Set a key".into(),
        }];
        facts.prs = vec![PrFact {
            task: "demo-fix".into(),
            urls: vec!["https://example.test/pull/1".into()],
        }];
        facts.findings = vec![
            FindingFact {
                kind: "stuck".into(),
                task: Some("demo-fix".into()),
                open_s: 5 * 3600,
                why: None,
            },
            FindingFact {
                kind: "disk-warn".into(),
                task: None,
                open_s: 3600,
                why: None,
            },
        ];
        let digest = build(&facts);
        assert_eq!(
            digest.lines,
            [
                "ask 3 orchestrator: Pick one (waiting 3h)",
                "ask 8 demo-new: Close? (waiting 10m)",
                "[Backlog] backlog #1: Pay the invoice (due 2026-11-20)",
                "[Backlog] backlog #2: Start the survey (from 2026-11-26)",
                "migration note demo/2026-11-26-x: Set a key",
                "pr demo-fix: https://example.test/pull/1",
                "finding stuck demo-fix (open 5h)",
                "[Backlog] backlog #4: Review the draft",
            ],
            "order and shapes"
        );
        assert_eq!(digest.more, 0, "all fit");
        assert!(
            digest.render().starts_with("Needs you\n- ask 3 "),
            "{}",
            digest.render()
        );
    }

    #[test]
    fn more_than_fits_ends_with_a_count() {
        let mut facts = facts();
        facts.backlog_items = (1..=14)
            .map(|id| item(id, "Item", BacklogOwner::User))
            .collect();
        let digest = build(&facts);
        assert_eq!(digest.lines.len(), 8, "eight items");
        assert_eq!(digest.more, 6, "the rest");
        let text = digest.render();
        assert_eq!(text.lines().count(), MAX_LINES, "ten lines with the header");
        assert!(
            text.ends_with("... and 6 more: headwork digest\n"),
            "{text}"
        );
    }

    #[test]
    fn gate_findings_show_at_once_and_other_young_findings_do_not() {
        let mut facts = facts();
        facts.findings = ["gate-starved", "gate-held-long", "stuck"]
            .iter()
            .map(|kind| FindingFact {
                kind: (*kind).to_owned(),
                task: Some("demo-fix".to_owned()),
                open_s: 120,
                why: None,
            })
            .collect();
        assert_eq!(
            build(&facts).lines,
            vec![
                "finding gate-starved demo-fix (open 2m)",
                "finding gate-held-long demo-fix (open 2m)"
            ],
            "only the gate ones"
        );
    }

    #[test]
    fn a_finding_with_a_cause_lists_it_after_its_age() {
        let mut facts = facts();
        facts.findings = vec![FindingFact {
            kind: "stuck".into(),
            task: Some("demo-fix".into()),
            open_s: 5 * 3600,
            why: Some("PR #7 merged; next: report and close".into()),
        }];
        assert_eq!(
            build(&facts).lines,
            vec!["finding stuck demo-fix (open 5h): PR #7 merged; next: report and close"],
            "cause shown"
        );
    }

    #[test]
    fn a_lost_review_ask_shows_with_how_long_it_waited_and_why_it_ended() {
        let mut facts = facts();
        facts.lost = vec![LostFact {
            id: 45,
            task: Some("me-sim-render".into()),
            question: "Ship it?".into(),
            waited_s: 215 * 3600,
            reason: "the session asked again".into(),
        }];
        assert_eq!(
            build(&facts).lines,
            ["lost review 45 me-sim-render: Ship it? (waited 8d, ended: the session asked again)"],
            "the lost ask"
        );
    }

    fn closed(task: &str, urls: &[&str], seq: i64, outcome: Option<&str>) -> ClosedFact {
        ClosedFact {
            task: task.into(),
            urls: urls.iter().map(|url| (*url).to_owned()).collect(),
            seq,
            outcome: outcome.map(str::to_owned),
        }
    }

    fn merged(task: &str, urls: &[&str], seq: i64, outcome: Option<&str>) -> MergedFact {
        MergedFact {
            task: task.into(),
            urls: urls.iter().map(|url| (*url).to_owned()).collect(),
            seq,
            outcome: outcome.map(str::to_owned),
        }
    }

    #[test]
    fn refined_items_show_after_the_merged_for_you_lines() {
        let mut facts = facts();
        facts.closed = vec![closed("demo-a", &[], 1, None)];
        facts.refined = vec!["#152: not before 2026-11-30 (date in its text)".into()];
        assert_eq!(
            build(&facts).lines,
            [
                "merged for you demo-a: no pull request - no report",
                "refined for you #152: not before 2026-11-30 (date in its text)",
            ]
        );
    }

    #[test]
    fn a_merged_for_you_line_has_the_pull_request_link_and_a_one_line_outcome() {
        let mut facts = facts();
        facts.merged = vec![merged(
            "demo-m",
            &["https://example.test/pull/2", "https://example.test/pull/3"],
            5,
            Some(
                "added the digest headline
second line",
            ),
        )];
        assert_eq!(
            build(&facts).lines,
            [
                "merged for you demo-m: https://example.test/pull/2 https://example.test/pull/3 - added the digest headline..."
            ]
        );
    }

    #[test]
    fn merged_and_closed_tasks_share_one_list_newest_first_without_a_second_closed_line() {
        let mut facts = facts();
        facts.findings = vec![FindingFact {
            kind: "merged-idle".into(),
            task: Some("demo-fix".into()),
            open_s: 60,
            why: None,
        }];
        facts.merged = vec![
            merged(
                "demo-m",
                &["https://example.test/pull/2"],
                3,
                Some("fixed it"),
            ),
            merged("demo-both", &["https://example.test/pull/4"], 4, None),
        ];
        facts.closed = vec![
            closed(
                "demo-a",
                &["https://example.test/pull/1"],
                9,
                Some("shipped"),
            ),
            closed(
                "demo-both",
                &["https://example.test/pull/4", "https://example.test/pull/5"],
                8,
                Some("both"),
            ),
        ];
        facts.backlog_items = vec![item(1, "Review the draft", BacklogOwner::User)];
        let lines = build(&facts).lines;
        assert_eq!(
            lines,
            [
                "finding merged-idle demo-fix (open 1m)",
                "[Backlog] backlog #1: Review the draft",
                "merged for you demo-a: https://example.test/pull/1 - shipped",
                "merged for you demo-both: https://example.test/pull/4 https://example.test/pull/5 - both",
                "merged for you demo-m: https://example.test/pull/2 - fixed it",
            ],
            "one line per task, newest first, no closed lines"
        );
        assert!(
            lines.iter().all(|line| !line.contains("closed for you")),
            "no closed for you"
        );
    }

    #[test]
    fn more_than_eight_merged_tasks_show_eight_and_a_count() {
        let mut facts = facts();
        facts.merged = (1..=11)
            .map(|id| merged(&format!("demo-{id}"), &[], id, Some("ok")))
            .collect();
        let lines = build(&facts).lines;
        assert!(
            lines[0].starts_with("merged for you demo-11:"),
            "newest first: {lines:?}"
        );
        assert_eq!(
            lines
                .iter()
                .filter(|line| line.starts_with("merged for you"))
                .count(),
            MAX_MERGED,
            "eight lines"
        );
        assert!(
            lines.contains(&"... and 3 more merged for you: headwork log".to_owned()),
            "{lines:?}"
        );
    }

    #[test]
    fn a_digest_that_does_not_fit_loses_lines_then_becomes_a_count() {
        let mut facts = facts();
        facts.backlog_items = (1..=4)
            .map(|id| item(id, "Item", BacklogOwner::User))
            .collect();
        let digest = build(&facts);
        let full = digest.render();
        assert_eq!(digest.render_within(full.len()), full, "fits whole");
        let fewer = digest.render_within(full.len() - 1);
        assert!(fewer.len() < full.len(), "shorter: {fewer}");
        assert!(fewer.ends_with("more: headwork digest\n"), "{fewer}");
        let count = digest.render_within(50);
        assert_eq!(
            count, "Needs you: 4 waiting, run `headwork digest`\n",
            "a count"
        );
        assert_eq!(digest.render_within(5), "", "no room");
    }

    #[test]
    fn exactly_nine_items_all_show() {
        let mut facts = facts();
        facts.backlog_items = (1..=9)
            .map(|id| item(id, "Item", BacklogOwner::User))
            .collect();
        let digest = build(&facts);
        assert_eq!((digest.lines.len(), digest.more), (9, 0), "nine fit");
    }

    #[test]
    fn done_dropped_and_linked_items_are_left_out() {
        let mut facts = facts();
        let mut done = item(1, "Done one", BacklogOwner::User);
        done.draft.status = BacklogStatus::Done;
        let mut dropped = item(2, "Dropped one", BacklogOwner::User);
        dropped.draft.status = BacklogStatus::Cancelled;
        let mut linked = item(3, "Linked one", BacklogOwner::User);
        linked.task = Some(LinkedTask {
            id: 1,
            name: "demo-x".into(),
            state: TaskState::Working,
        });
        facts.backlog_items = vec![done, dropped, linked];
        assert!(build(&facts).is_empty(), "nothing open and free");
    }

    #[test]
    fn an_item_whose_linked_task_is_over_waits_again() {
        let mut facts = facts();
        let mut lost = item(1, "Lost one", BacklogOwner::User);
        lost.task = Some(LinkedTask {
            id: 1,
            name: "demo-x".into(),
            state: TaskState::Dropped,
        });
        facts.backlog_items = vec![lost];
        let digest = build(&facts);
        assert_eq!(
            digest.lines.len(),
            1,
            "a dead link frees the item: {digest:?}"
        );
        assert_eq!(waiting_items(&facts.backlog_items, &facts.today), [1]);
    }

    #[test]
    fn long_text_is_cut_and_spans_are_short() {
        let text = "x".repeat(100);
        assert_eq!(shorten(&text, 80).chars().count(), 83, "80 and the dots");
        assert_eq!(shorten("short", 80), "short", "left alone");
        assert_eq!(shorten("one\ntwo", 80), "one...", "first line only");
        assert_eq!(age(59), "0m", "under a minute");
        assert_eq!(age(7200), "2h", "hours");
        assert_eq!(age(3 * 86_400), "3d", "days");
    }

    #[test]
    fn waiting_items_lists_dated_then_the_users_open_items() {
        let mut due = item(5, "due", BacklogOwner::Agent);
        due.draft.due = Some(date("2026-11-20"));
        let mine = item(2, "mine", BacklogOwner::User);
        let mut later = item(3, "later", BacklogOwner::User);
        later.draft.not_before = Some(date("2026-12-01"));
        let mut linked = item(4, "linked", BacklogOwner::User);
        linked.task = Some(LinkedTask {
            id: 1,
            name: "t".to_owned(),
            state: TaskState::Working,
        });
        let mut done = item(6, "done", BacklogOwner::User);
        done.draft.status = BacklogStatus::Done;
        let agent = item(7, "agent", BacklogOwner::Agent);
        let items = [mine, later, linked, done, agent, due];
        assert_eq!(
            waiting_items(&items, &date("2026-11-26")),
            vec![5, 2],
            "dated first, then the user's"
        );
    }

    #[test]
    fn blocked_items_that_need_the_user_are_listed_once_with_their_reason_and_note() {
        use crate::backlog::{Block, ReturnTo};
        let blocked = |id, reason, note: Option<&str>| {
            let mut found = item(id, "Blocked thing", BacklogOwner::Agent);
            found.draft.status = BacklogStatus::Blocked(Block {
                reason,
                note: note.map(str::to_owned),
                before: ReturnTo::InProgress,
            });
            found
        };
        let mut facts = facts();
        let mut due = blocked(1, BlockReason::Decision, Some("which engine"));
        due.draft.due = Some(date("2026-11-20"));
        facts.backlog_items = vec![
            blocked(2, BlockReason::Event, Some("the release")),
            blocked(3, BlockReason::TaskLost, None),
            blocked(4, BlockReason::Depends, None),
            due,
        ];
        let digest = build(&facts);
        assert_eq!(
            digest.lines,
            [
                "[Needs you] blocked #1 (decision): Blocked thing - which engine",
                "[Needs you] blocked #3 (task_lost): Blocked thing",
            ],
            "{digest:?}"
        );
        assert_eq!(waiting_items(&facts.backlog_items, &facts.today), [1, 3]);
    }

    #[test]
    fn paused_items_and_items_behind_a_paused_dependency_never_wait_on_the_user() {
        use crate::backlog::{Block, ReturnTo};
        let paused = |id, reason, owner| {
            let mut found = item(id, "Put off", owner);
            found.draft.status = BacklogStatus::Blocked(Block {
                reason,
                note: Some("after the release".to_owned()),
                before: ReturnTo::Backlog,
            });
            found
        };
        let mut facts = facts();
        let mut due = paused(1, BlockReason::Paused, BacklogOwner::Agent);
        due.draft.due = Some(date("2026-11-20"));
        let mut started = paused(2, BlockReason::DepPaused, BacklogOwner::Agent);
        started.draft.not_before = Some(date("2026-11-20"));
        facts.backlog_items = vec![
            due,
            started,
            paused(3, BlockReason::Paused, BacklogOwner::User),
            paused(4, BlockReason::DepPaused, BacklogOwner::User),
            paused(5, BlockReason::DepCancelled, BacklogOwner::Agent),
        ];
        let digest = build(&facts);
        assert_eq!(
            digest.lines,
            ["[Needs you] blocked #5 (dep_cancelled): Put off - after the release"],
            "{digest:?}"
        );
        assert_eq!(waiting_items(&facts.backlog_items, &facts.today), [5]);
    }
}
