//! The analyzer (`docs/backlog.md`, section 15): the slug of its task, the name of its plan file and the brief it starts
//! from, and the brief of an analyzed item's task; and the epic runner (`docs/backlog.md`, section 13): the slug and
//! brief of a child's task, the re-plan child's brief, and [`epic_step`], the decision what one epic does in one pass.
//!
//! Pure: the binary reads the epic from the store, writes the brief to a file and spawns the task.

use std::fmt::Write as _;

use crate::backlog::{BacklogDate, BacklogStatus, BlockReason};
use crate::guard::grants::brief_writes;

/// How many characters of the epic's text the short slug keeps.
const SHORT_CHARS: usize = 24;

/// How many words of the epic's text the short slug keeps.
const SHORT_WORDS: usize = 4;

/// The first words of `text` in kebab case: ASCII letters and digits, lower case, at most four words and 24 characters,
/// never ending in a hyphen; empty when the text has no such word.
#[must_use]
pub fn short_slug(text: &str) -> String {
    let mut out = String::new();
    let words = text
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .take(SHORT_WORDS);
    for word in words {
        let word = word.to_ascii_lowercase();
        let extra = usize::from(!out.is_empty());
        if out.len() + extra + word.len() > SHORT_CHARS {
            if out.is_empty() {
                out.extend(word.chars().take(SHORT_CHARS));
            }
            break;
        }
        if extra == 1 {
            out.push('-');
        }
        out.push_str(&word);
    }
    out
}

/// How many characters the words of a topic slug keep.
const TOPIC_CHARS: usize = 32;

/// How many words a topic slug keeps.
const TOPIC_WORDS: usize = 4;

/// The words a topic slug drops: filler, then the analysis boilerplate. A tunable heuristic
/// (`docs/decisions/2026-12-15-topic-names.md`); content verbs such as `fix`, `add` and `run` stay.
const TOPIC_STOP_WORDS: [&str; 32] = [
    "a", "an", "the", "to", "of", "for", "on", "by", "with", "and", "or", "is", "are", "be", "it",
    "its", "this", "that", "we", "do", "does", "need", "make", "possible", "whether", "should",
    "can", "analysis", "analyze", "explore", "read", "only",
];

/// The topic words of an item in kebab case, from its `title` (else the title derived from its `text`).
///
/// ASCII letters and digits in lower case, without filler, analysis boilerplate (`idea` too) or the words of the `project`
/// name, at most four words and 32 characters, cut at a word (one longer word is cut to 32). When nothing is left,
/// [`short_slug`] of the text; empty when that is empty too.
#[must_use]
pub fn topic_slug(title: &str, text: &str, project: &str) -> String {
    let source = if title.trim().is_empty() {
        crate::backlog::derive_title(text)
    } else {
        title.to_owned()
    };
    let project_words: Vec<String> = words_of(project).collect();
    let kept = words_of(&source)
        .filter(|word| {
            word != "idea"
                && !TOPIC_STOP_WORDS.contains(&word.as_str())
                && !project_words.contains(word)
        })
        .take(TOPIC_WORDS);
    let mut out = String::new();
    for word in kept {
        let extra = usize::from(!out.is_empty());
        if out.len() + extra + word.len() > TOPIC_CHARS {
            if out.is_empty() {
                out.extend(word.chars().take(TOPIC_CHARS));
            }
            break;
        }
        if extra == 1 {
            out.push('-');
        }
        out.push_str(&word);
    }
    if out.is_empty() {
        short_slug(text)
    } else {
        out
    }
}

fn words_of(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_lowercase)
}

fn with_words(prefix: String, words: &str) -> String {
    if words.is_empty() {
        prefix
    } else {
        format!("{prefix}-{words}")
    }
}

/// The id part of the slug of the task a start spawns for item `id` (`i<id>`), which every [`item_slug`] starts with.
#[must_use]
pub fn item_id_prefix(id: i64) -> String {
    format!("i{id}")
}

/// The id part of the slug of the task a start spawned for item `id` before the `i<id>` marker (`item-<id>`), which live
/// tasks may still carry.
#[must_use]
pub fn legacy_item_id_prefix(id: i64) -> String {
    format!("item-{id}")
}

/// The id part of the slug of the task of child `child` of epic `epic` (`e<epic>-<child>`), which every [`child_slug`]
/// starts with.
#[must_use]
pub fn child_id_prefix(epic: i64, child: i64) -> String {
    format!("e{epic}-{child}")
}

