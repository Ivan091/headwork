//! WIP limits on the kanban board's columns (`docs/decisions/2026-12-10-column-wip-limits.md`).
//!
//! Pure: a [`Wip`] is the per-column card counts beside the limits the store keeps. Two columns gate the runners:
//! In progress (no new pull while it holds at least its limit) and Needs you (no new pull while at least that many
//! items wait on the user).

use std::collections::BTreeMap;
use std::fmt;
use std::num::NonZeroU32;
use std::str::FromStr;

use serde::Serialize;
use thiserror::Error;

use crate::kanban::COLUMN_KEYS;

/// One of the board's seven columns; an unknown column key is unrepresentable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ColumnKey {
    /// Analyze.
    Analyze,
    /// To Do.
    Todo,
    /// In progress.
    InProgress,
    /// Needs you.
    NeedsYou,
    /// On hold.
    OnHold,
    /// Paused.
    Paused,
    /// Standing sessions.
    Standing,
}

/// A column key no column has.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("no column `{0}`: one of {keys}", keys = COLUMN_KEYS.join(", "))]
pub struct UnknownColumn(pub String);

impl ColumnKey {
    /// Every column, in board order (the order of [`COLUMN_KEYS`]).
    pub const ALL: [Self; 7] = [
        Self::Analyze,
        Self::Todo,
        Self::InProgress,
        Self::NeedsYou,
        Self::OnHold,
        Self::Paused,
        Self::Standing,
    ];

    /// The key the board and the store use: an entry of [`COLUMN_KEYS`].
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Analyze => "analyze",
            Self::Todo => "todo",
            Self::InProgress => "in_progress",
            Self::NeedsYou => "needs_you",
            Self::OnHold => "on_hold",
            Self::Paused => "paused",
            Self::Standing => "standing",
        }
    }
}

impl fmt::Display for ColumnKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.key())
    }
}

impl FromStr for ColumnKey {
    type Err = UnknownColumn;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|column| column.key() == text)
            .ok_or_else(|| UnknownColumn(text.to_owned()))
    }
}

/// The cards in each column beside the limits set on them.
///
/// In progress counts active work: a task whose session only waits on the user holds no place there. Needs you counts its
/// own cards and those waiting tasks, so the Needs you limit bounds them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Wip {
    counts: BTreeMap<ColumnKey, usize>,
    limits: BTreeMap<ColumnKey, NonZeroU32>,
    waiting: usize,
}

impl Wip {
    /// A `Wip` of the given counts (a column left out holds none) and limits.
    #[must_use]
    pub fn new(
        counts: impl IntoIterator<Item = (ColumnKey, usize)>,
        limits: impl IntoIterator<Item = (ColumnKey, NonZeroU32)>,
    ) -> Self {
        Self {
            counts: counts.into_iter().collect(),
            limits: limits.into_iter().collect(),
            waiting: 0,
        }
    }

    /// This `Wip` with `waiting` In progress cards that only wait on the user: the counts it was given leave them out of In
    /// progress and add them to Needs you.
    #[must_use]
    pub const fn with_waiting(mut self, waiting: usize) -> Self {
        self.waiting = waiting;
        self
    }

    /// How many In progress cards only wait on the user and so hold no In progress place.
    #[must_use]
    pub const fn waiting(&self) -> usize {
        self.waiting
    }

    /// How many cards `column` holds.
    #[must_use]
    pub fn count(&self, column: ColumnKey) -> usize {
        self.counts.get(&column).copied().unwrap_or(0)
    }

    /// The limit of `column`, if it has one.
    #[must_use]
    pub fn limit(&self, column: ColumnKey) -> Option<NonZeroU32> {
        self.limits.get(&column).copied()
    }

    /// How many more cards `column` takes before its limit; `None` when it has no limit.
    #[must_use]
    pub fn room(&self, column: ColumnKey) -> Option<usize> {
        self.limit(column)
            .map(|limit| usize_of(limit).saturating_sub(self.count(column)))
    }

    /// Whether `column` holds at least its limit; `false` with no limit.
    #[must_use]
    pub fn at_limit(&self, column: ColumnKey) -> bool {
        self.room(column) == Some(0)
    }

    /// Whether `column` holds more than its limit: the board flags it.
    #[must_use]
    pub fn over(&self, column: ColumnKey) -> bool {
        self.limit(column)
            .is_some_and(|limit| self.count(column) > usize_of(limit))
    }

