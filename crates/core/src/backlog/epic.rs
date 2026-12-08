//! The analyzer (`docs/backlog.md`, section 15): the slug of its task, the name of its plan file and the brief it starts
//! from, and the brief of an analyzed item's task; and the epic runner (`docs/backlog.md`, section 13): the slug and
//! brief of a child's task, the re-plan child's brief, and [`epic_step`], the decision what one epic does in one pass.
//!
//! Pure: the binary reads the epic from the store, writes the brief to a file and spawns the task.

use std::fmt::Write as _;

use crate::backlog::{BacklogDate, BacklogStatus, Block, BlockReason, ReturnTo};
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

/// The slug of item `id`'s analyzer task (`backlog analyze`): `idea-<id>-<short slug of the text>`, or `idea-<id>` when
/// the text gives no word.
#[must_use]
pub fn analysis_slug(id: i64, text: &str) -> String {
    match short_slug(text) {
        short if short.is_empty() => format!("idea-{id}"),
        short => format!("idea-{id}-{short}"),
    }
}

/// The slug of the task a start spawns for analyzed item `id` from its stored plan: `item-<id>-<short slug of the text>`,
/// or `item-<id>` when the text gives no word.
#[must_use]
pub fn item_slug(id: i64, text: &str) -> String {
    match short_slug(text) {
        short if short.is_empty() => format!("item-{id}"),
        short => format!("item-{id}-{short}"),
    }
}

/// The file name of an epic's plan notes (under `epics/`) or an item's analysis (under `ideas/`), below the first
/// `[hooks] brief_writable` root: `<id>-<short slug>.md`, or `<id>.md`.
#[must_use]
pub fn plan_file_name(id: i64, text: &str) -> String {
    match short_slug(text) {
        short if short.is_empty() => format!("{id}.md"),
        short => format!("{id}-{short}.md"),
    }
}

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
    /// Whether the plan file lies under a notes root, where the analyzer commits and pushes it; false for the home-local
    /// file, which is never committed.
    pub exported: bool,
    /// The fixed sections of an earlier analysis (`crate::backlog::previous_digest`, `crate::backlog::meta_digest`), for a
    /// re-analysis.
    pub previous: Option<&'a str>,
}

