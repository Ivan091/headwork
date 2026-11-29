//! The night list's trigger (`docs/decisions/2026-11-29-night-list.md`): whether night is on, from the local hour, the
//! configured window and the switch.

use serde::Serialize;

use crate::backlog::MoveKind;

/// The state `headwork night on|off` holds until the next `until_hour`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum NightSwitch {
    /// Night is on whatever the hour.
    On,
    /// Night is off whatever the hour.
    Off,
}

impl NightSwitch {
    /// The word stored and printed for the switch.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::Off => "off",
        }
    }

    /// Reads `on` or `off`.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "on" => Some(Self::On),
            "off" => Some(Self::Off),
            _ => None,
        }
    }
}

/// Whether the local hour is inside the window that starts at `from_hour` and ends at `until_hour`; equal hours make an
/// empty window, and a window that ends before it starts runs through midnight.
#[must_use]
pub const fn in_window(local_hour: u8, from_hour: u8, until_hour: u8) -> bool {
    if from_hour == until_hour {
        false
    } else if from_hour > until_hour {
        local_hour >= from_hour || local_hour < until_hour
    } else {
        local_hour >= from_hour && local_hour < until_hour
    }
}

/// Whether night is on: a switch still in force wins, else the window decides.
#[must_use]
pub const fn night_active(
    local_hour: u8,
    from_hour: u8,
    until_hour: u8,
    switch: Option<NightSwitch>,
) -> bool {
    match switch {
        Some(NightSwitch::On) => true,
        Some(NightSwitch::Off) => false,
        None => in_window(local_hour, from_hour, until_hour),
    }
}

/// Whether a move of `kind` ends the user's night approval of the item, so the store clears its `night_ok` with the move.
///
/// A finish or a cancel ends it (the work is over), a reopen or a later (back in the backlog for another day), and an
/// analyze (a new analysis needs a new approval). A start, a block and its respawn keep it, so a running flagged item still
/// counts toward `[night] max_running`.
#[must_use]
pub const fn ends_night_approval(kind: MoveKind) -> bool {
    match kind {
        MoveKind::Finish
        | MoveKind::MergeFinish
        | MoveKind::Cancel
        | MoveKind::Reopen
        | MoveKind::Later
        | MoveKind::Analyze => true,
        MoveKind::Add
        | MoveKind::Start
        | MoveKind::EarlyStart
        | MoveKind::Relink
        | MoveKind::Respawn
        | MoveKind::Block
        | MoveKind::Unblock
        | MoveKind::Unfinish
        | MoveKind::Unlink
        | MoveKind::Analysis => false,
    }
}
