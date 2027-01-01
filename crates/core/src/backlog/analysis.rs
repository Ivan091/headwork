//! The analyzer's report (`docs/backlog.md`, section 15, idea flow F2): its verdict, the checks `analysis_finish` makes
//! against the item, and the plan file's fixed headings that headwork writes and merges with the analyzer's own sections.
//!
//! Pure: the binary reads the item's facts and the plan file, and writes the rendered text back.

use std::fmt::{self, Write as _};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::UnknownWord;
use crate::backlog::ItemKind;
use crate::vocabulary::text_enum;

/// The most questions an analysis may leave for the user.
pub const MAX_QUESTIONS: usize = 5;

/// The plan file's fixed headings, in the order headwork writes them.
pub const FIXED_HEADINGS: [&str; 5] = ["Summary", "Verdict", "Estimate", "Questions", "Answers"];

/// The header of the grill's last question, whose options are [`GrillPick`]'s: `Go`, `Park` and `Drop`.
pub const GRILL_HEADER: &str = "Go";

/// What separates a question from the user's answer on a line of the plan file's `## Answers` section: an em dash between
/// spaces, which a question rarely holds and a Markdown reader shows as one.
pub const ANSWER_SEPARATOR: &str = " \u{2014} ";

/// The suffix an option label of the `Go` question may carry after its word.
pub const RECOMMENDED_SUFFIX: &str = " (Recommended)";

/// The fixed fields of a finished analysis, as the `plan` output's `meta` keeps them.
///
/// Its keys: `summary`, `verdict` (the verdict line, e.g. `epic: 3 children`), `estimate`, `questions`, `answers`
/// (`<question> — <answer>`, the `Go` question left out), `pick` (`go`, `park` or `drop`, null when none) and
/// `children` (`{id, title}` each).
#[must_use]
pub fn plan_meta(
    report: &AnalysisReport,
    verdict_line: &str,
    children: &[(i64, &str)],
) -> serde_json::Value {
    let answers: Vec<String> = report
        .answers
        .iter()
        .map(|answer| format!("{}{ANSWER_SEPARATOR}{}", answer.question, answer.answer))
        .collect();
    let children: Vec<serde_json::Value> = children
        .iter()
        .map(|(id, title)| serde_json::json!({ "id": id, "title": title }))
        .collect();
    serde_json::json!({
        "summary": report.summary,
        "verdict": verdict_line.trim(),
        "estimate": report.estimate,
        "questions": report.questions,
        "answers": answers,
        "decisions": crate::proposals::decision_entries(&report.decisions),
        "pick": report.pick.map(|pick| pick.to_string()),
        "pick_how": report.pick_how,
        "children": children,
    })
}

