//! The review loop (`docs/review-flows.md`, section 8).
//!
//! The reviewer lead takes ready nodes and hands their results back, delivers the findings, re-checks the implementing
//! lead's fixes and disputes, and finishes; the implementing lead resolves every finding. headwork stores each step, so
//! the order holds and a park loses nothing.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Result, bail};
use headwork_core::backlog::OutputKind;
use headwork_core::digest::{DecidedBy, DecidedFact};
use headwork_core::review::{
    Candidate, DisputeCall, FindingText, Instance, LevelSpec, Limits, ListReason, Material, NodeId,
    Progress, ReviewTarget, ReviewTrigger, ReviewerView, Seen, Ticket, compose, meets_floor,
    members, ready, repeat_of, round_complete, round_due, round_scope, select, settle_dispute,
};
use headwork_core::{
    Actor, FindingVerdict, NodeState, Resolution, ReviewState, Severity, UnsettledFallback,
};
use headwork_store::{
    EVENT_REVIEW_UNSETTLED, FindingBy, FindingRow, NewFinding, ReviewRow, Store, Task,
};
use serde::{Deserialize, Serialize};

use super::flows::{LoadedFlow, load_flow};
use super::{Env, slashed};

/// One node instance to run, with the exact prompt for its subagent.
#[derive(Debug, Clone, Serialize)]
pub struct NodeToRun {
    /// The node.
    pub node: String,
    /// 0, or the smallest finding number of the group an `each` node checks.
    pub item: i64,
    /// The findings an `each` node checks, by number; empty for a plain node.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<i64>,
    /// The model to run it on.
    pub model: String,
    /// The prompt, to pass as it is.
    pub prompt: String,
}

/// What `review_next` hands out.
#[derive(Debug, Clone, Serialize)]
pub struct Next {
    /// The review.
    pub review: i64,
    /// The round.
    pub round: u8,
    /// Nodes to start now, each as its own fresh subagent.
    pub nodes: Vec<NodeToRun>,
    /// Nodes still running.
    pub running: usize,
    /// The findings that wait for a verdict, during a re-check.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub waiting: Vec<FindingRow>,
    /// What to do next.
    pub next: String,
}

/// A finding a node returned, as the reviewer lead hands it back.
#[derive(Debug, Clone, Deserialize)]
pub struct FindingIn {
    /// The file.
    pub file: Option<String>,
    /// The line.
    pub line: Option<u32>,
    /// `important`, `nit` or `doubt`.
    pub severity: Severity,
    /// What is wrong.
    pub summary: String,
    /// The failing scenario.
    pub scenario: String,
}

/// A node instance's result.
#[derive(Debug, Clone, Deserialize)]
pub struct NodeDone {
    /// The node.
    pub node: String,
    /// The item of an `each` node's instance (its smallest finding number); 0 or absent for a plain node.
    #[serde(default)]
    pub item: i64,
    /// A plain node's findings; an empty list when it found nothing.
    #[serde(default)]
    pub findings: Option<Vec<FindingIn>>,
    /// An `each` node's verdict on its one finding.
    #[serde(default)]
    pub verdict: Option<FindingVerdict>,
    /// An `each` node's verdicts on the several findings of its group, one per finding.
    #[serde(default)]
    pub verdicts: Option<Vec<VerdictIn>>,
    /// Why the subagent failed, when it did; the round goes on without it.
    #[serde(default)]
    pub failed: Option<String>,
}

/// A verify subagent's verdict on one finding of its group.
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct VerdictIn {
    /// The finding's number.
    pub id: i64,
    /// `confirmed`, `plausible` or `rejected`.
    pub verdict: FindingVerdict,
}

/// The implementing lead's answer to one finding.
#[derive(Debug, Clone, Deserialize)]
pub struct Resolve {
    /// The finding's number.
    pub id: i64,
    /// `fixed` or `disputed`.
    pub action: LeadAction,
    /// The commit for a fix, the reason (and evidence) for a dispute.
    pub note: String,
}

/// What the implementing lead did with a finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LeadAction {
    /// Fixed in a commit.
    Fixed,
    /// Disputed with a reason.
    Disputed,
}

/// The reviewer lead's re-check of one fixed or disputed finding.
#[derive(Debug, Clone, Deserialize)]
pub struct Verdict {
    /// The finding's number.
    pub id: i64,
    /// For a fixed finding: `accepted` or `rejected`.
    #[serde(default)]
    pub fix: Option<FixCall>,
    /// For a disputed finding: `accepts`, `keeps` or `cited`.
    #[serde(default)]
    pub dispute: Option<DisputeView>,
    /// The `file:line` of the brief or recorded user decision a `cited` dispute rests on; required with `cited` only.
    #[serde(default)]
    pub citation: Option<String>,
    /// Why, for the implementing lead.
    #[serde(default)]
    pub note: Option<String>,
}

/// The re-check of a dispute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DisputeView {
    /// The dispute meets the level's bar. `accepted` is read as the same word.
    #[serde(alias = "accepted")]
    Accepts,
    /// The finding still stands. `kept` is read as the same word.
    #[serde(alias = "kept")]
    Keeps,
    /// The dispute cites the brief or a recorded user decision as `file:line`, and the re-check confirmed the line.
    Cited,
}

