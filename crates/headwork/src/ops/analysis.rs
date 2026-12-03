//! The analyzer's own tools (`docs/backlog.md`, section 15, idea flow F2).
//!
//! `analysis_brief` stores a plain item's plan, `analysis_split` makes it an epic, and `analysis_finish` writes the plan
//! file's fixed headings and blocks the item for the user's review.
//!
//! Each tool resolves the calling task as the analyzer of its item ([`Analyzer::of`]) and acts only while the item is under
//! analysis: in progress and linked to that task.

use anyhow::{Result, anyhow, bail};
use headwork_core::backlog::{
    AnalysisReport, BacklogActor, BacklogItem, BacklogStatus, BlockReason, ItemKind, ItemStatus,
    MoveVia, Target, Verdict, VerdictFacts, check_verdict, ready_note, render_plan, verdict_line,
};
use headwork_core::guard::grants::brief_writes;
use headwork_store::{BacklogEdit, BacklogFilter, BacklogMove, Store, Task, TaskId};
use serde::Serialize;

use super::Env;
use super::backlog::{Change, changed, edit_for, planned_item_project};
use super::epic::{BriefOf, DEFAULT_CHILD_KIND, PlanFields, analysis_path, epic_of};

/// What the analyzer does once `analysis_finish` blocked its item.
pub const NEXT_AFTER_FINISH: &str =
    "commit and push the plan file, send it with SendUserFile, then call `done`";

/// The analyzer of a backlog item: its own task and the item recorded on it.
#[derive(Debug, Clone, Copy)]
pub struct Analyzer<'a> {
    /// The analyzer's own task.
    pub task: &'a Task,
    /// The item it analyzes.
    pub item: i64,
}

impl<'a> Analyzer<'a> {
    /// The analyzer `task` is: an explorer whose recorded item it was linked to by a move of kind `analyze`.
    ///
    /// # Errors
    ///
    /// Fails when the store does.
    pub fn of(store: &Store, task: &'a Task) -> Result<Option<Self>> {
        let Some(item) = epic_of(task) else {
            return Ok(None);
        };
        Ok(store
            .is_analyzer(item, task.id)?
            .then_some(Self { task, item }))
    }

    /// Whether its item is under analysis: in progress and linked to this task.
    ///
    /// # Errors
    ///
    /// Fails when the store does.
    pub fn analyzing(&self, store: &Store) -> Result<bool> {
        let item = store.backlog_item(self.item)?;
        Ok(self.under_analysis(&item))
    }

    fn under_analysis(&self, item: &BacklogItem) -> bool {
        item.draft.status == BacklogStatus::InProgress
            && item.task.as_ref().map(|task| task.id) == Some(self.task.id.0)
    }

    /// Its item, refused unless it is under analysis by this task, naming where it stands.
    fn item(&self, store: &Store) -> Result<BacklogItem> {
        let item = store.backlog_item(self.item)?;
        if self.under_analysis(&item) {
            return Ok(item);
        }
        let id = self.item;
        let status = &item.draft.status;
        if store.analysis_blocked(id)? {
            bail!(
                "#{id} is {status}: its analysis is already finished and waits for the user's review; nothing is left to do \
                 but `done`"
            );
        }
        bail!(
            "#{id} is {status}, not under analysis by your task: the analysis tools act only while it is"
        )
    }
}

/// Stores the plan of the analyzer's plain item for a single-task verdict, and exports.
///
/// The plan is its brief (required, under `plan_add`'s rules: no `Writes:` line), task kind (`code` when absent), model
/// and review level.
///
/// # Errors
///
/// Fails when the item is not under analysis, is an epic, the brief is empty or holds a `Writes:` line, a field is invalid,
/// the item's project is not one its start can spawn in (`planned_item_project`), or the store fails.
pub fn brief(
    store: &mut Store,
    env: &Env<'_>,
    analyzer: &Analyzer<'_>,
    brief: &str,
    fields: &PlanFields,
) -> Result<Change> {
    let item = analyzer.item(store)?;
    if item.kind == ItemKind::Epic {
        bail!(
            "#{} is an epic: plan its children with `plan_add`; `analysis_brief` is for a plain item that one task does",
            item.id
        );
    }
    let fields = PlanFields {
        brief: Some(brief.to_owned()),
        ..fields.clone()
    };
    let mut plan = fields.checked_as(
        BriefOf::Item,
        super::flags::named_project_strict_guarded(env.config, &item.draft.project),
    )?;
    plan.task_kind = plan
        .task_kind
        .or_else(|| Some(DEFAULT_CHILD_KIND.to_owned()));
    planned_item_project(env.config, &item.draft.project)?;
    let edit = BacklogEdit {
        plan,
        ..BacklogEdit::default()
    };
    edit_for(store, env, item.id, &edit, Some(analyzer.task.id))
}

/// What `analysis_split` did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Split {
    /// The item, now an epic.
    pub item: i64,
    /// The change and its export.
    #[serde(flatten)]
    pub change: Change,
    /// What the analyzer does next.
    pub next: &'static str,
}

