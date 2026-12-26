//! Explorations (kind `explore`): the user's `Backlog` ask and the adds an explorer may make after it.
//!
//! An explorer ends in a report whose last section lists backlog candidates, then asks the user one `AskUserQuestion`
//! headed `Backlog`. The `PostToolUse` hook records the picks (`backlog-picked`); the narrow `backlog_add` tool then lets the
//! explorer add as many items as were picked, each with a `Source:` suffix naming its report.

use anyhow::{Result, anyhow, bail};
use headwork_core::backlog::{ItemKind, Relation, adds_left};
use headwork_core::guard::ask::Precondition;
use headwork_core::guard::grants::{brief_report, explore_report_check};
use headwork_core::guard::{GuardPath, Places};
use headwork_core::{Actor, EXPLORE_KIND, TaskShape};
use headwork_store::{EVENT_BACKLOG_PICKED, Store, Task};
use serde_json::{Value, json};

use super::backlog::{AddRequest, Change, add_item_for, changed};
use super::{Env, slashed};

/// The header of the explorer's ask about which candidates go on the backlog.
pub const BACKLOG_HEADER: &str = "Backlog";

/// The options that decline every candidate; picking one adds nothing.
pub const DECLINE_LABELS: &[&str] = &["Skip it", "Add none"];

/// The event of an answered `Backlog` ask: `{"count": N, "picks": [labels]}`.
pub const EVENT_PICKED: &str = EVENT_BACKLOG_PICKED;

/// The refusal of an add before the user picked anything.
pub const UNASKED: &str = "backlog-unasked";

/// One asked question: its text, its header and its option labels.
pub(crate) type Question = (String, String, Vec<String>);

/// Whether `task` is an explorer: a task of kind `explore` that is not a part of a lead.
#[must_use]
pub fn is_explorer(task: &Task) -> bool {
    task.kind == EXPLORE_KIND && !matches!(task.shape, TaskShape::Part { .. })
}

/// Whether `task` is a part that may propose backlog items: a part of an exploration may not, its exploration adds.
#[must_use]
pub(crate) fn is_proposing_part(task: &Task) -> bool {
    task.shape.is_part() && task.kind != EXPLORE_KIND
}

/// The questions of an asked `AskUserQuestion`: each one's text, header and option labels.
pub(crate) fn questions(asked: &Value) -> Vec<Question> {
    let Some(list) = asked.get("questions").and_then(Value::as_array) else {
        return Vec::new();
    };
    list.iter()
        .map(|question| {
            let text = |key: &str| {
                question
                    .get(key)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            };
            let options = question
                .get("options")
                .and_then(Value::as_array)
                .map(|options| {
                    options
                        .iter()
                        .filter_map(|option| {
                            option
                                .get("label")
                                .and_then(Value::as_str)
                                .or_else(|| option.as_str())
                                .map(str::to_owned)
                        })
                        .collect()
                })
                .unwrap_or_default();
            (text("question"), text("header"), options)
        })
        .collect()
}

/// The labels the user picked in the questions headed `Backlog` of an asked `AskUserQuestion`, or `None` when the ask has
/// no such question.
///
/// `answers` maps a question's text to the answer, where a multi-select answer joins the picked labels with `, `. Only
/// labels that equal an option of the question count, so typed text picks nothing, and the decline labels never count.
#[must_use]
pub fn picked_labels(asked: &Value, answers: Option<&Value>) -> Option<Vec<String>> {
    let mut found = false;
    let mut picks = Vec::new();
    for (question, header, options) in questions(asked) {
        if !header.trim().eq_ignore_ascii_case(BACKLOG_HEADER) {
            continue;
        }
        found = true;
        let Some(answer) = answers
            .and_then(|answers| answers.get(&question))
            .and_then(answer_text)
        else {
            continue;
        };
        picks.extend(named_options(&answer, options));
    }
    found.then_some(picks)
}

/// An answer as text: a string as it is, a multi-select array joined with `, `; `None` for anything else.
pub(crate) fn answer_text(answer: &Value) -> Option<String> {
    match answer {
        Value::String(text) => Some(text.clone()),
        Value::Array(labels) => Some(
            labels
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", "),
        ),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::Object(_) => None,
    }
}

fn is_decline(label: &str) -> bool {
    DECLINE_LABELS
        .iter()
        .any(|decline| decline.eq_ignore_ascii_case(label.trim()))
}

const CONSUMED: char = '\u{1}';