/// The slug of item `id`'s analyzer task (`backlog analyze`): `a<id>-<topic words>` ([`topic_slug`]), or `a<id>`
/// when they are empty.
#[must_use]
pub fn analysis_slug(id: i64, title: &str, text: &str, project: &str) -> String {
    with_words(format!("a{id}"), &topic_slug(title, text, project))
}

/// The slug of the task a start spawns for analyzed item `id` from its stored plan: `i<id>-<topic words>`, or
/// `i<id>` when they are empty.
#[must_use]
pub fn item_slug(id: i64, title: &str, text: &str, project: &str) -> String {
    with_words(item_id_prefix(id), &topic_slug(title, text, project))
}

/// The file name of an epic's plan notes (under `epics/`) or an item's analysis (under `ideas/`), below the first
/// `[hooks] brief_writable` root: `<id>-<topic words>.md`, or `<id>.md`.
#[must_use]
pub fn plan_file_name(id: i64, title: &str, text: &str, project: &str) -> String {
    format!(
        "{}.md",
        with_words(id.to_string(), &topic_slug(title, text, project))
    )
}

/// How the note line of a proposed item starts.
pub const PROPOSED_BY: &str = "Proposed by ";

/// What an analyzer's brief is made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnalysisBrief<'a> {
    /// The item's id.
    pub id: i64,
    /// The item's text.
    pub text: &'a str,
    /// The item's notes, one line each.
    pub notes: &'a [String],
    /// The item's project.
    pub project: &'a str,
    /// Whether the item is an epic: the analyzer then plans its children with the `plan_*` tools.
    pub epic: bool,
    /// The user's words for a re-analysis, quoted in the brief.
    pub note: Option<&'a str>,
    /// The plan file, on the brief's `Writes:` line.
    pub plan_path: &'a str,
    /// The fixed sections of an earlier analysis (`crate::backlog::previous_digest`, `crate::backlog::meta_digest`), for a
    /// re-analysis.
    pub previous: Option<&'a str>,
}

/// Appends the item's notes and, for a proposed item, the duplicate check its analyzer makes first.
fn push_notes(out: &mut String, notes: &[String]) {
    if !notes.is_empty() {
        out.push('\n');
        for line in notes {
            let _infallible = writeln!(out, "- {line}");
        }
    }
    if notes.iter().any(|line| line.starts_with(PROPOSED_BY)) {
        out.push_str(
            "\nA task proposed this item. Before anything else, search the open backlog (`backlog_list`, `q` words) for the \
             same work: a duplicate gets verdict `reject` naming the other item.\n",
        );
    }
}

