//! Starting a review the user asked for (`docs/review-flows.md`, sections 8 and 9).
//!
//! `review_start` pins the commit, makes a read-only detached worktree for it, and starts the reviewer lead as a part
//! of kind `review`.

use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, bail};
use headwork_adapters::worktree::Worktrees;
use headwork_core::config::REVIEW_KIND;
use headwork_core::review::{
    DisputeRule, Each, Flow, Level, ReviewTarget, ReviewTrigger, Unsettled,
};
use headwork_core::{PermissionMode, ReviewState, Slug, TaskRequest, TaskShape};
use headwork_store::{ReviewRow, Store, Task};
use serde::Serialize;

use super::flows::{LoadedFlow, load_flow};
use super::spawn::{Pumped, SpawnRequest, spawn_shaped};
use super::{Env, slashed};

/// Branches tried, in order, for the base of a review's diff when the remote names no default.
const BASE_CANDIDATES: &[&str] = &[
    "origin/HEAD",
    "origin/master",
    "origin/main",
    "master",
    "main",
];

/// What the implementing lead does once its review runs; `review_start` returns it, since the lead's rules have no room
/// left under the hook's context limit.
fn lead_next(reviewer: &str) -> String {
    format!(
        "The reviewer lead runs now as the part `{reviewer}`; you may stop and wait for its findings. Address it with \
         `SendMessage` to exactly `{reviewer}`, never a bare `review` or `reviewer`: with two reviews live a bare name \
         is ambiguous. Fix or dispute every finding it sends: a dispute gives its reason (at level 2 and 3, evidence: \
         a test, a code reference, a doc line). Commit the fixes, then record every answer with `review_resolve` (each \
         finding by its number, `fixed` with the commit or `disputed` with the reason) and tell the reviewer lead with \
         `SendMessage`; never argue outside that answer. Your `done` waits until the review finishes; then tell the \
         user its outcome in one line."
    )
}

/// How a review starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartMode {
    /// The implementing lead called `review_start`: uncommitted changes refuse it (`review-dirty`).
    Lead,
    /// headwork starts a planned review as the lead reports its pull request or calls `done`: the committed `HEAD` is
    /// pinned whatever the lead's tree holds, since the lead may still be fixing CI.
    Auto,
}

/// A review that started.
#[derive(Debug, Clone, Serialize)]
pub struct Started {
    /// The review, now `running`.
    pub review: ReviewRow,
    /// The reviewer lead's part.
    pub part: String,
    /// The read-only worktree at the commit under review.
    pub worktree: String,
    /// What the queue did; the part may wait there.
    pub queue: Vec<Pumped>,
    /// The exact `SendMessage` address of the reviewer lead.
    pub reviewer: String,
    /// What the implementing lead does next.
    pub next: String,
}

/// Starts the review the user asked for in `lead`'s tab.
///
/// # Errors
///
/// Refuses when reviews are off, when no review was requested (`review-unrequested`), when the lead's folder holds
/// uncommitted changes (`review-dirty`), when the flow does not load, or when git, the worktree or the spawn fail; a
/// worktree made before a failed spawn is removed again.
pub fn start(store: &mut Store, env: &Env<'_>, lead: &Task) -> Result<Started> {
    start_in(store, env, lead, StartMode::Lead)
}

/// Starts the review requested for `lead` in `mode`; [`start`] is the lead's own call.
///
/// # Errors
///
/// As [`start`], except that [`StartMode::Auto`] never refuses uncommitted changes.
pub fn start_in(store: &mut Store, env: &Env<'_>, lead: &Task, mode: StartMode) -> Result<Started> {
    let review = match store.open_review(lead.id)? {
        Some(review) if review.task_id == lead.id && review.state == ReviewState::Requested => {
            review
        }
        Some(review) => bail!(
            "review {} of this task is {}; it started already",
            review.id,
            review.state
        ),
        None => bail!(
            "review-unrequested: reviews start only on the user's word (`review <level>` typed in your tab), and none \
             waits"
        ),
    };
    let project = env.project(lead)?;
    let allowed = env.config.allowed_models(project);
    let loaded = load_flow(env.home.root(), &review.flow, &allowed).map_err(anyhow::Error::msg)?;
    let dir = env.task_dir(lead)?;
    let worktrees = env.worktrees(lead)?;
    if mode == StartMode::Lead && worktrees.is_dirty(&dir)? {
        bail!(
            "review-dirty: {} holds uncommitted changes; commit them first",
            dir.display()
        );
    }
    let head = worktrees.resolve(&dir, "HEAD")?;
    let base = base_of(env, lead, &dir, &head)?;
    let slug = part_slug(store, lead)?;
    let path = env.worktree_dir(lead, slug.as_str())?;
    let path_text = slashed(&path);
    if path.exists() {
        bail!("{path_text} exists already; remove it before the review can use it");
    }
    worktrees.add_detached(&path_text, &head)?;
    let changed = worktrees
        .changed_files(&dir, &base, &head)
        .unwrap_or_default();
    let target = ReviewTarget {
        kind: loaded.flow.target(),
        base: base.clone(),
        head: head.clone(),
        worktree: path_text.clone(),
        changed,
        fixes_only: false,
    };
    let result = spawn_reviewer(store, env, lead, &review, &loaded, &target, slug);
    let (part, queue) = match result {
        Ok(spawned) => spawned,
        Err(error) => {
            worktrees.remove_detached(&path_text).ok();
            return Err(error);
        }
    };
    store.set_review_target(review.id, Some(part.id), &base, &head, env.actor)?;
    let review = store.move_review(review.id, ReviewTrigger::Start, false, false, env.actor)?;
    let address = super::title::shown_of(store, &part)?;
    Ok(Started {
        review,
        part: part.name.to_string(),
        worktree: path_text,
        queue,
        next: lead_next(&address),
        reviewer: address,
    })
}