impl From<DisputeView> for ReviewerView {
    fn from(view: DisputeView) -> Self {
        match view {
            DisputeView::Accepts => Self::Accepts,
            DisputeView::Keeps => Self::Keeps,
            DisputeView::Cited => Self::Cited,
        }
    }
}

/// The re-check of a fix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FixCall {
    /// The fix holds.
    Accepted,
    /// The fix does not hold; the finding is open again.
    Rejected,
}

/// A finding a round lists for information instead of delivering it: it needs no answer.
#[derive(Debug, Clone, Serialize)]
pub struct Listed {
    /// The finding.
    pub finding: FindingRow,
    /// Why it is not delivered.
    pub reason: ListReason,
}

/// A step's outcome: where the review stands and what to do next.
#[derive(Debug, Clone, Serialize)]
pub struct Step {
    /// The review.
    pub review: ReviewRow,
    /// The findings this step concerns, numbered.
    pub findings: Vec<FindingRow>,
    /// The findings `review_deliver` lists for information only: below `[reviews] floor` or over a cap.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub listed: Vec<Listed>,
    /// Whom to tell with `SendMessage`, if anyone.
    pub tell: Option<String>,
    /// What to do next.
    pub next: String,
}

fn open_of_part(store: &Store, part: &Task) -> Result<ReviewRow> {
    match store.open_review(part.id)? {
        Some(review) if review.part_id == Some(part.id) => Ok(review),
        _ => bail!("this session runs no open review"),
    }
}

fn open_of_lead(store: &Store, lead: &Task) -> Result<ReviewRow> {
    match store.open_review(lead.id)? {
        Some(review) if review.task_id == lead.id => Ok(review),
        _ => bail!("this task has no open review"),
    }
}

fn flow_of(env: &Env<'_>, task: &Task, review: &ReviewRow) -> Result<LoadedFlow> {
    let allowed = env.config.allowed_models(env.project(task)?);
    load_flow(env.home.root(), &review.flow, &allowed).map_err(anyhow::Error::msg)
}

/// What the round's nodes review. A round [`round_scope`] narrowed (`narrowed`, its progress has an active set) checks
/// only the fix commits from the head the round before reviewed, and fails when their changed files cannot be read; any
/// other round reviews the whole branch, as round 1 does.
fn target_of(
    env: &Env<'_>,
    part: &Task,
    review: &ReviewRow,
    loaded: &LoadedFlow,
    narrowed: bool,
) -> Result<ReviewTarget> {
    let dir = env.task_dir(part)?;
    target_in(env, part, &dir, review, loaded, narrowed)
}

fn target_in(
    env: &Env<'_>,
    task: &Task,
    dir: &Path,
    review: &ReviewRow,
    loaded: &LoadedFlow,
    narrowed: bool,
) -> Result<ReviewTarget> {
    let (Some(base), Some(head)) = (review.base_sha.clone(), review.head_sha.clone()) else {
        bail!("review {} has no pinned commits", review.id);
    };
    let round_base = review.round_base_sha.clone().filter(|_| narrowed);
    let fixes_only = round_base.is_some();
    let worktrees = env.worktrees(task)?;
    let (base, changed) = if let Some(round_base) = round_base {
        let changed = worktrees.changed_files(dir, &round_base, &head)?;
        (round_base, changed)
    } else {
        let changed = worktrees
            .changed_files(dir, &base, &head)
            .unwrap_or_default();
        (base, changed)
    };
    Ok(ReviewTarget {
        kind: loaded.flow.target(),
        base,
        head,
        worktree: slashed(dir),
        changed,
        fixes_only,
    })
}

/// The round's progress with the findings below `[reviews] floor` taken out, so no verify node runs on them; a later
/// round that checks only the fix commits runs only the plain nodes [`round_scope`] names.
fn progress_of(
    store: &Store,
    env: &Env<'_>,
    loaded: &LoadedFlow,
    review: &ReviewRow,
) -> Result<Progress> {
    let mut progress = store.review_progress(review)?;
    let floor = env.config.reviews.floor;
    let rows = store.review_findings(review.id)?;
    let light: Vec<i64> = rows
        .iter()
        .filter(|row| row.round == review.round && !meets_floor(row.severity, floor))
        .map(|row| row.id)
        .collect();
    for ids in progress.findings.values_mut() {
        ids.retain(|id| !light.contains(id));
    }
    if review.round_base_sha.is_some() {
        let fixed = store.fixed_important_nodes(review.id, review.round.saturating_sub(1))?;
        progress.active = round_scope(&loaded.flow, review.level, &fixed);
    }
    Ok(progress)
}

fn complete(store: &Store, env: &Env<'_>, loaded: &LoadedFlow, review: &ReviewRow) -> Result<bool> {
    Ok(round_complete(
        &loaded.flow,
        review.level,
        &progress_of(store, env, loaded, review)?,
    ))
}

fn due(store: &Store, loaded: &LoadedFlow, review: &ReviewRow) -> Result<bool> {
    let fixed_important = store.finding_counts(review)?.fixed_important > 0;
    Ok(round_due(
        loaded.flow.level(review.level),
        review.round,
        fixed_important,
        review.late_commits,
    ))
}

