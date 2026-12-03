//! The analyzer's own tools (`docs/backlog.md`, section 15, idea flow F2).
//!
//! `analysis_brief` stores a plain item's plan, `analysis_split` makes it an epic, and `analysis_finish` writes the plan
//! file's fixed headings, blocks the item for the user's review and carries out the user's pick at the grill: Go leaves it
//! in Review, Park moves it back to the backlog, Drop cancels it. The grill's answers and pick come from the user's own
//! `AskUserQuestion` replies, which the `PostToolUse` hook records ([`record_grill`]).
//!
//! Each tool resolves the calling task as the analyzer of its item ([`Analyzer::of`]) and acts only while the item is under
//! analysis: in progress and linked to that task.

use anyhow::{Result, anyhow, bail};
use headwork_core::backlog::{
    AnalysisReport, BacklogActor, BacklogItem, BacklogStatus, BlockReason, GRILL_HEADER,
    GrillAnswer, GrillPick, ItemKind, ItemStatus, MoveVia, OutputKind, Target, Verdict,
    VerdictFacts, check_verdict, ready_note, render_plan, verdict_line,
};
use headwork_core::guard::grants::brief_writes;
use headwork_store::{
    ANSWERS_OUTPUT_TITLE, BacklogEdit, BacklogFilter, BacklogMove, GrillReply, Store, Task, TaskId,
};
use serde::Serialize;
use serde_json::Value;

use super::Env;
use super::backlog::{Change, changed, edit_for, planned_item_project};
use super::epic::{BriefOf, DEFAULT_CHILD_KIND, PlanFields, analysis_path, epic_of};

/// What the analyzer does once `analysis_finish` carried out the pick.
pub const NEXT_AFTER_FINISH: &str =
    "commit and push the plan file, send the orchestrator one line, then call `done`";

/// The refusal of `analysis_finish` before the user picked at the grill.
pub const GRILL_UNASKED: &str = "grill-unasked";

/// The reason of the cancel a Drop at the grill makes.
pub const DROP_REASON: &str = "dropped at the grill";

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
    /// The user's pick at the grill, carried out.
    pub pick: GrillPick,
    /// Where the item stands now.
    #[serde(flatten)]
    pub status: BacklogStatus,
    /// The change and its export.
    #[serde(flatten)]
    pub change: Change,
    /// What the analyzer does next.
    pub next: String,
}