impl PlanView {
    /// The fixed sections from a plan output's `meta` ([`plan_meta`]); `None` for a meta without a `summary` (an output
    /// stored before the analysis kept its fields there), which the digest then reads from the text.
    #[must_use]
    pub fn from_meta(meta: &serde_json::Value) -> Option<Self> {
        let text = |key: &str| meta.get(key)?.as_str().map(str::to_owned);
        let list = |key: &str| -> Vec<String> {
            meta.get(key)
                .and_then(serde_json::Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default()
        };
        Some(Self {
            summary: text("summary")?,
            verdict: text("verdict").unwrap_or_default(),
            estimate: text("estimate").unwrap_or_default(),
            questions: list("questions"),
            answers: list("answers"),
        })
    }
}

/// The fixed sections of an earlier analysis from its plan output's `meta`, for a re-analysis brief, written like
/// [`previous_digest`]; `None` when `meta` holds no analysis.
#[must_use]
pub fn meta_digest(meta: &serde_json::Value) -> Option<String> {
    let view = PlanView::from_meta(meta)?;
    let list = |items: &[String]| {
        if items.is_empty() {
            "none".to_owned()
        } else {
            items
                .iter()
                .enumerate()
                .map(|(index, item)| format!("{}. {item}", index + 1))
                .collect::<Vec<_>>()
                .join("\n")
        }
    };
    let mut answers = list(&view.answers);
    if let Some(pick) = meta.get("pick").and_then(serde_json::Value::as_str) {
        let how = meta
            .get("pick_how")
            .and_then(serde_json::Value::as_str)
            .map_or_else(String::new, |how| format!(" ({how})"));
        let _infallible = write!(answers, "\n\nPick: {pick}{how}");
    }
    let fixed = [
        view.summary.clone(),
        view.verdict.clone(),
        view.estimate.clone(),
        list(&view.questions),
        answers,
    ];
    let mut out = String::new();
    for (name, body) in FIXED_HEADINGS.iter().zip(fixed) {
        push_section(&mut out, &format!("## {name}"), &body);
    }
    Some(out)
}

text_enum!(
    /// What the user picked at the end of an analyzer's grill (`docs/backlog.md`, section 15, "The grill").
    GrillPick, "grill pick" {
        /// Go on: the item is started (a plain item's task is spawned from its plan, an epic's runner starts its
        /// children), backlog #387.
        Go => "go",
        /// Park it: the item goes back to the backlog, analyzed.
        Park => "park",
        /// Drop it: the item is cancelled.
        Drop => "drop",
    }
);

impl GrillPick {
    /// The pick an option label names: exactly the word (`Go`, `Park`, `Drop`), optionally followed by
    /// [`RECOMMENDED_SUFFIX`], without regard to case; `None` for any other label (`Drop later`, `Going`).
    #[must_use]
    pub fn from_label(label: &str) -> Option<Self> {
        let label = label.trim();
        let word = label
            .len()
            .checked_sub(RECOMMENDED_SUFFIX.len())
            .and_then(|cut| {
                let (word, suffix) = (label.get(..cut)?, label.get(cut..)?);
                suffix
                    .eq_ignore_ascii_case(RECOMMENDED_SUFFIX)
                    .then_some(word)
            })
            .unwrap_or(label);
        Self::ALL
            .iter()
            .copied()
            .find(|pick| pick.as_str().eq_ignore_ascii_case(word))
    }
}

/// The question that ends the grill, as the hook reads it: its options and the labels the user picked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GoQuestion<'a> {
    /// Whether the question allowed several picks.
    pub multi_select: bool,
    /// Its option labels.
    pub options: &'a [String],
    /// The option labels the user picked.
    pub picked: &'a [String],
}

impl GoQuestion<'_> {
    /// Whether the question is the grill's: single-select, with exactly three options that name Go, Park and Drop once
    /// each ([`GrillPick::from_label`]).
    #[must_use]
    pub fn is_grill(&self) -> bool {
        let mut named: Vec<GrillPick> = self
            .options
            .iter()
            .filter_map(|label| GrillPick::from_label(label))
            .collect();
        named.sort_unstable();
        !self.multi_select && self.options.len() == GrillPick::ALL.len() && named == GrillPick::ALL
    }

    /// The pick: the one picked label of a grill question ([`GoQuestion::is_grill`]); `None` for typed text, two picks
    /// or a question that is not the grill's.
    #[must_use]
    pub fn pick(&self) -> Option<GrillPick> {
        match self.picked {
            [label] if self.is_grill() => GrillPick::from_label(label),
            _ => None,
        }
    }
}

/// What an answer to a question the analyzer worded itself picks about the item `item`.
///
/// `None` when the question is not about what becomes of the item: single-select, naming `#<item>` and no other
/// number written as `#N`, none of them a pull request's, with options that include `Park` and `Drop`.
/// `Some(None)` for such a question answered otherwise: only an answer that is exactly one of
/// those two options picks, never typed text that holds the word.
#[must_use]
pub fn disposition_pick(
    asked: &GoQuestion<'_>,
    (question, answer): (&str, &str),
    item: i64,
) -> Option<Option<GrillPick>> {
    let number = item.to_string();
    let mut named = question
        .split('#')
        .skip(1)
        .map(|rest| {
            rest.split(|c: char| !c.is_ascii_digit())
                .next()
                .unwrap_or_default()
        })
        .filter(|digits| !digits.is_empty())
        .peekable();
    let names_item = named.peek().is_some() && named.all(|digits| digits == number);
    let offers = |pick| {
        asked
            .options
            .iter()
            .any(|label| GrillPick::from_label(label) == Some(pick))
    };
    if asked.multi_select
        || !names_item
        || names_pull_request(question)
        || !offers(GrillPick::Park)
        || !offers(GrillPick::Drop)
    {
        return None;
    }
    let picked = asked
        .options
        .iter()
        .find(|label| label.trim() == answer.trim())
        .and_then(|label| GrillPick::from_label(label))
        .filter(|pick| matches!(pick, GrillPick::Park | GrillPick::Drop));
    Some(picked)
}

