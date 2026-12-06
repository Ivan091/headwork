//! `/api/items/<id>/analysis`: what the Review panel shows for an item (`docs/dashboard.md`, section 6b): the item, its
//! planned children, why it is blocked, and the plan file of its analyzer.
//!
//! The plan file is found through the analyzer's own stored brief (the last path on its `Writes:` line, the one headwork
//! generated at the spawn); no path is ever taken from the request.

use std::path::Path;

use anyhow::Result;
use headwork_core::backlog::{BacklogItem, BlockReason, ItemKind, OutputKind};
use headwork_core::backlog::{PlanView, plan_view};
use headwork_core::guard::grants::brief_writes;
use headwork_store::{BacklogFilter, ItemOutput, ItemPlan, Store, StoreError};
use serde::Serialize;

/// The most of a plan file the panel is sent, in bytes.
const MAX_PLAN_BYTES: u64 = 256 * 1024;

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
    /// `store` when the text is the `plan` output the item's analyzer stored at `analysis_finish`, `file` when the analyzer
    /// stored none and the text was read from its plan file.
    pub source: &'static str,
    /// The stored output's id, when the text came from the store.
    pub output: Option<i64>,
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
    /// Why there is no plan file, when there is none: no analyzer, no `Writes:` line, or the read that failed.
    pub plan_error: Option<String>,
    /// The item's current previews and renders, newest first, each served by `/api/items/<id>/outputs/<output>/file`.
    pub files: Vec<FileCard>,
}

/// A preview or render of the item, as the Review panel shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileCard {
    /// The output's id.
    pub output: i64,
    /// `preview` or `render`.
    pub kind: String,
    /// Its title.
    pub title: String,
    /// The file it points at.
    pub path: String,
    /// Its media type, when the dashboard serves files of its extension.
    pub media_type: Option<&'static str>,
    /// Whether the file is gone.
    pub missing: bool,
}

/// The answer for item `id`, or `None` when there is no such item.
///
/// # Errors
///
/// Fails when the store does.
pub fn analysis(db: &Path, id: i64) -> Result<Option<Analysis>> {
    let store = Store::open_read_only(db)?;
    let item = match store.backlog_item(id) {
        Ok(item) => item,
        Err(StoreError::UnknownBacklogItem(_)) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let review = if store.analysis_blocked(id)? {
        "analysis"
    } else if item
        .draft
        .status
        .block()
        .is_some_and(|block| block.reason == BlockReason::Decision)
    {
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
        Some(task) => match store.task(task) {
            Ok(task) => Some(task),
            Err(StoreError::UnknownTask(_)) => None,
            Err(error) => return Err(error.into()),
        },
        None => None,
    };
    let stored = match task.as_ref() {
        Some(task) => store
            .item_outputs(id)?
            .current
            .iter()
            .find(|output| {
                output.kind == OutputKind::Plan.as_str() && output.task_id == Some(task.id.0)
            })
            .map(stored_plan),
        None => None,
    };
    let (plan, plan_error) = match stored.map(Ok).or_else(|| task.as_ref().map(plan_file)) {
        Some(Ok(plan)) => (Some(plan), None),
        Some(Err(why)) => (None, Some(why)),
        None => (
            None,
            Some("no analyzer task is recorded for this item".to_owned()),
        ),
    };
    let analyzer = task.map(|task| AnalyzerCard {
        id: task.id.0,
        name: task.name.to_string(),
        state: task.state.to_string(),
    });
    let files = file_cards(&store, id)?;
    Ok(Some(Analysis {
        item,
        review,
        brief,
        children,
        analyzer,
        plan,
        plan_error,
        files,
    }))
}

fn file_cards(store: &Store, id: i64) -> Result<Vec<FileCard>> {
    let mut outputs = store.item_outputs(id)?;
    super::outputs::mark_missing(&mut outputs);
    Ok(outputs
        .current
        .into_iter()
        .filter_map(|output| {
            let path = output.path?;
            output.missing.map(|missing| FileCard {
                output: output.id,
                kind: output.kind,
                title: output.title,
                media_type: headwork_core::backlog::media_type_of(&path),
                path,
                missing,
            })
        })
        .collect())
}

fn stored_plan(output: &ItemOutput) -> PlanFile {
    let cap = usize::try_from(MAX_PLAN_BYTES).unwrap_or(usize::MAX);
    let mut end = output.body.len().min(cap);
    while !output.body.is_char_boundary(end) {
        end -= 1;
    }
    let text = output.body.get(..end).unwrap_or_default().to_owned();
    PlanFile {
        file: output.path.clone().unwrap_or_default(),
        truncated: end < output.body.len(),
        text,
        source: "store",
        output: Some(output.id),
        view: PlanView::from_meta(&output.meta).unwrap_or_else(|| plan_view(&output.body)),
    }
}

fn plan_file(task: &headwork_store::Task) -> Result<PlanFile, String> {
    use std::io::Read as _;
    let brief = std::fs::read_to_string(&task.brief_path)
        .map_err(|error| format!("reading the analyzer's brief {}: {error}", task.brief_path))?;
    let file = brief_writes(&brief)
        .last()
        .map(|path| (*path).to_owned())
        .ok_or_else(|| "the analyzer's brief names no plan file".to_owned())?;
    let mut bytes = Vec::new();
    std::fs::File::open(&file)
        .and_then(|opened| opened.take(MAX_PLAN_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|error| format!("reading the plan file {file}: {error}"))?;
    let cap = usize::try_from(MAX_PLAN_BYTES).unwrap_or(usize::MAX);
    let truncated = bytes.len() > cap;
    bytes.truncate(cap);
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let view = plan_view(&text);
    Ok(PlanFile {
        file,
        text,
        truncated,
        source: "file",
        output: None,
        view,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn output(body: &str, meta: serde_json::Value) -> ItemOutput {
        ItemOutput {
            id: 9,
            item_id: 1,
            task_id: None,
            task: None,
            kind: "plan".to_owned(),
            title: "Analysis plan".to_owned(),
            body: body.to_owned(),
            url: None,
            path: None,
            meta,
            created_by: "t".to_owned(),
            created_at: String::new(),
            superseded_by: None,
            missing: None,
        }
    }

    #[test]
    fn the_stored_plan_view_reads_meta_first_and_the_headings_of_an_old_output() {
        let text = "## Summary\n\nfrom text\n\n## Verdict\n\nsingle\n\n## Questions\n\n1. q1\n";
        let meta = json!({ "summary": "from meta", "verdict": "reject", "estimate": "S",
                           "questions": ["m1"], "answers": ["a — b"], "pick": "park", "children": [] });
        let stored = stored_plan(&output(text, meta));
        assert_eq!(stored.view.summary, "from meta");
        assert_eq!(stored.view.verdict, "reject");
        assert_eq!(stored.view.questions, ["m1"]);
        assert_eq!(stored.view.answers, ["a — b"]);
        let legacy = stored_plan(&output(text, json!({})));
        assert_eq!(legacy.view.summary, "from text");
        assert_eq!(legacy.view.verdict, "single");
        assert_eq!(legacy.view.questions, ["q1"]);
        assert_eq!(legacy.text, text);
    }
}
