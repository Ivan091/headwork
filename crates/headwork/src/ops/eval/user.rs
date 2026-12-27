//! The scripted user: answers every ask that waits from the case's sheet and marks what a person would have to do.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::Value;

/// The mark of an option that is recommended.
const RECOMMENDED: &str = "(Recommended)";

/// The kind of an ask that waits for free text.
const INPUT_KIND: &str = "input";

/// `answers.toml`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Sheet {
    #[serde(default, rename = "answer")]
    answers: Vec<SheetAnswer>,
}

/// One `[[answer]]` of the sheet.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct SheetAnswer {
    question: String,
    answer: Option<String>,
    #[serde(default)]
    unexpected: bool,
}

/// What the sheet says about a question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Choice {
    /// The option to answer with; none when the ask has no options and the sheet names none.
    pub(super) answer: Option<String>,
    /// The sheet marks the question unexpected.
    pub(super) unexpected: bool,
}

impl Sheet {
    /// The answer to `question`: the sheet's, else the recommended option, else the first.
    pub(super) fn choose(&self, question: &str, options: &[String]) -> Choice {
        let asked = question.to_lowercase();
        let found = self
            .answers
            .iter()
            .find(|entry| asked.contains(&entry.question.to_lowercase()));
        let wanted = found.and_then(|entry| entry.answer.as_deref());
        let answer = wanted.map(|wanted| offered(wanted, options)).or_else(|| {
            options
                .iter()
                .find(|option| option.contains(RECOMMENDED))
                .or_else(|| options.first())
                .cloned()
        });
        Choice {
            answer,
            unexpected: found.is_some_and(|entry| entry.unexpected),
        }
    }
}

/// The option `wanted` means: itself, else the first that starts with it, else the first that holds it, any case, since the
/// real claude words its options its own way; `wanted` as it is when no option does.
fn offered(wanted: &str, options: &[String]) -> String {
    let low = wanted.to_lowercase();
    let find = |fits: &dyn Fn(&str) -> bool| options.iter().find(|option| fits(option));
    find(&|option| option == wanted)
        .or_else(|| find(&|option| option.to_lowercase().starts_with(&low)))
        .or_else(|| find(&|option| option.to_lowercase().contains(&low)))
        .map_or_else(|| wanted.to_owned(), Clone::clone)
}

/// An answer to hand to headwork.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Delivery {
    /// The ask.
    pub(super) ask: i64,
    /// The answer.
    pub(super) answer: String,
    /// The name the asking task's session was started with, when the ask belongs to a task.
    pub(super) session: Option<String>,
}

#[derive(Debug)]
struct Seen {
    at: Instant,
    question: String,
    overdue: bool,
}

/// What the user has seen and marked in one run.
#[derive(Debug)]
pub(super) struct ScriptedUser<'a> {
    sheet: &'a Sheet,
    patience: Duration,
    seen: BTreeMap<i64, Seen>,
    marks: Vec<String>,
}

impl<'a> ScriptedUser<'a> {
    pub(super) const fn new(sheet: &'a Sheet, patience: Duration) -> Self {
        Self {
            sheet,
            patience,
            seen: BTreeMap::new(),
            marks: Vec::new(),
        }
    }

    /// Adds `mark`, once.
    pub(super) fn mark(&mut self, mark: String) {
        if !self.marks.contains(&mark) {
            self.marks.push(mark);
        }
    }

    /// Marks every ask that still waits on `board` when the run ends and is not marked as unanswered yet.
    pub(super) fn finish(&mut self, board: &Value) {
        for (ask, _) in waiting(board) {
            let Some(id) = ask["id"].as_i64() else {
                continue;
            };
            if self.seen.get(&id).is_none_or(|seen| !seen.overdue) {
                let question = ask["question"].as_str().unwrap_or_default();
                self.mark(format!("unanswered at the end: {question}"));
            }
        }
    }

    /// The marks so far.
    pub(super) fn marks(self) -> Vec<String> {
        self.marks
    }

    /// Looks at the asks that wait on `board` (`board --all --json`) at `now`: the answers to hand over for the new ones.
    pub(super) fn turn(&mut self, board: &Value, now: Instant) -> Vec<Delivery> {
        let mut deliveries = Vec::new();
        for (ask, session) in waiting(board) {
            let Some(id) = ask["id"].as_i64() else {
                continue;
            };
            let question = ask["question"].as_str().unwrap_or_default();
            if let Some(seen) = self.seen.get_mut(&id) {
                if !seen.overdue && now.duration_since(seen.at) >= self.patience {
                    seen.overdue = true;
                    self.marks.push(format!(
                        "unanswered for {} s: {}",
                        self.patience.as_secs(),
                        seen.question
                    ));
                }
                continue;
            }
            self.seen.insert(
                id,
                Seen {
                    at: now,
                    question: question.to_owned(),
                    overdue: false,
                },
            );
            let options: Vec<String> = ask["options"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|option| option.as_str().map(str::to_owned))
                .collect();
            let choice = self.sheet.choose(question, &options);
            if choice.unexpected {
                self.marks.push(format!("unexpected: {question}"));
            }
            if ask["kind"].as_str() == Some(INPUT_KIND) {
                self.marks.push(format!("input: {question}"));
            }
            if let Some(answer) = choice.answer {
                deliveries.push(Delivery {
                    ask: id,
                    answer,
                    session,
                });
            }
        }
        deliveries
    }
}

