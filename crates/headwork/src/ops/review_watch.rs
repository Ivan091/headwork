//! A review whose reviewer part is gone for good (`docs/review-flows.md`, "When the reviewer part dies").
//!
//! A reviewer part is a session like any other: the tick tries its start again when it did not start, and reopens it once when
//! it was lost. This module only sees where that ended. A part that is `failed`, or interrupted and not reopened again,
//! fails its review, and the lead is told. A part whose session runs without the headwork tools (a failed `mcp-probe`) can
//! review nothing, so its session is ended and counts as lost.

use anyhow::Result;
use headwork_core::digest::DecidedBy;
use headwork_core::lifecycle::Trigger;
use headwork_core::review::ReviewTrigger;
use headwork_core::{Resolution, ReviewState, TaskState, UnsettledFallback};
use headwork_store::{AskId, FindingBy, FindingRow, ReviewRow, Store, StoreError, Task};
use serde_json::Value;

use super::lost::{self, LostCause};
use super::mcp_missing;
use super::review_loop::{Decided, move_past_asking, record_decided};
use super::tick::{Reopening, reopening};
use super::{Env, close, session_procs};

/// The event a reviewer part's first `review_next` call of a session logs on the part's task, with `review` and `session`.
/// It must not start with `review-`: the review's activity clock counts those.
pub const EVENT_CONNECTED: &str = "reviewer-connected";

/// A review the watch failed.
#[derive(Debug, Clone)]
pub struct FailedReview {
    /// The review, as it stood before.
    pub review: ReviewRow,
    /// The implementing lead.
    pub lead: Task,
    /// The reviewer part that is gone, as it stood before it was closed.
    pub part: Task,
}

impl FailedReview {
    /// The notice the implementing lead gets.
    #[must_use]
    pub fn notice(&self) -> String {
        let why = if self.part.state == TaskState::Failed {
            "could not be started"
        } else {
            "was lost again after headwork had reopened it once"
        };
        format!(
            "headwork: review {} of {} failed: its reviewer part {} {why}. The review is over; your `done` no longer waits \
             on it. Ask the user whether to request a new review (`review <level>` in your tab) or go on without one.",
            self.review.id, self.lead.name, self.part.name
        )
    }
}

/// What one look at the open reviews found and did.
#[derive(Debug, Default)]
pub struct Watched {
    /// The reviews that failed.
    pub failed: Vec<FailedReview>,
    /// A review the watch could not handle, with why; the others were handled all the same.
    pub errors: Vec<(i64, anyhow::Error)>,
}

/// Looks at every open review with a reviewer part and fails the ones whose part is gone for good.
///
/// A dropped, closing or closed part belongs to the close path, which cancels its review. One review's failure does not stop
/// the others.
///
/// # Errors
///
/// Fails when the list of reviews cannot be read.
pub fn watch(store: &mut Store, env: &Env<'_>) -> Result<Watched> {
    let mut watched = Watched::default();
    for review in store.reviews_with_part()? {
        let id = review.id;
        match inspect(store, env, review) {
            Ok(Some(failed)) => watched.failed.push(failed),
            Ok(None) => {}
            Err(error) => watched.errors.push((id, error)),
        }
    }
    Ok(watched)
}

/// A review an older build left in `asking`, settled by the tick.
#[derive(Debug, Clone)]
pub struct Settled {
    /// The review.
    pub review: ReviewRow,
    /// The implementing lead.
    pub lead: Task,
    /// The reviewer part that asked.
    pub part: Task,
    /// The findings that were asked, as they stood before they became `reviewer-kept`.
    pub findings: Vec<FindingRow>,
    /// Every finding of the review that waits on the lead once it moved on (kept, rejected or open), so a tick that
    /// retries after a failed move still tells the lead all it must answer.
    pub kept: Vec<FindingRow>,
}

/// What one look at the reviews left in `asking` found and did.
#[derive(Debug, Default)]
pub struct AskingWatch {
    /// The reviews it settled.
    pub settled: Vec<Settled>,
    /// A review the watch could not handle, with why; it is tried again on the next tick, and the others were handled
    /// all the same.
    pub errors: Vec<(i64, anyhow::Error)>,
}

/// Settles every open review left in `asking` by an older build, at once.
///
/// Disputes no longer ask the user (#290): each `asked` finding becomes `reviewer-kept` with a `review-unsettled` event,
/// the reviewer part's open ask is answered, and the review moves on. One review's failure does not stop the others.
///
/// # Errors
///
/// Fails when the list of reviews cannot be read.
pub fn settle_asking(store: &mut Store, env: &Env<'_>) -> Result<AskingWatch> {
    let mut watch = AskingWatch::default();
    for review in store.reviews_with_part()? {
        if review.state != ReviewState::Asking {
            continue;
        }
        let id = review.id;
        match settle_asked(store, env, review) {
            Ok(Some(done)) => watch.settled.push(done),
            Ok(None) => {}
            Err(error) => watch.errors.push((id, error)),
        }
    }
    Ok(watch)
}

