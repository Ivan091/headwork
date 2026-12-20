//! The backlog refinement detector (`docs/backlog.md`, section 20): the open items that need cleanup, found from the items'
//! own words and from what merged, by kind.
//!
//! Pure: the binary gathers the facts and applies the changes. Only the kinds the item's own words decide are safe to
//! apply alone; every other kind is a proposal for the user.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use super::named::{ids_after, named_items};
use super::{
    BacklogDate, BacklogItem, BacklogOwner, BacklogStatus, BlockReason, ItemKind, LinkedTask,
};
use crate::UnknownWord;
use crate::update::days_from_civil;
use crate::vocabulary::text_enum;

/// The days an item may sit untouched before it is stale, when `[backlog] stale_days` is not set.
pub const DEFAULT_STALE_DAYS: u32 = 14;

/// How many characters of an item's words a note or a piece of evidence keeps.
const CLAUSE_CHARS: usize = 120;

/// How many items must cite one source note, with no common epic, to be proposed as a group.
const GROUP_MIN: usize = 3;

const ENDING_VERBS: &[&str] = &[
    "ends",
    "supersedes",
    "replaces",
    "delivers",
    "closes",
    "resolves",
];

const SUPERSEDED_WORDS: &[&str] = &["until", "superseded by", "replaced by", "obsolete once"];

const DECISION_PHRASES: &[&str] = &[
    "needs the user's",
    "needs the user",
    "needs your",
    "waits on the user",
    "waiting on the user",
    "waits for the user",
    "waiting for the user",
];

const EVENT_PHRASES: &[&str] = &["waiting for", "waits for", "waiting on", "waits on"];

const DECISION_WORDS: &[&str] = &[
    "decision", "decide", "goal", "budget", "choice", "choose", "approve", "approval", "answer",
    "verdict", "pick",
];

const DEADLINE_WORDS: &[&str] = &["before", "by", "until", "due", "deadline"];

const CONDITION_PHRASES: &[&str] = &["only if", "only when", "unless"];

const SEASON_WORDS: &[&str] = &["late", "early", "mid"];

const MONTHS: &[&str] = &[
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

text_enum!(
    /// What is wrong with an open item.
    RefineKind, "refine kind" {
        /// A merged pull request or a done item's text names it as delivered or ended, and it is still open.
        DeliveredUnlinked => "delivered-unlinked",
        /// Its text says it holds only until another item lands, and that item is done.
        SupersededByText => "superseded-by-text",
        /// A date is written in its text and neither `not_before` nor `due` is set.
        DateInText => "date-in-text",
        /// Its text says it waits on the user or on an event, yet it is stored as plain backlog.
        WaitsInText => "waits-in-text",
        /// Every dependency is done, but its text adds a condition of its own.
        DepDoneWithCondition => "dep-done-with-condition",
        /// Older than `[backlog] stale_days` with no task, no notes and no dates.
        StaleAge => "stale-age",
        /// Three or more open items cite one source note and share no epic.
        SharedSourceGroup => "shared-source-group",
        /// Its text names another project and never its own.
        ProjectMismatch => "project-mismatch",
    }
);

impl RefineKind {
    /// Whether the item's own words decide the change, so `--apply` may make it alone.
    #[must_use]
    pub const fn is_safe(self) -> bool {
        matches!(self, Self::DateInText | Self::WaitsInText)
    }
}

/// The change a finding proposes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "change", rename_all = "snake_case")]
pub enum Change {
    /// Copy the date from the text into `not_before`.
    SetNotBefore {
        /// The date.
        date: BacklogDate,
    },
    /// Block the item for a decision or an event.
    Block {
        /// `decision` or `event`.
        reason: BlockReason,
        /// What it waits for, from its own text.
        note: String,
    },
    /// Finish the item.
    Done {
        /// The done note.
        note: String,
    },
    /// Cancel the item.
    Cancel {
        /// Why.
        reason: String,
    },
    /// Put the items under one epic.
    Group {
        /// The items, in ascending order.
        items: Vec<i64>,
        /// The source note they share.
        source: String,
    },
    /// File the item under another project.
    MoveProject {
        /// The project its words name.
        to: String,
    },
    /// Ask the user what to do with it.
    Review {
        /// The question.
        question: String,
    },
}

/// One open item that needs cleanup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    /// What is wrong.
    pub kind: RefineKind,
    /// The item; the lowest of a group.
    pub item: i64,
    /// The words or the pull request that say so.
    pub evidence: String,
    /// What to do about it.
    pub change: Change,
    /// Whether `--apply` makes the change alone.
    pub safe: bool,
}

