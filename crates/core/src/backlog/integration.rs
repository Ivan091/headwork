//! The epic integration branch (`docs/decisions/2026-11-29-epic-integration-branch.md`): the epic branch's name, the
//! merge hold a part's `gh pr merge` waits behind, the integration child's text and brief, and the `## Branch` section of a
//! part's brief.
//!
//! Pure: the store gathers the facts, the guard and the runner act on the answers.

use std::fmt::Write as _;

use crate::backlog::epic::short_slug;
use crate::wait::{CheckBucket, CheckFact};

/// The reason recorded with the integration child's review level, decided by `judged`.
pub const INTEGRATION_REVIEW_REASON: &str = "the epic's integration review";

/// The name of epic `id`'s integration branch: `epic-<id>-<short slug of the text>`, or `epic-<id>` when the text gives
/// no word.
#[must_use]
pub fn epic_branch_name(id: i64, text: &str) -> String {
    match short_slug(text) {
        short if short.is_empty() => format!("epic-{id}"),
        short => format!("epic-{id}-{short}"),
    }
}

/// How far an epic got with its integration branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BranchProgress {
    /// The epic has its branch.
    HasBranch,
    /// No branch, but a part started without one: it keeps running as before.
    StartedWithoutBranch,
    /// No branch and no part started.
    NotStarted,
}

impl BranchProgress {
    /// The progress of an epic with or without `has_branch`, whose parts did or did not start (`started_parts`).
    #[must_use]
    pub const fn of(has_branch: bool, started_parts: bool) -> Self {
        match (has_branch, started_parts) {
            (true, _) => Self::HasBranch,
            (false, true) => Self::StartedWithoutBranch,
            (false, false) => Self::NotStarted,
        }
    }
}

/// What decides whether an epic runs as an integration epic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntegrationFacts {
    /// The epic opted in to an integration branch (`backlog_items.integration`).
    pub opted_in: bool,
    /// The epic's project takes an integration branch ([`crate::config::takes_integration`]).
    pub takes: bool,
    /// How far the epic got with its branch.
    pub progress: BranchProgress,
}

/// Whether an epic runs as an integration epic.
///
/// An epic that has its branch is one whatever its flag (it finishes on it). One without a branch is one only when it opted
/// in, its project takes an integration branch and no non-explore child started yet; an epic whose part started without a
/// branch never becomes one (`docs/decisions/2026-12-10-epics-merge-to-master.md`).
#[must_use]
pub const fn becomes_integration(facts: &IntegrationFacts) -> bool {
    match facts.progress {
        BranchProgress::HasBranch => true,
        BranchProgress::NotStarted => facts.opted_in && facts.takes,
        BranchProgress::StartedWithoutBranch => false,
    }
}

/// The text of epic `epic`'s integration child: `Integrate epic #<epic> into <default branch>`.
#[must_use]
pub fn integration_text(epic: i64, default_branch: &str) -> String {
    format!("Integrate epic #{epic} into {default_branch}")
}

/// What the merge hold of a task of an integration epic is decided from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeFacts {
    /// The task's item.
    pub item: i64,
    /// The item's dependencies that are not done (failed, lost, cancelled, blocked or still in review).
    pub deps_not_done: Vec<i64>,
    /// Whether the task's branch adds a store migration against its base.
    pub adds_migration: bool,
    /// The child that holds the epic's store migration, when one does.
    pub migration_holder: Option<i64>,
    /// Whether the item is the epic's integration child.
    pub integration: bool,
    /// How many children of the epic other than the item are open.
    pub open_children: usize,
    /// How many important review findings of the epic's tasks are unresolved (`open`, `fix-rejected` or `asked`).
    pub open_important_findings: usize,
    /// The checks of the pull request being merged.
    pub checks: MergeChecks,
}

/// What was read of the checks of the pull request a task is about to merge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeChecks {
    /// Not looked up: the command is not a merge.
    NotRead,
    /// The lookup failed; the text says why.
    Unknown(String),
    /// The checks the pull request reports. None reported is no CI for a project without workflows, and a check that has
    /// not registered yet for one with workflows (`expects_ci`).
    Read {
        /// The checks the pull request reports.
        checks: Vec<CheckFact>,
        /// Whether the task's checkout has CI workflows, so a pull request should report checks.
        expects_ci: bool,
    },
}

fn check_names(checks: &[CheckFact], bucket: CheckBucket) -> Vec<&str> {
    checks
        .iter()
        .filter(|check| check.bucket == bucket)
        .map(|check| check.name.as_str())
        .collect()
}

fn checks_hold(item: i64, checks: &MergeChecks) -> Option<String> {
    match checks {
        MergeChecks::NotRead => None,
        MergeChecks::Unknown(error) => Some(format!(
            "#{item} could not read the pull request's checks: {error}"
        )),
        MergeChecks::Read { checks, expects_ci } => {
            if checks.is_empty() && *expects_ci {
                return Some(format!(
                    "no check has reported on #{item}'s pull request yet: wait for CI (`gh pr checks --watch`) before merging"
                ));
            }
            let failed = check_names(checks, CheckBucket::Fail);
            if !failed.is_empty() {
                return Some(format!(
                    "#{item}'s pull request has failing checks ({}): fix them and push, then wait for them \
                     (`gh pr checks --watch`) before merging",
                    failed.join(", ")
                ));
            }
            let pending = check_names(checks, CheckBucket::Pending);
            (!pending.is_empty()).then(|| {
                format!(
                    "#{item}'s pull request has checks still running ({}): wait for them (`gh pr checks --watch`) \
                     before merging",
                    pending.join(", ")
                )
            })
        }
    }
}

