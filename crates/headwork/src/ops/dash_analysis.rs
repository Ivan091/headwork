//! `/api/items/<id>/analysis`: what the Review panel shows for an item (`docs/dashboard.md`, section 6b): the item, its
//! planned children, why it is blocked, and the plan file of its analyzer.
//!
//! The plan file is found through the analyzer's own stored brief (the last path on its `Writes:` line, the one headwork
//! generated at the spawn); no path is ever taken from the request.

use std::path::Path;

use anyhow::Result;
use headwork_core::backlog::{BacklogItem, ItemKind, ItemStatus};
use headwork_core::backlog::{PlanView, plan_view};
use headwork_core::guard::grants::brief_writes;
use headwork_store::{BacklogFilter, ItemPlan, Store};
use serde::Serialize;

/// The most of a plan file the panel is sent, in bytes.
const MAX_PLAN_BYTES: usize = 256 * 1024;

/// A child of the analyzed item with what its plan row holds, the brief left out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChildPlan {
    /// The child item.
    pub item: BacklogItem,
    /// Its task kind, when planned.
    pub task_kind: Option<String>,
    /// Its model, when planned.
    pub model: Option<String>,
    /// Its planned review level.
    pub review: Option<u8>,
}

/// The analyzer task of the item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AnalyzerCard {
    /// Its id.
    pub id: i64,
    /// Its name.
    pub name: String,
    /// Its state.
    pub state: String,
}

/// The plan file: its text and the fixed sections read from it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlanFile {
    /// The file the analyzer's brief names.
    pub file: String,
    /// Its text, cut at 256 KiB.
    pub text: String,
    /// Whether the text was cut.
    pub truncated: bool,
    /// The fixed sections.
    #[serde(flatten)]
    pub view: PlanView,
}

/// The Review panel's facts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Analysis {
    /// The item.
    pub item: BacklogItem,
    /// `analysis` for a finished analysis, `decision` for another decision block, else `none`.
    pub review: &'static str,
    /// The single-task brief of a plain item, when it has one.
    pub brief: Option<String>,
    /// Its children and their plan rows, in order.
    pub children: Vec<ChildPlan>,
    /// Its analyzer, when there was one.
    pub analyzer: Option<AnalyzerCard>,
    /// The plan file, when the analyzer's brief names one that can be read.
    pub plan: Option<PlanFile>,
}

/// The answer for item `id`, or `None` when there is no such item.
///
/// # Errors
///
/// Fails when the store does.
pub fn analysis(db: &Path, id: i64) -> Result<Option<Analysis>> {
    let store = Store::open_read_only(db)?;
    let Ok(item) = store.backlog_item(id) else {
        return Ok(None);
    };
    let review = if store.analysis_blocked(id)? {
        "analysis"
    } else if item.draft.status.kind() == ItemStatus::Blocked {
        "decision"
    } else {
        "none"
    };
    let children = if item.kind == ItemKind::Epic {
        let mut found = store.backlog_items(&BacklogFilter {
            epic: Some(id),
            ..BacklogFilter::default()
        })?;
        found.sort_by_key(|child| (child.position, child.id));
        found
            .into_iter()
            .map(|child| {
                let ItemPlan {
                    task_kind,
                    model,
                    review,
                    ..
                } = store.backlog_plan(child.id)?;
                Ok(ChildPlan {
                    item: child,
                    task_kind,
                    model,
                    review,
                })
            })
            .collect::<Result<Vec<_>>>()?
    } else {
        Vec::new()
    };
    let brief = if item.kind == ItemKind::Item {
        store.backlog_plan(id)?.brief
    } else {
        None
    };
    let task = match store.analyzer_task(id)? {
        Some(task) => Some(store.task(task)?),
        None => None,
    };
    let plan = task.as_ref().and_then(plan_file);
    let analyzer = task.map(|task| AnalyzerCard {
        id: task.id.0,
        name: task.name.to_string(),
        state: task.state.to_string(),
    });
    Ok(Some(Analysis {
        item,
        review,
        brief,
        children,
        analyzer,
        plan,
    }))
}

fn plan_file(task: &headwork_store::Task) -> Option<PlanFile> {
    let brief = std::fs::read_to_string(&task.brief_path).ok()?;
    let file = brief_writes(&brief).last().map(|path| (*path).to_owned())?;
    let mut text = std::fs::read_to_string(&file).ok()?;
    let truncated = text.len() > MAX_PLAN_BYTES;
    if truncated {
        let mut end = MAX_PLAN_BYTES;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    let view = plan_view(&text);
    Some(PlanFile {
        file,
        text,
        truncated,
        view,
    })
}