/// Finishes the analysis and carries out the user's pick at the grill.
///
/// Checks the verdict against the item ([`check_verdict`]), then refuses with [`GRILL_UNASKED`] until the hook recorded a
/// pick of this analyzer on its item since it was linked ([`Store::grill_pick`]). Writes the fixed headings into the plan
/// file ([`render_plan`], keeping the analyzer's own sections; `## Answers` holds the grill's answers but the `Go` question,
/// then the pick), then, in one transaction, blocks the item `decision` with the note `analysis ready: <verdict>, <pick>` by
/// a move of kind `analysis` and, for Park, moves it back to the backlog (a later) or, for Drop, cancels it with the
/// reason [`DROP_REASON`], both `via grill`; and exports. A dropped epic's children stay as they are, as with a user's
/// cancel.
///
/// The file is written before the moves, which are all or nothing, so a retry after a failure writes the same text again.
///
/// # Errors
///
/// Fails when the item is not under analysis, the user has not picked, the verdict does not fit it, the plan file cannot
/// be read or written, the guard refuses a move, or the store fails.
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
    let children = store.backlog_items(&BacklogFilter {
        epic: Some(item.id),
        ..BacklogFilter::default()
    })?;
    let open_children = children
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
    let Some(pick) = store.grill_pick(analyzer.task.id, item.id)? else {
        bail!(
            "{GRILL_UNASKED}: the user has not picked yet. Ask your open questions with `AskUserQuestion` (4 per ask, \
             follow-ups until none remain), then one `AskUserQuestion` with a question whose `header` is exactly \
             `{GRILL_HEADER}` and whose options are `Go`, `Park` and `Drop` (typed text picks nothing), then call \
             `analysis_finish` again"
        );
    };
    let line = verdict_line(verdict, open_children);
    let answers = store
        .grill_replies(analyzer.task.id, item.id)?
        .iter()
        .filter(|reply| !is_go_header(&reply.header))
        .map(|reply| GrillAnswer::new(&reply.question, &reply.answer))
        .collect();
    let report = report.clone().with_grill(answers, Some(pick));
    let path = plan_file(env, analyzer.task, &item)?;
    write_plan(&path, &report, &line)?;
    super::outputs::store_plan(store, env, analyzer.task, item.id, &path)?;
    let note = format!("{}, {pick}", ready_note(&line));
    let block = BacklogMove {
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
    let then = |target: Target, reason: Option<&'static str>| BacklogMove {
        actor_task: Some(analyzer.task.id),
        ..BacklogMove::new(target, BacklogActor::Worker, env.actor, true)
            .with_via(MoveVia::Grill)
            .with_reason(reason)
    };
    let requests = match pick {
        GrillPick::Go => vec![block],
        GrillPick::Park => vec![block, then(Target::Backlog, None)],
        GrillPick::Drop => vec![block, then(Target::Cancelled, Some(DROP_REASON))],
    };
    let moved = store
        .move_backlog_item_steps(item.id, &requests)?
        .pop()
        .ok_or_else(|| anyhow!("#{}: no move was made", item.id))?;
    let status = moved.draft.status.clone();
    let open_after = children
        .iter()
        .filter(|child| child.draft.status.is_open())
        .count();
    Ok(Finished {
        item: item.id,
        verdict: line,
        plan_file: path,
        pick,
        status,
        change: changed(store, env, &[moved]),
        next: next_after(pick, item.kind, open_after),
    })
}

/// What the analyzer does after `analysis_finish` carried out `pick`, saying where the item went.
fn next_after(pick: GrillPick, kind: ItemKind, open_children: usize) -> String {
    let done = match pick {
        GrillPick::Go => "the item waits in Review for the user's start".to_owned(),
        GrillPick::Park => "the item is back in the backlog, analyzed".to_owned(),
        GrillPick::Drop if kind == ItemKind::Epic && open_children > 0 => format!(
            "the epic is cancelled ({DROP_REASON}); its {open_children} open children stay as they are, as with a user's cancel"
        ),
        GrillPick::Drop => format!("the item is cancelled ({DROP_REASON})"),
    };
    format!("{done}: {NEXT_AFTER_FINISH}")
}

fn is_go_header(header: &str) -> bool {
    header.trim().eq_ignore_ascii_case(GRILL_HEADER)
}

/// What the hook found in an analyzer's answered ask: one reply per question that got an answer, and the pick of the
/// question headed `Go` when exactly one of its options was picked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GrillAsk {
    /// The answered questions, in the ask's order.
    pub replies: Vec<GrillReply>,
    /// The pick of the `Go` question.
    pub pick: Option<GrillPick>,
}

/// Reads an answered `AskUserQuestion`: `asked` is its input, `answers` maps each question's text to the answer.
///
/// Typed text that matches no option is an answer but never a pick, and so is a `Go` answer that names more than one pick.
#[must_use]
pub fn grill_ask(asked: &Value, answers: Option<&Value>) -> GrillAsk {
    let mut found = GrillAsk::default();
    for (question, header, options) in super::explore::questions(asked) {
        let Some(answer) = answers
            .and_then(|answers| answers.get(&question))
            .and_then(super::explore::answer_text)
            .filter(|answer| !answer.trim().is_empty())
        else {
            continue;
        };
        if is_go_header(&header) {
            let mut picks: Vec<GrillPick> = super::explore::named_options(&answer, options)
                .iter()
                .filter_map(|label| GrillPick::from_label(label))
                .collect();
            picks.dedup();
            if let [pick] = picks.as_slice() {
                found.pick = Some(*pick);
            }
        }
        found.replies.push(GrillReply {
            header,
            question,
            answer,
        });
    }
    found
}