/// The brief of item `brief.id`'s analyzer (`docs/backlog.md`, section 15).
///
/// A `Goal:` line, the item's text and notes, the previous analysis and the user's words when given, the plan file's
/// headings, the `analysis_*` tools for each verdict, the scoping questions (no `Go` ask), how to finish, the
/// project and a `Writes:` line naming the plan file.
#[must_use]
pub fn analysis_brief(brief: &AnalysisBrief<'_>) -> String {
    let AnalysisBrief {
        id,
        text,
        notes,
        project,
        epic,
        note,
        plan_path,
        previous,
    } = *brief;
    let mut out = format!(
        "Goal: Analyze backlog item #{id} ({project}): {text}\n\n\
         You analyze backlog item #{id} of project {project}. This is analysis only: read the code and the docs read only, \
         change nothing in the repository, and write the analysis to the plan file named on the `Writes:` line. \
         Call `item_show` on #{id} first: the ticket holds its earlier reports, plans and decisions.\n\n\
         ## The item\n\n#{id} {text}\n"
    );
    push_notes(&mut out, notes);
    match previous {
        Some(digest) => {
            let _infallible = write!(
                out,
                "\n## The previous analysis\n\n\
                 {plan_path} holds an earlier analysis of this item (the digest below is it when the file is gone): read it and \
                 update it instead of starting over. The \
                 item's stored brief, or an epic's children (`plan_list`), are still there: update them, never add them \
                 again. Its fixed sections were:\n\n{}\n",
                digest.trim_end()
            );
        }
        None => out.push_str(
            "\nA previous analysis may already be in the plan file: read it and update it instead of starting over.\n",
        ),
    }
    if let Some(words) = note {
        let title = if previous.is_some() {
            "The user's answers and words"
        } else {
            "The user's words for this analysis"
        };
        let _infallible = write!(out, "\n## {title}\n\n> {words}\n");
    }
    out.push_str(
        "\n## The plan file\n\n\
         `analysis_finish` writes its fixed headings, in this order: `## Summary` (what the item asks for and what you \
         found), `## Verdict` (`single`, `epic: N children` or `reject`), `## Estimate` (the size of the work and how you \
         made it), `## Questions` (at most 5 left open for later), `## Answers` (the user's decisions at your grill, which \
         headwork records). Write your own sections (what and why, the children in order, risks) under other `## ` \
         headings; headwork keeps them.\n\n\
         ## Your verdict\n\n",
    );
    if epic {
        out.push_str(
            "- The item is an epic already: plan its children with `plan_add`, order them with `plan_depend` and check \
             them with `plan_list`, then verdict `epic`. Never call `plan_finish`: the user reviews the plan first.\n",
        );
    } else {
        out.push_str(
            "- One task does it: store its brief with `analysis_brief` (it stands alone as a worker brief: a `Goal:` \
             line, what to change, how to tell it is done; no `Writes:` line; plan `migration` when the task adds a numbered \
             store migration and `scene` when it works on a me-sim scene), then verdict `single`.\n\
             - It takes several tasks: `analysis_split` makes the item an epic, then plan its children with `plan_add`, \
             order them with `plan_depend` and check them with `plan_list`, then verdict `epic`; plan `migration` and \
             `scene` per child as for one task. Never call `plan_finish`: the user reviews the plan first.\n",
        );
    }
    let _infallible = write!(
        out,
        "- Not worth doing: verdict `reject`, and say why in the summary.\n\n\
         ## The grill\n\n\
         Research until you have an opinion and answer your own questions. Then put every open choice to the user as \
         proposals rounds, until none is open: call `proposals` (4 to 10 statements, 1 is the floor for a late round, ordered by how much \
         of the plan a pushback would change; give the round a `problem` (at most 500 characters: what happens today, \
         who or what it affects, \
         why a decision is needed) and each proposal its own `problem`, a `background` with only why the recommended, and 3+ alternatives \
         A, B, C with trade-offs; yes/no \
         needs none; round 1: the variants of the whole approach), print the `report` it returns as it is, send its file with \
         `SendUserFile`, send a `PushNotification`, then ask its `ask_question`, unchanged, in `AskUserQuestion` headed `Proposals` \
         with its options (`Accept all and implement (Recommended)`, `Park`, `Drop`). \
         The user picks one, or replies `3b`, `up to 4` or in words; headwork reads it, and \
         the next `proposals` call carries the open ones and opens with headwork's read-as line. When headwork could not read the words, \
         revise the proposals from them and run the next round. Never ask what you can look up. `Accept all and implement` \
         means call `analysis_finish` now: Go is the default, so there is no `Go` ask. `accept` with nothing left open means finish \
         too. `Park` (not now, keep what we have) or `Drop` (do not do it) is recorded by headwork as the pick, so call \
         `analysis_finish`: the item goes back to the backlog analyzed or is cancelled; any pushback keeps the analysis going. Put \
         the accepted decisions into the `analysis_brief` or the children's briefs (headwork also appends `## Decisions` to a plain \
         item's brief). Send the draft plan file with `SendUserFile` before the first round.\n\n\
         Then call `analysis_finish` (summary, verdict, estimate, at most 5 questions left for later, and a 3 to 6 word \
         `title` when the item's own is long or vague): it writes the fixed \
         headings and starts the item (a plain item's task spawned from its plan, an epic's runner once you close). \
         Pass `park` only when the user explicitly said to park the item (in the item text, a note, the note of \
         `analyze`, or what they typed in your pane), quoting their words: the item then goes back to the backlog, \
         analyzed. A `reject` verdict stays in Review for the user. Drop is the user's (`backlog cancel`), never yours. \
         The plan file lies in headwork's home and is never committed: send the finished plan file \
         again with `SendUserFile` and push nothing, then finish with `done` (refused before `analysis_finish`). No \
         `Backlog` ask, no `Close` ask.\n\nProject: {project}\n\n\
         Writes: {plan_path}\n"
    );
    out
}

/// What the brief of an analyzed item's task is made of, when its stored plan holds no brief.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemBrief<'a> {
    /// The item's id.
    pub id: i64,
    /// The item's text.
    pub text: &'a str,
    /// The item's notes, one line each.
    pub notes: &'a [String],
    /// The item's project.
    pub project: &'a str,
    /// The analysis file, when one was exported to a notes root.
    pub analysis: Option<&'a str>,
    /// The id of the `plan` output that holds the analysis on the item's ticket, when there is one.
    pub analysis_output: Option<i64>,
}