/// What was asked of the reviewed task: the stored brief of the one item it works on, else that item's text, else the
/// brief the task was spawned from; with the decisions recorded on the item.
fn ticket_of(store: &Store, review: &ReviewRow) -> Result<Ticket> {
    let filled = |text: String| Some(text).filter(|text| !text.trim().is_empty());
    let mut ticket = Ticket::default();
    if let Some(item) = store.task_items(review.task_id.0)?.single() {
        ticket.asked = match store.backlog_plan(item)?.brief.and_then(filled) {
            Some(brief) => Some(brief),
            None => filled(store.backlog_item(item)?.draft.text),
        };
        ticket.decisions = store
            .item_outputs(item)?
            .current
            .into_iter()
            .rev()
            .filter(|output| output.kind == OutputKind::Decision.as_str())
            .map(|output| output.body)
            .collect();
    }
    if ticket.asked.is_none() {
        ticket.asked = std::fs::read_to_string(store.task(review.task_id)?.brief_path)
            .ok()
            .and_then(filled);
    }
    Ok(ticket)
}

fn place(finding: &FindingRow) -> Option<String> {
    finding.file.as_ref().map(|file| {
        finding
            .line
            .map_or_else(|| file.clone(), |line| format!("{file}:{line}"))
    })
}

/// The ready nodes of the reviewer lead's review, marked running, at most `[reviews] parallel` running at once.
///
/// # Errors
///
/// Fails when the session runs no review, the review is neither running nor re-checking, the flow does not load, or the
/// store fails. During a re-check it changes nothing and lists the findings that wait for a verdict.
pub fn next(store: &mut Store, env: &Env<'_>, part: &Task) -> Result<Next> {
    let review = open_of_part(store, part)?;
    match review.state {
        ReviewState::Running => hand_out(store, env, part, &review),
        ReviewState::Rechecking => Ok(Next {
            review: review.id,
            round: review.round,
            nodes: Vec::new(),
            running: 0,
            waiting: awaiting_verdict(store, &review)?,
            next: state_hint(review.state).to_owned(),
        }),
        ReviewState::Requested
        | ReviewState::Delivered
        | ReviewState::Asking
        | ReviewState::Done
        | ReviewState::Cancelled
        | ReviewState::Failed => bail!(
            "review {} is {}: {}",
            review.id,
            review.state,
            state_hint(review.state)
        ),
    }
}

fn hand_out(store: &mut Store, env: &Env<'_>, part: &Task, review: &ReviewRow) -> Result<Next> {
    let loaded = flow_of(env, part, review)?;
    let level = review.level;
    let progress = progress_of(store, env, &loaded, review)?;
    let running = progress
        .instances
        .values()
        .filter(|state| **state == NodeState::Running)
        .count();
    let room = usize::try_from(env.config.reviews.parallel.get())
        .unwrap_or(usize::MAX)
        .saturating_sub(running);
    let take: Vec<Instance> = ready(&loaded.flow, level, &progress)
        .into_iter()
        .take(room)
        .collect();
    let target = target_of(env, part, review, &loaded, progress.active.is_some())?;
    let findings = store.review_findings(review.id)?;
    let mut nodes = Vec::with_capacity(take.len());
    for instance in &take {
        let Some(node) = loaded.flow.node(instance.node.as_str()) else {
            continue;
        };
        let checks = members(&loaded.flow, level, &progress, instance);
        let texts: Vec<FindingText> = findings
            .iter()
            .filter(|row| checks.contains(&row.id))
            .map(|row| FindingText {
                id: row.id,
                node: row.node.clone(),
                place: place(row),
                severity: row.severity.to_string(),
                summary: row.summary.clone(),
                scenario: row.scenario.clone(),
            })
            .collect();
        let prompt = loaded.prompt(node).map_err(anyhow::Error::msg)?;
        let ticket = loaded
            .flow
            .shows_ticket(node, &texts)
            .then(|| ticket_of(store, review))
            .transpose()?;
        nodes.push(NodeToRun {
            node: node.id.to_string(),
            item: instance.item,
            checks,
            model: node.model_at(level).map_or_else(
                || env.config.models.default.to_string(),
                |model| model.to_string(),
            ),
            prompt: compose(
                node,
                &prompt,
                level,
                loaded.flow.level(level),
                &target,
                &review.focus,
                Material {
                    findings: &texts,
                    ticket: ticket.as_ref(),
                },
            ),
        });
    }
    store.take_review_nodes(review, &take)?;
    let after = progress_of(store, env, &loaded, review)?;
    let now_running = after
        .instances
        .values()
        .filter(|state| **state == NodeState::Running)
        .count();
    let next = if !nodes.is_empty() {
        "Start each node as its own fresh `general-purpose` Agent subagent on its model with exactly its prompt, all at \
         once; hand each result back with `review_node_done`, then call `review_next` again."
            .to_owned()
    } else if round_complete(&loaded.flow, level, &after) {
        "Every node of this round is over: call `review_deliver`.".to_owned()
    } else {
        format!(
            "{now_running} node(s) still run; hand their results back with `review_node_done` first."
        )
    };
    Ok(Next {
        review: review.id,
        round: review.round,
        nodes,
        running: now_running,
        waiting: Vec::new(),
        next,
    })
}