/// The option labels `answer` names, each bounded by the start, the end or `, ` and optionally wrapped in double quotes
/// (the form Claude Code gives a multi-select answer: `"A", "B"`), longest first so a label inside a longer
/// picked one does not count; the decline labels never count, and typed text names none.
pub(crate) fn named_options(answer: &str, options: Vec<String>) -> Vec<String> {
    let mut longest_first: Vec<usize> = (0..options.len()).collect();
    longest_first
        .sort_by_key(|&index| std::cmp::Reverse(options.get(index).map_or(0, String::len)));
    let mut rest = answer.to_owned();
    let mut named = vec![false; options.len()];
    for index in longest_first {
        let Some(label) = options.get(index) else {
            continue;
        };
        if let Some(span) = bounded_match(&rest, label) {
            rest.replace_range(span, &CONSUMED.to_string());
            if let Some(slot) = named.get_mut(index) {
                *slot = true;
            }
        }
    }
    options
        .into_iter()
        .zip(named)
        .filter(|(label, named)| *named && !is_decline(label))
        .map(|(label, _)| label)
        .collect()
}

fn bounded_match(answer: &str, label: &str) -> Option<std::ops::Range<usize>> {
    if label.is_empty() {
        return None;
    }
    answer.match_indices(label).find_map(|(start, _)| {
        let end = start + label.len();
        let before = answer.get(..start).unwrap_or_default();
        let after = answer.get(end..).unwrap_or_default();
        let before = before.strip_suffix('"').unwrap_or(before);
        let after = after.strip_prefix('"').unwrap_or(after);
        ((before.is_empty() || before.ends_with(", "))
            && (after.is_empty() || after.starts_with(", ")))
        .then_some(start..end)
    })
}

/// Records the picks of an answered ask as the event `backlog-picked` when it has a question headed `Backlog`.
///
/// # Errors
///
/// Fails when the store does.
pub fn record_backlog_picks(
    store: &Store,
    task: &Task,
    session: &str,
    asked: &Value,
    response: &Value,
) -> Result<()> {
    if let Some(picks) = picked_labels(asked, response.get("answers")) {
        store.append_event(
            Actor::Hook,
            Some(task.id),
            Some(session),
            EVENT_PICKED,
            &json!({ "count": picks.len(), "picks": picks }),
        )?;
    }
    Ok(())
}

/// Adds an explorer's item or its one epic, refused with `backlog-unasked` when the user's picks are used up.
///
/// The `backlog-added` event carries the task, and ` Source: <report>, task <name>` is appended when the text names no
/// source. With `epic` the explorer creates the one epic that groups what the user picked: it needs a pick, is not
/// counted against the picks, is allowed once per pick, and is related (`See also`) to the explorer's own item. A plain item
/// may name that epic as its `parent`, and no other.
///
/// # Errors
///
/// Fails on the refusals, or as [`add_item_for`] does.
pub fn add(
    store: &mut Store,
    env: &Env<'_>,
    task: &Task,
    mut request: AddRequest,
) -> Result<Change> {
    if !is_explorer(task) {
        bail!(
            "only an exploration (a task of kind `{EXPLORE_KIND}`, not a part) adds backlog items; task {} is not one",
            task.name
        );
    }
    let makes_epic = request.shape.kind == Some(ItemKind::Epic);
    let epic = store.explorer_epic(task.id)?;
    if !request.shape.after.is_empty()
        || !request.shape.installed.is_empty()
        || (makes_epic && request.shape.parent.is_some())
    {
        bail!(
            "an exploration adds plain items and one epic for its picks: a dependency and an epic's parent are \
             the user's"
        );
    }
    if request.shape.parent.is_some() && request.shape.parent != epic {
        bail!(
            "an exploration's items may only name the epic it created for its picks as their parent{}",
            epic.map_or_else(
                || ": it has created none; add it first with `epic`".to_owned(),
                |id| format!(": #{id}")
            )
        );
    }
    let (picked, added) = store.backlog_pick_counts(task.id)?;
    if (makes_epic && picked == 0) || (!makes_epic && adds_left(picked, added) == 0) {
        bail!(
            "{UNASKED}: no pick is left to add. Ask the user with one AskUserQuestion whose `header` is exactly \
             `{BACKLOG_HEADER}` and whose options are the candidates (typed text picks nothing), and add only what they \
             picked; if you already asked, check the header and whether the picks are all added"
        );
    }
    if makes_epic && let Some(id) = epic {
        bail!("an exploration creates one epic for the user's picks and has made #{id}");
    }
    request.text = with_source(
        &request.text,
        report_path(env, task).as_deref(),
        &task.name.to_string(),
    );
    let item = add_item_for(
        store,
        env,
        &request,
        headwork_core::backlog::BacklogActor::Explorer,
        Some(task.id),
    )?;
    if makes_epic && let Some(source) = store.task_items(task.id.0)?.single() {
        store.relate_backlog_items(item.id, source, Relation::SeeAlso, env.actor)?;
    }
    Ok(changed(&[item]))
}