/// The brief of item `brief.id`'s analyzer (`docs/backlog.md`, section 15).
///
/// A `Goal:` line, the item's text and notes, the previous analysis and the user's words when given, the plan file's
/// headings, the `analysis_*` tools for each verdict, the grill (the user's questions and the `Go` ask), how to finish, the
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
        exported,
        previous,
    } = *brief;
    let mut out = format!(
        "Goal: Analyze backlog item #{id} ({project}): {text}\n\n\
         You analyze backlog item #{id} of project {project}. This is analysis only: read the code and the docs read only, \
         change nothing in the repository, and write the analysis to the plan file named on the `Writes:` line. \
         Call `item_show` on #{id} first: the ticket holds its earlier reports, plans and decisions.\n\n\
         ## The item\n\n#{id} {text}\n"
    );
    if !notes.is_empty() {
        out.push('\n');
        for line in notes {
            let _infallible = writeln!(out, "- {line}");
        }
    }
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
         made it), `## Questions` (at most 5 left open for later), `## Answers` (the user's answers at your grill, which \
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
         Before `analysis_finish`, grill the user: send the draft plan file with `SendUserFile`, then ask your open \
         questions in batched `AskUserQuestion` rounds (at most 4 questions of up to 4 options per ask, follow-ups until \
         none remain), each ask after its own `PushNotification`, and end with one single-select question headed exactly \
         `Go` with the options `Go`, `Park` and `Drop`, the one you recommend marked ` (Recommended)` (asked alone when \
         you have no questions). On a `reject` verdict recommend Drop, or Park, never Go. headwork records the answers \
         and the pick.\n\n\
         Then call `analysis_finish` (summary, verdict, estimate, at most 5 questions left for later): it writes the fixed \
         headings and acts on the pick: Go starts the item (a plain item's task spawned from its plan, an epic's runner \
         once you close; refused with verdict `reject`), Park puts it back in the backlog, Drop cancels it (an epic with \
         its open children). {after}, send the orchestrator one line, then finish with `done` (refused before \
         `analysis_finish`). No `Backlog` ask, no `Close` ask.\n\nProject: {project}\n\n\
         Writes: {plan_path}\n",
        after = if exported {
            "Commit and push the plan file, send the finished plan file again with `SendUserFile`"
        } else {
            "The plan file lies in headwork's home and is never committed: send the finished plan file again with \
             `SendUserFile` and push nothing"
        }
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

/// The slug of the task of child `child` of epic `epic`: `e<epic>-<child>-<short slug of the text>`, or `e<epic>-<child>`
/// when the text gives no word.
#[must_use]
pub fn child_slug(epic: i64, child: i64, text: &str) -> String {
    match short_slug(text) {
        short if short.is_empty() => format!("e{epic}-{child}"),
        short => format!("e{epic}-{child}-{short}"),
    }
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
    /// Whether it is of a project other than the epic's: it runs on its own repository's default branch, outside the epic's
    /// integration branch and its merge hold.
    pub foreign: bool,
    /// The id of the `backlog-moved` event into its current block, when blocked.
    pub block_event: Option<i64>,
    /// Whether its current block already caused a re-plan.
    pub block_replanned: bool,
    /// Whether it is already counted toward `max_replans`: a re-plan a trigger added, or an explore child already
    /// claimed once.
    pub replan_counted: bool,
    /// The items it depends on, with how far each got.
    pub deps: Vec<ChildDep>,
}

/// One dependency of an epic's child, as the runner sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildDep {
    /// The item depended on.
    pub item: i64,
    /// Whether it is done.
    pub done: bool,
    /// Whether it is a child of the same epic as the item that depends on it.
    pub in_epic: bool,
    /// Whether its code is on the default branch, when it is a dependency outside the epic: it is not a child of another
    /// epic that has an integration branch and is not done yet. Not read for a dependency in the epic.
    pub on_default: bool,
    /// Its task's branch when its code is done but the item is not: in progress, its live task in review with an open
    /// pull request and no failed gate run as its newest (`docs/decisions/2026-11-29-epic-integration-branch.md`, point 4).
    pub code_done: Option<String>,
}

impl ChildDep {
    /// Whether it is a done dependency outside the epic whose code is on the default branch: the epic branch must take the
    /// default branch before a part that depends on it starts. The only place that decides "outside the epic" and "on the
    /// default branch" for a dependency.
    #[must_use]
    pub const fn reached_default(&self) -> bool {
        self.done && !self.in_epic && self.on_default
    }

    /// Whether it is a done dependency outside the epic whose code is not on the default branch yet: it is a child of
    /// another epic's integration branch that has not merged. A part that depends on it waits.
    #[must_use]
    pub const fn waits_for_default(&self) -> bool {
        self.done && !self.in_epic && !self.on_default
    }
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
    /// Whether the epic may run on an integration branch: `[epics] integration` is on and its project takes it
    /// ([`crate::config::takes_integration`]).
    pub integration: bool,
    /// The epic's integration branch, once created.
    pub branch: Option<String>,
    /// The integration child, once added with the epic's branch.
    pub integration_item: Option<i64>,
    /// Whether the newest child that is not the integration child is a done `explore` child that was a "plan complete?"
    /// re-plan (it answered no block): the plan was checked after its last stage.
    pub plan_confirmed: bool,
}

/// What the look for a pull request from an epic branch found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrLookup {
    /// No look was made: a live task already holds the child back, or the project's `origin` is not on GitHub, so there is
    /// no pull request to find.
    Skipped,
    /// The host answered: no open pull request has the branch as its head.
    NoPr,
    /// The host answered: this open pull request (its URL) has the branch as its head.
    Open(String),
    /// The host could not answer (no `gh`, not signed in, no network): what it said.
    Failed(String),
}

/// What decides whether the integration child of an epic may start now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntegrationStartFacts {
    /// The epic's integration branch.
    pub branch: String,
    /// The live tasks working on the branch (a worktree on it, or a base for the epic), each by name.
    pub live_tasks: Vec<String>,
    /// What the look for an open pull request whose head is the branch found.
    pub pr: PrLookup,
}