impl Finding {
    const fn new(kind: RefineKind, item: i64, evidence: String, change: Change) -> Self {
        Self {
            kind,
            item,
            evidence,
            change,
            safe: kind.is_safe(),
        }
    }

    /// One line: `#<item> <kind>: <evidence> -> <change>`.
    #[must_use]
    pub fn line(&self) -> String {
        let action = match &self.change {
            Change::SetNotBefore { date } => format!("set not_before {date}"),
            Change::Block { reason, note } => format!("block {reason}: {note}"),
            Change::Done { note } => format!("done: {note}"),
            Change::Cancel { reason } => format!("cancel: {reason}"),
            Change::Group { items, .. } => format!(
                "group {} under one epic",
                items
                    .iter()
                    .map(|id| format!("#{id}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Change::MoveProject { to } => format!("move to {to}"),
            Change::Review { question } => question.clone(),
        };
        let mode = if self.safe { "safe" } else { "proposal" };
        format!(
            "#{} {} ({mode}): {} -> {action}",
            self.item, self.kind, self.evidence
        )
    }
}

/// A merged pull request, as far as the detector reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergedPr {
    /// Its URL.
    pub url: String,
    /// Its title, body and commit messages.
    pub text: String,
}

/// What the detector reads.
#[derive(Debug, Clone, Copy)]
pub struct RefineFacts<'a> {
    /// Today.
    pub today: &'a BacklogDate,
    /// Days after which an untouched item is stale.
    pub stale_days: u32,
    /// The open items.
    pub open: &'a [BacklogItem],
    /// The done items.
    pub done: &'a [BacklogItem],
    /// The merged pull requests worth reading.
    pub prs: &'a [MergedPr],
    /// The configured projects, by name.
    pub projects: &'a [String],
}

/// The findings for the open items, lowest item first and each item's kinds in declaration order.
///
/// A paused item, or one behind a paused dependency, is left out: the user put it off on purpose, and refine never
/// touches it.
#[must_use]
pub fn refine(facts: &RefineFacts<'_>) -> Vec<Finding> {
    let done_ids: BTreeSet<i64> = facts.done.iter().map(|item| item.id).collect();
    let project_of: BTreeMap<i64, &str> = facts
        .open
        .iter()
        .chain(facts.done)
        .map(|item| (item.id, item.draft.project.as_str()))
        .collect();
    let mut findings = Vec::new();
    for item in facts
        .open
        .iter()
        .filter(|item| item.kind == ItemKind::Item && !item.draft.status.is_paused())
    {
        let held = item.task.as_ref().is_some_and(LinkedTask::is_live);
        findings.extend(delivered(item, held, facts));
        findings.extend(superseded(item, &done_ids));
        findings.extend(date_in_text(item));
        if !held {
            findings.extend(waits_in_text(item));
            findings.extend(dep_condition(item, &done_ids));
            findings.extend(stale(item, facts));
        }
        findings.extend(project_mismatch(item, facts.projects, &project_of));
    }
    findings.extend(shared_source(facts.open));
    findings.sort_by_key(|finding| (finding.item, finding.kind));
    findings
}

fn delivered(item: &BacklogItem, held: bool, facts: &RefineFacts<'_>) -> Option<Finding> {
    if held {
        return None;
    }
    let id = item.id;
    let evidence = facts
        .prs
        .iter()
        .find(|pr| named_items(&pr.text).contains(&id))
        .map(|pr| format!("merged pull request {} names backlog #{id}", pr.url))
        .or_else(|| {
            facts
                .done
                .iter()
                .find(|done| done.id != id && ended_by(&words_of(done), id))
                .map(|done| format!("done item #{} says it ends #{id}", done.id))
        })?;
    Some(Finding::new(
        RefineKind::DeliveredUnlinked,
        id,
        evidence.clone(),
        Change::Done { note: evidence },
    ))
}

fn ended_by(text: &str, id: i64) -> bool {
    let lower = text.to_ascii_lowercase();
    ENDING_VERBS
        .iter()
        .any(|verb| ids_after_word(&lower, verb).contains(&id))
}

fn superseded(item: &BacklogItem, done_ids: &BTreeSet<i64>) -> Option<Finding> {
    let text = words_of(item);
    let lower = text.to_ascii_lowercase();
    let interim = if lower.contains("interim") {
        hash_ids(&lower)
    } else {
        Vec::new()
    };
    let named = SUPERSEDED_WORDS
        .iter()
        .flat_map(|word| ids_after_word(&lower, word))
        .chain(interim);
    let by = named
        .into_iter()
        .find(|id| *id != item.id && done_ids.contains(id))?;
    Some(Finding::new(
        RefineKind::SupersededByText,
        item.id,
        format!("its text holds it until #{by}, which is done"),
        Change::Cancel {
            reason: format!("superseded by #{by}"),
        },
    ))
}

fn date_in_text(item: &BacklogItem) -> Option<Finding> {
    let draft = &item.draft;
    if draft.not_before.is_some()
        || draft.due.is_some()
        || !matches!(draft.status, BacklogStatus::Backlog)
    {
        return None;
    }
    let date = dates_in(&draft.text)
        .into_iter()
        .find(|date| draft.added.as_ref().is_none_or(|added| date > added))?;
    Some(Finding::new(
        RefineKind::DateInText,
        item.id,
        format!("its text names {date} and no date is set"),
        Change::SetNotBefore { date },
    ))
}

fn waits_in_text(item: &BacklogItem) -> Option<Finding> {
    let draft = &item.draft;
    if !matches!(draft.status, BacklogStatus::Backlog) || draft.owner != BacklogOwner::Agent {
        return None;
    }
    let lower = draft.text.to_ascii_lowercase();
    let clause = |at: usize| clause_from(&draft.text, at);
    let decision = DECISION_PHRASES
        .iter()
        .find_map(|phrase| find_phrase(&lower, phrase));
    let event = EVENT_PHRASES
        .iter()
        .find_map(|phrase| find_phrase(&lower, phrase))
        .or_else(|| when_exists(&lower))
        .or_else(|| season_phrase(&lower));
    let (at, user) = match (decision, event) {
        (Some(at), _) => (at, true),
        (None, Some(at)) => (at, false),
        (None, None) => return None,
    };
    let note = clause(at);
    let asks_decision = user
        && DECISION_WORDS
            .iter()
            .any(|word| note.to_ascii_lowercase().contains(word));
    let reason = if asks_decision {
        BlockReason::Decision
    } else {
        BlockReason::Event
    };
    Some(Finding::new(
        RefineKind::WaitsInText,
        item.id,
        format!("its text says: {note}"),
        Change::Block { reason, note },
    ))
}

fn find_phrase(lower: &str, phrase: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(found) = lower.get(from..).and_then(|rest| rest.find(phrase)) {
        let start = from + found;
        let end = start + phrase.len();
        from = end;
        let before = lower.get(..start).and_then(|head| head.chars().next_back());
        let after = lower.get(end..).and_then(|tail| tail.chars().next());
        if !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric) {
            return Some(start);
        }
    }
    None
}