/// The brief a start spawns an analyzed plain item's task with when its stored plan has none: a `Goal:` line from its text,
/// where its analysis is, its notes and the project.
#[must_use]
pub fn item_brief(brief: &ItemBrief<'_>) -> String {
    let ItemBrief {
        id,
        text,
        notes,
        project,
        analysis,
        analysis_output,
    } = *brief;
    let mut out = if analysis.is_none() && analysis_output.is_none() {
        format!(
            "Goal: {text}\n\nBacklog item #{id}, started by the user at once, with no analysis made."
        )
    } else {
        format!("Goal: {text}\n\nBacklog item #{id}, started by the user after its analysis.")
    };
    if let Some(path) = analysis {
        let _infallible = write!(
            out,
            " The analysis is in {path}: read it first (read only), it is what the user approved."
        );
    } else if let Some(output) = analysis_output {
        let _infallible = write!(
            out,
            " The analysis is the `plan` output #{output} on its ticket (`item_show` on #{id}): read it first, it is what the \
             user approved."
        );
    }
    out.push('\n');
    if !notes.is_empty() {
        out.push('\n');
        for line in notes {
            let _infallible = writeln!(out, "- {line}");
        }
    }
    let _infallible = write!(out, "\nProject: {project}\n");
    out
}

/// The slug of the task of child `child` of epic `epic`: `e<epic>-<child>-<topic words>`, or `e<epic>-<child>` when they
/// are empty.
#[must_use]
pub fn child_slug(epic: i64, child: i64, title: &str, text: &str, project: &str) -> String {
    with_words(
        child_id_prefix(epic, child),
        &topic_slug(title, text, project),
    )
}

/// What the brief of a child added without one is made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChildBrief<'a> {
    /// The child's id.
    pub id: i64,
    /// The child's text.
    pub text: &'a str,
    /// The child's notes, one line each.
    pub notes: &'a [String],
    /// The epic's id.
    pub epic: i64,
    /// The epic's text.
    pub epic_text: &'a str,
    /// The child's project.
    pub project: &'a str,
}

/// The brief of a child that has no stored one (the user added it with `--parent`): a `Goal:` line from its text, its
/// notes, the epic it belongs to and the project.
#[must_use]
pub fn child_brief(brief: &ChildBrief<'_>) -> String {
    let ChildBrief {
        id,
        text,
        notes,
        epic,
        epic_text,
        project,
    } = *brief;
    let mut out = format!(
        "Goal: {text}\n\nBacklog item #{id}, a child of epic #{epic}: {epic_text}. The epic runner started it once every \
         item it depends on was done.\n"
    );
    if !notes.is_empty() {
        out.push('\n');
        for note in notes {
            let _infallible = writeln!(out, "- {note}");
        }
    }
    let _infallible = write!(out, "\nProject: {project}\n");
    out
}

/// Whether `brief` holds a `Writes:` line as the write grants read one ([`brief_writes`]: any case, a list marker
/// allowed): a planned brief may not, since only the runner chooses a child's grant.
#[must_use]
pub fn holds_writes_line(brief: &str) -> bool {
    !brief_writes(brief).is_empty()
}

/// The brief the runner spawns a child with: no `Writes:` line but the plan file's.
///
/// That is `brief` without its `Writes:` lines ([`brief_writes`] on each line), and, for an explore child, one
/// `Writes:` line naming the epic's plan notes file (`plan`). So no grant comes from an explorer's plan: a child gets the
/// plan file to write when it explores, and nothing otherwise.
#[must_use]
pub fn runner_brief(brief: &str, plan: Option<&str>) -> String {
    let kept: Vec<&str> = brief
        .lines()
        .filter(|line| brief_writes(line).is_empty())
        .collect();
    let body = kept.join("\n");
    plan.map_or_else(
        || format!("{}\n", body.trim_end()),
        |path| format!("{}\n\nWrites: {path}\n", body.trim_end()),
    )
}

/// One child whose block caused a re-plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplanCause {
    /// The child.
    pub child: i64,
    /// Its text.
    pub text: String,
    /// Why it is blocked: `task_lost`, `partial` or `dep_cancelled`.
    pub reason: BlockReason,
    /// The block's note.
    pub note: Option<String>,
    /// The id of the `backlog-moved` event that blocked it; none for a block no event records (an import).
    pub event: Option<i64>,
}

