//! What happens to a worktree recorded `kept`: pure decisions over what the binary found in its folder.
//!
//! The folder goes only when nothing in it is lost: every commit under a tag, every uncommitted file in a saved commit.
//! Whatever cannot be told for sure counts as work and stays.

use crate::TaskState;

/// The most bytes of changed and untracked files headwork saves as a commit; a folder with more stays.
pub const SAVE_LIMIT_BYTES: u64 = 100 * 1024 * 1024;

/// Seconds between two tries of the tick at one kept folder.
pub const TRY_EVERY_S: u64 = 24 * 3600;

/// How many files a reason names.
pub const FILES_NAMED: usize = 10;

/// What a kept worktree's folder holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Holding {
    /// The folder is gone.
    Gone,
    /// Git lists it, and it holds nothing beyond the commit checked out and ignored files.
    Clean,
    /// Git lists it, and it holds files or staged content no commit has.
    Work {
        /// The changed, deleted and untracked files.
        files: Vec<String>,
        /// Their size in total.
        bytes: u64,
    },
    /// Git forgot it.
    Forgotten {
        /// The files that differ from, or are missing in, the commit it was compared with.
        extra: Vec<String>,
    },
    /// What it holds cannot be told, or it must not be touched.
    Unsure {
        /// Why.
        why: String,
    },
}

/// What to do with a kept worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeptPlan {
    /// Record it removed: its folder is gone.
    Record,
    /// Tag its commit and remove it.
    Remove,
    /// Save its files as a tagged commit, then remove it.
    SaveAndRemove,
    /// Leave it.
    Leave {
        /// Why.
        reason: String,
    },
}

/// Why a kept worktree is not even looked at, if it is not.
///
/// `told_to_keep`: the user answered `Keep` when asked about it. `other` names another task that is not closed and records the
/// same folder.
#[must_use]
pub fn untouchable(
    state: TaskState,
    session_live: bool,
    told_to_keep: bool,
    other: Option<&str>,
) -> Option<String> {
    if state != TaskState::Closed {
        return Some(format!("its task is {state}"));
    }
    if session_live {
        return Some("a session of its task still runs".to_owned());
    }
    if told_to_keep {
        return Some("the user answered Keep when asked about it".to_owned());
    }
    other.map(|name| format!("task {name}, which is not closed, uses the same folder"))
}

/// Decides over what the folder holds.
#[must_use]
pub fn plan(holding: &Holding) -> KeptPlan {
    match holding {
        Holding::Gone => KeptPlan::Record,
        Holding::Clean => KeptPlan::Remove,
        Holding::Work { files, bytes } if *bytes > SAVE_LIMIT_BYTES => KeptPlan::Leave {
            reason: format!(
                "its uncommitted files are {} MB, more than the {} MB headwork saves: {}",
                bytes.div_ceil(1024 * 1024),
                SAVE_LIMIT_BYTES / (1024 * 1024),
                name_files(files)
            ),
        },
        Holding::Work { .. } => KeptPlan::SaveAndRemove,
        Holding::Forgotten { extra } if extra.is_empty() => KeptPlan::Remove,
        Holding::Forgotten { extra } => KeptPlan::Leave {
            reason: format!(
                "git forgot it and it holds files its commit does not: {}",
                name_files(extra)
            ),
        },
        Holding::Unsure { why } => KeptPlan::Leave {
            reason: why.clone(),
        },
    }
}

/// Whether the tick tries a kept folder again, given the seconds since the last try.
#[must_use]
pub fn is_due(since_try_s: Option<u64>) -> bool {
    since_try_s.is_none_or(|since| since >= TRY_EVERY_S)
}

/// The first [`FILES_NAMED`] of `files` in one line, and how many more there are.
#[must_use]
pub fn name_files(files: &[String]) -> String {
    let named: Vec<&str> = files.iter().take(FILES_NAMED).map(String::as_str).collect();
    let more = files.len().saturating_sub(FILES_NAMED);
    if more == 0 {
        named.join(", ")
    } else {
        format!("{} and {more} more", named.join(", "))
    }
}