fn when_exists(lower: &str) -> Option<usize> {
    let start = lower.find(" when ")?;
    let rest = lower.get(start..)?;
    let sentence = rest.split(['.', ';']).next()?;
    (sentence.contains(" exists") || sentence.contains(" exist ")).then_some(start + 1)
}

fn season_phrase(lower: &str) -> Option<usize> {
    let words: Vec<(usize, &str)> = word_offsets(lower);
    words.windows(2).find_map(|pair| {
        let [(at, season), (_, month)] = pair else {
            return None;
        };
        let joined = lower
            .get(at + season.len()..)
            .is_some_and(|rest| rest.starts_with(' ') && !rest.starts_with("  "));
        (SEASON_WORDS.contains(season) && MONTHS.contains(month) && joined).then_some(*at)
    })
}

fn word_offsets(text: &str) -> Vec<(usize, &str)> {
    let mut words = Vec::new();
    let mut start = None;
    for (at, c) in text.char_indices() {
        match (c.is_ascii_alphabetic(), start) {
            (true, None) => start = Some(at),
            (false, Some(from)) => {
                if let Some(word) = text.get(from..at) {
                    words.push((from, word));
                }
                start = None;
            }
            (true, Some(_)) | (false, None) => {}
        }
    }
    if let Some(word) = start.and_then(|from| text.get(from..).map(|word| (from, word))) {
        words.push(word);
    }
    words
}