/// Whether the committed `HEAD` of `lead` holds nothing to review: no commit lies between the base and the head
/// (`review-empty`). Any other failure to tell counts as not empty.
#[must_use]
pub fn nothing_to_review(env: &Env<'_>, lead: &Task) -> bool {
    let Ok(dir) = env.task_dir(lead) else {
        return false;
    };
    let Ok(worktrees) = env.worktrees(lead) else {
        return false;
    };
    let Ok(head) = worktrees.resolve(&dir, "HEAD") else {
        return false;
    };
    base_of(env, lead, &dir, &head)
        .is_err_and(|error| format!("{error:#}").starts_with("review-empty"))
}

fn base_of(env: &Env<'_>, lead: &Task, dir: &Path, head: &str) -> Result<String> {
    let worktrees = env.worktrees(lead)?;
    worktrees.fetch_origin().ok();
    for candidate in BASE_CANDIDATES.iter().copied() {
        if worktrees.resolve(dir, candidate).is_ok()
            && let Ok(base) = worktrees.merge_base(dir, candidate, head)
        {
            if base != head {
                return Ok(floored_at_start(&worktrees, dir, head, base));
            }
            let merge = worktrees.first_parent_merge_of(dir, head, candidate)?;
            let fork = merge
                .map(|merge| worktrees.merge_base(dir, &format!("{merge}^1"), head))
                .transpose()?;
            return match fork {
                Some(fork) if fork != head => Ok(fork),
                Some(_) | None => bail!("review-empty: nothing between base and head"),
            };
        }
    }
    bail!(
        "no default branch to diff against: tried {}",
        BASE_CANDIDATES.join(", ")
    )
}

/// Raises `base` to the commit the task's branch was created at when that commit lies between `base` and `head`, so a
/// stale remote-tracking ref or a local default branch ahead of it never pulls foreign commits into the range.
fn floored_at_start(worktrees: &Worktrees, dir: &Path, head: &str, base: String) -> String {
    let start = worktrees
        .current_branch(dir)
        .ok()
        .flatten()
        .and_then(|branch| worktrees.branch_start(dir, &branch));
    match start {
        Some(start)
            if start != head
                && start != base
                && worktrees.is_ancestor(dir, &base, &start)
                && worktrees.is_ancestor(dir, &start, head) =>
        {
            start
        }
        Some(_) | None => base,
    }
}

/// `<lead slug>-review` for the first review of a lead, `-review-2` and on for later ones whose name is free.
pub(super) fn part_slug(store: &Store, lead: &Task) -> Result<Slug> {
    let count = store.reviews_of(lead.id)?.len();
    let mut n = count.max(1);
    loop {
        let word = if n == 1 {
            "review".to_owned()
        } else {
            format!("review-{n}")
        };
        let slug = Slug::new(format!("{}-{word}", lead.slug()))?;
        let name = format!("{}-{slug}", lead.project());
        if store.find_task(&name)?.is_none() {
            return Ok(slug);
        }
        n += 1;
    }
}

pub(super) fn spawn_reviewer(
    store: &mut Store,
    env: &Env<'_>,
    lead: &Task,
    review: &ReviewRow,
    loaded: &LoadedFlow,
    target: &ReviewTarget,
    slug: Slug,
) -> Result<(Task, Vec<Pumped>)> {
    let text = brief(
        loaded,
        review,
        target,
        (
            &lead.name.to_string(),
            &super::title::shown_of(store, lead)?,
        ),
        &slashed(env.exe),
    )?;
    let incoming = env.home.root().join("incoming");
    std::fs::create_dir_all(&incoming).context("creating the incoming briefs folder")?;
    let file = incoming.join(format!("{}-{slug}.md", lead.project()));
    std::fs::write(&file, text).with_context(|| format!("writing {}", file.display()))?;
    let table = headwork_core::flags::defaults(
        REVIEW_KIND,
        Some(None),
        &super::flags::table_facts(env.config, lead.project(), REVIEW_KIND),
    );
    let request = SpawnRequest {
        holds: headwork_core::backlog::TaskHolds::default(),
        request: TaskRequest {
            project: lead.project().clone(),
            slug,
            kind: REVIEW_KIND.to_owned(),
            model: Some(env.config.reviews.lead_model),
            effort: table.effort,
            in_main: false,
            keep: false,
            close: table.close,
            review: table.review,
            decision: None,
            merge: table.merge,
        },
        brief: &file,
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        epic: None,
    };
    let parent = reviewer_parent(lead)?;
    let result = spawn_shaped(store, env, &request, TaskShape::Part { parent });
    std::fs::remove_file(&file).ok();
    result
}