/// Whether a `#N` of `question` is written as a pull request's, after `PR` or `pull request`.
fn names_pull_request(question: &str) -> bool {
    let lower = question.to_lowercase();
    let mut before: Vec<&str> = lower.split('#').collect();
    before.pop();
    before.iter().any(|text| {
        let mut words = text
            .split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .rev();
        match words.next() {
            Some("pr") => true,
            Some("request") => words.next() == Some("pull"),
            _ => false,
        }
    })
}

/// Why a `reject` leaves nothing for the user to decide, so headwork closes the item.
///
/// A `reject` without one is advice against the work and waits for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Closing {
    /// The work is there already: the item, pull request or run that shows it.
    Done(String),
    /// Another item holds the same work.
    Duplicate(i64),
}

/// Why `done_by` or `duplicate_of` was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ClosingRefusal {
    /// A reason with another verdict.
    #[error("`done_by` and `duplicate_of` go only with verdict `reject`")]
    NotRejected,
    /// Both reasons.
    #[error("pass `done_by` or `duplicate_of`, not both")]
    Both,
    /// Evidence that names no item, pull request or run.
    #[error("`done_by` names the evidence by its number: an item, a pull request or a run")]
    NoEvidence,
    /// A duplicate of itself.
    #[error("#{0} cannot be a duplicate of itself")]
    Itself(i64),
}

impl Closing {
    /// The reason the analyzer of item `item` gave with `verdict`; `None` when it gave none.
    ///
    /// # Errors
    ///
    /// The [`ClosingRefusal`] of a reason that does not fit.
    pub fn new(
        item: i64,
        verdict: Verdict,
        done_by: Option<&str>,
        duplicate_of: Option<i64>,
    ) -> Result<Option<Self>, ClosingRefusal> {
        let closing = match (done_by, duplicate_of) {
            (None, None) => return Ok(None),
            (Some(_), Some(_)) => return Err(ClosingRefusal::Both),
            (Some(evidence), None) => {
                let evidence = folded(evidence);
                if !evidence.contains(|c: char| c.is_ascii_digit()) {
                    return Err(ClosingRefusal::NoEvidence);
                }
                Self::Done(evidence)
            }
            (None, Some(other)) if other == item => return Err(ClosingRefusal::Itself(item)),
            (None, Some(other)) => Self::Duplicate(other),
        };
        if verdict != Verdict::Reject {
            return Err(ClosingRefusal::NotRejected);
        }
        Ok(Some(closing))
    }

    /// The reason in one line, as the closed item and the digest say it.
    #[must_use]
    pub fn why(&self) -> String {
        match self {
            Self::Done(evidence) => format!("already done: {evidence}"),
            Self::Duplicate(other) => format!("duplicate of #{other}"),
        }
    }
}

/// One question the user answered at the grill, with the answer, each folded to one line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrillAnswer {
    /// The question as asked.
    pub question: String,
    /// The user's answer: the picked labels, or what they typed.
    pub answer: String,
}

impl GrillAnswer {
    /// An answer with the whitespace of both texts folded to single spaces.
    #[must_use]
    pub fn new(question: &str, answer: &str) -> Self {
        Self {
            question: folded(question),
            answer: folded(answer),
        }
    }
}

fn folded(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

text_enum!(
    /// What an analysis concludes about its item.
    Verdict, "verdict" {
        /// One task does it: the item's stored brief is its plan.
        Single => "single",
        /// It takes several tasks: the item is an epic and its children are the plan.
        Epic => "epic",
        /// It is not worth doing.
        Reject => "reject",
    }
);

/// Why an analysis report cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReportRefusal {
    /// The summary is empty.
    #[error("`summary` is empty: say what the item asks for and what you found")]
    EmptySummary,
    /// The estimate is empty.
    #[error("`estimate` is empty: give the size of the work and how you made the estimate")]
    EmptyEstimate,
    /// More questions than [`MAX_QUESTIONS`].
    #[error(
        "{count} questions: at most {MAX_QUESTIONS}; keep the ones the user must answer before the work starts"
    )]
    TooManyQuestions {
        /// How many were given.
        count: usize,
    },
    /// A question is empty.
    #[error("question {number} is empty")]
    EmptyQuestion {
        /// Its number, from 1.
        number: usize,
    },
    /// A field holds a `## ` heading line, which would split the plan file's sections.
    #[error(
        "`{field}` holds a `## ` heading line: the plan file's sections are headwork's; use `###` or plain text"
    )]
    HeadingLine {
        /// The field.
        field: &'static str,
    },
}

