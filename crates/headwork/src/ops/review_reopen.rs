//! `headwork review reopen`: the user reverses a review finding decided without them (`docs/review-flows.md`, section 19).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use anyhow::{Result, bail};
use headwork_adapters::host::{Key, SurfaceId};
use headwork_core::backlog::{BacklogActor, BacklogOwner};
use headwork_core::review::ReviewTrigger;
use headwork_core::{Actor, Resolution, ReviewState, TaskState};
use headwork_store::{FindingBy, FindingRow, ItemShape, Reopen, ReviewRow, Store, Task, TaskId};
use serde::Serialize;

use super::backlog::{self, AddRequest};
use super::refusal::Refusal;
use super::{Env, park};

const SUMMARY_LIMIT: usize = 80;

macro_rules! refuse {
    ($($arg:tt)*) => {
        return Err(Refusal::wrong_state(format!($($arg)*)).into())
    };
}

/// What reopening did to one finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Route {
    /// The review is open: the resolution changed in place and the review routes it.
    InPlace,
    /// The review was done: it went back to `delivered` and the implementing lead must answer.
    ReviewReopened,
    /// The pull request is merged or the task is over: the finding is `user-kept` and a backlog item carries the fix.
    Backlog,
}

/// One reopened finding.
#[derive(Debug, Clone, Serialize)]
pub struct Reopened {
    /// The finding.
    pub finding: i64,
    /// Its review.
    pub review: i64,
    /// The resolution before.
    pub from: Resolution,
    /// The resolution after.
    pub to: Resolution,
    /// How the review took it.
    pub route: Route,
    /// The backlog item filed for the fix, on the [`Route::Backlog`] route.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backlog_item: Option<i64>,
}

struct Plan {
    row: FindingRow,
    review: ReviewRow,
    lead: Task,
    to: Resolution,
    route: Route,
}

/// The resolution a reopen moves a finding to, or why it cannot move.
fn target(row: &FindingRow) -> Result<Resolution> {
    match row.resolution {
        Some(Resolution::ReviewerKept | Resolution::UserKept) => Ok(Resolution::UserDropped),
        Some(Resolution::DisputeAccepted | Resolution::CitedAccepted) => Ok(Resolution::UserKept),
        None => refuse!("finding {} was never delivered: nothing to reopen", row.id),
        Some(Resolution::Open | Resolution::FixRejected) => {
            refuse!("finding {} is open: nothing to reopen", row.id)
        }
        Some(Resolution::Fixed | Resolution::FixAccepted) => refuse!(
            "finding {} is already fixed: a revert is not a reopen",
            row.id
        ),
        Some(Resolution::Disputed | Resolution::Asked) => refuse!(
            "finding {} waits on a verdict: nothing is decided yet",
            row.id
        ),
        Some(Resolution::UserDropped) => {
            refuse!("finding {} is already dropped by the user", row.id)
        }
    }
}

fn pull_request_merged(store: &Store, lead: &Task) -> Result<bool> {
    Ok(store
        .recorded_prs(lead.id)?
        .iter()
        .any(|pr| pr.state == "merged"))
}

const fn lead_is_live(lead: &Task) -> bool {
    !matches!(
        lead.state,
        TaskState::Closing
            | TaskState::Closed
            | TaskState::Dropped
            | TaskState::Merged
            | TaskState::Failed
    )
}

fn route_of(
    store: &Store,
    row: &FindingRow,
    review: &ReviewRow,
    lead: &Task,
    to: Resolution,
    reopening: &BTreeMap<TaskId, i64>,
) -> Result<Route> {
    if review.state.is_open() {
        return Ok(Route::InPlace);
    }
    if to == Resolution::UserDropped {
        refuse!(
            "review {} is {}: finding {} was fixed or settled with it; kept to dropped needs an open review",
            review.id,
            review.state,
            row.id
        );
    }
    let since = review.finished_at.as_deref().unwrap_or_default();
    let merging =
        lead.merge == headwork_core::MergeMode::Auto || store.merge_answered(lead.id, since)?;
    let reviewer_lives = review
        .part_id
        .map(|id| store.task(id))
        .transpose()?
        .is_some_and(|part| lead_is_live(&part));
    let one_review = reopening
        .get(&lead.id)
        .is_none_or(|other| *other == review.id);
    if review.state == ReviewState::Done
        && lead_is_live(lead)
        && reviewer_lives
        && !merging
        && one_review
        && !pull_request_merged(store, lead)?
        && store.open_review(lead.id)?.is_none()
    {
        Ok(Route::ReviewReopened)
    } else {
        Ok(Route::Backlog)
    }
}

fn plan_of(store: &Store, id: i64, reopening: &BTreeMap<TaskId, i64>) -> Result<Plan> {
    let Some(row) = store.finding(id)? else {
        return Err(Refusal::not_found(format!("no finding {id}")).into());
    };
    let to = target(&row)?;
    let Some(review) = store.review(row.review_id)? else {
        refuse!("finding {id} belongs to no review");
    };
    let lead = store.task(review.task_id)?;
    let route = route_of(store, &row, &review, &lead, to, reopening)?;
    Ok(Plan {
        row,
        review,
        lead,
        to,
        route,
    })
}