/// Why the runner re-plans an epic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplanTrigger {
    /// Children are blocked for a reason a plan has to answer.
    Blocked(Vec<ReplanCause>),
    /// No child is open: is the plan complete?
    PlanComplete,
}

impl ReplanTrigger {
    /// The reason, one line: `#12 task_lost, #14 partial` or `plan complete?`.
    #[must_use]
    pub fn reason(&self) -> String {
        match self {
            Self::Blocked(causes) => causes
                .iter()
                .map(|cause| format!("#{} {}", cause.child, cause.reason))
                .collect::<Vec<_>>()
                .join(", "),
            Self::PlanComplete => "plan complete?".to_owned(),
        }
    }

    /// The text of the re-plan child: `Re-plan: <reason>`.
    #[must_use]
    pub fn child_text(&self) -> String {
        format!("Re-plan: {}", self.reason())
    }

    /// The causes; empty for [`ReplanTrigger::PlanComplete`].
    #[must_use]
    pub fn causes(&self) -> &[ReplanCause] {
        match self {
            Self::Blocked(causes) => causes,
            Self::PlanComplete => &[],
        }
    }
}

/// What a re-plan child's brief is made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplanBrief<'a> {
    /// The epic's id.
    pub epic: i64,
    /// The epic's text.
    pub epic_text: &'a str,
    /// The epic's project.
    pub project: &'a str,
    /// Why the re-plan runs.
    pub trigger: &'a ReplanTrigger,
    /// The plan notes file, on the brief's `Writes:` line.
    pub plan_path: &'a str,
}

/// The brief of a re-plan child: a `Goal:` line, the reason, each cause with its note, what to do, the project and a
/// `Writes:` line naming the epic's plan notes file.
#[must_use]
pub fn replan_brief(brief: &ReplanBrief<'_>) -> String {
    let ReplanBrief {
        epic,
        epic_text,
        project,
        trigger,
        plan_path,
    } = *brief;
    let why = match trigger {
        ReplanTrigger::Blocked(_) => "children of the epic are blocked",
        ReplanTrigger::PlanComplete => "no child of the epic is open",
    };
    let mut out = format!(
        "Goal: Re-plan epic #{epic}: {reason}\n\n\
         You explore epic #{epic} of project {project} again, read only: {epic_text}. The epic runner started you because \
         {why}. Call `item_show` on #{epic} (its stored plan, reports and decisions) and `plan_list`, then change the plan \
         as your rules say (\"You explore an epic\"): add, edit, order or cancel children, or finish the epic with \
         `plan_finish` when nothing is left to do. Note in the plan file below what you changed and why, then store it \
         on the epic: `item_output_add` with kind `plan` and that path.\n",
        reason = trigger.reason(),
    );
    if !trigger.causes().is_empty() {
        out.push_str("\n## Blocked children\n\n");
        for cause in trigger.causes() {
            let _infallible = match &cause.note {
                Some(note) => writeln!(
                    out,
                    "- #{} {}: {} ({note})",
                    cause.child, cause.text, cause.reason
                ),
                None => writeln!(out, "- #{} {}: {}", cause.child, cause.text, cause.reason),
            };
        }
    }
    let _infallible = write!(out, "\nProject: {project}\n\nWrites: {plan_path}\n");
    out
}

/// One child of an epic, as the runner sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent facts the runner reads, one per condition of a start or a trigger"
)]
pub struct EpicChild {
    /// Its id.
    pub id: i64,
    /// Its text.
    pub text: String,
    /// Where it stands.
    pub status: BacklogStatus,
    /// Whether its task kind is `explore`: a re-plan, or a planned exploration.
    pub explore: bool,
    /// Whether an agent acts on it; a child the user owns is theirs to do.
    pub agent: bool,
    /// The first day it may start.
    pub not_before: Option<BacklogDate>,
    /// Why the runner may not start it, when it may not: its project is not one headwork runs, or its task kind is not one
    /// the runner starts ([`child_kind_refusal`]).
    pub skip: Option<String>,
    /// The id of the `backlog-moved` event into its current block, when blocked.
    pub block_event: Option<i64>,
    /// Whether its current block already caused a re-plan.
    pub block_replanned: bool,
    /// Whether it is already counted toward `max_replans`: a re-plan a trigger added, or an explore child already
    /// claimed once.
    pub replan_counted: bool,
}