/// What `analysis_finish` writes into the plan file's fixed headings, validated: a summary and an estimate that are not
/// empty, and at most [`MAX_QUESTIONS`] questions, none empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnalysisReport {
    summary: String,
    estimate: String,
    questions: Vec<String>,
    answers: Vec<GrillAnswer>,
    decisions: String,
    pick: Option<GrillPick>,
    pick_how: Option<String>,
}

impl AnalysisReport {
    /// A report from the analyzer's fields, each trimmed; a question's whitespace is folded to single spaces, so it stays
    /// one numbered line.
    ///
    /// # Errors
    ///
    /// Refuses an empty summary, estimate or question, more than [`MAX_QUESTIONS`] questions, and a `## ` heading line in
    /// any field.
    pub fn new(summary: &str, estimate: &str, questions: &[String]) -> Result<Self, ReportRefusal> {
        let summary = summary.trim();
        if summary.is_empty() {
            return Err(ReportRefusal::EmptySummary);
        }
        let estimate = estimate.trim();
        if estimate.is_empty() {
            return Err(ReportRefusal::EmptyEstimate);
        }
        if questions.len() > MAX_QUESTIONS {
            return Err(ReportRefusal::TooManyQuestions {
                count: questions.len(),
            });
        }
        no_heading("summary", summary)?;
        no_heading("estimate", estimate)?;
        let mut lines = Vec::with_capacity(questions.len());
        for (index, question) in questions.iter().enumerate() {
            let line = folded(question);
            if line.is_empty() {
                return Err(ReportRefusal::EmptyQuestion { number: index + 1 });
            }
            no_heading("questions", &line)?;
            lines.push(line);
        }
        Ok(Self {
            summary: summary.to_owned(),
            estimate: estimate.to_owned(),
            questions: lines,
            answers: Vec::new(),
            decisions: String::new(),
            pick: None,
            pick_how: None,
        })
    }

    /// The same report with the grill's answers (the `Go` question left out) and the user's pick, for `## Answers`.
    #[must_use]
    pub fn with_grill(self, answers: Vec<GrillAnswer>, pick: Option<GrillPick>) -> Self {
        Self {
            answers,
            pick,
            ..self
        }
    }

    /// The same report with the proposals the user decided, as [`crate::proposals::render_decisions`] renders them (`none`
    /// or empty for no proposals), written before the answers.
    #[must_use]
    pub fn with_decisions(self, decisions: &str) -> Self {
        let decisions = decisions.trim();
        Self {
            decisions: if decisions == "none" {
                String::new()
            } else {
                decisions.to_owned()
            },
            ..self
        }
    }

    /// The decided proposals, one line each with its tab-indented alternative lines below; empty when there are none.
    #[must_use]
    pub fn decisions(&self) -> &str {
        &self.decisions
    }

    /// The same report with how the outcome came about, written after the pick: `default`, `requested by the user`, or
    /// `"<words>", the analyzer`.
    #[must_use]
    pub fn with_pick_how(self, how: Option<String>) -> Self {
        Self {
            pick_how: how,
            ..self
        }
    }

    /// How the outcome came about, when it was not a recorded answer.
    #[must_use]
    pub fn pick_how(&self) -> Option<&str> {
        self.pick_how.as_deref()
    }

    /// The grill's answers, in the order they were given.
    #[must_use]
    pub fn answers(&self) -> &[GrillAnswer] {
        &self.answers
    }

    /// The user's pick at the grill.
    #[must_use]
    pub const fn pick(&self) -> Option<GrillPick> {
        self.pick
    }

    /// The summary.
    #[must_use]
    pub fn summary(&self) -> &str {
        &self.summary
    }

    /// The estimate.
    #[must_use]
    pub fn estimate(&self) -> &str {
        &self.estimate
    }

    /// The questions, in order.
    #[must_use]
    pub fn questions(&self) -> &[String] {
        &self.questions
    }
}

fn no_heading(field: &'static str, text: &str) -> Result<(), ReportRefusal> {
    if text.lines().any(|line| line.starts_with("## ")) {
        return Err(ReportRefusal::HeadingLine { field });
    }
    Ok(())
}

/// What [`check_verdict`] knows about the analyzed item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerdictFacts {
    /// Whether it is a plain item or an epic.
    pub kind: ItemKind,
    /// Whether a brief that is not empty is stored for it.
    pub has_brief: bool,
    /// Its children that are not cancelled.
    pub open_children: usize,
}

