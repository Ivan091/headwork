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
    /// A cycle limit or a metric with no goal to go with.
    #[error("`loop_max_cycles` and `loop_metric` go only with a loop goal: pass `loop` with them")]
    NoGoal,
    /// The goal is the word that ends a loop.
    #[error("`off` in any letter case ends a loop and is no goal")]
    OffGoal,
    /// An end of the loop on an item being added.
    #[error("`loop off` ends the loop of an item that has one: a new item takes none")]
    OffOnAdd,
}

/// The goal word that ends an item's loop.
const OFF: &str = "off";

/// Whether `goal` is the word `off`, in any letter case, which ends a loop.
#[must_use]
pub fn ends_loop(goal: &str) -> bool {
    goal.trim().eq_ignore_ascii_case(OFF)
}

/// What a call asks of an item's loop.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum LoopChange {
    /// Nothing: the call names no loop field.
    #[default]
    Stay,
    /// End the loop.
    Off,
    /// Set or replace the loop.
    Set(LoopSpec),
}

impl LoopChange {
    /// The change the fields `loop`, `loop_max_cycles` and `loop_metric` name; the goal `off`, in any letter case, ends the loop.
    ///
    /// # Errors
    ///
    /// Returns [`LoopSpecError::NoGoal`] for a limit or a metric without a goal or with `off`, else as [`LoopSpec::new`].
    pub fn from_fields(
        goal: Option<&str>,
        max_cycles: Option<u32>,
        metric: Option<&str>,
    ) -> Result<Self, LoopSpecError> {
        let settings = max_cycles.is_some() || metric.is_some();
        match goal {
            None if settings => Err(LoopSpecError::NoGoal),
            None => Ok(Self::Stay),
            Some(goal) if ends_loop(goal) => {
                if settings {
                    Err(LoopSpecError::NoGoal)
                } else {
                    Ok(Self::Off)
                }
            }
            Some(goal) => LoopSpec::new(goal, max_cycles, metric.map(str::to_owned)).map(Self::Set),
        }
    }

    /// The loop it sets, when it sets one.
    #[must_use]
    pub const fn spec(&self) -> Option<&LoopSpec> {
        match self {
            Self::Set(spec) => Some(spec),
            Self::Stay | Self::Off => None,
        }
    }

    /// The loop of an item being added.
    ///
    /// # Errors
    ///
    /// Returns [`LoopSpecError::OffOnAdd`] for [`LoopChange::Off`].
    pub fn for_new_item(self) -> Result<Option<LoopSpec>, LoopSpecError> {
        match self {
            Self::Stay => Ok(None),
            Self::Off => Err(LoopSpecError::OffOnAdd),
            Self::Set(spec) => Ok(Some(spec)),
        }
    }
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
    /// Returns a [`LoopSpecError`] for a blank goal or the goal `off`, a cycle limit of 0 or a blank metric command.
    pub fn new(
        goal: impl Into<String>,
        max_cycles: Option<u32>,
        metric: Option<String>,
    ) -> Result<Self, LoopSpecError> {
        let goal = goal.into();
        if ends_loop(&goal) {
            return Err(LoopSpecError::OffGoal);
        }
        Self::stored(goal, max_cycles, metric)
    }

    /// As [`LoopSpec::new`] for a loop read back from the store, where an older build could write the goal `Off`: such a
    /// loop still loads, so that it can be ended.
    ///
    /// # Errors
    ///
    /// Returns a [`LoopSpecError`] for a blank goal, a cycle limit of 0 or a blank metric command.
    pub fn stored(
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
    /// Returns [`LoopSpecError::BlankGoal`] for a blank goal and [`LoopSpecError::OffGoal`] for `off`.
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
    fn fields_name_a_change() {
        let set = LoopSpec::new("faster", Some(2), Some("bench.sh".to_owned()));
        assert_eq!(
            LoopChange::from_fields(Some("faster"), Some(2), Some("bench.sh")),
            set.map(LoopChange::Set)
        );
        assert_eq!(
            LoopChange::from_fields(None, None, None),
            Ok(LoopChange::Stay)
        );
        for off in ["off", "Off", " OFF "] {
            assert_eq!(
                LoopChange::from_fields(Some(off), None, None),
                Ok(LoopChange::Off),
                "{off:?}"
            );
            assert_eq!(
                LoopSpec::new(off, None, None),
                Err(LoopSpecError::OffGoal),
                "{off:?}"
            );
            let replaced = LoopSpec::new("faster", None, None).and_then(|spec| spec.with_goal(off));
            assert_eq!(replaced, Err(LoopSpecError::OffGoal), "{off:?}");
            assert!(LoopSpec::stored(off, None, None).is_ok(), "{off:?}");
        }
        assert_eq!(
            LoopChange::from_fields(Some("Off"), None, None).and_then(LoopChange::for_new_item),
            Err(LoopSpecError::OffOnAdd)
        );
        for (goal, max_cycles, metric) in [
            (None, Some(2), None),
            (None, None, Some("bench.sh")),
            (Some("off"), Some(2), None),
        ] {
            assert_eq!(
                LoopChange::from_fields(goal, max_cycles, metric),
                Err(LoopSpecError::NoGoal),
                "{goal:?} {max_cycles:?} {metric:?}"
            );
        }
        assert_eq!(LoopChange::Off.for_new_item(), Err(LoopSpecError::OffOnAdd));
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
