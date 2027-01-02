//! The backlog list (`docs/backlog.md`): its items, the text of an added item and the rules of the moves.
//!
//! Pure: the binary and the store keep the rows.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::vocabulary::text_enum;
use crate::{TaskState, UnknownWord};

mod analysis;
mod dep_action;
mod deps;
mod epic;
mod hold;
mod limits;
mod loop_spec;
mod named;
mod number;
mod outputs;
mod relation;
mod resume;
mod status;
mod touches;
mod unread;

pub use analysis::{
    ANSWER_SEPARATOR, AnalysisReport, Closing, ClosingRefusal, FIXED_HEADINGS, GrillAnswer,
    GrillPick, MAX_QUESTIONS, PlanView, ReportRefusal, Verdict, VerdictFacts, VerdictRefusal,
    check_verdict, meta_digest, plan_meta, previous_digest, ready_note, render_answers,
    render_answers_decided, render_answers_how, render_plan, verdict_line,
};
pub use dep_action::{
    AWAITING_INSTALL, DepAction, DepFacts, DepParent, DepState, DepWork, dep_action, dep_frontier,
};
pub use deps::{
    DepNeeds, DepNode, DepRefusal, ItemKind, KindRefusal, MakeEpicFacts, ParentFacts,
    WaitingDependencies, check_dependency, check_make_epic, check_parent, dependency_block,
    would_cycle,
};
pub use epic::{
    AnalysisBrief, BLOCK_NOTE_CHARS, ChildBrief, DEFAULT_CHILD_KIND, EpicChild, EpicFacts,
    EpicLimits, EpicStep, ItemBrief, PROPOSED_BY, ReplanBrief, ReplanCause, ReplanTrigger,
    analysis_brief, analysis_slug, block_note_from_error, child_brief, child_id_prefix,
    child_kind_refusal, child_refusal, child_slug, counts_against_parallel, epic_step, holds_epic,
    holds_triggers, holds_writes_line, item_brief, item_id_prefix, item_slug,
    legacy_item_id_prefix, lost_explore_child, plan_file_name, replan_brief, replan_lost_note,
    replan_stuck_note, runner_brief, short_slug, topic_slug,
};
pub use hold::{
    HoldCandidate, HoldFacts, HoldKind, SCENE_MAX_CHARS, SceneError, StartHold, TaskHolds,
    check_scene, parse_scene, start_hold,
};
pub use limits::{BRIEF_MAX, LINE_MAX, LimitedField, TEXT_MAX, TooLong, check_length};
pub use loop_spec::{LoopChange, LoopSpec, LoopSpecError, ends_loop};
pub use named::named_items;
pub use number::{
    CHECK_AFTER_DAYS, CHECK_AFTER_SECONDS, Exemption, NUMBERED_PROJECT, NumberLine, NumberRefusal,
    check_notes, feature_check_title, needs_number, number_of,
};
pub use outputs::{
    MAX_OUTPUT_TITLE, OutputDraft, OutputKind, OutputRefusal, ReportExport, check_output,
    is_file_kind, media_type_of, report_export,
};
pub use relation::{Relation, with_relation_note};
pub use resume::{
    BackInProgress, BacklogSection, LinkedState, MAX_RESPAWNS, NotRespawned, Respawned,
    ResumeAction, ResumeFacts, ResumeStanding, RetryFacts, RetryPlan, RetryRefusal, RetryRoute,
    Revival, StillBlocked, one_line_text, render_backlog_section, resume_action, retry_refusal,
    retry_route,
};
pub use status::{
    BacklogActor, BacklogStatus, Block, BlockReason, DESK_PLAN_REASON, DateEffect, DeskPlanFacts,
    EndedBy, ItemMove, ItemStatus, LinkEffect, LinkedEnd, MoveFacts, MoveKind, MoveRefusal,
    MoveVia, ReturnTo, Target, TaskEndEffect, TaskOutcome, drop_cancels_child, on_analyzer_end,
    on_linked_end, on_task_end, transition,
};
pub use touches::{TOUCH_MAX_CHARS, TOUCHES_MAX, TouchesError, parse_touches, touches_overlap};
pub use unread::{ResultOutput, UnreadResult, unread_count, unread_items};