/// Records the user's answers to an analyzer of an item under analysis.
///
/// From the `PostToolUse` hook of an `AskUserQuestion`: the event `analysis-answered`, the event `analysis-picked` for a
/// pick of the `Go` question, and the item's `decision` output [`ANSWERS_OUTPUT_TITLE`] rewritten with every answer of
/// this analysis so far. Nothing for any other task, or once the item left its analysis.
///
/// # Errors
///
/// Fails when the store does.
pub fn record_grill(
    store: &mut Store,
    env: &Env<'_>,
    task: &Task,
    session: &str,
    asked: &Value,
    response: &Value,
) -> Result<()> {
    let Some(analyzer) = Analyzer::of(store, task)? else {
        return Ok(());
    };
    if !analyzer.analyzing(store)? {
        return Ok(());
    }
    let ask = grill_ask(asked, response.get("answers"));
    if ask.replies.is_empty() {
        return Ok(());
    }
    store.record_grill_answers(task.id, Some(session), analyzer.item, &ask.replies)?;
    if let Some(pick) = ask.pick {
        store.record_grill_pick(task.id, Some(session), analyzer.item, pick)?;
    }
    let body = answers_markdown(&store.grill_replies(task.id, analyzer.item)?);
    super::outputs::add(
        store,
        env,
        &super::outputs::OutputRequest {
            item_id: analyzer.item,
            task_id: Some(task.id.0),
            kind: OutputKind::Decision,
            title: ANSWERS_OUTPUT_TITLE,
            body: Some(&body),
            path: None,
            url: None,
            meta: None,
            created_by: &task.name.to_string(),
        },
    )?;
    Ok(())
}

/// Every reply as Markdown: one `### <header>` block per question, the question, then the answer quoted.
fn answers_markdown(replies: &[GrillReply]) -> String {
    replies
        .iter()
        .map(|reply| {
            let quoted = reply
                .answer
                .lines()
                .map(|line| format!("> {line}"))
                .collect::<Vec<_>>()
                .join("\n");
            format!(
                "### {}\n\n{}\n\n{quoted}\n",
                reply.header.trim(),
                reply.question.trim()
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ask() -> Value {
        json!({ "questions": [
            { "question": "Scope?", "header": "Scope", "options": [{ "label": "Small" }, { "label": "Large" }] },
            { "question": "Go on?", "header": " go ", "multiSelect": true,
              "options": [{ "label": "Go (Recommended)" }, { "label": "Park" }, { "label": "Drop" }] }
        ] })
    }

    #[test]
    fn the_go_question_picks_only_one_named_option() {
        let table: &[(&str, Option<GrillPick>)] = &[
            ("Go (Recommended)", Some(GrillPick::Go)),
            ("Park", Some(GrillPick::Park)),
            ("Drop", Some(GrillPick::Drop)),
            ("Park, Drop", None),
            ("Go", None),
            ("park it", None),
            ("", None),
        ];
        for (answer, want) in table {
            let found = grill_ask(&ask(), Some(&json!({ "Go on?": answer })));
            assert_eq!(found.pick, *want, "{answer:?}");
        }
    }

    #[test]
    fn every_answered_question_is_a_reply_in_order() {
        let found = grill_ask(
            &ask(),
            Some(&json!({ "Scope?": "medium, really", "Go on?": ["Park"] })),
        );
        let replies: Vec<(&str, &str)> = found
            .replies
            .iter()
            .map(|reply| (reply.question.as_str(), reply.answer.as_str()))
            .collect();
        assert_eq!(replies, [("Scope?", "medium, really"), ("Go on?", "Park")]);
        assert_eq!(found.pick, Some(GrillPick::Park));
        assert_eq!(grill_ask(&ask(), None), GrillAsk::default());
        let markdown = answers_markdown(&found.replies);
        assert!(
            markdown.starts_with("### Scope\n\nScope?\n\n> medium, really\n"),
            "{markdown}"
        );
    }
}