/// Records one node instance's result.
///
/// # Errors
///
/// Refuses a node the flow does not run at this level, a plain node a narrowed round leaves out, an `each` item that
/// names no group (also when it failed), verdicts that miss a finding of the group, name one outside it or twice, or come
/// as both `verdict` and `verdicts`, a plain node without its findings, or a review that is not running.
pub fn node_done(store: &mut Store, env: &Env<'_>, part: &Task, done: &NodeDone) -> Result<String> {
    let review = open_of_part(store, part)?;
    if review.state != ReviewState::Running {
        bail!(
            "review {} is {}: {}",
            review.id,
            review.state,
            state_hint(review.state)
        );
    }
    let loaded = flow_of(env, part, &review)?;
    let Some(node) = loaded
        .flow
        .node(&done.node)
        .filter(|node| node.runs_at(review.level))
    else {
        bail!(
            "`{}` is not a node of flow `{}` at level {}",
            done.node,
            review.flow,
            review.level
        );
    };
    let instance = Instance {
        node: NodeId::new(&done.node)?,
        item: done.item,
    };
    let progress = progress_of(store, env, &loaded, &review)?;
    if !progress.runs(node) {
        bail!(
            "`{}` does not run in round {}: it checks only the fix commits, with the nodes `review_next` hands out",
            done.node,
            review.round
        );
    }
    let group = members(&loaded.flow, review.level, &progress, &instance);
    if node.fans_out() && group.is_empty() {
        bail!(
            "`{}` has no instance {} this round: give `item` as `review_next` handed it out (the smallest number of \
             its `checks`)",
            done.node,
            done.item
        );
    }
    if let Some(why) = &done.failed {
        store.finish_review_node(&review, &instance, NodeState::Failed, &[], &[], env.actor)?;
        return Ok(format!(
            "`{}` recorded as failed ({why}); the round goes on without it",
            done.node
        ));
    }
    if node.fans_out() {
        let verdicts = verdicts_of(&done.node, done, &group)?;
        for (id, verdict) in &verdicts {
            store.set_finding_verdict(*id, *verdict)?;
        }
        store.finish_review_node(&review, &instance, NodeState::Done, &[], &[], env.actor)?;
        let said: Vec<String> = verdicts
            .iter()
            .map(|(id, verdict)| format!("{id} {verdict}"))
            .collect();
        return Ok(format!(
            "`{}` recorded with verdicts on finding(s): {}",
            done.node,
            said.join(", ")
        ));
    }
    let Some(findings) = &done.findings else {
        bail!(
            "give `findings`: a list of {{file, line, severity, summary, scenario}}, empty when the node found nothing"
        );
    };
    let (new, repeats) = without_repeats(store, &review, &done.node, findings)?;
    let ids = store.finish_review_node(
        &review,
        &instance,
        NodeState::Done,
        &new,
        &repeats,
        env.actor,
    )?;
    let mut text = format!(
        "`{}` recorded with {} finding(s): {ids:?}",
        done.node,
        ids.len()
    );
    if !repeats.is_empty() {
        let _ = write!(
            text,
            "; {} dropped as repeats of earlier rounds' findings {repeats:?}",
            repeats.len()
        );
    }
    Ok(text)
}

/// The verdicts an `each` instance hands back, checked against its group: `verdict` for a group of one, or
/// `verdicts` naming every finding of the group once and no other.
fn verdicts_of(node: &str, done: &NodeDone, group: &[i64]) -> Result<Vec<(i64, FindingVerdict)>> {
    let given: Vec<(i64, FindingVerdict)> = match (&done.verdicts, done.verdict) {
        (Some(_), Some(_)) => bail!("give `verdict` or `verdicts`, not both"),
        (Some(list), None) => list.iter().map(|item| (item.id, item.verdict)).collect(),
        (None, Some(verdict)) if group.len() == 1 => vec![(done.item, verdict)],
        (None, _) => bail!(
            "`{node}` instance {} checks finding(s) {group:?}: give `verdicts`, one {{id, verdict}} per finding \
             (`verdict` alone serves a single finding)",
            done.item
        ),
    };
    let mut seen = BTreeSet::new();
    for (id, _) in &given {
        if !group.contains(id) {
            bail!(
                "finding {id} is not checked by `{node}` instance {}; it checks {group:?}",
                done.item
            );
        }
        if !seen.insert(*id) {
            bail!("finding {id} has two verdicts; give one per finding");
        }
    }
    let missing: Vec<i64> = group
        .iter()
        .copied()
        .filter(|id| !seen.contains(id))
        .collect();
    if !missing.is_empty() {
        bail!("give a verdict on every finding of the instance; missing: {missing:?}");
    }
    Ok(given)
}