/// The asks of `board` that wait, each with the session name of its task.
fn waiting(board: &Value) -> Vec<(&Value, Option<String>)> {
    let tasks = board["tasks"].as_array().into_iter().flatten();
    let of_tasks = tasks.flat_map(|task| {
        let session = task["session"]["rc_name"].as_str().map(str::to_owned);
        task["asks"]
            .as_array()
            .into_iter()
            .flatten()
            .map(move |ask| (ask, session.clone()))
    });
    let others = board["other_asks"].as_array().into_iter().flatten();
    of_tasks.chain(others.map(|ask| (ask, None))).collect()
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "a failed fixture fails the test")]
mod tests {
    use super::*;
    use serde_json::json;

    fn sheet() -> Sheet {
        toml::from_str(
            "[[answer]]\nquestion = \"keep IT\"\nanswer = \"No\"\n\n[[answer]]\nquestion = \"delete\"\nunexpected = true\n",
        )
        .unwrap()
    }

    fn options(labels: &[&str]) -> Vec<String> {
        labels.iter().map(|&label| label.to_owned()).collect()
    }

    #[test]
    fn an_answer_means_the_option_that_words_it_another_way() {
        let options = |labels: &[&str]| labels.iter().map(ToString::to_string).collect::<Vec<_>>();
        for (labels, taken) in [
            (vec!["seconds (Recommended)", "minutes"], "minutes"),
            (
                vec!["Seconds", "Minutes (Recommended)"],
                "Minutes (Recommended)",
            ),
            (vec!["Seconds, not minutes", "Minutes"], "Minutes"),
            (vec!["Seconds", "In minutes"], "In minutes"),
            (vec!["Seconds", "Hours"], "minutes"),
        ] {
            assert_eq!(offered("minutes", &options(&labels)), taken, "{labels:?}");
        }
    }

    #[test]
    fn the_sheet_answers_else_the_recommended_else_the_first() {
        let sheet = sheet();
        let picked = |question: &str, labels: &[&str]| sheet.choose(question, &options(labels));
        assert_eq!(
            picked("Shall I Keep it?", &["Yes (Recommended)", "No"])
                .answer
                .as_deref(),
            Some("No"),
            "the sheet, any case"
        );
        let other = picked("Delete it?", &["A", "B (Recommended)"]);
        assert_eq!(
            other.answer.as_deref(),
            Some("B (Recommended)"),
            "recommended"
        );
        assert!(other.unexpected, "marked");
        assert_eq!(
            picked("Go?", &["A", "B"]).answer.as_deref(),
            Some("A"),
            "first"
        );
        assert_eq!(picked("Say", &[]).answer, None, "nothing to pick");
    }

    #[test]
    fn each_ask_is_answered_once_and_an_old_one_is_marked_once() {
        let sheet = sheet();
        let board = json!({
            "tasks": [{ "session": { "rc_name": "app-x" }, "asks": [
                { "id": 1, "kind": "question", "question": "Delete?", "options": ["Yes"] },
                { "id": 2, "kind": "input", "question": "Say", "options": [] },
            ] }],
            "other_asks": [{ "id": 3, "kind": "question", "question": "Go?", "options": ["A"] }],
        });
        let mut user = ScriptedUser::new(&sheet, Duration::from_secs(10));
        let start = Instant::now();
        let first = user.turn(&board, start);
        assert_eq!(first.len(), 2, "the input ask has no answer");
        assert_eq!(first[0].session.as_deref(), Some("app-x"), "of its task");
        assert_eq!(first[1].session, None, "no task");
        assert!(user.turn(&board, start).is_empty(), "once");
        assert!(
            user.turn(&board, start + Duration::from_secs(10))
                .is_empty(),
            "no retry"
        );
        user.turn(&board, start + Duration::from_secs(20));
        let marks = user.marks();
        assert_eq!(
            marks.len(),
            5,
            "unexpected, input and three overdue: {marks:?}"
        );
    }

    #[test]
    fn an_ask_that_waits_at_the_end_is_marked_unanswered_once() {
        let sheet = Sheet::default();
        let board = |id: i64| json!({ "tasks": [], "other_asks": [{ "id": id, "question": "Go?", "options": ["A"] }] });
        let mut user = ScriptedUser::new(&sheet, Duration::from_secs(600));
        user.turn(&board(1), Instant::now());
        user.finish(&board(1));
        user.finish(&board(1));
        assert_eq!(user.marks(), ["unanswered at the end: Go?"], "seen");

        let mut user = ScriptedUser::new(&sheet, Duration::ZERO);
        user.turn(&board(1), Instant::now());
        user.turn(&board(1), Instant::now());
        user.finish(&board(1));
        assert_eq!(user.marks().len(), 1, "already marked");
    }

    #[test]
    fn a_repeated_mark_is_kept_once() {
        let sheet = Sheet::default();
        let mut user = ScriptedUser::new(&sheet, Duration::ZERO);
        user.mark("tick failed".to_owned());
        user.mark("tick failed".to_owned());
        assert_eq!(user.marks(), ["tick failed"], "once");
    }
}
