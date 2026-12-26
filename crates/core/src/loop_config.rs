//! `[loop]` and its defaults, apart from the rest of the config model so that `[loop] ask_paths` can name them.

use serde::{Deserialize, Serialize};

use crate::ask_paths::DEFAULT_ASK_PATHS;

/// `[loop]`: the stops of an improvement loop's cycles, checked at each `loop_cycle` `start` (0 turns a stop off), and
/// the paths whose pull requests wait for the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct LoopConfig {
    /// The most cycles one loop starts in 24 hours.
    pub max_cycles_per_day: u32,
    /// This many cycles in a row without a merge stop the loop until the user answers.
    pub max_failed: u32,
    /// This many cycles in a row without a better metric stop a measured loop until the user answers.
    pub plateau: u32,
    /// Path globs a loop's pull request may not change and merge unattended: one that does waits for the user's `Merge`
    /// answer. `**` spans folders, `*` and `?` stay inside one name. An empty list turns this off.
    pub ask_paths: Vec<String>,
}

impl Default for LoopConfig {
    fn default() -> Self {
        Self {
            max_cycles_per_day: 12,
            max_failed: 3,
            plateau: 5,
            ask_paths: DEFAULT_ASK_PATHS.map(str::to_owned).to_vec(),
        }
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]

    use super::*;
    use crate::Config;

    #[test]
    fn a_config_with_no_loop_table_takes_these_defaults() {
        let config = Config::parse("[machine]\n", "test").unwrap();
        assert_eq!(config.loop_limits, LoopConfig::default());
    }
}
