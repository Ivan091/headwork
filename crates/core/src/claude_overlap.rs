//! What the user's own Claude config still carries that headwork's plugin now ships.
//!
//! The plugin carries the `headwork:todo` skill, the permissions for `headwork clean` and `headwork reap`, and the guard
//! rules document lives in headwork's `docs/`; copies in `~/.claude` are a second source on another clock
//! (`docs/decisions/2026-12-19-plugin-settings-layer.md`). This is the pure decision for `doctor`.

/// What the binary found in the user's Claude config folder.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClaudeConfigFacts {
    /// `skills/todo/` exists.
    pub todo_skill: bool,
    /// The entries of `permissions.allow` in the live `settings.json`.
    pub allow: Vec<String>,
    /// `docs/headwork-guard-rules.md` exists.
    pub guard_rules_doc: bool,
}

/// A copy the user's config holds of something the plugin or the repository ships.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overlap {
    /// The user's own `todo` skill.
    TodoSkill,
    /// `headwork clean*` or `headwork reap*` in the user's allow list.
    AllowedCommands,
    /// The guard rules document.
    GuardRulesDoc,
}

impl Overlap {
    /// A short phrase naming the copy.
    #[must_use]
    pub const fn describe(self) -> &'static str {
        match self {
            Self::TodoSkill => "`skills/todo/`",
            Self::AllowedCommands => {
                "`headwork clean*`/`reap*` in the allowed commands of `settings.json`"
            }
            Self::GuardRulesDoc => "`docs/headwork-guard-rules.md`",
        }
    }
}

fn allows_headwork_command(entry: &str) -> bool {
    let Some(inner) = entry
        .strip_prefix("Bash(")
        .and_then(|rest| rest.strip_suffix(')'))
    else {
        return false;
    };
    ["clean*", "reap*"]
        .iter()
        .any(|verb| inner.ends_with(&format!(" {verb}")))
        && inner.contains("headwork")
}

/// The copies `facts` shows, in a fixed order.
#[must_use]
pub fn overlaps(facts: &ClaudeConfigFacts) -> Vec<Overlap> {
    let mut found = Vec::new();
    if facts.todo_skill {
        found.push(Overlap::TodoSkill);
    }
    if facts
        .allow
        .iter()
        .any(|entry| allows_headwork_command(entry))
    {
        found.push(Overlap::AllowedCommands);
    }
    if facts.guard_rules_doc {
        found.push(Overlap::GuardRulesDoc);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allow(entries: &[&str]) -> ClaudeConfigFacts {
        ClaudeConfigFacts {
            allow: entries.iter().map(|entry| (*entry).to_owned()).collect(),
            ..ClaudeConfigFacts::default()
        }
    }

    #[test]
    fn a_clean_config_has_no_overlap() {
        assert_eq!(
            overlaps(&ClaudeConfigFacts::default()),
            Vec::new(),
            "no overlap"
        );
        assert_eq!(
            overlaps(&allow(&["Bash(git status*)", "Bash(cargo clean*)"])),
            Vec::new(),
            "no overlap"
        );
    }

    #[test]
    fn each_copy_is_named_in_a_fixed_order() {
        let facts = ClaudeConfigFacts {
            todo_skill: true,
            guard_rules_doc: true,
            ..allow(&["Bash(\"C:/x/headwork.exe\" reap*)"])
        };
        assert_eq!(
            overlaps(&facts),
            [
                Overlap::TodoSkill,
                Overlap::AllowedCommands,
                Overlap::GuardRulesDoc
            ]
        );
    }

    #[test]
    fn either_command_in_either_form_counts() {
        assert_eq!(
            overlaps(&allow(&["Bash(headwork clean*)"])),
            [Overlap::AllowedCommands]
        );
        assert_eq!(
            overlaps(&allow(&["Bash(headwork reap*)"])),
            [Overlap::AllowedCommands]
        );
        assert_eq!(
            overlaps(&allow(&["Bash(headwork board*)"])),
            Vec::new(),
            "no overlap"
        );
    }
}