/// Why the integration child of an epic may not start now, when it may not: another integrator is already at work, or
/// nobody can tell.
///
/// A live task works on the epic branch, an open pull request has it as its head, or the host could not say whether one
/// does (the start fails closed); `None` when the way is clear. The one rule the runner and a hand start share
/// (`docs/decisions/2026-11-30-integration-child-from-the-start.md`).
#[must_use]
pub fn integration_start_hold(facts: &IntegrationStartFacts) -> Option<String> {
    if !facts.live_tasks.is_empty() {
        return Some(format!(
            "task {} is live on the epic branch `{}`: a second integrator would merge it twice",
            facts.live_tasks.join(", "),
            facts.branch
        ));
    }
    match &facts.pr {
        PrLookup::Skipped | PrLookup::NoPr => None,
        PrLookup::Open(url) => Some(format!(
            "pull request {url} is open from the epic branch `{}`: a second integrator would merge it twice",
            facts.branch
        )),
        PrLookup::Failed(why) => Some(format!(
            "could not tell whether a pull request is open from the epic branch `{}`: {why}; the integration child starts \
             once the host answers",
            facts.branch
        )),
    }
}

/// Whether the remote URL `url` is on GitHub.
///
/// The URL is `https://host/owner/name`, `ssh://git@host/owner/name` or `git@host:owner/name`; the host is `github.com` or
/// a GitHub Enterprise one named `github.<domain>`. Only such a remote has pull requests to look for.
#[must_use]
pub fn is_github_origin(url: &str) -> bool {
    let url = url.trim();
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', ':']).next().unwrap_or_default();
    let host = authority
        .rsplit('@')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    host == "github.com" || host.starts_with("github.")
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
        /// The children to start: the ready ones first, then the early ones.
        starts: Vec<Start>,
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
    /// The epic has had `max_replans` re-plans: block it for the user's decision instead.
    Churn {
        /// The counted re-plans.
        replans: u32,
    },
    /// The integration child is done and no other child is open: the epic is merged into the default branch, and the
    /// runner finishes it instead of asking for a re-plan.
    Finish,
}

/// One child the runner starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Start {
    /// The child.
    pub child: i64,
    /// For an early start, the dependency it starts on and that dependency's branch, its base.
    pub early_on: Option<(i64, String)>,
}

impl Start {
    /// A start of a child whose dependencies are all done.
    #[must_use]
    pub const fn ready(child: i64) -> Self {
        Self {
            child,
            early_on: None,
        }
    }
}