    /// Whether a runner may pull one more card: In progress has room and fewer than the Needs you limit wait on the user.
    #[must_use]
    pub fn pull_allowed(&self) -> bool {
        !self.at_limit(ColumnKey::InProgress) && !self.at_limit(ColumnKey::NeedsYou)
    }

    /// `count/limit` of `column`, or the bare count with no limit.
    #[must_use]
    pub fn fraction(&self, column: ColumnKey) -> String {
        self.limit(column).map_or_else(
            || self.count(column).to_string(),
            |limit| format!("{}/{limit}", self.count(column)),
        )
    }
}

fn usize_of(limit: NonZeroU32) -> usize {
    usize::try_from(limit.get()).unwrap_or(usize::MAX)
}

#[cfg(test)]
#[expect(
    clippy::expect_used,
    reason = "tests fail loudly on an unexpected error"
)]
mod tests {
    use super::*;

    fn limit(n: u32) -> NonZeroU32 {
        NonZeroU32::new(n).expect("non-zero")
    }

    fn wip(progress: usize, needs: usize, limits: &[(ColumnKey, u32)]) -> Wip {
        Wip::new(
            [
                (ColumnKey::InProgress, progress),
                (ColumnKey::NeedsYou, needs),
            ],
            limits.iter().map(|(column, n)| (*column, limit(*n))),
        )
    }

    #[test]
    fn waiting_cards_are_reported_beside_the_counts() {
        let limits = [(ColumnKey::InProgress, 5)];
        assert_eq!(wip(3, 0, &limits).waiting(), 0);
        let held = wip(3, 2, &limits).with_waiting(2);
        assert_eq!(held.waiting(), 2);
        assert_eq!(
            held.count(ColumnKey::InProgress),
            3,
            "the counts are as given"
        );
    }

    #[test]
    fn every_column_key_round_trips_and_an_unknown_one_is_refused() {
        for column in ColumnKey::ALL {
            assert_eq!(column.key().parse::<ColumnKey>(), Ok(column), "{column}");
        }
        assert_eq!(
            ColumnKey::ALL.map(ColumnKey::key),
            COLUMN_KEYS,
            "the order of the board"
        );
        assert!(
            "backlog".parse::<ColumnKey>().is_err(),
            "backlog is no column"
        );
    }

    #[test]
    fn room_and_over_follow_the_limit() {
        let table = [
            (0, Some(5), false),
            (4, Some(1), false),
            (5, Some(0), false),
            (6, Some(0), true),
        ];
        for (count, room, over) in table {
            let wip = wip(count, 0, &[(ColumnKey::InProgress, 5)]);
            assert_eq!(wip.room(ColumnKey::InProgress), room, "room at {count}");
            assert_eq!(wip.over(ColumnKey::InProgress), over, "over at {count}");
        }
    }

    #[test]
    fn a_column_without_a_limit_has_unlimited_room_and_is_never_over() {
        let wip = wip(99, 99, &[]);
        assert_eq!(wip.room(ColumnKey::InProgress), None);
        assert!(!wip.over(ColumnKey::InProgress));
        assert!(wip.pull_allowed());
        assert_eq!(wip.fraction(ColumnKey::InProgress), "99");
    }

    #[test]
    fn a_pull_stops_at_the_in_progress_limit_and_resumes_with_room() {
        let limits = [(ColumnKey::InProgress, 5)];
        assert!(wip(4, 0, &limits).pull_allowed());
        assert!(!wip(5, 0, &limits).pull_allowed());
        assert!(!wip(7, 0, &limits).pull_allowed());
    }

    #[test]
    fn a_pull_stops_when_the_needs_you_limit_is_reached() {
        let limits = [(ColumnKey::InProgress, 5), (ColumnKey::NeedsYou, 2)];
        assert!(wip(0, 1, &limits).pull_allowed());
        assert!(!wip(0, 2, &limits).pull_allowed());
    }

    #[test]
    fn a_limit_on_another_column_flags_it_without_gating_a_pull() {
        let wip = Wip::new([(ColumnKey::OnHold, 9)], [(ColumnKey::OnHold, limit(3))]);
        assert!(wip.over(ColumnKey::OnHold));
        assert!(wip.pull_allowed());
    }
}