/// Whether `task` can be reviewed: a lead, or a part that is no reviewer, since nothing reviews a review.
#[must_use]
pub fn reviewable(task: &Task) -> bool {
    task.shape.review_host(task.id).is_some() && task.kind != REVIEW_KIND
}

/// The lead the reviewer of `reviewed` runs under: `reviewed` itself when it is a lead, its own lead when it is a part.
///
/// # Errors
///
/// Fails for a plain task, which is never reviewed.
pub(super) fn reviewer_parent(reviewed: &Task) -> Result<headwork_store::TaskId> {
    reviewed.shape.review_host(reviewed.id).with_context(|| {
        format!(
            "{} is neither a lead nor a part, so no reviewer can run under it",
            reviewed.name
        )
    })
}

/// The reviewer lead's brief: the review, the level's rules, the target, and the nodes at the level; `review_next`
/// hands out their prompts.
///
/// # Errors
///
/// Never fails today; a flow whose overview cannot be written would.
pub fn brief(
    loaded: &LoadedFlow,
    review: &ReviewRow,
    target: &ReviewTarget,
    (lead, address): (&str, &str),
    exe: &str,
) -> Result<String> {
    let flow = &loaded.flow;
    let level = review.level;
    let mut text = String::new();
    let _ = writeln!(
        text,
        "# Review {} of {lead}: level {level}, flow `{}`\n",
        review.id,
        flow.name()
    );
    let _ = writeln!(
        text,
        "The user asked `{lead}` for this review. You are its reviewer lead: your rules say how you work, and this \
         brief is everything you know about the change.\n"
    );
    let _ = writeln!(text, "- Flow: `{}`, {}.", flow.name(), flow.description());
    let _ = writeln!(text, "- Level {level}: {}", level_rules(flow, level));
    let _ = writeln!(
        text,
        "- Commits: base `{}`, head `{}`. Your folder is a read-only detached worktree at the head: `{}`.",
        target.base, target.head, target.worktree
    );
    if !review.focus.is_empty() {
        let _ = writeln!(text, "- The user's focus: {}", review.focus);
    }
    let _ = writeln!(
        text,
        "- The implementing lead: `{address}` (your `SendMessage` address for it)."
    );
    let _ = writeln!(
        text,
        "\n## The nodes\n\nheadwork hands them out with `review_next`, each with its model and exact prompt, as their \
         inputs finish:"
    );
    for node in flow.nodes_at(level) {
        let inputs: Vec<String> = flow
            .inputs(node, level)
            .iter()
            .map(|input| input.id.to_string())
            .collect();
        let model = node
            .model_at(level)
            .map_or_else(|| "?".to_owned(), |model| model.to_string());
        let _ = write!(text, "\n- `{}`, model {model}", node.id);
        if !inputs.is_empty() {
            let _ = write!(text, ", after {}", inputs.join(", "));
        }
        match node.each_at(level) {
            Some(Each::Finding) => {
                let _ = write!(text, ", once per finding of its inputs");
            }
            Some(Each::Node) => {
                let _ = write!(text, ", once per node of its inputs");
            }
            Some(Each::File) => {
                let _ = write!(text, ", once per file of its inputs (per node)");
            }
            None => {}
        }
    }
    let _ = writeln!(
        text,
        "\n\nStart with `review_next`. When the headwork tools are missing from your session, {} and stop.",
        super::mcp_missing::missing_instruction(exe, Some(lead))
    );
    Ok(text)
}

fn level_rules(flow: &Flow, level: Level) -> String {
    let spec = flow.level(level);
    let dispute = match spec.dispute {
        DisputeRule::Reason => "a dispute is accepted when it gives a reason",
        DisputeRule::Evidence => {
            "a dispute is accepted only with evidence (a test, a code reference, a doc line)"
        }
    };
    let argue = if spec.argue_back {
        "; argue back once before you let a dispute go further"
    } else {
        ""
    };
    let unsettled = match spec.unsettled {
        Unsettled::Accept => "a dispute you do not accept is accepted anyway",
        Unsettled::Keep => "a dispute you do not accept stays a finding the lead fixes",
    };
    let rounds = if spec.rounds > 1 {
        let scope = if flow.nodes_at(level).any(|node| node.every_round) {
            "checks only the fix commits"
        } else {
            "runs every node again on the new commit"
        };
        format!(
            "up to {} rounds: after an important fix, the next round {scope}",
            spec.rounds
        )
    } else {
        "one round; the fixes are re-checked".to_owned()
    };
    format!("{dispute}{argue}; {unsettled}; {rounds}.")
}
