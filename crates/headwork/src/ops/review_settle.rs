//! `headwork review drop` and `headwork review end`: the user settles a review stuck on findings by dropping them or by
//! ending the review (`docs/review-flows.md`, section 20).

use std::collections::BTreeSet;

use anyhow::Result;
use headwork_adapters::host::{Key, SurfaceId};
use headwork_core::review::ReviewTrigger;
use headwork_core::{Actor, Resolution, ReviewState};
use headwork_store::{FindingBy, FindingRow, ReviewRow, Store, Task};
use serde::Serialize;

use super::refusal::Refusal;
use super::{Env, park};

const SUMMARY_LIMIT: usize = 80;

/// One finding the user dropped.
#[derive(Debug, Clone, Serialize)]
pub struct Dropped {
    /// The finding.
    pub finding: i64,
    /// Its review.
    pub review: i64,
    /// The resolution before.
    pub from: Resolution,
}

/// What ending a review did.
#[derive(Debug, Clone, Serialize)]
pub struct Ended {
    /// The review.
    pub review: i64,
    /// The state it was in.
    pub from: ReviewState,
    /// The state it is in now.
    pub to: ReviewState,
    /// The findings dropped on the way.
    pub dropped: Vec<i64>,
}

const fn settleable(resolution: Option<Resolution>) -> bool {
    matches!(
        resolution,
        Some(
            Resolution::Open
                | Resolution::FixRejected
                | Resolution::UserKept
                | Resolution::ReviewerKept
                | Resolution::Disputed
                | Resolution::Asked
                | Resolution::Fixed
        )
    )
}

fn refuse_worker(env: &Env<'_>, what: &str) -> Result<()> {
    if env.actor == Actor::Worker {
        return Err(Refusal::guard(format!(
            "{what} is for the user: a worker reports `blocked` and asks"
        ))
        .into());
    }
    Ok(())
}

fn clean(note: Option<&str>) -> Option<&str> {
    note.map(str::trim).filter(|note| !note.is_empty())
}

fn plan(store: &Store, id: i64) -> Result<(FindingRow, ReviewRow)> {
    let Some(row) = store.finding(id)? else {
        return Err(Refusal::not_found(format!("no finding {id}")).into());
    };
    let Some(review) = store.review(row.review_id)? else {
        return Err(Refusal::wrong_state(format!("finding {id} belongs to no review")).into());
    };
    if !review.state.is_open() {
        return Err(Refusal::wrong_state(format!(
            "review {} is {}: finding {id} can no longer be dropped",
            review.id, review.state
        ))
        .into());
    }
    if row.resolution == Some(Resolution::UserDropped) {
        return Err(
            Refusal::wrong_state(format!("finding {id} is already dropped by the user")).into(),
        );
    }
    if !settleable(row.resolution) {
        return Err(Refusal::wrong_state(format!(
            "finding {id} is {}: only a finding that still needs an answer can be dropped",
            row.resolution.map_or("undelivered", Resolution::as_str)
        ))
        .into());
    }
    Ok((row, review))
}

/// Drops findings of open reviews as the user: each becomes `user-dropped` with the note, and a review with nothing left
/// for the lead moves on as after any last resolution.
///
/// All findings are checked first, so a refused finding changes nothing.
///
/// # Errors
///
/// Refuses a worker caller, an unknown finding, one of a finished review, one already settled, or a store failure.
pub fn drop_findings(
    store: &mut Store,
    env: &Env<'_>,
    findings: &[i64],
    note: Option<&str>,
) -> Result<Vec<Dropped>> {
    refuse_worker(env, "dropping a review finding")?;
    let note = clean(note);
    let ids: BTreeSet<i64> = findings.iter().copied().collect();
    let mut plans = Vec::new();
    for id in ids {
        plans.push(plan(store, id)?);
    }
    let mut done = Vec::new();
    let mut reviews = BTreeSet::new();
    for (row, review) in &plans {
        store.resolve_finding(
            row.id,
            Resolution::UserDropped,
            note,
            false,
            FindingBy::User,
            env.actor,
        )?;
        reviews.insert(review.id);
        done.push(Dropped {
            finding: row.id,
            review: review.id,
            from: row.resolution.unwrap_or(Resolution::Open),
        });
    }
    for review in reviews {
        settle_open(store, env, review)?;
        let listed: Vec<String> = plans
            .iter()
            .filter(|(_, row)| row.id == review)
            .map(|(finding, _)| format!("{} ({})", finding.id, one_line(&finding.summary)))
            .collect();
        tell(
            store,
            env,
            review,
            &format!(
                "dropped finding(s) {} of review {review}",
                listed.join(", ")
            ),
        );
    }
    Ok(done)
}