/// Whether `report` has a heading naming its open questions.
#[must_use]
pub fn has_open_questions(report: &str) -> bool {
    report.lines().any(|line| {
        let line = line.trim_start();
        line.starts_with('#') && line.to_lowercase().contains("open question")
    })
}

fn stored_report(store: &Store, task: &Task) -> Result<Option<String>> {
    let name = task.name.to_string();
    let Some(item) = store.task_items(task.id.0)?.single() else {
        return Ok(None);
    };
    let reports: Vec<String> = store
        .item_outputs(item)?
        .current
        .into_iter()
        .filter(|output| output.kind == "report" && output.task.as_deref() == Some(name.as_str()))
        .map(|output| output.body)
        .collect();
    Ok((!reports.is_empty()).then(|| {
        reports.join(
            "
",
        )
    }))
}

/// `Missing` while the file its brief grants or the explorer's stored report has an `Open questions` heading and no ask of
/// the task was answered yet.
///
/// # Errors
///
/// Fails when the store does.
pub fn open_questions_precondition(
    store: &Store,
    env: &Env<'_>,
    task: &Task,
) -> Result<Precondition> {
    let from_file = report_path(env, task).and_then(|path| std::fs::read_to_string(path).ok());
    let stored = stored_report(store, task)?;
    if ![from_file, stored]
        .iter()
        .flatten()
        .any(|report| has_open_questions(report))
    {
        return Ok(Precondition::NotRequired);
    }
    if store.answered_ask_count(task.id)? > 0 {
        Ok(Precondition::Met)
    } else {
        Ok(Precondition::Missing)
    }
}

fn has_source(text: &str) -> bool {
    text.match_indices("Source:").any(|(start, _)| {
        text.get(..start)
            .is_none_or(|before| before.is_empty() || before.ends_with(char::is_whitespace))
    })
}

/// `text` with ` Source: <report>, task <name>` appended unless it has a `Source:` already.
#[must_use]
pub fn with_source(text: &str, report: Option<&str>, task: &str) -> String {
    if has_source(text) {
        return text.to_owned();
    }
    let place = report.map_or_else(
        || format!("task {task}"),
        |path| format!("{path}, task {task}"),
    );
    format!("{} Source: {place}", text.trim_end())
}

/// Refuses a top-level exploration that is not `linked` to a backlog item and whose brief names no report path under
/// `[hooks] brief_writable`.
///
/// # Errors
///
/// The refusal `explore-no-report`.
pub fn check_report(env: &Env<'_>, brief: &str, linked: bool) -> Result<()> {
    let (roots, places) = report_scope(env);
    explore_report_check(brief, &roots, &places, linked).map_err(|message| anyhow!(message))
}

/// The report roots (`report_roots`) and the places `explore-no-report` judges a brief's `Writes:` paths with.
#[must_use]
pub fn report_scope(env: &Env<'_>) -> (Vec<GuardPath>, Places) {
    let places = Places {
        home: Some(slashed(&env.home.expand("~"))),
        temp: None,
    };
    (report_roots(env), places)
}

/// The `[hooks] brief_writable` roots and the home's notes folders: where a `Writes:` path counts as a report.
pub(crate) fn report_roots(env: &Env<'_>) -> Vec<GuardPath> {
    let mut roots = brief_roots(env);
    roots.extend(
        super::epic::home_notes_dirs(env.home)
            .iter()
            .map(|dir| GuardPath::new(&slashed(dir))),
    );
    roots
}

