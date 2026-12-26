//! The `loop_goal`, `loop_max_cycles` and `loop_metric` columns of `backlog_items` and `tasks`.

use headwork_core::backlog::LoopSpec;

use crate::StoreError;

/// The loop the three columns hold; none when all are null.
pub(crate) fn from_columns(
    goal: Option<String>,
    max_cycles: Option<i64>,
    metric: Option<String>,
) -> Result<Option<LoopSpec>, StoreError> {
    if goal.is_none() && max_cycles.is_none() && metric.is_none() {
        return Ok(None);
    }
    let max_cycles = max_cycles
        .map(|cycles| u32::try_from(cycles).map_err(|_| StoreError::OutOfRange(cycles)))
        .transpose()?;
    Ok(Some(LoopSpec::stored(
        goal.unwrap_or_default(),
        max_cycles,
        metric,
    )?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_columns_hold_no_loop_and_bad_ones_are_refused() {
        let text = |value: &str| Some(value.to_owned());
        assert!(matches!(from_columns(None, None, None), Ok(None)), "none");
        assert!(
            matches!(from_columns(text("g"), Some(2), None), Ok(Some(_))),
            "a loop"
        );
        for off in ["off", "Off"] {
            assert!(
                matches!(from_columns(text(off), None, None), Ok(Some(_))),
                "a stored {off} still loads"
            );
        }
        for (goal, max_cycles, metric) in [
            (None, Some(2), None),
            (None, None, text("m")),
            (text(" "), None, None),
            (text("g"), Some(0), None),
            (text("g"), None, text("")),
        ] {
            let read = from_columns(goal.clone(), max_cycles, metric.clone());
            assert!(
                matches!(read, Err(StoreError::BadLoopSpec(_))),
                "{goal:?} {max_cycles:?} {metric:?}: {read:?}"
            );
        }
        for cycles in [-1, i64::from(u32::MAX) + 1] {
            let read = from_columns(text("g"), Some(cycles), None);
            assert!(matches!(read, Err(StoreError::OutOfRange(_))), "{read:?}");
        }
    }
}