/// The name, below `backup/`, of the tags of a kept worktree: the branch of a helper or the slug of a task, else the
/// folder's name, with every character a tag cannot hold replaced.
#[must_use]
pub fn tag_slug(name: &str, folder: &str) -> String {
    let source = if name.is_empty() { folder } else { name };
    source
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '-'
            }
        })
        .collect()
}

/// Whether `tag` is a backup of the worktree whose [`tag_slug`] is `slug`: `backup/<slug>` or `backup/<slug>-work`,
/// with or without the seven characters of a commit a second tag of the same name gets.
#[must_use]
pub fn is_backup_of(slug: &str, tag: &str) -> bool {
    let Some(rest) = tag
        .strip_prefix("backup/")
        .and_then(|tag| tag.strip_prefix(slug))
    else {
        return false;
    };
    let rest = rest.strip_prefix("-work").unwrap_or(rest);
    rest.is_empty()
        || rest
            .strip_prefix('-')
            .is_some_and(|sha| sha.len() == 7 && sha.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(count: usize) -> Vec<String> {
        (0..count).map(|n| format!("f{n}")).collect()
    }

    #[test]
    fn only_what_is_saved_or_known_goes() {
        let work = |bytes| Holding::Work {
            files: files(1),
            bytes,
        };
        let cases = [
            (Holding::Gone, Some(KeptPlan::Record)),
            (Holding::Clean, Some(KeptPlan::Remove)),
            (work(0), Some(KeptPlan::SaveAndRemove)),
            (work(SAVE_LIMIT_BYTES), Some(KeptPlan::SaveAndRemove)),
            (work(SAVE_LIMIT_BYTES + 1), None),
            (
                Holding::Forgotten { extra: Vec::new() },
                Some(KeptPlan::Remove),
            ),
            (Holding::Forgotten { extra: files(1) }, None),
            (
                Holding::Unsure {
                    why: "git failed".to_owned(),
                },
                None,
            ),
        ];
        for (holding, expected) in cases {
            let planned = plan(&holding);
            match expected {
                Some(expected) => assert_eq!(planned, expected, "{holding:?}"),
                None => assert!(
                    matches!(planned, KeptPlan::Leave { .. }),
                    "{holding:?}: {planned:?}"
                ),
            }
        }
    }

    #[test]
    fn only_a_closed_task_nobody_shares_the_folder_with_is_looked_at() {
        assert_eq!(
            untouchable(TaskState::Closed, false, false, None),
            None,
            "free"
        );
        for (state, live, keep, other) in [
            (TaskState::Merged, false, false, None),
            (TaskState::Closing, false, false, None),
            (TaskState::Working, false, false, None),
            (TaskState::Closed, true, false, None),
            (TaskState::Closed, false, true, None),
            (TaskState::Closed, false, false, Some("demo-sand")),
        ] {
            assert!(
                untouchable(state, live, keep, other).is_some(),
                "{state} {live} {keep} {other:?}"
            );
        }
    }

    #[test]
    fn a_folder_is_tried_once_a_day() {
        for (since, due) in [
            (None, true),
            (Some(0), false),
            (Some(TRY_EVERY_S - 1), false),
            (Some(TRY_EVERY_S), true),
        ] {
            assert_eq!(is_due(since), due, "{since:?}");
        }
    }

    #[test]
    fn a_reason_names_ten_files() {
        assert_eq!(name_files(&files(2)), "f0, f1", "all");
        assert!(name_files(&files(10)).ends_with("f9"), "ten");
        assert!(name_files(&files(13)).ends_with("f9 and 3 more"), "capped");
    }

    #[test]
    fn backup_tags_are_told_apart() {
        for (tag, expected) in [
            ("backup/sand", true),
            ("backup/sand-work", true),
            ("backup/sand-0a1b2c3", true),
            ("backup/sand-work-0a1b2c3", true),
            ("backup/sand-castle", false),
            ("backup/sandy", false),
            ("sand", false),
        ] {
            assert_eq!(is_backup_of("sand", tag), expected, "{tag}");
        }
        assert_eq!(tag_slug("a/b", "x"), "a-b", "branch");
        assert_eq!(tag_slug("", "demo sand"), "demo-sand", "folder");
    }
}