/// The resolution reopening a finding would move it to, or why the op refuses it now: the page offers only what
/// [`reopen`] accepts.
///
/// # Errors
///
/// The refusal [`reopen`] would give.
pub fn check(store: &Store, finding: i64) -> Result<Resolution> {
    Ok(plan_of(store, finding, &BTreeMap::new())?.to)
}

/// Fills each decided finding of the ticket's reviews with the move a reopen would make, or why it is refused.
///
/// # Errors
///
/// A store failure; the op's own refusals are the answer, not an error.
pub fn annotate(store: &Store, reviews: &mut [headwork_store::ItemReview]) -> Result<()> {
    for review in reviews {
        for decided in &mut review.decided {
            decided.reopen = Some(match check(store, decided.finding) {
                Ok(to) => Reopen::To(to.as_str().to_owned()),
                Err(error) => match error.downcast_ref::<Refusal>() {
                    Some(refusal) => Reopen::Refused(refusal.to_string()),
                    None => return Err(error),
                },
            });
        }
    }
    Ok(())
}

/// Reverses findings the review decided without the user: a kept finding is dropped, an accepted dispute is kept.
///
/// All findings are checked first, so a refused finding changes nothing. The writes then run in order: a store failure part
/// way leaves the findings before it reversed, and a refused move of a done review puts its findings back.
///
/// A finding of an open review changes in place; one of a done review whose lead lives and whose pull request is not
/// merged takes the review back to `delivered`; one whose pull request is merged, or whose task is over, becomes
/// `user-kept` and gets a backlog item. The lead's and the reviewer's
/// panes get one line each.
///
/// # Errors
///
/// Refuses an unknown finding, one that cannot move, a drop on a finished review, a worker, or a store failure.
pub fn reopen(
    store: &mut Store,
    env: &Env<'_>,
    findings: &[i64],
    note: Option<&str>,
) -> Result<Vec<Reopened>> {
    if env.actor == Actor::Worker {
        bail!("reopening a review finding is for the user and the orchestrator");
    }
    let note = note.map(str::trim).filter(|note| !note.is_empty());
    let ids: BTreeSet<i64> = findings.iter().copied().collect();
    let mut reopening: BTreeMap<TaskId, i64> = BTreeMap::new();
    let mut plans = Vec::new();
    for id in ids {
        let plan = plan_of(store, id, &reopening)?;
        if plan.route == Route::ReviewReopened {
            reopening.insert(plan.lead.id, plan.review.id);
        }
        plans.push(plan);
    }
    let mut done = Vec::new();
    for plan in &plans {
        store.resolve_finding(
            plan.row.id,
            plan.to,
            note,
            false,
            FindingBy::User,
            env.actor,
        )?;
        let backlog_item = if plan.route == Route::Backlog {
            Some(file_backlog_item(store, env, plan)?)
        } else {
            None
        };
        done.push(Reopened {
            finding: plan.row.id,
            review: plan.review.id,
            from: plan.row.resolution.unwrap_or(Resolution::Open),
            to: plan.to,
            route: plan.route,
            backlog_item,
        });
    }
    let mut reviews: BTreeMap<i64, Vec<&Plan>> = BTreeMap::new();
    for plan in &plans {
        reviews.entry(plan.review.id).or_default().push(plan);
    }
    for (review, group) in reviews {
        route_review(store, env, review, &group)?;
    }
    Ok(done)
}