/// The project of items that sit outside every `##` heading, and of the Done and Cancelled (or Dropped) sections.
pub const GENERAL: &str = "general";

const FOR_YOU: &str = "For you";

/// A backlog item or date that cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BacklogError {
    /// The text is not a calendar date written `YYYY-MM-DD`.
    #[error("`{0}` is not a date written YYYY-MM-DD")]
    BadDate(String),
    /// A field of an item cannot be used as it is.
    #[error("the {field} {problem}")]
    Invalid {
        /// The field: `text`, `project`, `section` or `note`.
        field: &'static str,
        /// What is wrong with it.
        problem: &'static str,
    },
    /// A title a worker session wrote is longer than [`AGENT_TITLE`] characters.
    #[error(
        "the title is {length} characters; a title an agent writes is at most {AGENT_TITLE}: shorten it"
    )]
    LongAgentTitle {
        /// How many characters it had.
        length: usize,
    },
}

const fn invalid(field: &'static str, problem: &'static str) -> BacklogError {
    BacklogError::Invalid { field, problem }
}

/// A calendar date, `YYYY-MM-DD`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct BacklogDate(String);

impl BacklogDate {
    /// The date written `text`.
    ///
    /// # Errors
    ///
    /// Returns [`BacklogError::BadDate`] unless `text` is a real calendar date with a four-digit year.
    pub fn parse(text: &str) -> Result<Self, BacklogError> {
        let bad = || BacklogError::BadDate(text.to_owned());
        let parts: Vec<&str> = text.split('-').collect();
        let [year, month, day] = parts.as_slice() else {
            return Err(bad());
        };
        let digits = |part: &str, len: usize| {
            part.len() == len && part.bytes().all(|byte| byte.is_ascii_digit())
        };
        if !digits(year, 4) || !digits(month, 2) || !digits(day, 2) {
            return Err(bad());
        }
        let year: u32 = year.parse().map_err(|_| bad())?;
        let month: u32 = month.parse().map_err(|_| bad())?;
        let day: u32 = day.parse().map_err(|_| bad())?;
        let leap =
            year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
        let longest = match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if leap => 29,
            2 => 28,
            _ => return Err(bad()),
        };
        if day == 0 || day > longest {
            return Err(bad());
        }
        Ok(Self(text.to_owned()))
    }

    /// The date as `YYYY-MM-DD`.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for BacklogDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for BacklogDate {
    type Err = BacklogError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text)
    }
}

impl TryFrom<String> for BacklogDate {
    type Error = BacklogError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        Self::parse(&text)
    }
}

impl From<BacklogDate> for String {
    fn from(date: BacklogDate) -> Self {
        date.0
    }
}

text_enum!(
    /// Who has to act on an item.
    BacklogOwner, "backlog owner" {
        /// The user: it is something only they can do or decide.
        User => "user",
        /// An agent can do it.
        Agent => "agent",
    }
);

/// An item to add: everything a row holds that the store does not decide.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BacklogDraft {
    /// The area heading: `me-sim`, `headwork`, `Setup`; [`GENERAL`] outside every heading.
    pub project: String,
    /// A `###` subheading under the project.
    pub section: Option<String>,
    /// The item, without checkbox, the groups the fields below came from, and the trailing done group.
    pub text: String,
    /// The indented sub-bullets, one per line.
    pub notes: Vec<String>,
    /// Where it stands, with its block when blocked.
    #[serde(flatten)]
    pub status: BacklogStatus,
    /// Who has to act.
    pub owner: BacklogOwner,
    /// The day it was added.
    pub added: Option<BacklogDate>,
    /// The first day it may start.
    pub not_before: Option<BacklogDate>,
    /// The day it is due.
    pub due: Option<BacklogDate>,
    /// The day it was done or cancelled.
    pub done_on: Option<BacklogDate>,
    /// What was said when it was done or cancelled.
    pub done_note: Option<String>,
}

