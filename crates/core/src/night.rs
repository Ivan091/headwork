//! The night list's trigger (`docs/decisions/2026-11-29-night-list.md`): whether night is on, from the local hour, the
//! configured window and the switch.

use serde::Serialize;

use crate::backlog::MoveKind;
use crate::guard::ask::is_review_header;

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

/// Whether an ask whose first question is headed `header` is batched for the morning: a `Review` ask raised while night
/// is on.
///
/// A batched ask needs no `PushNotification` before it and gets no `ask-stale` reminder until it is released
/// ([`batch_released`]).
#[must_use]
pub fn batches_ask(header: &str, night_on: bool) -> bool {
    night_on && is_review_header(header)
}

/// Where night stands for the reminder of a batched ask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NightPhase {
    /// Night is on.
    Active,
    /// Night is over: its window ended.
    Over,
    /// Night was switched off by hand.
    SwitchedOff,
}

/// Whether the reminder of a batched ask may start.
///
/// It is held while night is on. Night switched off by hand releases it. Once the window is over it is released when the
/// daily digest push is off (`push_hour` is `None`), when a `digest-pushed` event exists at or after the ask was batched
/// (the digest that lists the ask has gone out), or when the morning push is no longer due ([`morning_push_due`]).
#[must_use]
pub const fn batch_released(
    night: NightPhase,
    push_hour: Option<u8>,
    digest_pushed_since_batch: bool,
    local_hour: u8,
    from_hour: u8,
    until_hour: u8,
) -> bool {
    match night {
        NightPhase::Active => false,
        NightPhase::SwitchedOff => true,
        NightPhase::Over => match push_hour {
            None => true,
            Some(push) => {
                digest_pushed_since_batch
                    || !morning_push_due(push, local_hour, from_hour, until_hour)
            }
        },
    }
}

/// Whether the morning digest push is still ahead or running now.
///
/// `push_hour` is a daytime hour (outside the night window) and the local hour is from `until_hour` up to and including
/// `push_hour`.
#[must_use]
pub const fn morning_push_due(
    push_hour: u8,
    local_hour: u8,
    from_hour: u8,
    until_hour: u8,
) -> bool {
    !in_window(push_hour, from_hour, until_hour)
        && local_hour >= until_hour
        && local_hour <= push_hour
}