fn dep_condition(item: &BacklogItem, done_ids: &BTreeSet<i64>) -> Option<Finding> {
    if !matches!(item.draft.status, BacklogStatus::Backlog)
        || item.deps.is_empty()
        || !item.deps.iter().all(|dep| done_ids.contains(dep))
    {
        return None;
    }
    let lower = item.draft.text.to_ascii_lowercase();
    let at = CONDITION_PHRASES
        .iter()
        .filter_map(|phrase| find_phrase(&lower, phrase))
        .min()?;
    let note = clause_from(&item.draft.text, at);
    Some(Finding::new(
        RefineKind::DepDoneWithCondition,
        item.id,
        format!("every dependency is done, but its text says: {note}"),
        Change::Block {
            reason: BlockReason::Event,
            note,
        },
    ))
}

fn stale(item: &BacklogItem, facts: &RefineFacts<'_>) -> Option<Finding> {
    let draft = &item.draft;
    if !matches!(draft.status, BacklogStatus::Backlog)
        || item.parent.is_some()
        || !item.deps.is_empty()
        || !draft.notes.is_empty()
        || draft.not_before.is_some()
        || draft.due.is_some()
    {
        return None;
    }
    let age = day_number(facts.today)? - day_number(draft.added.as_ref()?)?;
    if age <= i64::from(facts.stale_days) {
        return None;
    }
    Some(Finding::new(
        RefineKind::StaleAge,
        item.id,
        format!(
            "added {} ({age} days ago), with no task, notes or dates",
            draft.added.as_ref()?
        ),
        Change::Review {
            question: "give it a date, cancel it or keep it".to_owned(),
        },
    ))
}

fn shared_source(open: &[BacklogItem]) -> Vec<Finding> {
    let mut groups: BTreeMap<String, Vec<i64>> = BTreeMap::new();
    for item in open {
        if item.kind != ItemKind::Item || item.parent.is_some() || item.draft.status.is_paused() {
            continue;
        }
        if let Some(source) = source_of(item) {
            groups.entry(source).or_default().push(item.id);
        }
    }
    groups
        .into_iter()
        .filter(|(_, items)| items.len() >= GROUP_MIN)
        .filter_map(|(source, mut items)| {
            items.sort_unstable();
            let first = *items.first()?;
            Some(Finding::new(
                RefineKind::SharedSourceGroup,
                first,
                format!("{} open items cite {source} and share no epic", items.len()),
                Change::Group { items, source },
            ))
        })
        .collect()
}

fn source_of(item: &BacklogItem) -> Option<String> {
    let draft = &item.draft;
    std::iter::once(&draft.text)
        .chain(draft.notes.iter())
        .find_map(|line| {
            let lower = line.to_ascii_lowercase();
            let at = lower.find("source:")?;
            let rest = line.get(at + "source:".len()..)?.trim_start();
            let token: String = rest
                .chars()
                .take_while(|c| !c.is_whitespace() && !matches!(c, ',' | ')' | '(' | '`'))
                .collect();
            let token = token.trim_end_matches(['.', ';']).to_owned();
            (token.contains('/') || token.contains('.')).then_some(token)
        })
}

fn project_mismatch(
    item: &BacklogItem,
    projects: &[String],
    project_of: &BTreeMap<i64, &str>,
) -> Option<Finding> {
    let epic_project = item.parent.and_then(|parent| project_of.get(&parent));
    if epic_project.is_some_and(|epic| epic.eq_ignore_ascii_case(&item.draft.project)) {
        return None;
    }
    let lower = item.draft.text.to_ascii_lowercase();
    let mentions = |name: &str| mentions_name(&lower, &name.to_ascii_lowercase());
    if projects
        .iter()
        .any(|name| name.eq_ignore_ascii_case(&item.draft.project) && mentions(name))
    {
        return None;
    }
    let named: Vec<&String> = projects
        .iter()
        .filter(|name| !name.eq_ignore_ascii_case(&item.draft.project) && mentions(name))
        .collect();
    let [to] = named.as_slice() else {
        return None;
    };
    Some(Finding::new(
        RefineKind::ProjectMismatch,
        item.id,
        format!(
            "its text names {to} and never {}, where it is filed",
            item.draft.project
        ),
        Change::MoveProject {
            to: (*to).to_owned(),
        },
    ))
}