impl BacklogDraft {
    /// A backlog item of `project` read from one line of text: date groups become the fields and a leading `For you:` the
    /// owner, as [`normalize`] reads them. The item is in the backlog with no section or notes; adding it fills the rest.
    #[must_use]
    pub fn from_line(project: &str, text: &str) -> Self {
        let read = normalize(text.trim());
        Self {
            project: project.to_owned(),
            section: None,
            text: read.text,
            notes: Vec::new(),
            status: BacklogStatus::Backlog,
            owner: read.owner.unwrap_or(BacklogOwner::Agent),
            added: read.added,
            not_before: read.not_before,
            due: read.due,
            done_on: None,
            done_note: None,
        }
    }

    /// Checks that every field can be stored and shown as it is.
    ///
    /// # Errors
    ///
    /// Returns [`BacklogError::Invalid`] naming the field: a text that is empty, runs over several lines or starts with
    /// `For you:` (the owner says that); a project or a section that is empty or runs over several lines; a note that is
    /// empty or runs over several lines.
    pub fn validate(&self) -> Result<(), BacklogError> {
        if self.text.trim().is_empty() {
            return Err(invalid("text", "is empty"));
        }
        if self.text.contains('\n') {
            return Err(invalid("text", "must be one line"));
        }
        if for_you_rest(&self.text).is_some() {
            return Err(invalid(
                "text",
                "must not start with `For you:`; set the owner instead",
            ));
        }
        check_heading("project", &self.project)?;
        if let Some(section) = &self.section {
            check_heading("section", section)?;
        }
        for note in &self.notes {
            if note.trim().is_empty() {
                return Err(invalid("note", "is empty"));
            }
            if note.contains('\n') {
                return Err(invalid("note", "must be one line"));
            }
        }
        Ok(())
    }
}

fn check_heading(field: &'static str, name: &str) -> Result<(), BacklogError> {
    if name.trim().is_empty() {
        Err(invalid(field, "is empty"))
    } else if name.contains('\n') {
        Err(invalid(field, "must be one line"))
    } else {
        Ok(())
    }
}

/// The longest title an item takes, in characters.
pub const MAX_TITLE: usize = 70;

const CLAUSE_ENDS: [&str; 5] = [" \u{2014} ", " \u{2013} ", ". ", "; ", " ("];

/// The title of an item from its `text`: the first clause (up to the first em dash, en dash, `. `, `; ` or ` (`), cut to
/// [`MAX_TITLE`] characters with a trailing ellipsis when it is longer.
#[must_use]
pub fn derive_title(text: &str) -> String {
    let text = text.trim();
    let end = CLAUSE_ENDS
        .iter()
        .filter_map(|mark| text.find(mark))
        .filter(|end| *end > 0)
        .min()
        .unwrap_or(text.len());
    let clause = text
        .get(..end)
        .unwrap_or(text)
        .trim_end_matches(['.', ';', ',', ' ']);
    if clause.chars().count() <= MAX_TITLE {
        clause.to_owned()
    } else {
        let kept: String = clause.chars().take(MAX_TITLE - 1).collect();
        format!("{}\u{2026}", kept.trim_end())
    }
}

/// Checks a title the user or an agent gave and returns it trimmed.
///
/// # Errors
///
/// Returns [`BacklogError::Invalid`] for a title that is empty, runs over several lines or is longer than [`MAX_TITLE`]
/// characters.
pub fn check_title(title: &str) -> Result<String, BacklogError> {
    let title = title.trim();
    if title.is_empty() {
        Err(invalid("title", "is empty"))
    } else if title.contains('\n') {
        Err(invalid("title", "must be one line"))
    } else if title.chars().count() > MAX_TITLE {
        Err(invalid("title", "is longer than 70 characters"))
    } else {
        Ok(title.to_owned())
    }
}

/// The longest title an agent writes, in characters, so that a session name carries it whole
/// ([`crate::names::item_session_name`]). The user's own titles take [`MAX_TITLE`].
pub const AGENT_TITLE: usize = 34;

/// Checks the length of a title a worker session writes, trimmed.
///
/// # Errors
///
/// Returns [`BacklogError::LongAgentTitle`] for a title longer than [`AGENT_TITLE`] characters.
pub fn check_agent_title(title: &str) -> Result<(), BacklogError> {
    let length = title.trim().chars().count();
    if length > AGENT_TITLE {
        Err(BacklogError::LongAgentTitle { length })
    } else {
        Ok(())
    }
}