/// One run of a command under a gate (`gate-released`): the command line and its exit code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateRun {
    /// The command line that ran under the gate.
    pub command: String,
    /// Its exit code, when the event recorded one.
    pub exit: Option<i64>,
}

impl GateRun {
    /// Whether the command runs `check.sh`, the full or the quick gate: a word of it whose last path segment is `check.sh`.
    #[must_use]
    pub fn runs_check_script(&self) -> bool {
        self.command
            .split_whitespace()
            .any(|word| word.rsplit(['/', '\\']).next() == Some("check.sh"))
    }
}

/// Whether a task's code passed the gate, from its gate runs oldest first.
///
/// Only runs of `check.sh` count, the newest of them must have exited 0, and a task with none counts as passed
/// (`docs/decisions/2026-11-29-epic-integration-branch.md`, point 4). A test run of one crate neither fails nor clears the
/// gate.
#[must_use]
pub fn gate_passed(runs: &[GateRun]) -> bool {
    runs.iter()
        .rfind(|run| run.runs_check_script())
        .is_none_or(|run| run.exit == Some(0))
}

fn ids(items: &[i64]) -> String {
    items
        .iter()
        .map(|id| format!("#{id}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Why `gh pr merge` is refused for a task of an integration epic, if it is: the rule `epic-merge-hold`.
///
/// Checked in order (`docs/decisions/2026-11-29-epic-integration-branch.md`, point 6): a dependency not done, a second
/// store migration (never for the integration child, which renumbers the epic's one), then for the integration child an
/// unresolved important finding or another open child. Last, for parts and the integration child alike, the pull
/// request's checks: a failing or running one holds, an unreadable list holds, none at all holds only when the checkout has CI
/// workflows (CI has not registered its runs yet).
#[must_use]
pub fn merge_hold(facts: &MergeFacts) -> Option<String> {
    if !facts.deps_not_done.is_empty() {
        let noun = if facts.deps_not_done.len() == 1 {
            "dependency"
        } else {
            "dependencies"
        };
        return Some(format!(
            "#{item} waits on its {noun} {deps}, not done yet: merge once they are done",
            item = facts.item,
            deps = ids(&facts.deps_not_done),
        ));
    }
    if facts.adds_migration
        && !facts.integration
        && let Some(holder) = facts
            .migration_holder
            .filter(|holder| *holder != facts.item)
    {
        return Some(format!(
            "#{item} adds a store migration, and the epic's one migration belongs to #{holder}: one store migration per epic",
            item = facts.item,
        ));
    }
    if facts.integration {
        if facts.open_important_findings > 0 {
            return Some(format!(
                "the integration child #{item} waits on {count} unresolved important review finding(s) of the epic's tasks",
                item = facts.item,
                count = facts.open_important_findings,
            ));
        }
        if facts.open_children > 0 {
            return Some(format!(
                "the integration child #{item} waits on {count} other open child(ren) of the epic",
                item = facts.item,
                count = facts.open_children,
            ));
        }
    }
    checks_hold(facts.item, &facts.checks)
}

/// The brief of the integration child of epic `epic`, which merges the epic branch into the default branch in one pull
/// request. It has no `Writes:` line.
#[must_use]
pub fn integration_brief(
    epic: i64,
    epic_text: &str,
    epic_branch: &str,
    default_branch: &str,
) -> String {
    format!(
        "Goal: {goal}\n\n\
         Epic #{epic} ({epic_text}) is done on its integration branch `{epic_branch}`: every part merged into it. You bring \
         the whole epic into `{default_branch}` in one pull request.\n\n\
         ## Branch\n\n\
         - Your branch starts from `origin/{epic_branch}`; nothing is committed on `{epic_branch}` itself.\n\
         - Fetch and merge or rebase onto `origin/{default_branch}`. When the epic adds a store migration whose number \
         `{default_branch}` has taken since, renumber it after the newest migration on `{default_branch}` and fix what \
         counts migrations or the schema version.\n\
         - Run the full gate (not only the quick one) and fix what fails.\n\
         - Open one pull request into `{default_branch}` (`gh pr create --base {default_branch}`), wait for the full CI to \
         pass, then merge it. headwork refuses the merge while an important review finding of any task of the epic is \
         unresolved or another child of the epic is open.\n",
        goal = integration_text(epic, default_branch),
    )
}

/// The `## Branch` section of a part's brief in an integration epic.
///
/// The part starts from `origin/<base>` and its pull request targets `epic_branch`; when it starts early on dependency
/// `#N`'s branch (`early_on`), it waits for `#N` to be done before it merges and rebases onto `origin/<epic_branch>` when
/// told.
#[must_use]
pub fn branch_section(base: &str, epic_branch: &str, early_on: Option<(i64, &str)>) -> String {
    let mut out = format!(
        "## Branch\n\n\
         - Your branch starts from `origin/{base}`.\n\
         - Your pull request targets the epic branch `{epic_branch}`, never the default branch: open it with \
         `gh pr create --base {epic_branch}`. Its merge moves the epic branch; the epic reaches the default branch in one \
         final merge.\n"
    );
    if let Some((dep, branch)) = early_on {
        let _infallible = writeln!(
            out,
            "- You started on #{dep}'s branch `{branch}` before #{dep}'s review ended. Do not merge until #{dep} is done: \
             headwork refuses `gh pr merge` until then. When #{dep} merges you will be told to rebase onto \
             `origin/{epic_branch}` (it then holds #{dep}'s commits and fixes) and push with `--force-with-lease`."
        );
    }
    out.push_str(
        "- Wait for your pull request's checks to pass (`gh pr checks --watch`) before `gh pr merge`: headwork refuses the \
         merge while a check fails or runs.\n",
    );
    out.push_str(
        "- The epic holds one store migration: add one only when your part needs it, and expect a hold when another part \
         already added one.\n",
    );
    out
}