/// Why a verdict does not fit the item.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VerdictRefusal {
    /// `single` for a plain item with no stored brief.
    #[error("verdict `single` needs the item's brief: call `analysis_brief` first")]
    NoBrief,
    /// `single` for an epic.
    #[error("it is an epic: verdict `epic` or `reject`")]
    SingleForEpic,
    /// `epic` for a plain item.
    #[error("verdict `epic` needs an epic: call `analysis_split` first")]
    NotEpic,
    /// `epic` for an epic with no child that is not cancelled.
    #[error("verdict `epic` needs children: add children with `plan_add`")]
    NoChildren,
}

/// Whether `verdict` fits the item: `single` needs a plain item with a stored brief, `epic` an epic with a child that is
/// not cancelled, and `reject` always fits.
///
/// # Errors
///
/// The [`VerdictRefusal`] that names what to do first.
pub const fn check_verdict(verdict: Verdict, facts: VerdictFacts) -> Result<(), VerdictRefusal> {
    match (verdict, facts.kind) {
        (Verdict::Single, ItemKind::Epic) => Err(VerdictRefusal::SingleForEpic),
        (Verdict::Single, ItemKind::Item) if !facts.has_brief => Err(VerdictRefusal::NoBrief),
        (Verdict::Epic, ItemKind::Item) => Err(VerdictRefusal::NotEpic),
        (Verdict::Epic, ItemKind::Epic) if facts.open_children == 0 => {
            Err(VerdictRefusal::NoChildren)
        }
        (Verdict::Reject, _)
        | (Verdict::Single, ItemKind::Item)
        | (Verdict::Epic, ItemKind::Epic) => Ok(()),
    }
}

/// The verdict as the plan file's `## Verdict` section and the block note say it: `single`, `epic: N children` or
/// `reject`.
#[must_use]
pub fn verdict_line(verdict: Verdict, open_children: usize) -> String {
    match verdict {
        Verdict::Epic => format!("epic: {open_children} children"),
        Verdict::Single | Verdict::Reject => verdict.as_str().to_owned(),
    }
}

/// The note of the analysis block `analysis_finish` makes: `analysis ready: <verdict line>`.
#[must_use]
pub fn ready_note(line: &str) -> String {
    format!("analysis ready: {line}")
}

/// One `## ` section of a plan file: its heading line and its body.
struct Section<'a> {
    heading: &'a str,
    body: Vec<&'a str>,
}

impl Section<'_> {
    fn name(&self) -> &str {
        self.heading
            .strip_prefix("## ")
            .unwrap_or(self.heading)
            .trim()
    }

    fn fixed(&self) -> Option<usize> {
        FIXED_HEADINGS
            .iter()
            .position(|name| name.eq_ignore_ascii_case(self.name()))
    }

    fn body(&self) -> String {
        trimmed_block(&self.body)
    }
}

/// `lines` joined without the blank lines around them, so the first line keeps its indent.
fn trimmed_block(lines: &[&str]) -> String {
    let start = lines
        .iter()
        .position(|line| !line.trim().is_empty())
        .unwrap_or(lines.len());
    lines
        .get(start..)
        .unwrap_or_default()
        .join("\n")
        .trim_end()
        .to_owned()
}

/// The text before the first `## ` line, and the `## ` sections after it.
fn sections(text: &str) -> (String, Vec<Section<'_>>) {
    let mut preamble = Vec::new();
    let mut found: Vec<Section<'_>> = Vec::new();
    for line in text.lines() {
        if line.starts_with("## ") {
            found.push(Section {
                heading: line.trim_end(),
                body: Vec::new(),
            });
        } else if let Some(section) = found.last_mut() {
            section.body.push(line);
        } else {
            preamble.push(line);
        }
    }
    (trimmed_block(&preamble), found)
}

fn push_section(out: &mut String, heading: &str, body: &str) {
    if !out.is_empty() {
        out.push('\n');
    }
    if body.is_empty() {
        let _infallible = writeln!(out, "{heading}");
    } else {
        let _infallible = write!(out, "{heading}\n\n{body}\n");
    }
}

/// The `## Answers` body, which the grill's `decision` output holds too.
///
/// One numbered line per answer, `N. <question> — <answer>` ([`ANSWER_SEPARATOR`]), or `none`; then, after a blank line,
/// `Pick: <go|park|drop>` when the user picked.
#[must_use]
pub fn render_answers(answers: &[GrillAnswer], pick: Option<GrillPick>) -> String {
    render_answers_how(answers, pick, None)
}