/// The longest text an automatic item takes from a brief.
const GOAL_CHARS: usize = 160;

/// The goal line of a brief: its first line with words, without markdown marks, a leading `Goal:`, brackets, and cut to
/// 160 characters; `None` for a brief with no words.
#[must_use]
pub fn goal_line(brief: &str) -> Option<String> {
    let line = brief
        .lines()
        .map(|line| {
            line.trim_start_matches(['#', '-', '*', '>', ' ', '\t'])
                .trim()
        })
        .find(|line| !line.is_empty())?;
    let line = line
        .get(..5)
        .filter(|head| head.eq_ignore_ascii_case("goal:"))
        .and_then(|_| line.get(5..))
        .unwrap_or(line);
    let clean: String = line.chars().filter(|c| !matches!(c, '[' | ']')).collect();
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.is_empty() {
        None
    } else {
        Some(clean.chars().take(GOAL_CHARS).collect())
    }
}

/// A note as it is kept: trimmed, without a leading `- `.
#[must_use]
pub fn clean_note(note: &str) -> String {
    note.trim().trim_start_matches("- ").trim().to_owned()
}

/// The task spawned for an item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LinkedTask {
    /// The task's id.
    pub id: i64,
    /// `<project>-<slug>`.
    pub name: String,
    /// The task's state.
    pub state: TaskState,
}

impl LinkedTask {
    /// Whether the task still lives: any state but closed, dropped and failed.
    #[must_use]
    pub const fn is_live(&self) -> bool {
        !matches!(
            self.state,
            TaskState::Closed | TaskState::Dropped | TaskState::Failed
        )
    }
}

/// An item as the store holds it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BacklogItem {
    /// The row id.
    pub id: i64,
    /// The export order.
    pub position: i64,
    /// The task spawned for it.
    pub task: Option<LinkedTask>,
    /// An item, or an epic grouping items.
    pub kind: ItemKind,
    /// The epic this item belongs to.
    pub parent: Option<i64>,
    /// The ids of the items it depends on, in ascending order.
    pub deps: Vec<i64>,
    /// The ids among `deps` that are done on an edge that needs the install and have not got it, in ascending order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uninstalled_deps: Vec<i64>,
    /// The short title, at most [`MAX_TITLE`] characters; `text` stays the description.
    pub title: String,
    /// When the user said go: the item runner starts it once it is ready, at any hour (`docs/backlog.md`, section 17); none
    /// without a go. Not exported.
    pub go_at: Option<String>,
    /// When the user last marked the results of this item read; none when never (`docs/backlog.md`, "Unread results"); not
    /// exported.
    pub results_read_at: Option<String>,
    /// The improvement loop it asks for; its task is then a standing session. Not exported.
    #[serde(skip)]
    pub loop_spec: Option<LoopSpec>,
    /// What the row holds besides those.
    #[serde(flatten)]
    pub draft: BacklogDraft,
}

impl BacklogItem {
    /// One line for a list: `#<id> [<project>/<section>] <text> (owner, dates, task)`.
    #[must_use]
    pub fn line(&self) -> String {
        self.line_with(&self.draft.text)
    }

    /// [`Self::line`] with the short title in place of the text; the text stands in for an item without a title.
    #[must_use]
    pub fn title_line(&self) -> String {
        let title = self.title.trim();
        self.line_with(if title.is_empty() {
            &self.draft.text
        } else {
            title
        })
    }

    /// Whether `needle`, already in lower case, is in the title or the text, in any case.
    #[must_use]
    pub fn mentions(&self, needle: &str) -> bool {
        [&self.title, &self.draft.text]
            .iter()
            .any(|field| field.to_lowercase().contains(needle))
    }

