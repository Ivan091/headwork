//! The decisions of `headwork tick --loop`, as pure functions over wall-clock seconds.
//!
//! They say when the next run is due, whether the machine slept through the wait, and whether the loop must hand over
//! to a newer build.

/// The longest sleep between two looks at the wall clock, in seconds.
pub const SLICE_S: u64 = 10;

/// The exit code of a loop that stops so its parent starts the installed build (`EX_TEMPFAIL`).
pub const RESTART_EXIT: u8 = 75;

/// What the loop does after looking at the clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Poll {
    /// Sleep this many seconds (never more than [`SLICE_S`]) and look again.
    Sleep(u64),
    /// A run is due.
    Run,
    /// The wall clock jumped by `gap_s` seconds since the last look: the machine slept. Run at once.
    Wake {
        /// Seconds between the last two looks.
        gap_s: u64,
    },
}

/// The loop's timetable: when the next run is due and when the clock was last looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timetable {
    every: u64,
    due: u64,
    seen: u64,
}

impl Timetable {
    /// A timetable whose first run is due at `now_s`.
    #[must_use]
    pub const fn start(now_s: u64, every_s: u64) -> Self {
        Self {
            every: every_s,
            due: now_s,
            seen: now_s,
        }
    }

    /// The seconds between two looks past which the machine counts as having slept: twice the interval, and never
    /// less than two slices.
    #[must_use]
    pub const fn wake_gap_s(&self) -> u64 {
        let twice = self.every.saturating_mul(2);
        let floor = SLICE_S * 2;
        if twice > floor { twice } else { floor }
    }

    /// Looks at the clock at `now_s`. A clock set back never delays the next run by more than one interval.
    pub fn poll(&mut self, now_s: u64) -> Poll {
        let gap_s = now_s.saturating_sub(self.seen);
        self.seen = now_s;
        if self.due > now_s.saturating_add(self.every) {
            self.due = now_s.saturating_add(self.every);
        }
        if gap_s > self.wake_gap_s() {
            self.due = now_s;
            return Poll::Wake { gap_s };
        }
        if now_s >= self.due {
            return Poll::Run;
        }
        Poll::Sleep((self.due - now_s).min(SLICE_S))
    }

    /// Records that a run ended at `now_s`; the next is due one interval later.
    pub const fn ran(&mut self, now_s: u64) {
        self.due = now_s.saturating_add(self.every);
        self.seen = now_s;
    }

    /// Takes a new interval, as after a config edit; the run already due keeps its time unless it lies more than one
    /// new interval ahead.
    pub const fn set_every(&mut self, every_s: u64) {
        self.every = every_s;
    }

    /// The seconds between runs.
    #[must_use]
    pub const fn every_s(&self) -> u64 {
        self.every
    }

    /// The second the next run is due.
    #[must_use]
    pub const fn due_s(&self) -> u64 {
        self.due
    }
}

/// Why the loop hands over to a newer build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Restart {
    /// The installed program is not the one the loop started from.
    BuildChanged,
    /// The store has a migration this build does not know: a newer build applied it, or one of another branch.
    SchemaTooNew,
}

impl Restart {
    /// The reason as the `tick-loop-restart` event records it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BuildChanged => "build-changed",
            Self::SchemaTooNew => "schema-too-new",
        }
    }
}

/// Whether the loop must stop before its next run; a newer schema is named first, since the old build cannot read it.
#[must_use]
pub const fn restart_reason(build_changed: bool, schema_too_new: bool) -> Option<Restart> {
    if schema_too_new {
        Some(Restart::SchemaTooNew)
    } else if build_changed {
        Some(Restart::BuildChanged)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn the_first_run_is_due_at_once() {
        let mut table = Timetable::start(1000, 300);
        assert_eq!(table.poll(1000), Poll::Run, "first");
    }

    #[test]
    fn a_wait_is_cut_into_slices() {
        let mut table = Timetable::start(1000, 300);
        table.ran(1000);
        let cases = [
            (1000, Poll::Sleep(10)),
            (1010, Poll::Sleep(10)),
            (1295, Poll::Sleep(5)),
            (1299, Poll::Sleep(1)),
            (1300, Poll::Run),
        ];
        for (now, expected) in cases {
            assert_eq!(table.poll(now), expected, "at {now}");
        }
    }

    #[test]
    fn a_gap_past_twice_the_interval_is_a_wake() {
        let mut table = Timetable::start(1000, 300);
        table.ran(1000);
        assert_eq!(table.poll(1010), Poll::Sleep(10), "awake");
        assert_eq!(table.poll(1610), Poll::Run, "exactly twice is not a wake");
        table.ran(1610);
        assert_eq!(
            table.poll(2211),
            Poll::Wake { gap_s: 601 },
            "one second past"
        );
        table.ran(2211);
        assert_eq!(table.poll(2221), Poll::Sleep(10), "after the wake run");
    }

    #[test]
    fn a_zero_interval_runs_every_look_and_never_wakes_inside_two_slices() {
        let mut table = Timetable::start(5, 0);
        for now in [5, 5, 6, 25] {
            assert_eq!(table.poll(now), Poll::Run, "at {now}");
            table.ran(now);
        }
        assert_eq!(table.wake_gap_s(), 20, "floor");
    }

    #[test]
    fn a_clock_set_back_waits_at_most_one_interval() {
        let mut table = Timetable::start(10_000, 300);
        table.ran(10_000);
        assert_eq!(table.poll(4_000), Poll::Sleep(10), "back by 6000 s");
        assert!(table.due_s() <= 4_300, "due {}", table.due_s());
    }

    #[test]
    fn the_restart_reason_names_the_schema_first() {
        let cases = [
            (false, false, None),
            (true, false, Some(Restart::BuildChanged)),
            (false, true, Some(Restart::SchemaTooNew)),
            (true, true, Some(Restart::SchemaTooNew)),
        ];
        for (build, schema, expected) in cases {
            assert_eq!(restart_reason(build, schema), expected, "{build} {schema}");
        }
        assert_eq!(Restart::BuildChanged.as_str(), "build-changed", "name");
        assert_eq!(Restart::SchemaTooNew.as_str(), "schema-too-new", "name");
    }

    proptest! {
        #[test]
        fn any_clock_sequence_keeps_the_timetable_sound(
            every in 0u64..2000,
            start in 0u64..1_000_000,
            steps in proptest::collection::vec((0u64..5000, any::<bool>()), 1..80),
        ) {
            let mut table = Timetable::start(start, every);
            let mut now = start;
            for (jump, back) in steps {
                now = if back { now.saturating_sub(jump) } else { now.saturating_add(jump) };
                let poll = table.poll(now);
                prop_assert!(table.due_s() <= now.saturating_add(every), "due {} now {now}", table.due_s());
                match poll {
                    Poll::Sleep(secs) => {
                        prop_assert!((1..=SLICE_S).contains(&secs), "slice {secs}");
                        prop_assert!(now + secs <= table.due_s(), "never past the due time");
                    }
                    Poll::Run => {
                        prop_assert!(now >= table.due_s(), "due before running");
                        table.ran(now);
                    }
                    Poll::Wake { gap_s } => {
                        prop_assert!(gap_s > table.wake_gap_s(), "gap {gap_s}");
                        table.ran(now);
                    }
                }
            }
        }
    }
}
