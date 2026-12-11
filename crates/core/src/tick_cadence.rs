//! Which stages of a tick run on which clock.
//!
//! A full pass runs every stage, every `[tick] every_s`. A fast pass runs only the stages that touch the store or answers
//! already cached, every `[tick] fast_s` and when the nudge file is touched. A stage is fast when, in the state where
//! nothing is due, it starts no child process.

/// How often a stage runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cadence {
    /// Every fast pass and every full pass.
    Fast,
    /// Only in a full pass.
    Slow,
}

/// Which stages one run of the tick executes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pass {
    /// Every stage, then the sweeps and the tick stamp.
    Full,
    /// The fast stages only; no sweeps and no tick stamp.
    Fast,
}

impl Pass {
    /// Whether this pass runs `stage`.
    #[must_use]
    pub fn runs(self, stage: &str) -> bool {
        match self {
            Self::Full => true,
            Self::Fast => cadence_of(stage) == Cadence::Fast,
        }
    }
}

/// The stages in run order with their cadence. A stage missing here is slow.
pub const STAGES: [(&str, Cadence); 38] = [
    ("rules", Cadence::Slow),
    ("trust_prompts", Cadence::Slow),
    ("spawn_timeouts", Cadence::Fast),
    ("launch_retries", Cadence::Fast),
    ("lost_sessions", Cadence::Slow),
    ("auto_resumes", Cadence::Slow),
    ("orphan_panes", Cadence::Slow),
    ("titles", Cadence::Slow),
    ("pull_requests", Cadence::Slow),
    ("merged_grace", Cadence::Slow),
    ("merged_idle", Cadence::Slow),
    ("reported_done", Cadence::Slow),
    ("closing", Cadence::Slow),
    ("parts", Cadence::Slow),
    ("reviews", Cadence::Slow),
    ("gates", Cadence::Slow),
    ("disks", Cadence::Slow),
    ("runaway", Cadence::Slow),
    ("reap", Cadence::Slow),
    ("stuck", Cadence::Slow),
    ("ladder", Cadence::Slow),
    ("many_sessions", Cadence::Slow),
    ("asks", Cadence::Fast),
    ("waiting", Cadence::Fast),
    ("queue", Cadence::Fast),
    ("dead_dependencies", Cadence::Slow),
    ("update", Cadence::Slow),
    ("config", Cadence::Slow),
    ("migrations", Cadence::Slow),
    ("epics", Cadence::Slow),
    ("items", Cadence::Slow),
    ("store_backup", Cadence::Slow),
    ("refine", Cadence::Slow),
    ("digest", Cadence::Fast),
    ("push_outbox", Cadence::Fast),
    ("held_notices", Cadence::Fast),
    ("dash", Cadence::Slow),
    ("usage", Cadence::Slow),
];

/// The cadence of the stage called `name`; an unknown name is slow.
#[must_use]
pub fn cadence_of(name: &str) -> Cadence {
    STAGES
        .iter()
        .find(|(stage, _)| *stage == name)
        .map_or(Cadence::Slow, |(_, cadence)| *cadence)
}

/// The fast stages in run order.
#[must_use]
pub fn fast_stages() -> Vec<&'static str> {
    STAGES
        .iter()
        .filter(|(_, cadence)| *cadence == Cadence::Fast)
        .map(|(name, _)| *name)
        .collect()
}

/// The pass to run now, given the second the next full pass is due, the second the next fast pass is due and whether the
/// nudge file was touched. A full pass includes the fast stages, so it wins.
#[must_use]
pub const fn next_pass(now_s: u64, full_due_s: u64, fast_due_s: u64, nudged: bool) -> Option<Pass> {
    if now_s >= full_due_s {
        Some(Pass::Full)
    } else if nudged || now_s >= fast_due_s {
        Some(Pass::Fast)
    } else {
        None
    }
}

/// The second the next fast pass is due after a pass of any kind ended at `ended_s`.
#[must_use]
pub const fn fast_due_after(ended_s: u64, fast_s: u64) -> u64 {
    ended_s.saturating_add(fast_s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fast_stages_are_the_store_only_ones() {
        assert_eq!(
            fast_stages(),
            [
                "spawn_timeouts",
                "launch_retries",
                "asks",
                "waiting",
                "queue",
                "digest",
                "push_outbox",
                "held_notices"
            ],
            "fast stages"
        );
    }

    #[test]
    fn the_spawning_stages_are_slow() {
        for stage in [
            "pull_requests",
            "disks",
            "usage",
            "store_backup",
            "refine",
            "update",
            "migrations",
            "reap",
            "runaway",
            "titles",
            "dash",
        ] {
            assert_eq!(cadence_of(stage), Cadence::Slow, "{stage}");
        }
        assert_eq!(cadence_of("unknown"), Cadence::Slow, "unknown");
    }

    #[test]
    fn a_full_pass_runs_everything_and_a_fast_pass_only_the_fast() {
        for (stage, cadence) in STAGES {
            assert!(Pass::Full.runs(stage), "full runs {stage}");
            assert_eq!(Pass::Fast.runs(stage), cadence == Cadence::Fast, "{stage}");
        }
    }

    #[test]
    fn the_table_names_each_stage_once() {
        let mut names: Vec<&str> = STAGES.iter().map(|(name, _)| *name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), STAGES.len(), "unique");
    }

    #[test]
    fn the_next_pass_follows_the_clocks_and_the_nudge() {
        let cases = [
            (100, 400, 160, false, None),
            (160, 400, 160, false, Some(Pass::Fast)),
            (110, 400, 160, true, Some(Pass::Fast)),
            (400, 400, 460, false, Some(Pass::Full)),
            (400, 400, 460, true, Some(Pass::Full)),
        ];
        for (now, full, fast, nudged, expected) in cases {
            assert_eq!(
                next_pass(now, full, fast, nudged),
                expected,
                "{now} {nudged}"
            );
        }
    }
}