    fn line_with(&self, head: &str) -> String {
        let draft = &self.draft;
        let place = draft.section.as_ref().map_or_else(
            || draft.project.clone(),
            |section| format!("{}/{section}", draft.project),
        );
        let mut facts = vec![draft.owner.to_string()];
        if self.kind == ItemKind::Epic {
            facts.push("epic".to_owned());
        }
        if let Some(parent) = self.parent {
            facts.push(format!("in epic #{parent}"));
        }
        if draft.status != BacklogStatus::Backlog {
            facts.push(draft.status.to_string());
        }
        if !self.deps.is_empty() {
            let ids: Vec<String> = self.deps.iter().map(|id| format!("#{id}")).collect();
            facts.push(format!("after {}", ids.join(", ")));
        }
        for (label, date) in [
            ("added", &draft.added),
            ("not before", &draft.not_before),
            ("due", &draft.due),
            ("done", &draft.done_on),
        ] {
            if let Some(date) = date {
                facts.push(format!("{label} {date}"));
            }
        }
        if self.go_at.is_some() {
            facts.push("go".to_owned());
        }
        if let Some(task) = &self.task {
            facts.push(format!("task {}, {}", task.name, task.state));
        }
        format!("#{} [{place}] {} ({})", self.id, head, facts.join(", "))
    }
}

/// The text after a leading `For you:` or `For you (...):` when it has one; an item written so is the user's.
fn for_you_rest(text: &str) -> Option<&str> {
    let text = text.trim_start();
    let head = text.get(..FOR_YOU.len())?;
    if !head.eq_ignore_ascii_case(FOR_YOU) {
        return None;
    }
    let mut rest = text.get(FOR_YOU.len()..)?.trim_start();
    if rest.starts_with('(') {
        let mut depth = 0_usize;
        let mut end = None;
        for (at, c) in rest.char_indices() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        end = Some(at);
                        break;
                    }
                }
                _ => {}
            }
        }
        rest = rest.get(end? + 1..)?.trim_start();
    }
    let rest = rest.strip_prefix(':')?.trim();
    (!rest.is_empty()).then_some(rest)
}

/// The text an item is known by: whitespace collapsed to single spaces and a leading `For you:` or `For you (...):`
/// removed, so the same item written two ways has one identity.
#[must_use]
pub fn identity(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    for_you_rest(&collapsed).map_or_else(|| collapsed.clone(), str::to_owned)
}

/// A text as an added item takes it: the date groups and a `For you:` prefix are read out of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Normalized {
    /// The text without the groups the fields below came from and without a leading `For you:`.
    pub text: String,
    /// The user, when the text started with `For you:` or `For you (...):`.
    pub owner: Option<BacklogOwner>,
    /// The `(added D)` group.
    pub added: Option<BacklogDate>,
    /// The `(not before D)` group.
    pub not_before: Option<BacklogDate>,
    /// The `(due D)` or `(by D)` group.
    pub due: Option<BacklogDate>,
}

/// Reads `text` the way an added item is read: the date groups become fields and a `For you:` prefix becomes the
/// owner.
#[must_use]
pub fn normalize(text: &str) -> Normalized {
    let read = read_body(text);
    let (owner, text) = match for_you_rest(&read.text) {
        Some(rest) => (Some(BacklogOwner::User), rest.to_owned()),
        None => (None, read.text),
    };
    Normalized {
        text,
        owner,
        added: read.added,
        not_before: read.not_before,
        due: read.due,
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn skip_space(chars: &[char], mut at: usize) -> usize {
    while chars.get(at).is_some_and(|c| c.is_whitespace()) {
        at += 1;
    }
    at
}

fn date_at(chars: &[char], at: usize) -> Option<BacklogDate> {
    if at > 0 && chars.get(at - 1).is_some_and(char::is_ascii_digit) {
        return None;
    }
    if chars.get(at + 10).is_some_and(char::is_ascii_digit) {
        return None;
    }
    let window: String = chars.get(at..at + 10)?.iter().collect();
    BacklogDate::parse(&window).ok()
}

fn word_at(chars: &[char], at: usize, word: &str) -> bool {
    let want: Vec<char> = word.chars().collect();
    chars.get(at..at + want.len()).is_some_and(|have| {
        have.iter()
            .zip(&want)
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
    }) && !chars.get(at + want.len()).copied().is_some_and(is_word)
}

fn keyword_date(chars: &[char], words: &[&str]) -> Option<BacklogDate> {
    'start: for start in 0..chars.len() {
        if start > 0 && chars.get(start - 1).copied().is_some_and(is_word) {
            continue;
        }
        let mut at = start;
        for (n, word) in words.iter().enumerate() {
            if n > 0 {
                let next = skip_space(chars, at);
                if next == at {
                    continue 'start;
                }
                at = next;
            }
            if !word_at(chars, at, word) {
                continue 'start;
            }
            at += word.chars().count();
        }
        let next = skip_space(chars, at);
        if next == at {
            continue;
        }
        if let Some(date) = date_at(chars, next) {
            return Some(date);
        }
    }
    None
}

fn groups(chars: &[char]) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    let (mut depth, mut start) = (0_usize, 0_usize);
    for (at, c) in chars.iter().enumerate() {
        match c {
            '(' => {
                if depth == 0 {
                    start = at;
                }
                depth += 1;
            }
            ')' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    found.push((start, at));
                }
            }
            _ => {}
        }
    }
    found
}