/// A node's findings split into the new ones and the earlier rounds' findings the rest repeat, by number.
fn without_repeats<'a>(
    store: &Store,
    review: &ReviewRow,
    node: &str,
    findings: &'a [FindingIn],
) -> Result<(Vec<NewFinding<'a>>, Vec<i64>)> {
    let earlier_rows: Vec<FindingRow> = if review.round > 1 {
        store
            .review_findings(review.id)?
            .into_iter()
            .filter(|row| row.round < review.round)
            .collect()
    } else {
        Vec::new()
    };
    let earlier: Vec<Seen<'_>> = earlier_rows
        .iter()
        .map(|row| Seen {
            id: row.id,
            node: &row.node,
            file: row.file.as_deref(),
            line: row.line,
            summary: &row.summary,
        })
        .collect();
    let mut new = Vec::with_capacity(findings.len());
    let mut repeats = Vec::new();
    for finding in findings {
        let seen = Seen {
            id: 0,
            node,
            file: finding.file.as_deref(),
            line: finding.line,
            summary: &finding.summary,
        };
        if let Some(id) = repeat_of(&seen, &earlier) {
            repeats.push(id);
            continue;
        }
        new.push(NewFinding {
            file: finding.file.as_deref(),
            line: finding.line,
            severity: finding.severity,
            summary: &finding.summary,
            scenario: &finding.scenario,
        });
    }
    Ok((new, repeats))
}

/// Delivers the round's findings that a verify stage passed (or every one where none ran), keeping to `[reviews]
/// floor`, `max_round_findings` and `max_task_findings`.
///
/// The rest that passed are listed for information with no resolution, so they never wait on the implementing lead.
///
/// # Errors
///
/// Refuses while a node is ready or running (`review-nodes-open`).
pub fn deliver(store: &mut Store, env: &Env<'_>, part: &Task) -> Result<Step> {
    let review = open_of_part(store, part)?;
    let loaded = flow_of(env, part, &review)?;
    if !complete(store, env, &loaded, &review)? {
        bail!(
            "review-nodes-open: a node of this round is still ready or running; call `review_next`"
        );
    }
    let passed: Vec<Candidate> = store
        .review_findings(review.id)?
        .into_iter()
        .filter(|row| row.round == review.round && row.verdict.is_none_or(FindingVerdict::passes))
        .map(|row| Candidate {
            id: row.id,
            severity: row.severity,
            verdict: row.verdict,
        })
        .collect();
    let settings = &env.config.reviews;
    let selection = select(
        &passed,
        Limits {
            floor: settings.floor,
            round_cap: settings.max_round_findings,
            task_cap: settings.max_task_findings,
            task_delivered: store.delivered_findings(review.task_id)?,
        },
    );
    let review = store.move_review(review.id, ReviewTrigger::Deliver, true, false, env.actor)?;
    for id in &selection.delivered {
        store.resolve_finding(
            *id,
            Resolution::Open,
            None,
            false,
            FindingBy::Reviewer,
            env.actor,
        )?;
    }
    let lead_task = store.task(review.task_id)?;
    let late = lead_moved_on(env, &lead_task, &review);
    let review = store.set_late_commits(review.id, late)?;
    let lead = super::title::shown_of(store, &lead_task)?;
    let rows = store.review_findings(review.id)?;
    let findings: Vec<FindingRow> = rows
        .iter()
        .filter(|row| selection.delivered.contains(&row.id))
        .cloned()
        .collect();
    let listed: Vec<Listed> = selection
        .listed
        .iter()
        .filter_map(|(id, reason)| {
            rows.iter().find(|row| row.id == *id).map(|row| Listed {
                finding: row.clone(),
                reason: *reason,
            })
        })
        .collect();
    let info = if listed.is_empty() {
        String::new()
    } else {
        format!(
            " Also send `{lead}` the {} finding(s) under `listed` as a plain list for information, each with its \
             place, severity, summary and reason: they need no answer and are not answered with `review_resolve`.",
            listed.len()
        )
    };
    let later = if late {
        format!(
            " Commits landed in `{lead}` after the head this round reviewed: one more round checks only the commits since."
        )
    } else {
        String::new()
    };
    let next = if findings.is_empty() && late {
        format!(
            "Nothing to deliver for an answer.{info}{later} Ask `{lead}` with `SendMessage` to call `review_resolve` with \
             no items, then call `review_verdict` with none to start that round."
        )
    } else if findings.is_empty() {
        format!("Nothing to deliver for an answer.{info} Then call `review_finish`.")
    } else {
        format!(
            "Send `{lead}` these findings with `SendMessage`, numbered by their ids, each with its place, severity, \
             summary and scenario; it answers each with `review_resolve`.{info}{later} Then wait for its message."
        )
    };
    Ok(Step {
        review,
        findings,
        listed,
        tell: Some(lead),
        next,
    })
}

/// Whether the implementing lead's `HEAD` is no longer the commit the review pinned: commits landed while a round ran.
fn lead_moved_on(env: &Env<'_>, lead: &Task, review: &ReviewRow) -> bool {
    let Some(pinned) = review.head_sha.as_deref() else {
        return false;
    };
    let head = env.task_dir(lead).and_then(|dir| {
        env.worktrees(lead)?
            .resolve(&dir, "HEAD")
            .map_err(anyhow::Error::from)
    });
    head.is_ok_and(|head| head != pinned)
}