/// The block note of an epic whose due re-plan could never start: `re-plan cannot start: <reason>`, one line.
#[must_use]
pub fn replan_stuck_note(reason: &str) -> String {
    block_note_from_error(&format!("re-plan cannot start: {reason}"))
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

/// The dependency child `child` may start on early, with its branch, if it may
/// (`docs/decisions/2026-11-29-epic-integration-branch.md`, point 4).
///
/// The epic takes an integration branch; the child is neither `explore` nor the integration child, an agent's, past
/// `not_before`, with no refusal, blocked `depends` from the backlog; and every dependency is done but exactly one, which
/// is code-done. A child with any dependency outside its epic never starts early: it starts from the epic branch once its
/// in-epic dependencies are done.
#[must_use]
pub fn early_ready(child: &EpicChild, facts: &EpicFacts) -> Option<(i64, String)> {
    let blocked_on_deps = matches!(
        child.status,
        BacklogStatus::Blocked(Block {
            reason: BlockReason::Depends,
            before: ReturnTo::Backlog,
            ..
        })
    );
    let eligible = facts.integration
        && !child.explore
        && facts.integration_item != Some(child.id)
        && child.agent
        && !child.foreign
        && child.skip.is_none()
        && child
            .not_before
            .as_ref()
            .is_none_or(|from| from <= &facts.today)
        && blocked_on_deps
        && child.deps.iter().all(|dep| dep.in_epic);
    if !eligible {
        return None;
    }
    let mut waiting = child.deps.iter().filter(|dep| !dep.done);
    let only = waiting.next()?;
    if waiting.next().is_some() {
        return None;
    }
    only.code_done
        .as_ref()
        .map(|branch| (only.item, branch.clone()))
}

/// Whether the integration child is done and no other child is open: the epic is merged and done.
#[must_use]
fn integrated(facts: &EpicFacts) -> bool {
    let Some(item) = facts.integration_item else {
        return false;
    };
    let mut found = false;
    for child in &facts.children {
        if child.id == item {
            if child.status != BacklogStatus::Done {
                return false;
            }
            found = true;
        } else if child.status.is_open() {
            return false;
        }
    }
    found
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
            matches!(
                block.reason,
                BlockReason::TaskLost | BlockReason::Partial | BlockReason::DepCancelled
            )
            .then(|| ReplanCause {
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
    let unstarted = unstarted_integration(facts);
    let open = facts
        .children
        .iter()
        .filter(|child| Some(child.id) != unstarted)
        .any(|child| child.status.is_open());
    if open || (unstarted.is_some() && plan_checked(facts)) {
        return None;
    }
    Some(ReplanTrigger::PlanComplete)
}

/// The integration child while it has not started: in the backlog, or blocked for its dependencies. It waits for the end of
/// the plan, so it does not count as an open child for the "plan complete?" re-plan.
#[must_use]
fn unstarted_integration(facts: &EpicFacts) -> Option<i64> {
    let item = facts.integration_item?;
    facts
        .children
        .iter()
        .find(|child| child.id == item)
        .filter(|child| {
            matches!(
                child.status,
                BacklogStatus::Backlog
                    | BacklogStatus::Blocked(Block {
                        reason: BlockReason::Depends,
                        ..
                    })
            )
        })
        .map(|child| child.id)
}

/// Whether the plan was checked after its last stage ([`EpicFacts::plan_confirmed`]): a block re-plan that is done does not
/// confirm it, and a stage added after the "plan complete?" re-plan makes it stale.
#[must_use]
const fn plan_checked(facts: &EpicFacts) -> bool {
    facts.plan_confirmed
}

/// Why a ready part of an integration epic waits: a dependency of it outside the epic is done but its code is not on the
/// default branch yet ([`ChildDep::waits_for_default`]).
#[must_use]
pub fn waits_reason(child: &EpicChild, facts: &EpicFacts) -> Option<String> {
    if !facts.integration
        || child.explore
        || child.foreign
        || facts.integration_item == Some(child.id)
    {
        return None;
    }
    child
        .deps
        .iter()
        .find(|dep| dep.waits_for_default())
        .map(|dep| format!("waits for #{} to reach the default branch", dep.item))
}

/// The runner's decision for one epic in progress (`docs/backlog.md`, section 13).
///
/// A live explorer, or an explore child in progress (claimed, its task perhaps not created yet), holds everything.
/// Otherwise, with no explore child that can start ([`holds_triggers`]), a child blocked `task_lost`, `partial` or
/// `dep_cancelled` whose block caused no re-plan yet (an explore child too), else no open child at all, triggers a
/// re-plan, or the churn block once `max_replans` re-plans are counted. Without a trigger, ready children start: in the
/// backlog (so every dependency is done), owned by an agent, past `not_before`, with no refusal (`skip`). A ready
/// explore child starts alone, unless it is not counted yet and `max_replans` re-plans are: then the epic churns
/// instead, so a chain of planned explorers is capped too; other children start while fewer than `max_parallel` non-explore children are in
/// progress, and never more than `room`. In an integration epic, children ready early ([`early_ready`]) start after the
/// ready ones under the same counts, and a done integration child with no other child open finishes the epic
/// ([`EpicStep::Finish`]) before any trigger is looked at.
#[must_use]
pub fn epic_step(facts: &EpicFacts, limits: &EpicLimits) -> EpicStep {
    if facts.explorer_live || facts.children.iter().any(holds_epic) {
        return EpicStep::Hold;
    }
    if integrated(facts) {
        return EpicStep::Finish;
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
            match child.skip.clone().or_else(|| waits_reason(child, facts)) {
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
            vec![Start::ready(explore.id)]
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
    let early: Vec<Start> = facts
        .children
        .iter()
        .filter(|_| limits.max_parallel != 1)
        .filter_map(|child| {
            early_ready(child, facts).map(|on| Start {
                child: child.id,
                early_on: Some(on),
            })
        })
        .collect();
    let wanted = (ready.len() + early.len()).min(free);
    let starts: Vec<Start> = ready
        .iter()
        .map(|child| Start::ready(child.id))
        .chain(early)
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