/// The brief with a `Writes:` line for a report in the home's `reports` folder added.
///
/// Only when no `[hooks] brief_writable` root is set and the brief names no report path; the caller passes an exploration
/// not linked to an item.
#[must_use]
pub fn with_home_report(env: &Env<'_>, name: &str, brief: String) -> String {
    let (roots, places) = report_scope(env);
    if !env.config.hooks.brief_writable.is_empty()
        || brief_report(&brief, &roots, &places).is_some()
    {
        return brief;
    }
    format!(
        "{}\n\nWrites: {}/{}/{name}.md\n",
        brief.trim_end(),
        slashed(env.home.root()).trim_end_matches('/'),
        super::outputs::REPORTS_DIR
    )
}

pub(crate) fn brief_roots(env: &Env<'_>) -> Vec<GuardPath> {
    brief_root_dirs(env.home, env.config)
        .iter()
        .map(|dir| GuardPath::new(&slashed(dir)))
        .collect()
}

/// The `[hooks] brief_writable` folders of `config`, each expanded against `home`.
pub(crate) fn brief_root_dirs(
    home: &crate::home::Home,
    config: &headwork_core::config::Config,
) -> Vec<std::path::PathBuf> {
    config
        .hooks
        .brief_writable
        .iter()
        .map(|dir| home.expand(dir))
        .collect()
}