/// [`render_answers`] with how the outcome came about after the pick: `Pick: go (default)`.
#[must_use]
pub fn render_answers_how(
    answers: &[GrillAnswer],
    pick: Option<GrillPick>,
    how: Option<&str>,
) -> String {
    render_answers_decided("", answers, pick, how)
}

/// [`render_answers_how`] with the decided proposals listed first.
///
/// `decisions` is [`crate::proposals::render_decisions`]'s text, empty or `none` for none. The plain answers follow; `none`
/// stands for them only when there are no decisions either.
#[must_use]
pub fn render_answers_decided(
    decisions: &str,
    answers: &[GrillAnswer],
    pick: Option<GrillPick>,
    how: Option<&str>,
) -> String {
    let decisions = decisions.trim();
    let decisions = if decisions == "none" { "" } else { decisions };
    let plain = if answers.is_empty() {
        if decisions.is_empty() {
            "none".to_owned()
        } else {
            String::new()
        }
    } else {
        answers
            .iter()
            .enumerate()
            .map(|(index, answer)| {
                format!(
                    "{}. {}{ANSWER_SEPARATOR}{}",
                    index + 1,
                    answer.question,
                    answer.answer
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let mut out = match (decisions.is_empty(), plain.is_empty()) {
        (true, _) => plain,
        (false, true) => decisions.to_owned(),
        (false, false) => format!("{decisions}\n\n{plain}"),
    };
    if let Some(pick) = pick {
        let _infallible = write!(out, "\n\nPick: {pick}");
        if let Some(how) = how {
            let _infallible = write!(out, " ({how})");
        }
    }
    out
}

/// The plan file after `analysis_finish`: the analyzer's text with the five fixed sections written first.
///
/// The text before the first `## ` line of `existing` (a `# title`) stays on top, then come the five fixed sections in
/// order (`## Summary`, `## Verdict`, `## Estimate`, `## Questions` as a numbered list or `none`, `## Answers` as the
/// grill's numbered answers or `none`, then the pick), then every other `## ` section of `existing` in its order. Old
/// copies of the fixed sections are dropped; their headings match without regard
/// to case. Rendering its own output again gives the same text.
#[must_use]
pub fn render_plan(existing: &str, report: &AnalysisReport, verdict_line: &str) -> String {
    let (preamble, found) = sections(existing);
    let mut out = String::new();
    if !preamble.is_empty() {
        out.push_str(&preamble);
        out.push('\n');
    }
    let questions = if report.questions.is_empty() {
        "none".to_owned()
    } else {
        report
            .questions
            .iter()
            .enumerate()
            .map(|(index, question)| format!("{}. {question}", index + 1))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let answers = render_answers_decided(
        &report.decisions,
        &report.answers,
        report.pick,
        report.pick_how.as_deref(),
    );
    let fixed = [
        report.summary.as_str(),
        verdict_line.trim(),
        report.estimate.as_str(),
        questions.as_str(),
        answers.as_str(),
    ];
    for (name, body) in FIXED_HEADINGS.iter().zip(fixed) {
        push_section(&mut out, &format!("## {name}"), body);
    }
    for section in found.iter().filter(|section| section.fixed().is_none()) {
        push_section(&mut out, section.heading, &section.body());
    }
    out
}

/// The fixed sections of a plan output's `meta` ([`plan_meta`]), each as text.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct PlanView {
    /// The `## Summary` body.
    pub summary: String,
    /// The `## Verdict` body, e.g. `epic: 3 children`.
    pub verdict: String,
    /// The `## Estimate` body.
    pub estimate: String,
    /// The questions, one entry each; empty when there are none.
    pub questions: Vec<String>,
    /// The answers, one `<question> — <answer>` entry each; empty when there are none.
    pub answers: Vec<String>,
}

/// The fixed sections of an earlier plan file (`## Summary`, `## Verdict`, `## Estimate`, `## Questions`, `## Answers`,
/// those present, in that order), for a re-analysis brief; `None` when none is present.
#[must_use]
pub fn previous_digest(text: &str) -> Option<String> {
    let (_, found) = sections(text);
    let mut out = String::new();
    for (index, name) in FIXED_HEADINGS.iter().enumerate() {
        if let Some(section) = found.iter().find(|section| section.fixed() == Some(index)) {
            push_section(&mut out, &format!("## {name}"), &section.body());
        }
    }
    (!out.is_empty()).then_some(out)
}