/// Makes the analyzer's item an epic ([`Store::make_epic`]), once and never back, and exports; the `plan_*` tools reach
/// the analyzer from then on. A brief stored before stays.
///
/// # Errors
///
/// Fails when the item is not under analysis, the item-to-epic guard refuses (an epic already), or the store fails.
pub fn split(store: &mut Store, env: &Env<'_>, analyzer: &Analyzer<'_>) -> Result<Split> {
    let item = analyzer.item(store)?;
    let made = store.make_epic(item.id, analyzer.task.id, env.actor)?;
    Ok(Split {
        item: made.id,
        change: changed(store, env, &[made]),
        next: "the `plan_*` tools now reach it: add its children with `plan_add`, order them with `plan_depend`, check them \
               with `plan_list`, then call `analysis_finish` with verdict `epic`",
    })
}

/// What `analysis_finish` did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finished {
    /// The item.
    pub item: i64,
    /// The verdict line written under `## Verdict`.
    pub verdict: String,
    /// The plan file.
    pub plan_file: String,
    /// Where the item stands now.
    #[serde(flatten)]
    pub status: BacklogStatus,
    /// The change and its export.
    #[serde(flatten)]
    pub change: Change,
    /// What the analyzer does next.
    pub next: &'static str,
}

/// Finishes the analysis and puts the item in Review.
///
/// Checks the verdict against the item ([`check_verdict`]), writes the fixed headings into the plan file
/// ([`render_plan`], keeping the analyzer's own sections), then blocks the item `decision` with the note
/// `analysis ready: <verdict>` by a move of kind `analysis`, and exports.
///
/// The file is written before the block, so a retry after a failed block writes the same text again.
///
/// # Errors
///
/// Fails when the item is not under analysis, the verdict does not fit it, the plan file cannot be read or written, the
/// guard refuses the block, or the store fails.
pub fn finish(
    store: &mut Store,
    env: &Env<'_>,
    analyzer: &Analyzer<'_>,
    report: &AnalysisReport,
    verdict: Verdict,
) -> Result<Finished> {
    let item = analyzer.item(store)?;
    let has_brief = store
        .backlog_plan(item.id)?
        .brief
        .is_some_and(|brief| !brief.trim().is_empty());
    let open_children = store
        .backlog_items(&BacklogFilter {
            epic: Some(item.id),
            ..BacklogFilter::default()
        })?
        .iter()
        .filter(|child| child.draft.status.kind() != ItemStatus::Cancelled)
        .count();
    check_verdict(
        verdict,
        VerdictFacts {
            kind: item.kind,
            has_brief,
            open_children,
        },
    )
    .map_err(|refusal| anyhow!("{refusal}"))?;
    let line = verdict_line(verdict, open_children);
    let path = plan_file(env, analyzer.task, &item)?;
    write_plan(&path, report, &line)?;
    super::outputs::store_plan(store, env, analyzer.task, item.id, &path)?;
    let note = ready_note(&line);
    let request = BacklogMove {
        actor_task: Some(analyzer.task.id),
        ..BacklogMove::new(
            Target::Blocked {
                reason: BlockReason::Decision,
                note: Some(note),
            },
            BacklogActor::Worker,
            env.actor,
            true,
        )
        .with_via(MoveVia::Analysis)
    };
    let moved = store.move_backlog_item(item.id, &request)?;
    let status = moved.draft.status.clone();
    Ok(Finished {
        item: item.id,
        verdict: line,
        plan_file: path,
        status,
        change: changed(store, env, &[moved]),
        next: NEXT_AFTER_FINISH,
    })
}

/// The plan file of the analyzer: the last path on a `Writes:` line of its own brief, the one headwork appended at the
/// spawn (an item note quoted above it may start with `writes:` too), else the item's analysis file ([`analysis_path`]).
fn plan_file(env: &Env<'_>, task: &Task, item: &BacklogItem) -> Result<String> {
    std::fs::read_to_string(&task.brief_path)
        .ok()
        .and_then(|brief| brief_writes(&brief).last().map(|path| (*path).to_owned()))
        .map_or_else(|| analysis_path(env, item), Ok)
}

fn write_plan(path: &str, report: &AnalysisReport, line: &str) -> Result<()> {
    use anyhow::Context as _;
    let file = std::path::Path::new(path);
    let existing = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error).with_context(|| format!("reading the plan file {path}")),
    };
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating the folder of the plan file {path}"))?;
    }
    std::fs::write(file, render_plan(&existing, report, line))
        .with_context(|| format!("writing the plan file {path}"))
}

/// The fact the lifecycle guard `analysis-unfinished` reads for task `id`.
///
/// It holds when the task is the analyzer of an item still under analysis ([`Store::analysis_unfinished`]) and its
/// session has the analysis tools, which come with the plugin ([`super::launch::plugin_loaded`]). Without the plugin it
/// has no `analysis_finish`, so its close is not held: its end puts the item in Review as an analyzer's end does.
///
/// # Errors
///
/// Fails when the store does.
pub fn unfinished(store: &Store, env: &Env<'_>, id: TaskId) -> Result<bool> {
    Ok(super::launch::plugin_loaded(env.home, env.config) && store.analysis_unfinished(id)?)
}
