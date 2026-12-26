//! The improvement-loop goal and stop settings of an item or a task. Pure.

use std::num::NonZeroU32;

/// Why the values do not make a [`LoopSpec`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LoopSpecError {
    /// The goal is blank or absent.
    #[error("the loop goal is empty")]
    BlankGoal,
    /// The cycle limit is zero.
    #[error("the loop's cycle limit must be at least 1")]
    ZeroCycles,
    /// The metric command is blank.
    #[error("the loop metric command is empty")]
    BlankMetric,
}

/// What an improvement loop works towards and when it stops.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopSpec {
    goal: String,
    max_cycles: Option<NonZeroU32>,
    metric: Option<String>,
}

impl LoopSpec {
    /// The loop towards `goal`, stopped after `max_cycles` cycles, measured by the command `metric`.
    ///
    /// # Errors
    ///
    /// Returns a [`LoopSpecError`] for a blank goal, a cycle limit of 0 or a blank metric command.
    pub fn new(
        goal: impl Into<String>,
        max_cycles: Option<u32>,
        metric: Option<String>,
    ) -> Result<Self, LoopSpecError> {
        let goal = goal.into();
        if goal.trim().is_empty() {
            return Err(LoopSpecError::BlankGoal);
        }
        let max_cycles = max_cycles
            .map(|cycles| NonZeroU32::new(cycles).ok_or(LoopSpecError::ZeroCycles))
            .transpose()?;
        if metric
            .as_deref()
            .is_some_and(|command| command.trim().is_empty())
        {
            return Err(LoopSpecError::BlankMetric);
        }
        Ok(Self {
            goal,
            max_cycles,
            metric,
        })
    }

    /// This loop towards another `goal`: with its cycle limit and without its metric, which measured the old goal.
    ///
    /// # Errors
    ///
    /// Returns [`LoopSpecError::BlankGoal`] for a blank goal.
    pub fn with_goal(&self, goal: impl Into<String>) -> Result<Self, LoopSpecError> {
        Self::new(goal, self.max_cycles.map(NonZeroU32::get), None)
    }

    /// What the loop works towards.
    #[must_use]
    pub fn goal(&self) -> &str {
        &self.goal
    }

    /// The most cycles it runs; no limit when absent.
    #[must_use]
    pub const fn max_cycles(&self) -> Option<NonZeroU32> {
        self.max_cycles
    }

    /// The command that prints one number, when the goal is measured.
    #[must_use]
    pub fn metric(&self) -> Option<&str> {
        self.metric.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_goal_keeps_the_limit_and_drops_the_metric() {
        let made = LoopSpec::new("faster", Some(3), Some("bench.sh".to_owned()))
            .and_then(|spec| spec.with_goal("smaller"));
        assert_eq!(made, LoopSpec::new("smaller", Some(3), None));
        let blank = made.and_then(|spec| spec.with_goal(" "));
        assert_eq!(blank, Err(LoopSpecError::BlankGoal));
    }

    #[test]
    fn values_are_checked() {
        type Case = (
            &'static str,
            Option<u32>,
            Option<&'static str>,
            Option<LoopSpecError>,
        );
        let cases: [Case; 7] = [
            ("faster", None, None, None),
            ("faster", Some(3), Some("bench.sh"), None),
            ("", None, None, Some(LoopSpecError::BlankGoal)),
            (" \n", Some(1), None, Some(LoopSpecError::BlankGoal)),
            ("faster", Some(0), None, Some(LoopSpecError::ZeroCycles)),
            ("faster", None, Some(""), Some(LoopSpecError::BlankMetric)),
            ("faster", None, Some("  "), Some(LoopSpecError::BlankMetric)),
        ];
        for (goal, max_cycles, metric, refused) in cases {
            let made = LoopSpec::new(goal, max_cycles, metric.map(str::to_owned));
            assert_eq!(made.as_ref().err().copied(), refused, "{goal:?} {metric:?}");
            if let Ok(spec) = made {
                assert_eq!(spec.goal(), goal, "the goal");
                assert_eq!(spec.max_cycles().map(NonZeroU32::get), max_cycles, "cycles");
                assert_eq!(spec.metric(), metric, "the metric");
            }
        }
    }
}