fn mentions_name(lower: &str, name: &str) -> bool {
    let mut from = 0;
    while let Some(found) = lower.get(from..).and_then(|rest| rest.find(name)) {
        let start = from + found;
        let end = start + name.len();
        from = end;
        let before = lower.get(..start).and_then(|head| head.chars().next_back());
        let after = lower.get(end..).and_then(|tail| tail.chars().next());
        let joined = |c: Option<char>| {
            c.is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        };
        if !joined(before) && !joined(after) {
            return true;
        }
    }
    false
}

fn words_of(item: &BacklogItem) -> String {
    let draft = &item.draft;
    let mut parts = vec![draft.text.as_str()];
    parts.extend(draft.notes.iter().map(String::as_str));
    parts.extend(draft.done_note.as_deref());
    parts.join("\n")
}

fn ids_after_word(lower: &str, word: &str) -> Vec<i64> {
    let mut ids = Vec::new();
    let mut from = 0;
    while let Some(found) = lower.get(from..).and_then(|rest| rest.find(word)) {
        let start = from + found;
        let end = start + word.len();
        from = end;
        let before = lower.get(..start).and_then(|head| head.chars().next_back());
        if before.is_some_and(|c| c.is_ascii_alphanumeric()) {
            continue;
        }
        let Some(tail) = lower.get(end..) else {
            continue;
        };
        if tail.starts_with(|c: char| c.is_ascii_alphanumeric()) {
            continue;
        }
        ids.extend(ids_after(tail));
    }
    ids
}

fn hash_ids(text: &str) -> Vec<i64> {
    text.split('#')
        .skip(1)
        .filter_map(|rest| {
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            digits.parse().ok()
        })
        .collect()
}

fn dates_in(text: &str) -> Vec<BacklogDate> {
    let bytes = text.as_bytes();
    let mut dates = Vec::new();
    for start in 0..bytes.len() {
        let Some(window) = text.get(start..start + 10) else {
            continue;
        };
        let before = start.checked_sub(1).and_then(|at| bytes.get(at));
        let after = bytes.get(start + 10);
        if before.is_some_and(|byte| !matches!(byte, b' ' | b'(' | 0x09)) {
            continue;
        }
        let tail = text.get(start + 10..).unwrap_or_default();
        let in_a_name = after
            .is_some_and(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'/'))
            || tail.starts_with('.') && tail.chars().nth(1).is_some_and(char::is_alphabetic);
        let head = text.get(..start).unwrap_or_default().to_ascii_lowercase();
        let deadline = head
            .split_whitespace()
            .next_back()
            .is_some_and(|word| DEADLINE_WORDS.contains(&word.trim_matches('(')));
        if in_a_name || deadline {
            continue;
        }
        if let Ok(date) = BacklogDate::parse(window) {
            dates.push(date);
        }
    }
    dates
}

fn day_number(date: &BacklogDate) -> Option<i64> {
    let mut parts = date
        .as_str()
        .split('-')
        .map(|part| part.parse::<i64>().ok());
    let (year, month, day) = (parts.next()??, parts.next()??, parts.next()??);
    Some(days_from_civil(year, month, day))
}

fn clause_from(text: &str, at: usize) -> String {
    let rest = text.get(at..).unwrap_or_default();
    let clause = rest.split(['.', ';', '\n']).next().unwrap_or_default();
    clause.trim().chars().take(CLAUSE_CHARS).collect()
}

#[cfg(test)]
#[expect(
    clippy::expect_used,
    reason = "tests fail loudly on an unexpected error"
)]
mod tests {
    use super::*;
    use crate::backlog::BacklogDraft;

    fn date(text: &str) -> BacklogDate {
        BacklogDate::parse(text).expect("a test date")
    }