/// What the runner knows about one epic in progress.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpicFacts {
    /// The epic's id.
    pub epic: i64,
    /// Whether a live task explores it: one whose `epic_id` is the epic, or the live task linked to the epic itself.
    pub explorer_live: bool,
    /// Its children, in export order.
    pub children: Vec<EpicChild>,
    /// Its re-plans counted since the last churn block (`epic_replans` rows not cleared).
    pub replans: u32,
    /// Why a re-plan child (kind `explore`, the epic's project) could not start, when [`child_refusal`] refuses it:
    /// `explore` main-only in the project, or an `extra_writable` entry covering it.
    pub replan_refusal: Option<String>,
    /// Today.
    pub today: BacklogDate,
}

/// The limits one runner pass works under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EpicLimits {
    /// `[epics] max_parallel`: children of one epic in progress at once, explore children aside; 0 is no limit.
    pub max_parallel: u32,
    /// `[epics] max_replans`: counted re-plans before the epic is blocked for a decision; 0 is no limit.
    pub max_replans: u32,
    /// How many starts the pass still has before it reaches `[watch] many_sessions`; `None` when that is 0 (off).
    pub room: Option<usize>,
}

/// What the runner does with one epic in one pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EpicStep {
    /// An explorer of the epic is live: nothing starts and no re-plan fires until it ends.
    Hold,
    /// Start children, in order.
    Run {
        /// The children to start, in order.
        starts: Vec<i64>,
        /// Ready children the runner may not start, each with why.
        skipped: Vec<(i64, String)>,
        /// Whether a ready child waits for room under `[watch] many_sessions`.
        held: bool,
    },
    /// Add a re-plan child for this trigger and start it.
    Replan(ReplanTrigger),
    /// A re-plan is due but its child could never start ([`EpicFacts::replan_refusal`]): block the epic for the user's
    /// decision with the note [`replan_stuck_note`] instead of adding it.
    ReplanRefused {
        /// Why the re-plan child could not start.
        reason: String,
    },
    /// A re-plan, or a planned exploration, is blocked `task_lost` or `partial`: block the epic for the user's decision
    /// with `note` ([`replan_lost_note`]) instead of re-planning a re-plan.
    ReplanLost {
        /// The explore child that is lost.
        child: i64,
        /// The epic's block note.
        note: String,
    },
    /// The epic has had `max_replans` re-plans: block it for the user's decision instead.
    Churn {
        /// The counted re-plans.
        replans: u32,
    },
}

/// The block note of an epic whose due re-plan could never start: `re-plan cannot start: <reason>`, one line.
#[must_use]
pub fn replan_stuck_note(reason: &str) -> String {
    block_note_from_error(&format!("re-plan cannot start: {reason}"))
}

/// The explore child of an epic that is blocked `task_lost` or `partial`.
///
/// A re-plan, or a planned exploration, that could not run or did not finish. It is never a re-plan cause; it stops the
/// epic for the user. The store's re-plan recheck calls this too.
#[must_use]
pub fn lost_explore_child(children: &[EpicChild]) -> Option<&EpicChild> {
    children.iter().find(|child| {
        child.explore
            && child.status.block().is_some_and(|block| {
                matches!(block.reason, BlockReason::TaskLost | BlockReason::Partial)
            })
    })
}

/// The block note of an epic whose lost explore child stands.
///
/// `re-plan #<child> could not run: <its note>; fix its brief (backlog_edit) and unblock #<child>, or cancel it, then
/// unblock #<epic>`, one line within [`BLOCK_NOTE_CHARS`]; the child's own note is cut first so the fix always fits.
#[must_use]
pub fn replan_lost_note(epic: i64, child: i64, note: Option<&str>) -> String {
    let head = format!("re-plan #{child} could not run: ");
    let tail = format!(
        "; fix its brief (backlog_edit) and unblock #{child}, or cancel it, then unblock #{epic}"
    );
    let room = BLOCK_NOTE_CHARS.saturating_sub(head.chars().count() + tail.chars().count());
    let own: String = block_note_from_error(note.unwrap_or("no note"))
        .chars()
        .take(room)
        .collect();
    block_note_from_error(&format!("{head}{own}{tail}"))
}

/// The task kind of a child whose plan names none.
pub const DEFAULT_CHILD_KIND: &str = "code";