fn settle_asked(store: &mut Store, env: &Env<'_>, review: ReviewRow) -> Result<Option<Settled>> {
    let Some(part_id) = review.part_id else {
        return Ok(None);
    };
    let part = store.task(part_id)?;
    let lead = store.task(review.task_id)?;
    if matches!(
        lead.state,
        TaskState::Closing | TaskState::Closed | TaskState::Dropped
    ) {
        return Ok(None);
    }
    let session = store.session_of(part.id)?;
    let session_id = session.as_ref().map(|session| session.id.as_str());
    let asked: Vec<FindingRow> = store
        .review_findings(review.id)?
        .into_iter()
        .filter(|row| row.resolution == Some(Resolution::Asked))
        .collect();
    for finding in &asked {
        record_decided(
            store,
            env,
            &lead,
            session_id,
            &Decided {
                review: review.id,
                finding,
                by: DecidedBy::Reviewer,
                fallback: UnsettledFallback::Keep,
                citation: None,
            },
        )?;
        store.resolve_finding(
            finding.id,
            Resolution::ReviewerKept,
            None,
            false,
            FindingBy::Tick,
            env.actor,
        )?;
    }
    let ask = match &session {
        Some(session) => store.open_ask_of(&session.id)?,
        None => None,
    };
    answer_open_ask(store, env, &part, ask)?;
    if let Some(session) = &session {
        super::sidebar::send(store, env.config, env.host, env.home.root(), &session.id);
    }
    move_past_asking(store, env, &part, &review)?;
    let kept = store
        .review_findings(review.id)?
        .into_iter()
        .filter(|row| row.resolution.is_some_and(Resolution::awaits_lead))
        .collect();
    Ok(Some(Settled {
        review,
        lead,
        part,
        findings: asked,
        kept,
    }))
}

/// The answer the settled ask records.
const ASK_SETTLED: &str = "headwork: settled as kept, disputes no longer ask the user";

/// Takes the part out of `needs_user` and marks its open ask answered, in that order, so a failure between the two
/// leaves the ask open for the next tick to finish.
fn answer_open_ask(
    store: &mut Store,
    env: &Env<'_>,
    part: &Task,
    ask: Option<AskId>,
) -> Result<(), StoreError> {
    let Some(ask) = ask else {
        return Ok(());
    };
    match store.transition(part.id, &Trigger::AskAnswered, env.actor) {
        Ok(_) | Err(StoreError::Refused { .. }) => {}
        Err(error) => return Err(error),
    }
    match store.answer_ask(ask, ASK_SETTLED, env.actor) {
        Err(StoreError::AskNotWaiting { .. }) => Ok(()),
        other => other,
    }
}

fn inspect(store: &mut Store, env: &Env<'_>, review: ReviewRow) -> Result<Option<FailedReview>> {
    let Some(part_id) = review.part_id else {
        return Ok(None);
    };
    let lead = store.task(review.task_id)?;
    if matches!(
        lead.state,
        TaskState::Closing | TaskState::Closed | TaskState::Dropped
    ) {
        return Ok(None);
    }
    end_without_tools(store, env, &review, &store.task(part_id)?)?;
    let part = store.task(part_id)?;
    let gone = match part.state {
        TaskState::Failed => true,
        TaskState::Interrupted => reopening(store, &part)? == Reopening::Never,
        TaskState::Queued
        | TaskState::Spawning
        | TaskState::Working
        | TaskState::NeedsUser
        | TaskState::Parking
        | TaskState::Parked
        | TaskState::InReview
        | TaskState::Merged
        | TaskState::Dropped
        | TaskState::Closing
        | TaskState::Closed => false,
    };
    if !gone {
        return Ok(None);
    }
    store.move_review(review.id, ReviewTrigger::Fail, false, false, env.actor)?;
    end_part(store, env, &lead, &part);
    Ok(Some(FailedReview { review, lead, part }))
}

/// Ends the session of a working reviewer that reported it has no headwork tools, and marks it lost.
fn end_without_tools(
    store: &mut Store,
    env: &Env<'_>,
    review: &ReviewRow,
    part: &Task,
) -> Result<()> {
    if !matches!(review.state, ReviewState::Running | ReviewState::Rechecking)
        || !matches!(part.state, TaskState::Working | TaskState::NeedsUser)
    {
        return Ok(());
    }
    let Some(session) = store.session_of(part.id)? else {
        return Ok(());
    };
    if !probe_failed_unanswered(store, &session.id)? {
        return Ok(());
    }
    session_procs::end_all(env.home, &session)?.log(
        store,
        env.actor,
        Some(part.id),
        &session.id,
    )?;
    lost::mark(store, env, part.id, &session, LostCause::Launcher)?;
    Ok(())
}

fn probe_failed_unanswered(store: &Store, session: &str) -> Result<bool> {
    let failed = store
        .session_event(session, mcp_missing::EVENT)?
        .is_some_and(|data| data.get("ok").and_then(Value::as_bool) == Some(false));
    if !failed {
        return Ok(false);
    }
    let probe = store.session_event_id(session, mcp_missing::EVENT)?;
    let connected = store.session_event_id(session, EVENT_CONNECTED)?;
    Ok(connected.is_none_or(|connected| Some(connected) < probe))
}

/// Drops and closes a reviewer part that still holds a session or counts as a live part of the lead (`failed` included:
/// its launch can fail while the session it started stays live), best effort: a part already ended needs nothing, and a
/// close that does not finish is left to the tick's closing stage.
fn end_part(store: &mut Store, env: &Env<'_>, lead: &Task, part: &Task) {
    let Ok(now) = store.task(part.id) else {
        return;
    };
    if matches!(
        now.state,
        TaskState::Working
            | TaskState::NeedsUser
            | TaskState::Interrupted
            | TaskState::InReview
            | TaskState::Failed
    ) && store.drop_task(part.id, env.actor).is_ok()
        && let Ok(parent) = super::review::reviewer_parent(lead)
    {
        close::close_dropped_part(store, env, parent, part.id).ok();
    }
}
