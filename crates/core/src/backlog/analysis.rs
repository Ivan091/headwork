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
pub const FIXED_HEADINGS: [&str; 4] = ["Summary", "Verdict", "Estimate", "Questions"];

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
        let mut folded = Vec::with_capacity(questions.len());
        for (index, question) in questions.iter().enumerate() {
            let line = question.split_whitespace().collect::<Vec<_>>().join(" ");
            if line.is_empty() {
                return Err(ReportRefusal::EmptyQuestion { number: index + 1 });
            }
            no_heading("questions", &line)?;
            folded.push(line);
        }
        Ok(Self {
            summary: summary.to_owned(),
            estimate: estimate.to_owned(),
            questions: folded,
        })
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

/// The plan file after `analysis_finish`: the analyzer's text with the four fixed sections written first.
///
/// The text before the first `## ` line of `existing` (a `# title`) stays on top, then come the four fixed sections in
/// order (`## Summary`, `## Verdict`, `## Estimate`, `## Questions` as a numbered list or `none`), then every other `## `
/// section of `existing` in its order. Old copies of the fixed sections are dropped; their headings match without regard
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
    let fixed = [
        report.summary.as_str(),
        verdict_line.trim(),
        report.estimate.as_str(),
        questions.as_str(),
    ];
    for (name, body) in FIXED_HEADINGS.iter().zip(fixed) {
        push_section(&mut out, &format!("## {name}"), body);
    }
    for section in found.iter().filter(|section| section.fixed().is_none()) {
        push_section(&mut out, section.heading, &section.body());
    }
    out
}

/// What the dashboard's Review panel reads from a plan file: the four fixed sections, each as text.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct PlanView {
    /// The `## Summary` body.
    pub summary: String,
    /// The `## Verdict` body, e.g. `epic: 3 children`.
    pub verdict: String,
    /// The `## Estimate` body.
    pub estimate: String,
    /// The `## Questions` list, one entry per numbered line; empty when the section says `none` or is absent.
    pub questions: Vec<String>,
}

/// The fixed sections of a plan file as the Review panel shows them; a section that is absent is empty.
#[must_use]
pub fn plan_view(text: &str) -> PlanView {
    let (_, found) = sections(text);
    let body = |index: usize| {
        found
            .iter()
            .find(|section| section.fixed() == Some(index))
            .map(Section::body)
            .unwrap_or_default()
    };
    let questions = body(3);
    PlanView {
        summary: body(0),
        verdict: body(1),
        estimate: body(2),
        questions: if questions.trim().eq_ignore_ascii_case("none") {
            Vec::new()
        } else {
            questions
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(|line| {
                    let rest = line.trim_start_matches(|c: char| c.is_ascii_digit());
                    rest.strip_prefix(['.', ')'])
                        .map_or(line, str::trim_start)
                        .to_owned()
                })
                .collect()
        },
    }
}

/// The fixed sections of an earlier plan file (`## Summary`, `## Verdict`, `## Estimate`, `## Questions`, those present,
/// in that order), for a re-analysis brief; `None` when none is present.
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