/// Why the runner does not start, and an explorer may not plan, a child: the one rule both share.
///
/// The child is of `project` and task `kind` (its stored kind, [`DEFAULT_CHILD_KIND`] when unset); it is refused for a
/// project headwork does not run, or a kind [`child_kind_refusal`] refuses in that project. A child of any project
/// headwork runs may start, whatever the epic's project. `plan_add`, `plan_edit` and the runner all call it.
#[must_use]
pub fn child_refusal(config: &crate::Config, project: &str, kind: Option<&str>) -> Option<String> {
    let Some(project_config) = crate::ProjectName::new(project)
        .ok()
        .and_then(|name| config.project(&name))
    else {
        return Some(format!("`{project}` is not a project headwork runs"));
    };
    let kind = kind.unwrap_or(DEFAULT_CHILD_KIND);
    child_kind_refusal(
        kind,
        &config.epics.kinds,
        project_config.is_main_only(kind),
        project_config
            .extra_writable
            .iter()
            .any(|entry| entry.applies_to(kind)),
    )
}

/// Why the runner does not start a child of task kind `kind`, if it does not.
///
/// `review` and `silent` never (a reviewer's forced worktree removal, a close without the `Close` ask), nor a kind
/// outside `[epics] kinds` (`allowed`), nor one main-only in the child's project (`main_only`) or among the kinds of its
/// `extra_writable` (`extra_writable`): those widen what a worker may do, and an explorer's plan alone is no go for that.
#[must_use]
pub fn child_kind_refusal(
    kind: &str,
    allowed: &[String],
    main_only: bool,
    extra_writable: bool,
) -> Option<String> {
    if kind == crate::config::REVIEW_KIND || kind == crate::config::SILENT_KIND {
        Some(format!("kind `{kind}` is never started by the epic runner"))
    } else if !allowed.iter().any(|own| own == kind) {
        Some(format!("kind `{kind}` is not in `[epics] kinds`"))
    } else if main_only {
        Some(format!("kind `{kind}` is main-only in the child's project"))
    } else if extra_writable {
        Some(format!(
            "kind `{kind}` gets the project's `extra_writable` paths"
        ))
    } else {
        None
    }
}

/// Whether a child counts against `[epics] max_parallel`: every task kind but `explore`.
#[must_use]
pub const fn counts_against_parallel(child: &EpicChild) -> bool {
    !child.explore
}

/// Whether a child holds the epic's re-plan triggers: an `explore` child that can actually start, or runs.
///
/// That is one in progress, or ready in the backlog (owned by an agent, past `not_before`) with no refusal (`skip`). An
/// explore child that can never start (the user's, refused, not yet due, blocked) holds nothing, and a blocked one's
/// block is a cause like any child's. The store's re-plan recheck calls this too.
#[must_use]
pub fn holds_triggers(child: &EpicChild, today: &BacklogDate) -> bool {
    child.explore
        && (child.status == BacklogStatus::InProgress
            || (ready(child, today) && child.skip.is_none()))
}

/// Whether a child holds the whole epic like a live explorer: an `explore` child in progress, claimed or running, whose
/// task may not exist yet.
#[must_use]
pub fn holds_epic(child: &EpicChild) -> bool {
    child.explore && child.status == BacklogStatus::InProgress
}

#[must_use]
fn ready(child: &EpicChild, today: &BacklogDate) -> bool {
    child.status == BacklogStatus::Backlog
        && child.agent
        && child.not_before.as_ref().is_none_or(|from| from <= today)
}

/// Whether a block note says the spawn was refused for a user-only command the brief names.
///
/// A re-plan cannot answer it: its brief would quote the refused name and be refused the same way, so the child stays
/// blocked for the console to fix its brief or allow the command until its block changes.
#[must_use]
fn is_user_only_refusal(note: Option<&str>) -> bool {
    note.is_some_and(|note| note.contains("a user-only command"))
}

#[must_use]
fn trigger(facts: &EpicFacts) -> Option<ReplanTrigger> {
    let held = facts
        .children
        .iter()
        .any(|child| holds_triggers(child, &facts.today));
    if held {
        return None;
    }
    let causes: Vec<ReplanCause> = facts
        .children
        .iter()
        .filter(|child| !child.block_replanned)
        .filter_map(|child| {
            let block = child.status.block()?;
            if is_user_only_refusal(block.note.as_deref()) {
                return None;
            }
            let cause = match block.reason {
                BlockReason::DepCancelled => true,
                BlockReason::TaskLost | BlockReason::Partial => !child.explore,
                BlockReason::Depends
                | BlockReason::Decision
                | BlockReason::Event
                | BlockReason::Paused
                | BlockReason::DepPaused => false,
            };
            cause.then(|| ReplanCause {
                child: child.id,
                text: child.text.clone(),
                reason: block.reason,
                note: block.note.clone(),
                event: child.block_event,
            })
        })
        .collect();
    if !causes.is_empty() {
        return Some(ReplanTrigger::Blocked(causes));
    }
    if facts.children.iter().any(|child| child.status.is_open()) {
        return None;
    }
    Some(ReplanTrigger::PlanComplete)
}