fn inner(chars: &[char], (start, end): (usize, usize)) -> &[char] {
    chars.get(start + 1..end).unwrap_or_default()
}

fn exact_group(inside: &[char], words: &[&str]) -> Option<BacklogDate> {
    let text: String = inside.iter().collect();
    let tokens: Vec<&str> = text.split_whitespace().collect();
    let (date, head) = tokens.split_last()?;
    if head.len() != words.len()
        || !head
            .iter()
            .zip(words)
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
    {
        return None;
    }
    BacklogDate::parse(date).ok()
}

struct Body {
    text: String,
    added: Option<BacklogDate>,
    not_before: Option<BacklogDate>,
    due: Option<BacklogDate>,
}

fn read_body(body: &str) -> Body {
    let chars: Vec<char> = body.trim().chars().collect();
    let added = keyword_date(&chars, &["added"]);
    let not_before = keyword_date(&chars, &["not", "before"]);
    let due = keyword_date(&chars, &["due"]).or_else(|| {
        groups(&chars)
            .into_iter()
            .find_map(|group| exact_group(inner(&chars, group), &["by"]))
    });
    let mut kept: Vec<char> = Vec::with_capacity(chars.len());
    let mut from = 0;
    for group in groups(&chars) {
        let inside = inner(&chars, group);
        let exact = exact_group(inside, &["added"]).is_some()
            || exact_group(inside, &["not", "before"]).is_some()
            || exact_group(inside, &["due"]).is_some()
            || exact_group(inside, &["by"]).is_some();
        if exact {
            kept.extend(chars.get(from..group.0).unwrap_or_default());
            while kept.last().is_some_and(|c| c.is_whitespace()) {
                kept.pop();
            }
            from = group.1 + 1;
        }
    }
    kept.extend(chars.get(from..).unwrap_or_default());
    let text: String = kept.into_iter().collect();
    Body {
        text: text.trim().to_owned(),
        added,
        not_before,
        due,
    }
}

/// How many items an exploration may still add: the `picked` count of its newest `Backlog` answer minus the `added`
/// items it logged since, never below 0.
#[must_use]
pub const fn adds_left(picked: u64, added: u64) -> u64 {
    picked.saturating_sub(added)
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]
mod tests {
    use super::*;

    fn date(text: &str) -> BacklogDate {
        BacklogDate::parse(text).unwrap()
    }

    fn one(text: &str) -> BacklogDraft {
        BacklogDraft::from_line("p", text)
    }

    #[test]
    fn an_agents_title_is_at_most_34_characters() {
        assert_eq!(
            check_agent_title(&format!("  {}  ", "ž".repeat(34))),
            Ok(())
        );
        assert_eq!(
            check_agent_title(&"x".repeat(35)),
            Err(BacklogError::LongAgentTitle { length: 35 })
        );
    }