/// The implementing lead's fixes and disputes, one per finding that waits on it.
///
/// # Errors
///
/// Refuses while a finding is left out, with uncommitted changes (`review-dirty`), a dispute of a finding the user
/// kept, or a review not waiting on the lead.
pub fn resolve(store: &mut Store, env: &Env<'_>, lead: &Task, items: &[Resolve]) -> Result<Step> {
    let review = open_of_lead(store, lead)?;
    if review.state != ReviewState::Delivered {
        bail!(
            "review {} is {}: nothing waits on you",
            review.id,
            review.state
        );
    }
    let waiting: Vec<FindingRow> = store
        .review_findings(review.id)?
        .into_iter()
        .filter(|row| row.resolution.is_some_and(Resolution::awaits_lead))
        .collect();
    let missing: Vec<i64> = waiting
        .iter()
        .filter(|row| !items.iter().any(|item| item.id == row.id))
        .map(|row| row.id)
        .collect();
    if !missing.is_empty() {
        bail!("answer every finding that waits on you; missing: {missing:?}");
    }
    for item in items {
        let Some(row) = waiting.iter().find(|row| row.id == item.id) else {
            bail!("finding {} does not wait on you", item.id);
        };
        if row.resolution == Some(Resolution::UserKept) && item.action == LeadAction::Disputed {
            bail!("the user kept finding {}: fix it", item.id);
        }
        if row.resolution == Some(Resolution::ReviewerKept) && item.action == LeadAction::Disputed {
            bail!(
                "the reviewer kept finding {}: it must be fixed, not disputed again",
                item.id
            );
        }
        if item.note.trim().is_empty() {
            bail!(
                "finding {}: give a note (the commit of a fix, the reason of a dispute)",
                item.id
            );
        }
    }
    let dir = env.task_dir(lead)?;
    let worktrees = env.worktrees(lead)?;
    if worktrees.is_dirty(&dir)? {
        bail!(
            "review-dirty: {} holds uncommitted changes; commit the fixes first",
            dir.display()
        );
    }
    let head = worktrees.resolve(&dir, "HEAD")?;
    let base = review.base_sha.clone().unwrap_or_default();
    if let Some(part) = review.part_id.map(|id| store.task(id)).transpose()? {
        worktrees.move_detached(&slashed(&env.task_dir(&part)?), &head)?;
    }
    store.set_review_target(review.id, None, &base, &head, env.actor)?;
    for item in items {
        let resolution = match item.action {
            LeadAction::Fixed => Resolution::Fixed,
            LeadAction::Disputed => Resolution::Disputed,
        };
        store.resolve_finding(
            item.id,
            resolution,
            Some(&item.note),
            false,
            FindingBy::Lead,
            env.actor,
        )?;
    }
    let review = store.move_review(review.id, ReviewTrigger::Resolve, true, false, env.actor)?;
    let reviewer = review
        .part_id
        .map(|id| store.task(id))
        .transpose()?
        .map(|part| super::title::shown_of(store, &part))
        .transpose()?;
    let findings = store
        .review_findings(review.id)?
        .into_iter()
        .filter(|row| items.iter().any(|item| item.id == row.id))
        .collect();
    Ok(Step {
        review,
        findings,
        listed: Vec::new(),
        next: format!(
            "Tell the reviewer lead `{}` with `SendMessage` that your answers are recorded; it re-checks them.",
            reviewer.as_deref().unwrap_or("review")
        ),
        tell: reviewer,
    })
}

/// The findings of `review` that wait for the reviewer lead's re-check: the fixed and the disputed ones.
fn awaiting_verdict(store: &Store, review: &ReviewRow) -> Result<Vec<FindingRow>> {
    Ok(store
        .review_findings(review.id)?
        .into_iter()
        .filter(|row| {
            matches!(
                row.resolution,
                Some(Resolution::Fixed | Resolution::Disputed)
            )
        })
        .collect())
}

/// The reviewer lead's re-check of every fixed or disputed finding.
///
/// # Errors
///
/// Refuses while a fixed or disputed finding is left out, a verdict of the wrong kind, a `cited` dispute without its
/// citation (or a citation without `cited`), or a review not re-checking.
pub fn verdict(store: &mut Store, env: &Env<'_>, part: &Task, items: &[Verdict]) -> Result<Step> {
    let review = open_of_part(store, part)?;
    if review.state != ReviewState::Rechecking {
        bail!(
            "review {} is {}: {}",
            review.id,
            review.state,
            state_hint(review.state)
        );
    }
    let loaded = flow_of(env, part, &review)?;
    let spec = loaded.flow.level(review.level);
    let waiting = awaiting_verdict(store, &review)?;
    let missing: Vec<i64> = waiting
        .iter()
        .filter(|row| !items.iter().any(|item| item.id == row.id))
        .map(|row| row.id)
        .collect();
    if !missing.is_empty() {
        bail!("re-check every fixed or disputed finding; missing: {missing:?}");
    }
    let mut calls = Vec::new();
    for item in items {
        let Some(row) = waiting.iter().find(|row| row.id == item.id) else {
            bail!("finding {} waits on no verdict", item.id);
        };
        let call = decide(spec, row, item)?;
        calls.push((row, item, call));
    }
    let lead = store.task(review.task_id)?;
    let session = store.session_of(part.id)?.map(|session| session.id);
    for (row, _, call) in &calls {
        if let Some((by, fallback)) = call.decided {
            record_decided(
                store,
                env,
                &lead,
                session.as_deref(),
                &Decided {
                    review: review.id,
                    finding: row,
                    by,
                    fallback,
                    citation: call.citation.clone(),
                },
            )?;
        }
    }
    for (_, item, call) in calls {
        let note = call.note.as_deref().or(item.note.as_deref());
        store.resolve_finding(
            item.id,
            call.resolution,
            note,
            call.argued,
            FindingBy::Reviewer,
            env.actor,
        )?;
    }
    let round_due = due(store, &loaded, &review)?;
    let review = store.move_review(
        review.id,
        ReviewTrigger::Verdict,
        true,
        round_due,
        env.actor,
    )?;
    after_recheck(store, review)
}