/// The runner's decision for one epic in progress (`docs/backlog.md`, section 13).
///
/// A live explorer, or an explore child in progress (claimed, its task perhaps not created yet), holds everything.
/// A re-plan or planned exploration blocked `task_lost` or `partial` ([`lost_explore_child`]) stops the epic for the
/// user ([`EpicStep::ReplanLost`]). Otherwise, with no explore child that can start ([`holds_triggers`]), a child blocked
/// `task_lost` or `partial` (not an explore child) or `dep_cancelled` (an explore child too) whose block caused no
/// re-plan yet, else no open child at all, triggers a
/// re-plan, or the churn block once `max_replans` re-plans are counted. Without a trigger, ready children start: in the
/// backlog (so every dependency is done), owned by an agent, past `not_before`, with no refusal (`skip`). A ready
/// explore child starts alone, unless it is not counted yet and `max_replans` re-plans are: then the epic churns
/// instead, so a chain of planned explorers is capped too; other children start while fewer than `max_parallel` non-explore children are in
/// progress, and never more than `room`.
#[must_use]
pub fn epic_step(facts: &EpicFacts, limits: &EpicLimits) -> EpicStep {
    if facts.explorer_live || facts.children.iter().any(holds_epic) {
        return EpicStep::Hold;
    }
    if let Some(child) = lost_explore_child(&facts.children) {
        return EpicStep::ReplanLost {
            child: child.id,
            note: replan_lost_note(
                facts.epic,
                child.id,
                child.status.block().and_then(|block| block.note.as_deref()),
            ),
        };
    }
    if let Some(trigger) = trigger(facts) {
        if let Some(reason) = &facts.replan_refusal {
            drop(trigger);
            return EpicStep::ReplanRefused {
                reason: reason.clone(),
            };
        }
        if limits.max_replans != 0 && facts.replans >= limits.max_replans {
            return EpicStep::Churn {
                replans: facts.replans,
            };
        }
        return EpicStep::Replan(trigger);
    }
    let (ready, skipped): (Vec<&EpicChild>, Vec<(i64, String)>) = {
        let (mut starting, mut skipped) = (Vec::new(), Vec::new());
        for child in facts
            .children
            .iter()
            .filter(|child| ready(child, &facts.today))
        {
            match child.skip.clone() {
                Some(reason) => skipped.push((child.id, reason)),
                None => starting.push(child),
            }
        }
        (starting, skipped)
    };
    let room = limits.room.unwrap_or(usize::MAX);
    if let Some(explore) = ready.iter().find(|child| child.explore) {
        if !explore.replan_counted && limits.max_replans != 0 && facts.replans >= limits.max_replans
        {
            return EpicStep::Churn {
                replans: facts.replans,
            };
        }
        let starts = if room == 0 {
            Vec::new()
        } else {
            vec![explore.id]
        };
        return EpicStep::Run {
            starts,
            skipped,
            held: room == 0,
        };
    }
    let running = facts
        .children
        .iter()
        .filter(|child| counts_against_parallel(child) && child.status == BacklogStatus::InProgress)
        .count();
    let free = if limits.max_parallel == 0 {
        usize::MAX
    } else {
        usize::try_from(limits.max_parallel)
            .unwrap_or(usize::MAX)
            .saturating_sub(running)
    };
    let wanted = ready.len().min(free);
    let starts: Vec<i64> = ready
        .iter()
        .map(|child| child.id)
        .take(wanted.min(room))
        .collect();
    EpicStep::Run {
        held: starts.len() < wanted,
        starts,
        skipped,
    }
}

/// The longest block note [`block_note_from_error`] makes.
pub const BLOCK_NOTE_CHARS: usize = 300;

/// A block note made from an error text: one line (newlines, `[` and `]`, which the status tag cannot hold, become
/// spaces), whitespace runs squeezed to one space, at most [`BLOCK_NOTE_CHARS`] characters.
#[must_use]
pub fn block_note_from_error(text: &str) -> String {
    let flat = text
        .replace(['\n', '\r', '[', ']'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    flat.chars().take(BLOCK_NOTE_CHARS).collect()
}
