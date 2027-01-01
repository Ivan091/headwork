//! The "Needs you" digest (`docs/backlog.md`): gathers the facts from the store, builds the digest with
//! `headwork_core::digest`, and decides when the tick pushes it.
//!
//! Nothing here fetches from the network or starts a process, so `board`, `status` and the recaps can show it
//! at no cost. Pending migration notes are the ones the tick last stored as findings.

use anyhow::Result;
use headwork_core::backlog::ItemStatus;
use headwork_core::digest::{Digest, DispatchFact, Facts, SolvedFact, build};
use headwork_core::{Actor, Config};
use headwork_store::{BacklogFilter, EVENT_DIGEST_PUSHED, Store};

/// How long a decision the tick made for the user stays in the digest.
const DECIDED_HOURS: u32 = 48;

/// How long a `Merge` ask that ended unanswered stays in the digest.
pub(super) const LOST_HOURS: u32 = 72;

/// How far back the line of what headwork put right by itself counts.
const SOLVED_HOURS: u32 = 24;

/// How long, in minutes, a pull request comment may go undelivered before the digest lists it: a little over one tick.
pub(super) const DELAY_MINUTES: u32 = 6;

/// The digest as the store and the config give it now.
///
/// # Errors
///
/// Returns the store's failure.
pub fn digest(store: &Store, config: &Config) -> Result<Digest> {
    let backlog_items = store.backlog_items(&BacklogFilter {
        statuses: ItemStatus::OPEN.to_vec(),
        ..BacklogFilter::default()
    })?;
    Ok(build(&Facts {
        today: store.backlog_today()?,
        asks: store.digest_asks()?,
        lost: store.digest_lost(LOST_HOURS)?,
        backlog_items,
        notes: store.digest_notes()?,
        prs: store.digest_prs()?,
        comments: store.digest_pr_comments(DELAY_MINUTES)?,
        findings: store.digest_findings()?,
        decided: store.digest_decided(DECIDED_HOURS)?,
        analyses: store.digest_analyses(DECIDED_HOURS)?,
        merged: store.digest_merged()?,
        closed: store.digest_closed()?,
        unread: store.digest_unread()?,
        finding_hours: config.digest.finding_hours,
        dispatch: dispatch_fact(store)?,
        solved: solved_facts(store)?,
        loops: store.digest_loops()?,
    }))
}

fn solved_facts(store: &Store) -> Result<Vec<SolvedFact>> {
    let solved = store.digest_solved(SOLVED_HOURS)?;
    let fact = |count: i64, one, many| SolvedFact {
        count: u64::try_from(count).unwrap_or(0),
        one,
        many,
    };
    Ok(vec![
        fact(
            solved.reopened,
            "lost session reopened",
            "lost sessions reopened",
        ),
        fact(solved.restarted, "start tried again", "starts tried again"),
        fact(solved.closed, "merged task closed", "merged tasks closed"),
        fact(solved.jobs, "lost job restarted", "lost jobs restarted"),
    ])
}

fn dispatch_fact(store: &Store) -> Result<Option<DispatchFact>> {
    let dispatch = store.dispatch()?;
    let Some(line) = dispatch.line() else {
        return Ok(None);
    };
    let waiting = store.dispatch_waiting()?;
    Ok(Some(DispatchFact {
        line,
        queued: waiting.queued,
        go_marked: waiting.go_marked,
    }))
}

/// The digest as text to put on top of another output, with a blank line after it.
///
/// Empty when nothing waits on the user or when the store cannot be read, since a digest must never keep a hook or a
/// recap from working.
#[must_use]
pub fn section(store: &Store, config: &Config) -> String {
    match digest(store, config) {
        Ok(digest) if !digest.is_empty() => format!("{}\n", digest.render()),
        Ok(_) | Err(_) => String::new(),
    }
}

/// Pushes the digest through `notify` when it is due, and returns what was sent.
///
/// Due means `[digest] push` is on, the local hour is `[digest] push_hour` or later, the digest holds lines and none was
/// pushed today. Logs `digest-pushed`.
///
/// # Errors
///
/// Returns the store's or `notify`'s failure; a digest `notify` refused is not logged, so it is tried again.
pub fn push_due(
    store: &Store,
    config: &Config,
    actor: Actor,
    notify: impl FnOnce(&str) -> Result<()>,
) -> Result<Option<String>> {
    if !config.digest.push || !store.digest_push_due(config.digest.push_hour)? {
        return Ok(None);
    }
    let digest = digest(store, config)?;
    if digest.is_empty() {
        return Ok(None);
    }
    let text = digest.render();
    notify(&text)?;
    store.append_event(
        actor,
        None,
        None,
        EVENT_DIGEST_PUSHED,
        &serde_json::json!({ "lines": digest.lines.len(), "more": digest.more }),
    )?;
    Ok(Some(text))
}