    fn item(id: i64, project: &str, text: &str) -> BacklogItem {
        BacklogItem {
            id,
            position: id,
            task: None,
            kind: ItemKind::Item,
            parent: None,
            deps: Vec::new(),
            uninstalled_deps: Vec::new(),
            go_at: None,
            results_read_at: None,
            title: String::new(),
            draft: BacklogDraft {
                project: project.to_owned(),
                section: None,
                text: text.to_owned(),
                notes: Vec::new(),
                status: BacklogStatus::Backlog,
                owner: BacklogOwner::Agent,
                added: Some(date("2026-11-29")),
                not_before: None,
                due: None,
                done_on: None,
                done_note: None,
            },
        }
    }

    fn done(id: i64, text: &str) -> BacklogItem {
        let mut done = item(id, "headwork", text);
        done.draft.status = BacklogStatus::Done;
        done
    }

    fn projects() -> Vec<String> {
        ["me-sim", "me-studio", "headwork", "claude-config"]
            .iter()
            .map(|name| (*name).to_owned())
            .collect()
    }

    fn run(open: &[BacklogItem], done: &[BacklogItem], prs: &[MergedPr]) -> Vec<Finding> {
        let today = date("2026-11-30");
        refine(&RefineFacts {
            today: &today,
            stale_days: DEFAULT_STALE_DAYS,
            open,
            done,
            prs,
            projects: &projects(),
        })
    }

    fn kinds(findings: &[Finding], id: i64) -> Vec<RefineKind> {
        findings
            .iter()
            .filter(|finding| finding.item == id)
            .map(|finding| finding.kind)
            .collect()
    }

    #[test]
    fn a_done_item_that_ends_another_names_it_delivered() {
        let open = [
            item(288, "headwork", "a review stuck in asking"),
            item(291, "headwork", "brief-cited disputes accepted"),
        ];
        let done = [done(290, "settle disputes; this also ends #288 and #291.")];
        let findings = run(&open, &done, &[]);
        assert_eq!(kinds(&findings, 288), [RefineKind::DeliveredUnlinked]);
        assert_eq!(kinds(&findings, 291), [RefineKind::DeliveredUnlinked]);
        assert!(findings.iter().all(|finding| !finding.safe));
    }

    #[test]
    fn a_merged_pull_request_names_an_item_it_was_not_linked_to() {
        let open = [item(274, "headwork", "rustdoc in check.sh --quick")];
        let pr = MergedPr {
            url: "https://github.com/Ivan091/headwork/pull/141".to_owned(),
            text: "feat: rustdoc\n\n(backlog #273, #274)".to_owned(),
        };
        let findings = run(&open, &[], &[pr]);
        assert_eq!(kinds(&findings, 274), [RefineKind::DeliveredUnlinked]);
        assert!(findings[0].evidence.contains("pull/141"));
    }

    #[test]
    fn an_item_a_live_task_holds_is_never_delivered_unlinked() {
        let mut held = item(274, "headwork", "rustdoc");
        held.task = Some(LinkedTask {
            id: 1,
            name: "headwork-rustdoc".to_owned(),
            state: crate::TaskState::Working,
        });
        let pr = MergedPr {
            url: "u".to_owned(),
            text: "backlog #274".to_owned(),
        };
        assert_eq!(run(&[held], &[], &[pr]).len(), 0, "no finding");
    }

    #[test]
    fn interim_until_a_done_item_is_superseded() {
        let open = [item(
            294,
            "headwork",
            "make the #270 fallback run here. Interim until #290 lands",
        )];
        let findings = run(&open, &[done(290, "x")], &[]);
        assert_eq!(kinds(&findings, 294), [RefineKind::SupersededByText]);
        assert_eq!(
            findings[0].change,
            Change::Cancel {
                reason: "superseded by #290".to_owned()
            }
        );
        assert!(run(&open, &[], &[]).is_empty(), "until an item still open");
    }

    #[test]
    fn a_date_in_the_text_is_safe_to_copy_into_not_before() {
        let mut open = [
            item(152, "headwork", "re-check GPU resets around 2026-11-30"),
            item(98, "claude-config", "compare slots around 2026-11-30"),
        ];
        open[1].draft.owner = BacklogOwner::Agent;
        let findings = run(&open, &[], &[]);
        assert_eq!(kinds(&findings, 152), [RefineKind::DateInText]);
        assert_eq!(
            findings[0].change,
            Change::SetNotBefore {
                date: date("2026-11-30")
            }
        );
        assert!(findings[0].safe);
        let mut set = item(5, "headwork", "do it on 2026-12-02");
        set.draft.due = Some(date("2026-12-02"));
        assert_eq!(run(&[set], &[], &[]).len(), 0, "no finding");
    }