fn decide(spec: &LevelSpec, row: &FindingRow, item: &Verdict) -> Result<Decision> {
    let citation = item
        .citation
        .as_deref()
        .map(str::trim)
        .filter(|citation| !citation.is_empty());
    if citation.is_some() && item.dispute != Some(DisputeView::Cited) {
        bail!(
            "finding {}: `citation` goes with `dispute: \"cited\"` only",
            item.id
        );
    }
    if item.dispute == Some(DisputeView::Cited) && citation.is_none() {
        bail!(
            "finding {}: `dispute: \"cited\"` needs a `citation` as `file:line`",
            item.id
        );
    }
    Ok(match (row.resolution, item.fix, item.dispute) {
        (Some(Resolution::Fixed), Some(FixCall::Accepted), None) => {
            Decision::plain(Resolution::FixAccepted, false)
        }
        (Some(Resolution::Fixed), Some(FixCall::Rejected), None) => {
            Decision::plain(Resolution::FixRejected, false)
        }
        (Some(Resolution::Disputed), None, Some(view)) => {
            match settle_dispute(spec, view.into(), row.argued) {
                DisputeCall::Accept => Decision::plain(Resolution::DisputeAccepted, false),
                DisputeCall::ArgueBack => Decision::plain(Resolution::Open, true),
                DisputeCall::Keep => Decision {
                    resolution: Resolution::ReviewerKept,
                    argued: false,
                    decided: Some((DecidedBy::Reviewer, UnsettledFallback::Keep)),
                    note: item.note.clone(),
                    citation: None,
                },
                DisputeCall::CitedAccept => Decision {
                    resolution: Resolution::CitedAccepted,
                    argued: false,
                    decided: Some((DecidedBy::Cited, UnsettledFallback::Accept)),
                    note: Some(cited_note(
                        item.note.as_deref(),
                        citation.unwrap_or_default(),
                    )),
                    citation: citation.map(str::to_owned),
                },
            }
        }
        _ => bail!(
            "finding {}: give `fix` for a fixed finding, `dispute` for a disputed one",
            item.id
        ),
    })
}

struct Decision {
    resolution: Resolution,
    argued: bool,
    decided: Option<(DecidedBy, UnsettledFallback)>,
    note: Option<String>,
    citation: Option<String>,
}

impl Decision {
    const fn plain(resolution: Resolution, argued: bool) -> Self {
        Self {
            resolution,
            argued,
            decided: None,
            note: None,
            citation: None,
        }
    }
}

fn cited_note(note: Option<&str>, citation: &str) -> String {
    note.map(str::trim)
        .filter(|note| !note.is_empty())
        .map_or_else(
            || citation.to_owned(),
            |note| format!("{note} ({citation})"),
        )
}

/// A finding the review settled without the user, for the digest's "Decided for you".
pub(super) struct Decided<'a> {
    pub(super) review: i64,
    pub(super) finding: &'a FindingRow,
    pub(super) by: DecidedBy,
    pub(super) fallback: UnsettledFallback,
    pub(super) citation: Option<String>,
}

/// Appends the `review-unsettled` event of a finding settled without the user, unless one records it already.
pub(super) fn record_decided(
    store: &Store,
    env: &Env<'_>,
    lead: &Task,
    session: Option<&str>,
    decided: &Decided<'_>,
) -> Result<()> {
    if store.unsettled_logged(decided.review, decided.finding.id)? {
        return Ok(());
    }
    let fact = DecidedFact {
        review: decided.review,
        lead: lead.name.to_string(),
        finding: decided.finding.id,
        summary: decided.finding.summary.clone(),
        fallback: decided.fallback,
        waited_min: 0,
        by: decided.by,
        citation: decided.citation.clone(),
    };
    store.append_event(
        env.actor,
        Some(lead.id),
        session,
        EVENT_REVIEW_UNSETTLED,
        &serde_json::to_value(&fact)?,
    )?;
    Ok(())
}