pub(crate) fn report_path(env: &Env<'_>, task: &Task) -> Option<String> {
    let brief = std::fs::read_to_string(&task.brief_path).ok()?;
    let places = Places {
        home: Some(slashed(&env.home.expand("~"))),
        temp: None,
    };
    brief_report(&brief, &report_roots(env), &places).map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(header: &str) -> Value {
        json!({ "questions": [{
            "question": "Which go on the backlog?",
            "header": header,
            "multiSelect": true,
            "options": [
                { "label": "Guard x", "description": "d" },
                { "label": "Fix y, then z", "description": "d" },
                { "label": "Add it (Recommended)", "description": "d" },
                { "label": "Skip it", "description": "d" },
                { "label": "Add none", "description": "d" }
            ]
        }] })
    }

    fn answered(answer: &str) -> Value {
        json!({ "Which go on the backlog?": answer })
    }

    #[test]
    fn picks_are_the_option_labels_the_answer_names() {
        let table: &[(&str, &[&str])] = &[
            ("Guard x", &["Guard x"]),
            ("Guard x, Fix y, then z", &["Guard x", "Fix y, then z"]),
            ("Add it (Recommended)", &["Add it (Recommended)"]),
            ("Skip it", &[]),
            ("add none", &[]),
            ("Guard x, Skip it", &["Guard x"]),
            ("do the guard instead", &[]),
            ("Guard xyz", &[]),
            ("", &[]),
        ];
        for (answer, want) in table {
            let got = picked_labels(&ask("Backlog"), Some(&answered(answer)));
            let want: Vec<String> = want.iter().map(|label| (*label).to_owned()).collect();
            assert_eq!(got, Some(want), "{answer}");
        }
    }

    #[test]
    fn a_multi_select_answer_may_be_an_array_of_labels() {
        let screenshot = json!({ "questions": [{
            "question": "Which scene ideas from the screenshot report (S:/Code/notes/r.md) should go on the me-sim backlog?",
            "header": "Backlog", "multiSelect": true,
            "options": [
                { "label": "Chaos glass porthole" }, { "label": "Jet vs glass porthole" },
                { "label": "Portal game vs real split" }, { "label": "Light vs heavy saw split" }
            ]
        }] });
        let question = "Which scene ideas from the screenshot report (S:/Code/notes/r.md) should go on the me-sim backlog?";
        let four = json!({ question: [
            "Chaos glass porthole", "Jet vs glass porthole", "Portal game vs real split", "Light vs heavy saw split"
        ] });
        assert_eq!(
            picked_labels(&screenshot, Some(&four)).map(|picks| picks.len()),
            Some(4)
        );
        let joined = json!({ question: "Chaos glass porthole, Jet vs glass porthole" });
        assert_eq!(
            picked_labels(&screenshot, Some(&joined)).map(|picks| picks.len()),
            Some(2)
        );
        let none = json!({ question: [] });
        assert_eq!(picked_labels(&screenshot, Some(&none)), Some(Vec::new()));
    }

    #[test]
    fn a_label_inside_a_longer_picked_label_is_not_counted() {
        let ask = json!({ "questions": [{
            "question": "Q?", "header": "Backlog", "multiSelect": true,
            "options": [
                { "label": "Fix y" }, { "label": "Fix y, then z" }, { "label": "z" },
                { "label": "then z" }, { "label": "Skip it" }
            ]
        }] });
        let table: &[(&str, &[&str])] = &[
            ("Fix y, then z", &["Fix y, then z"]),
            ("Fix y", &["Fix y"]),
            ("Fix y, z", &["Fix y", "z"]),
            ("Fix y, then z, z", &["Fix y, then z", "z"]),
            ("Fix y, Fix y, then z", &["Fix y", "Fix y, then z"]),
            ("then z, Skip it", &["then z"]),
            ("Fix y, then", &["Fix y"]),
        ];
        for (answer, want) in table {
            let mut got = picked_labels(&ask, Some(&json!({ "Q?": answer }))).unwrap_or_default();
            got.sort();
            let mut want: Vec<String> = want.iter().map(|label| (*label).to_owned()).collect();
            want.sort();
            assert_eq!(got, want, "{answer}");
        }
    }

    #[test]
    fn a_picked_label_with_a_comma_counts_once() {
        let ask = json!({ "questions": [{
            "question": "Q?", "header": "Backlog", "multiSelect": true,
            "options": [
                { "label": "Same fallback for epics, reports" }, { "label": "Same fallback for epics" },
                { "label": "reports" }, { "label": "Guard x" }, { "label": "Skip it" }
            ]
        }] });
        let table: &[(&str, usize)] = &[
            ("Same fallback for epics, reports", 1),
            ("Guard x, Same fallback for epics, reports", 2),
            ("Same fallback for epics, reports, Guard x", 2),
            ("Same fallback for epics, reports, reports", 2),
        ];
        for (answer, want) in table {
            let got = picked_labels(&ask, Some(&json!({ "Q?": answer }))).map(|picks| picks.len());
            assert_eq!(got, Some(*want), "{answer}");
        }
        let array = json!({ "Q?": ["Same fallback for epics, reports", "Guard x"] });
        assert_eq!(
            picked_labels(&ask, Some(&array)).map(|picks| picks.len()),
            Some(2)
        );
    }

    #[test]
    fn only_questions_headed_backlog_count() {
        let guard = || Some(vec!["Guard x".to_owned()]);
        assert_eq!(
            picked_labels(&ask("Close"), Some(&answered("Guard x"))),
            None
        );
        assert_eq!(
            picked_labels(&ask(" backlog "), Some(&answered("Guard x"))),
            guard()
        );
        assert_eq!(
            picked_labels(&ask("Backlog"), None),
            Some(Vec::new()),
            "no answers is zero picks"
        );
        assert_eq!(picked_labels(&json!({}), Some(&answered("x"))), None);
        let mut two = ask("Backlog");
        let second = json!({
            "question": "Second?", "header": "Backlog",
            "options": [{ "label": "Fix y, then z" }, { "label": "Other" }]
        });
        if let Some(list) = two.get_mut("questions").and_then(Value::as_array_mut) {
            list.push(second);
        }
        let answers = json!({ "Which go on the backlog?": "Guard x", "Second?": "Fix y, then z" });
        assert_eq!(
            picked_labels(&two, Some(&answers)).map(|picks| picks.len()),
            Some(2)
        );
    }

    #[test]
    fn only_a_heading_names_open_questions() {
        let table: &[(&str, bool)] = &[
            (
                "# R

## Open questions for the user
",
                true,
            ),
            (
                "# R

### open question
",
                true,
            ),
            (
                "# R

no open questions remain
",
                false,
            ),
            (
                "# R

## Backlog candidates
",
                false,
            ),
            ("", false),
        ];
        for (report, want) in table {
            assert_eq!(has_open_questions(report), *want, "{report}");
        }
    }

    #[test]
    fn a_source_is_appended_once() {
        assert_eq!(
            with_source("Guard x.", Some("S:/Code/notes/r.md"), "headwork-audit"),
            "Guard x. Source: S:/Code/notes/r.md, task headwork-audit"
        );
        assert_eq!(
            with_source(
                "Guard x. Source: notes/o.md",
                Some("S:/Code/notes/r.md"),
                "t"
            ),
            "Guard x. Source: notes/o.md"
        );
        assert_eq!(
            with_source("Guard x. See the open-source: no.", None, "t"),
            "Guard x. See the open-source: no. Source: task t"
        );
        assert_eq!(
            with_source("Guard x.\nSource: a", None, "t"),
            "Guard x.\nSource: a"
        );
        assert_eq!(
            with_source("Guard x.", None, "t"),
            "Guard x. Source: task t"
        );
    }
}