fn route_review(store: &mut Store, env: &Env<'_>, review: i64, group: &[&Plan]) -> Result<()> {
    let Some(first) = group.first() else {
        return Ok(());
    };
    match first.route {
        Route::Backlog => return Ok(()),
        Route::ReviewReopened => {
            if let Err(error) =
                store.move_review(review, ReviewTrigger::Reopen, true, false, env.actor)
            {
                for plan in group {
                    if let Some(before) = plan.row.resolution {
                        store.resolve_finding(
                            plan.row.id,
                            before,
                            None,
                            false,
                            FindingBy::User,
                            env.actor,
                        )?;
                    }
                }
                return Err(error.into());
            }
        }
        Route::InPlace => settle_open(store, env, review)?,
    }
    tell(store, env, review, group);
    Ok(())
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

fn tell(store: &Store, env: &Env<'_>, review: i64, group: &[&Plan]) {
    let Some(first) = group.first() else {
        return;
    };
    let mut kept = Vec::new();
    let mut dropped = Vec::new();
    for plan in group {
        let entry = format!("{} ({})", plan.row.id, one_line(&plan.row.summary));
        if plan.to == Resolution::UserKept {
            kept.push(entry);
        } else {
            dropped.push(entry);
        }
    }
    let lines = notice(review, &kept, &dropped);
    type_line(store, env, &first.lead, &lines.lead);
    let Some(part) = first.review.part_id.and_then(|id| store.task(id).ok()) else {
        return;
    };
    type_line(store, env, &part, &lines.reviewer);
}

/// The two lines typed into the panes.
#[derive(Debug, PartialEq, Eq)]
struct Notice {
    lead: String,
    reviewer: String,
}

/// What the lead and the reviewer are told, from the `number (summary)` entries of the findings reopened and dropped.
fn notice(review: i64, kept: &[String], dropped: &[String]) -> Notice {
    let mut what = String::new();
    if !kept.is_empty() {
        let _ = write!(
            what,
            "reopened finding(s) {} of review {review}",
            kept.join(", ")
        );
    }
    if !dropped.is_empty() {
        if !what.is_empty() {
            what.push_str(" and ");
        }
        let _ = write!(
            what,
            "dropped finding(s) {} of review {review}",
            dropped.join(", ")
        );
    }
    let mut lead_to_do = Vec::new();
    if !kept.is_empty() {
        lead_to_do
            .push("fix what was reopened and answer with `review_resolve`; do not dispute it");
    }
    if !dropped.is_empty() {
        lead_to_do.push("skip what was dropped");
    }
    let reviewer_to_do = if kept.is_empty() {
        "they need no re-check"
    } else {
        "the lead fixes them and you re-check the fix"
    };
    Notice {
        lead: format!("headwork: the user {what}: {}.", lead_to_do.join("; ")),
        reviewer: format!("headwork: the user {what}: {reviewer_to_do}."),
    }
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

fn file_backlog_item(store: &mut Store, env: &Env<'_>, plan: &Plan) -> Result<i64> {
    let finding = &plan.row;
    let mut notes = vec![format!(
        "Finding {} of review {} ({}{}): {}",
        finding.id,
        plan.review.id,
        finding.severity.as_str(),
        finding
            .file
            .as_deref()
            .map(|file| finding
                .line
                .map_or_else(|| format!(", {file}"), |line| format!(", {file}:{line}")))
            .unwrap_or_default(),
        one_line(&finding.scenario)
    )];
    if let Some(accepted) = &finding.note {
        notes.push(format!("Accepted with: {}", one_line(accepted)));
    }
    let events = store.review_finding_events(plan.review.id)?;
    if let Some(dispute) = events
        .iter()
        .rev()
        .find(|event| event.finding == finding.id && event.to == "disputed")
        .and_then(|event| event.note.as_deref())
    {
        notes.push(format!(
            "{}'s dispute: {}",
            plan.lead.name,
            one_line(dispute)
        ));
    }
    let reviewed = store.task_items(plan.lead.id.0)?.single();
    let mut request = AddRequest {
        project: plan.lead.project().to_string(),
        text: format!(
            "Fix review finding {} of review {}: {}",
            finding.id,
            plan.review.id,
            one_line(&finding.summary)
        ),
        title: None,
        section: None,
        owner: Some(BacklogOwner::Agent),
        not_before: None,
        due: None,
        notes,
        shape: ItemShape {
            after: reviewed.into_iter().collect(),
            ..ItemShape::default()
        },
    };
    let mover = BacklogActor::from_actor(env.actor, false);
    let item = match backlog::add_item_for(store, env, &request, mover, None) {
        Ok(item) => item,
        Err(_) if reviewed.is_some() => {
            if let Some(reviewed) = reviewed {
                request.notes.push(format!("Reviewed item: #{reviewed}"));
            }
            request.shape.after.clear();
            backlog::add_item_for(store, env, &request, mover, None)?
        }
        Err(error) => return Err(error),
    };
    let id = item.id;
    backlog::changed(store, env, &[item]);
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::notice;

    #[test]
    fn a_reopened_finding_tells_the_lead_to_fix_it_and_the_reviewer_to_recheck() {
        let lines = notice(7, &["3 (race)".to_owned()], &[]);
        assert_eq!(
            lines.lead,
            "headwork: the user reopened finding(s) 3 (race) of review 7: fix what was reopened and answer with \
             `review_resolve`; do not dispute it."
        );
        assert_eq!(
            lines.reviewer,
            "headwork: the user reopened finding(s) 3 (race) of review 7: the lead fixes them and you re-check the fix."
        );
    }

    #[test]
    fn a_dropped_finding_tells_both_to_skip_it() {
        let lines = notice(7, &[], &["4 (nit)".to_owned()]);
        assert_eq!(
            lines.lead,
            "headwork: the user dropped finding(s) 4 (nit) of review 7: skip what was dropped."
        );
        assert_eq!(
            lines.reviewer,
            "headwork: the user dropped finding(s) 4 (nit) of review 7: they need no re-check."
        );
    }

    #[test]
    fn a_mixed_call_tells_the_lead_both_what_to_fix_and_what_to_skip() {
        let lines = notice(7, &["3 (race)".to_owned()], &["4 (nit)".to_owned()]);
        assert!(
            lines.lead.contains(
                "reopened finding(s) 3 (race) of review 7 and dropped finding(s) 4 (nit)"
            ),
            "{}",
            lines.lead
        );
        assert!(
            lines
                .lead
                .ends_with("do not dispute it; skip what was dropped."),
            "{}",
            lines.lead
        );
        assert!(
            lines.reviewer.ends_with("you re-check the fix."),
            "{}",
            lines.reviewer
        );
    }
}