/// Ends an open review as the user.
///
/// Its unanswered findings become `user-dropped` with the note and the review finishes
/// (`done` from `delivered` or `rechecking`, `cancelled` from any other state), so the pull request's gate is as for a
/// review with no open finding.
///
/// # Errors
///
/// Refuses a worker caller, an unknown or finished review, or a store failure.
pub fn end_review(
    store: &mut Store,
    env: &Env<'_>,
    review: i64,
    note: Option<&str>,
) -> Result<Ended> {
    refuse_worker(env, "ending a review")?;
    let note = clean(note);
    let Some(row) = store.review(review)? else {
        return Err(Refusal::not_found(format!("no review {review}")).into());
    };
    if !row.state.is_open() {
        return Err(
            Refusal::wrong_state(format!("review {review} is already {}", row.state)).into(),
        );
    }
    let mut dropped = Vec::new();
    for finding in store.review_findings(review)? {
        if settleable(finding.resolution) {
            store.resolve_finding(
                finding.id,
                Resolution::UserDropped,
                note,
                false,
                FindingBy::User,
                env.actor,
            )?;
            dropped.push(finding.id);
        }
    }
    let finished = match row.state {
        ReviewState::Delivered | ReviewState::Rechecking => {
            store.move_review(review, ReviewTrigger::Finish, true, false, env.actor)
        }
        ReviewState::Requested | ReviewState::Running | ReviewState::Asking => {
            store.move_review(review, ReviewTrigger::Cancel, false, false, env.actor)
        }
        ReviewState::Done | ReviewState::Cancelled | ReviewState::Failed => {
            return Ok(Ended {
                review,
                from: row.state,
                to: row.state,
                dropped,
            });
        }
    };
    let to = match finished {
        Ok(after) => after.state,
        Err(_) => {
            store
                .move_review(review, ReviewTrigger::Cancel, false, false, env.actor)?
                .state
        }
    };
    tell(
        store,
        env,
        review,
        &format!("ended review {review}, dropping its open findings"),
    );
    Ok(Ended {
        review,
        from: row.state,
        to,
        dropped,
    })
}

fn tell(store: &Store, env: &Env<'_>, review: i64, what: &str) {
    let Ok(Some(row)) = store.review(review) else {
        return;
    };
    let line =
        format!("headwork: the user {what}: skip what was dropped; no re-check is needed for it.");
    if let Ok(lead) = store.task(row.task_id) {
        type_line(store, env, &lead, &line);
    }
    if let Some(part) = row.part_id.and_then(|id| store.task(id).ok()) {
        type_line(store, env, &part, &line);
    }
}

/// Moves an open review on after findings changed under it: a delivered review with nothing left for the lead goes to its
/// re-check; a re-check with nothing left to verify and a finding waiting on the lead goes back to the lead.
fn settle_open(store: &mut Store, env: &Env<'_>, review: i64) -> Result<()> {
    let Some(row) = store.review(review)? else {
        return Ok(());
    };
    let counts = store.finding_counts(&row)?;
    match row.state {
        ReviewState::Delivered if counts.awaiting_lead == 0 => {
            store.move_review(review, ReviewTrigger::Resolve, true, false, env.actor)?;
        }
        ReviewState::Rechecking if counts.awaiting_verdict == 0 && counts.awaiting_lead > 0 => {
            store.move_review(review, ReviewTrigger::Verdict, true, false, env.actor)?;
        }
        ReviewState::Requested
        | ReviewState::Running
        | ReviewState::Delivered
        | ReviewState::Rechecking
        | ReviewState::Asking
        | ReviewState::Done
        | ReviewState::Cancelled
        | ReviewState::Failed => {}
    }
    Ok(())
}

fn one_line(text: &str) -> String {
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if words.chars().count() <= SUMMARY_LIMIT {
        return words;
    }
    let cut: String = words.chars().take(SUMMARY_LIMIT).collect();
    format!("{cut}...")
}

/// Types one line into the task's live pane and presses Enter; nothing happens when it has no live pane.
pub(super) fn type_line(store: &Store, env: &Env<'_>, task: &Task, text: &str) {
    let surface = store
        .session_of(task.id)
        .ok()
        .flatten()
        .filter(|session| park::session_alive(env.home, session))
        .and_then(|session| session.host_surface)
        .map(SurfaceId);
    let Some(surface) = surface else {
        return;
    };
    if env.host.send_text(&surface, text).is_ok() {
        drop(env.host.send_key(&surface, Key::Enter));
    }
}
