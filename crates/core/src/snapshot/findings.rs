//! Which findings the snapshot asks the user to act on: the one place that sorts the finding kinds.

use crate::FindingId;

/// What the snapshot does with a standing finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Shown {
    /// A row of "Needs you".
    Row {
        /// The row's icon.
        icon: &'static str,
        /// What is wrong.
        what: &'static str,
        /// What to do about it.
        todo: &'static str,
    },
    /// Counted in the line below the table.
    Counted,
    /// Nothing for the user to do, or shown elsewhere.
    Hidden,
}

const LOOK: &str = "look at `headwork status`";

const fn row(icon: &'static str, what: &'static str, todo: &'static str) -> Shown {
    Shown::Row { icon, what, todo }
}

const fn look(what: &'static str) -> Shown {
    row("⚠️", what, LOOK)
}

/// How the finding of `kind` is shown; a kind not known here is a row, never hidden.
pub(super) fn shown(kind: &str) -> Shown {
    let Ok(id) = kind.parse::<FindingId>() else {
        return look("A finding of an unknown kind");
    };
    match id {
        FindingId::WorktreeRefused => Shown::Counted,
        FindingId::LaunchRetry
        | FindingId::AutoResume
        | FindingId::PrOpened
        | FindingId::PrMerged
        | FindingId::PrClosed
        | FindingId::MergedGrace
        | FindingId::LeftoverProcess
        | FindingId::ManySessions
        | FindingId::RulesStale
        | FindingId::AskStale
        | FindingId::ReviewUnsettled
        | FindingId::ReviewPartClosed
        | FindingId::ReviewNeverStarted
        | FindingId::MigrationPending
        | FindingId::DispatchPausedLong
        | FindingId::ReportedDone => Shown::Hidden,
        FindingId::ReleaseFailed => row("❌", "The last release failed", "look at the run"),
        FindingId::UpdateFailed => row("❌", "The update failed", "run `headwork update`"),
        FindingId::UpdateAvailable => row("⬆️", "A newer release exists", "ask for the update"),
        FindingId::EpicChildStalled => row("▶️", "the runner skipped it", "start it on its ticket"),
        FindingId::ItemHeldLong => row(
            "▶️",
            "held for over a day",
            "start it on its ticket once the holder is done",
        ),
        FindingId::ItemStranded => row("▶️", "in progress with no task", "retry or block it"),
        FindingId::EpicChurn => row("⛔", "The epic keeps re-planning", "decide on the epic"),
        FindingId::TrustPrompt => row(
            "❓",
            "Waits at the folder trust prompt",
            "accept it in its tab",
        ),
        FindingId::NeedsYou => row("❓", "headwork asked you about it", "answer the ask"),
        FindingId::Stuck => look("No move for too long"),
        FindingId::MergedIdle => look("Merged and still open"),
        FindingId::ReportedIdle => look("Reported done and still open"),
        FindingId::SpawnTimeout => look("The task did not start"),
        FindingId::PaneLost => look("The task's pane is gone"),
        FindingId::OrphanPane => look("A pane no task owns"),
        FindingId::OrphanPart => look("A part outlives its lead"),
        FindingId::StrayTab => look("A part's tab left its lead's workspace"),
        FindingId::HiddenSession => look("A session cannot be reached"),
        FindingId::DiskWarn => row("⚠️", "Disk space runs low", "free some space"),
        FindingId::DiskStop => row("❌", "Disk space is too low", "free some space"),
        FindingId::DeadDependency => look("Waits on a task that never merges"),
        FindingId::ReviewFailed => look("The review failed to start"),
        FindingId::TickError => look("The tick cannot check something"),
        FindingId::TickHung => look("The tick hangs"),
        FindingId::GateHeldLong => look("A gate slot is held for long"),
        FindingId::GateStarved => look("A process waits long for a gate"),
        FindingId::EpicRunnerError => look("The epic runner fails"),
        FindingId::ItemRunnerError => look("The item runner fails"),
        FindingId::HookFailing => look("A hook fails"),
    }
}