    #[test]
    fn waiting_in_the_text_blocks_for_a_decision_or_an_event() {
        let open = [
            item(
                38,
                "headwork",
                "W3 sac-next-directions: needs the user's SAC goal and budget",
            ),
            item(
                13,
                "me-sim",
                "upload the next clip, waiting for the user's clip",
            ),
            item(11, "me-sim", "TikTok upload in late November 2026"),
            item(30, "me-sim", "render the demo when the new scene exists"),
        ];
        let findings = run(&open, &[], &[]);
        let reason = |id: i64| match &findings.iter().find(|f| f.item == id).map(|f| &f.change) {
            Some(Change::Block { reason, .. }) => Some(*reason),
            _ => None,
        };
        assert_eq!(reason(38), Some(BlockReason::Decision));
        assert_eq!(reason(13), Some(BlockReason::Event));
        assert_eq!(reason(11), Some(BlockReason::Event));
        assert_eq!(reason(30), Some(BlockReason::Event));
        assert!(findings.iter().all(|finding| finding.safe));
    }

    #[test]
    fn waiting_only_counts_for_a_plain_backlog_item_of_the_agent() {
        let mut blocked = item(1, "headwork", "waiting for the user's call");
        blocked.draft.status = BacklogStatus::Blocked(crate::backlog::Block {
            reason: BlockReason::Decision,
            note: None,
            before: crate::backlog::ReturnTo::Backlog,
        });
        let mut yours = item(2, "headwork", "waiting for the user's call");
        yours.draft.owner = BacklogOwner::User;
        assert_eq!(run(&[blocked, yours], &[], &[]).len(), 0, "no finding");
    }

    #[test]
    fn a_done_dependency_with_its_own_condition_is_proposed_blocked() {
        let mut open = item(
            284,
            "headwork",
            "morning review M4: build only if overnight held sessions cost something",
        );
        open.deps = vec![281];
        let findings = run(&[open], &[done(281, "x")], &[]);
        assert_eq!(kinds(&findings, 284), [RefineKind::DepDoneWithCondition]);
        assert!(!findings[0].safe);
        let mut waiting = item(285, "headwork", "build only if it costs");
        waiting.deps = vec![999];
        assert_eq!(
            run(&[waiting], &[done(281, "x")], &[]).len(),
            0,
            "no finding"
        );
    }

    #[test]
    fn an_old_untouched_item_is_stale() {
        let mut old = item(10, "me-sim", "full-length Reels later");
        old.draft.added = Some(date("2026-11-01"));
        let mut noted = item(11, "me-sim", "another");
        noted.draft.added = Some(date("2026-11-01"));
        noted.draft.notes = vec!["a note".to_owned()];
        let fresh = item(12, "me-sim", "fresh");
        let findings = run(&[old, noted, fresh], &[], &[]);
        assert_eq!(kinds(&findings, 10), [RefineKind::StaleAge]);
        assert_eq!(kinds(&findings, 11).len(), 0, "no finding");
        assert_eq!(kinds(&findings, 12).len(), 0, "no finding");
    }

    #[test]
    fn three_items_of_one_source_without_an_epic_are_a_group() {
        let mut open: Vec<BacklogItem> = (297..=305)
            .map(|id| item(id, "headwork", "P: fix a stuck agent. Source: notes/stuck-agents-analysis-2026-11-30.md, section 4"))
            .collect();
        open[0].parent = Some(300);
        open.push(item(310, "headwork", "other. Source: notes/other.md"));
        open.push(item(311, "headwork", "other. Source: notes/other.md"));
        let findings = run(&open, &[], &[]);
        let groups: Vec<&Finding> = findings
            .iter()
            .filter(|finding| finding.kind == RefineKind::SharedSourceGroup)
            .collect();
        assert_eq!(
            groups.len(),
            1,
            "two items are not a group, and an item in an epic is left out"
        );
        assert_eq!(groups[0].item, 298);
        assert!(matches!(&groups[0].change, Change::Group { items, .. } if items.len() == 8));
    }