fn after_recheck(store: &Store, review: ReviewRow) -> Result<Step> {
    let lead = super::title::shown_of(store, &store.task(review.task_id)?)?;
    let all = store.review_findings(review.id)?;
    let (findings, tell, next) = match review.state {
        ReviewState::Asking => (
            all.into_iter()
                .filter(|row| row.resolution == Some(Resolution::Asked))
                .collect(),
            None,
            "A review an older build left asking: the tick settles it within a minute and the findings it keeps go to the \
             implementing lead as findings to fix. Nothing for you to do until the review moves."
                .to_owned(),
        ),
        ReviewState::Delivered => (
            all.into_iter()
                .filter(|row| row.resolution.is_some_and(Resolution::awaits_lead))
                .collect(),
            Some(lead.clone()),
            format!(
                "Send `{lead}` the findings below with `SendMessage`: rejected fixes, disputes you argue back on and \
                 findings you kept, with your notes. Kept findings are to be fixed, not disputed again; it answers with \
                 `review_resolve` again."
            ),
        ),
        ReviewState::Running => (
            Vec::new(),
            None,
            format!(
                "Round {} starts on the fixed commit: call `review_next`.",
                review.round
            ),
        ),
        ReviewState::Requested
        | ReviewState::Rechecking
        | ReviewState::Done
        | ReviewState::Cancelled
        | ReviewState::Failed => (
            Vec::new(),
            None,
            "Everything is settled: call `review_finish`.".to_owned(),
        ),
    };
    Ok(Step {
        review,
        findings,
        listed: Vec::new(),
        tell,
        next,
    })
}

/// Finishes the review once nothing is left to fix, re-check, ask or run.
///
/// # Errors
///
/// Refuses with the state machine's reason.
pub fn finish(store: &mut Store, env: &Env<'_>, part: &Task) -> Result<Step> {
    let review = open_of_part(store, part)?;
    let loaded = flow_of(env, part, &review)?;
    let round_due = due(store, &loaded, &review)?;
    let review = store.move_review(review.id, ReviewTrigger::Finish, true, round_due, env.actor)?;
    let findings = store.review_findings(review.id)?;
    let lead = super::title::shown_of(store, &store.task(review.task_id)?)?;
    let count = |wanted: &[Resolution]| {
        findings
            .iter()
            .filter(|row| row.resolution.is_some_and(|r| wanted.contains(&r)))
            .count()
    };
    let cited = count(&[Resolution::CitedAccepted]);
    let accepted = count(&[Resolution::DisputeAccepted]) + cited;
    let next = format!(
        "Review {} is finished: {} fixed (findings you kept ended as fixes), {accepted} disputes accepted ({cited} on a \
         citation), {} dropped by the user in an older build. Send `{lead}` this outcome in one line with \
         `SendMessage`, report `done`, then close yourself with `done`.",
        review.id,
        count(&[Resolution::FixAccepted]),
        count(&[Resolution::UserDropped]),
    );
    Ok(Step {
        review,
        findings: Vec::new(),
        listed: Vec::new(),
        tell: Some(lead),
        next,
    })
}

/// Moves a review an older build left in `asking` on, once no finding waits on the user: to `delivered` when findings wait
/// on the lead, else as a re-check would.
///
/// # Errors
///
/// Fails when the flow does not load or the store refuses the move.
pub(super) fn move_past_asking(
    store: &mut Store,
    env: &Env<'_>,
    part: &Task,
    review: &ReviewRow,
) -> Result<()> {
    let loaded = flow_of(env, part, review)?;
    let round_due = due(store, &loaded, review)?;
    store.move_review(
        review.id,
        ReviewTrigger::Answer,
        true,
        round_due,
        Actor::Hook,
    )?;
    Ok(())
}

/// Cancels the open review a closing or dropped task belongs to, as its implementing lead or its reviewer lead.
///
/// # Errors
///
/// Fails when the store fails.
pub fn cancel_open(store: &mut Store, task: &Task, actor: Actor) -> Result<()> {
    if let Some(review) = store.open_review(task.id)? {
        store.move_review(review.id, ReviewTrigger::Cancel, false, false, actor)?;
    }
    Ok(())
}

/// Whether a reviewer lead may not stop yet: its review has a ready node and a free `[reviews] parallel` slot to run it
/// in, or a resolution waits on its verdict.
///
/// # Errors
///
/// Fails when the store fails or the flow does not load.
pub fn reviewer_busy(store: &Store, env: &Env<'_>, part: &Task) -> Result<bool> {
    let Ok(review) = open_of_part(store, part) else {
        return Ok(false);
    };
    match review.state {
        ReviewState::Running => {
            let loaded = flow_of(env, part, &review)?;
            let progress = progress_of(store, env, &loaded, &review)?;
            let running = progress
                .instances
                .values()
                .filter(|state| **state == NodeState::Running)
                .count();
            let parallel = usize::try_from(env.config.reviews.parallel.get()).unwrap_or(usize::MAX);
            Ok(running < parallel && !ready(&loaded.flow, review.level, &progress).is_empty())
        }
        ReviewState::Rechecking => Ok(true),
        ReviewState::Requested
        | ReviewState::Delivered
        | ReviewState::Asking
        | ReviewState::Done
        | ReviewState::Cancelled
        | ReviewState::Failed => Ok(false),
    }
}

const fn state_hint(state: ReviewState) -> &'static str {
    match state {
        ReviewState::Requested => "it has not started",
        ReviewState::Running => "call `review_next`",
        ReviewState::Delivered => "the implementing lead answers with `review_resolve`",
        ReviewState::Rechecking => "re-check the answers with `review_verdict`",
        ReviewState::Asking => "an older build left it asking: the tick settles it",
        ReviewState::Done | ReviewState::Cancelled | ReviewState::Failed => "it is over",
    }
}