    #[test]
    fn dates_are_checked_against_the_calendar() {
        for good in ["2026-11-26", "2024-02-29", "2000-02-29", "2026-12-31"] {
            assert!(BacklogDate::parse(good).is_ok(), "{good}");
        }
        for bad in [
            "2026-02-29",
            "1900-02-29",
            "2026-13-01",
            "2026-00-10",
            "2026-11-31",
            "26-11-26",
            "2026-1-26",
            "today",
            "",
        ] {
            assert!(BacklogDate::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn identity_ignores_spacing_and_the_for_you_prefix() {
        assert_eq!(identity("  a   b\r\n c "), "a b c");
        assert_eq!(identity("For you: run it"), "run it");
        assert_eq!(identity("for you:   run it"), "run it");
        assert_eq!(identity("For you (audit): run it"), "run it");
        assert_eq!(identity("For you (a (b)): run it"), "run it");
        assert_eq!(identity("For you run it"), "For you run it");
        assert_eq!(identity("For you:"), "For you:");
        assert_eq!(identity("Forum: x"), "Forum: x");
    }

    #[test]
    fn an_open_item_takes_its_dates_and_loses_only_the_exact_groups() {
        let item = one("Engine: fix it (not before 2026-12-01) (by 2026-12-24) (added 2026-11-02)");
        assert_eq!(item.text, "Engine: fix it");
        assert_eq!(item.status, BacklogStatus::Backlog);
        assert_eq!(item.not_before, Some(date("2026-12-01")));
        assert_eq!(item.due, Some(date("2026-12-24")));
        assert_eq!(item.added, Some(date("2026-11-02")));
        let item = one("Check (audit 2, added 2026-11-17; see notes) later (due 2026-12-02)");
        assert_eq!(
            item.text,
            "Check (audit 2, added 2026-11-17; see notes) later"
        );
        assert_eq!(item.added, Some(date("2026-11-17")));
        assert_eq!(item.due, Some(date("2026-12-02")));
    }

    #[test]
    fn for_you_makes_the_user_the_owner_and_leaves_the_text() {
        let item = one("For you: pay the bill");
        assert_eq!(item.owner, BacklogOwner::User);
        assert_eq!(item.text, "pay the bill");
        let item = one("for you (audit): x");
        assert_eq!((item.owner, item.text.as_str()), (BacklogOwner::User, "x"));
        assert_eq!(one("Fix it").owner, BacklogOwner::Agent);
        assert_eq!(one("For your eyes").owner, BacklogOwner::Agent);
    }

    #[test]
    fn a_draft_is_checked_before_it_is_written() {
        let good = one("Fine");
        assert!(good.validate().is_ok());
        let bad = |change: fn(&mut BacklogDraft)| {
            let mut draft = good.clone();
            change(&mut draft);
            draft.validate().unwrap_err().to_string()
        };
        assert_eq!(bad(|d| d.text = "  ".to_owned()), "the text is empty");
        assert_eq!(
            bad(|d| d.text = "a\nb".to_owned()),
            "the text must be one line"
        );
        assert!(bad(|d| d.text = "For you: x".to_owned()).contains("set the owner"));
        assert_eq!(bad(|d| d.project = String::new()), "the project is empty");
        assert_eq!(
            bad(|d| d.project = "a\nb".to_owned()),
            "the project must be one line"
        );
        let mut hashed = good.clone();
        hashed.project = "# x".to_owned();
        assert!(
            hashed.validate().is_ok(),
            "a heading mark is plain text now"
        );
        hashed.project = "Done".to_owned();
        assert!(hashed.validate().is_ok(), "so is a project named Done");
        assert_eq!(
            bad(|d| d.section = Some("a\nb".to_owned())),
            "the section must be one line"
        );
        assert_eq!(
            bad(|d| d.notes = vec!["a\nb".to_owned()]),
            "the note must be one line"
        );
        assert_eq!(bad(|d| d.notes = vec![" ".to_owned()]), "the note is empty");
        assert_eq!(clean_note("  - a note "), "a note");
    }

    #[test]
    fn a_text_is_normalised_like_an_added_line() {
        let found = normalize("For you (audit): Ship it (due 2026-12-01) (added 2026-11-02)");
        assert_eq!(found.text, "Ship it");
        assert_eq!(found.owner, Some(BacklogOwner::User));
        assert_eq!(found.due, Some(date("2026-12-01")));
        assert_eq!(found.added, Some(date("2026-11-02")));
        let plain = normalize("  Ship it  ");
        assert_eq!((plain.text.as_str(), plain.owner), ("Ship it", None));
    }

    #[test]
    fn adds_left_never_go_below_zero() {
        for (picked, added, want) in [(0, 0, 0), (2, 0, 2), (2, 1, 1), (2, 2, 0), (1, 5, 0)] {
            assert_eq!(
                adds_left(picked, added),
                want,
                "{picked} picked, {added} added"
            );
        }
    }
}