    #[test]
    fn an_item_that_names_only_another_project_is_in_the_wrong_one() {
        let open = [
            item(
                262,
                "me-sim",
                "narrower render lock: the me-studio release lock holds too long",
            ),
            item(263, "me-sim", "me-sim engine uses the me-studio ledger"),
            item(264, "me-sim", "a note on me-sim-site"),
        ];
        let findings = run(&open, &[], &[]);
        assert_eq!(kinds(&findings, 262), [RefineKind::ProjectMismatch]);
        assert_eq!(
            findings[0].change,
            Change::MoveProject {
                to: "me-studio".to_owned()
            }
        );
        assert_eq!(kinds(&findings, 263).len(), 0, "no finding");
        assert_eq!(kinds(&findings, 264).len(), 0, "no finding");
    }

    #[test]
    fn a_child_of_an_epic_in_its_own_project_is_not_in_the_wrong_one() {
        let text = "me-sim scene lock for the analysis runner";
        let mut epic = item(223, "headwork", "the runner epic");
        epic.kind = ItemKind::Epic;
        let mut other_epic = item(224, "me-sim", "the me-sim epic");
        other_epic.kind = ItemKind::Epic;
        let mut same = item(381, "headwork", text);
        same.parent = Some(223);
        let orphan = item(382, "headwork", text);
        let mut foreign = item(383, "headwork", text);
        foreign.parent = Some(224);
        let mut unknown = item(384, "headwork", text);
        unknown.parent = Some(999);
        let findings = run(
            &[epic, other_epic, same, orphan, foreign, unknown],
            &[],
            &[],
        );
        assert_eq!(kinds(&findings, 381).len(), 0, "no finding");
        assert_eq!(kinds(&findings, 382), [RefineKind::ProjectMismatch]);
        assert_eq!(kinds(&findings, 383), [RefineKind::ProjectMismatch]);
        assert_eq!(kinds(&findings, 384), [RefineKind::ProjectMismatch]);
    }

    #[test]
    fn a_date_on_or_before_the_day_it_was_added_is_not_a_not_before() {
        let text = "User request, 2026-12-08: retire the old runner";
        let mut same_day = item(519, "headwork", text);
        same_day.draft.added = Some(date("2026-12-08"));
        let mut day_before = item(520, "headwork", text);
        day_before.draft.added = Some(date("2026-12-07"));
        let mut between = item(
            521,
            "headwork",
            "since 2026-11-01 the lock fails; recheck 2026-12-20",
        );
        between.draft.added = Some(date("2026-12-01"));
        let findings = run(&[same_day, day_before, between], &[], &[]);
        assert_eq!(kinds(&findings, 519).len(), 0, "no finding");
        assert_eq!(kinds(&findings, 520), [RefineKind::DateInText]);
        let finding = findings
            .iter()
            .find(|finding| finding.item == 521)
            .expect("a finding for 521");
        assert_eq!(
            finding.change,
            Change::SetNotBefore {
                date: date("2026-12-20")
            }
        );
    }

    #[test]
    fn done_items_and_epics_get_no_finding() {
        let finished = done(5, "waiting for the user, around 2026-11-30, ends #6");
        let mut epic = item(7, "headwork", "epic waiting for the user around 2026-11-30");
        epic.kind = ItemKind::Epic;
        assert_eq!(run(&[epic], &[finished], &[]).len(), 0, "no finding");
    }

    #[test]
    fn deadlines_file_names_and_look_alike_words_are_not_read_as_dates_or_waits() {
        let open = [
            item(1, "headwork", "ship it before 2026-12-05"),
            item(
                2,
                "headwork",
                "see notes/analysis-2026-11-30.md for the plan",
            ),
            item(3, "headwork", "the form needs the username field"),
            item(4, "headwork", "it happened late. March was quiet"),
            item(5, "headwork", "report due 2026-12-05"),
        ];
        assert_eq!(run(&open, &[], &[]).len(), 0, "no finding");
    }

    #[test]
    fn only_the_dates_and_the_waits_are_safe() {
        for kind in RefineKind::ALL {
            let safe = matches!(kind, RefineKind::DateInText | RefineKind::WaitsInText);
            assert_eq!(kind.is_safe(), safe, "{kind}");
        }
    }
}
