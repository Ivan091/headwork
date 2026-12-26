//! `[loop] ask_paths`: the paths a loop's pull request may not merge unattended.

use crate::vocabulary::MergeMode;

/// The default of `[loop] ask_paths`.
///
/// Store migrations, the plugin, the guard rules, the code and rules that hold a loop (the merge hold and the file lists
/// it reads, the stops, the release, the limits' defaults and the worker rules), workflows and release scripts.
pub const DEFAULT_ASK_PATHS: [&str; 17] = [
    "crates/store/migrations/**",
    "plugin/**",
    "crates/core/src/guard/**",
    "crates/core/src/vocabulary.rs",
    "crates/core/src/ask_paths.rs",
    "crates/headwork/src/ops/hook.rs",
    "crates/headwork/src/ops/wait.rs",
    "crates/headwork/src/ops/loop_cycle.rs",
    "crates/core/src/loop_cycle.rs",
    "crates/core/src/loop_config.rs",
    "crates/store/src/loop_cycles.rs",
    "rules/worker.md",
    "crates/headwork/src/ops/standing.rs",
    "crates/adapters/src/pr_files.rs",
    "crates/adapters/src/forge.rs",
    ".github/**",
    "scripts/release*",
];

/// The first of `paths` that one of `globs` matches.
///
/// A glob is matched against the whole repository path, segment by segment: `**` stands for any number of segments, `*`
/// for any characters of one segment and `?` for one character. Letter case counts. `\` reads as `/`, a leading `./` or
/// `/` is dropped, a trailing `/` means everything below, and a glob without `*` or `?` also matches what lies below it.
#[must_use]
pub fn ask_path<'a>(paths: &'a [String], globs: &[String]) -> Option<&'a str> {
    let globs: Vec<String> = globs.iter().filter_map(|glob| normalized(glob)).collect();
    paths.iter().map(String::as_str).find(|path| {
        let segments: Vec<&str> = path.split('/').collect();
        globs.iter().any(|glob| {
            let pattern: Vec<&str> = glob.split('/').collect();
            matches_segments(&pattern, &segments)
        })
    })
}

fn normalized(glob: &str) -> Option<String> {
    let slashed = glob.trim().replace('\\', "/");
    let mut rest = slashed.as_str();
    while let Some(stripped) = rest.strip_prefix("./").or_else(|| rest.strip_prefix('/')) {
        rest = stripped;
    }
    let folder = rest.ends_with('/') || !rest.contains(['*', '?']);
    let trimmed = rest.trim_end_matches('/');
    match (trimmed.is_empty(), folder) {
        (true, _) => None,
        (false, true) => Some(format!("{trimmed}/**")),
        (false, false) => Some(trimmed.to_owned()),
    }
}

/// How a loop's pull request that changes `paths` merges: `ask` when one of them matches one of `globs`, else `auto`.
#[must_use]
pub fn loop_merge_mode(paths: &[String], globs: &[String]) -> MergeMode {
    if ask_path(paths, globs).is_some() {
        MergeMode::Ask
    } else {
        MergeMode::Auto
    }
}

fn matches_segments(glob: &[&str], path: &[&str]) -> bool {
    match glob.split_first() {
        None => path.is_empty(),
        Some((&"**", rest)) => {
            matches_segments(rest, path)
                || path
                    .split_first()
                    .is_some_and(|(_, tail)| matches_segments(glob, tail))
        }
        Some((first, rest)) => path.split_first().is_some_and(|(segment, tail)| {
            matches_segment(first, segment) && matches_segments(rest, tail)
        }),
    }
}

fn matches_segment(glob: &str, segment: &str) -> bool {
    let mut glob_chars = glob.chars();
    match glob_chars.next() {
        None => segment.is_empty(),
        Some('*') => {
            let rest = glob_chars.as_str();
            matches_segment(rest, segment) || {
                let mut tail = segment.chars();
                tail.next().is_some() && matches_segment(glob, tail.as_str())
            }
        }
        Some(wanted) => {
            let mut tail = segment.chars();
            tail.next()
                .is_some_and(|found| wanted == '?' || wanted == found)
                && matches_segment(glob_chars.as_str(), tail.as_str())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owned(texts: &[&str]) -> Vec<String> {
        texts.iter().map(|&text| text.to_owned()).collect()
    }

    #[test]
    fn a_path_under_a_default_glob_asks_and_any_other_merges() {
        let globs = owned(&DEFAULT_ASK_PATHS);
        let table: [(&[&str], MergeMode); 11] = [
            (
                &["crates/store/migrations/20261227t0000_x.sql"],
                MergeMode::Ask,
            ),
            (&["plugin/hooks.json"], MergeMode::Ask),
            (&["crates/core/src/guard/shell.rs"], MergeMode::Ask),
            (&[".github/workflows/gate.yml"], MergeMode::Ask),
            (&["scripts/release.sh"], MergeMode::Ask),
            (&["README.md", "plugin/.mcp.json"], MergeMode::Ask),
            (&["crates/store/src/queries.rs"], MergeMode::Auto),
            (
                &["crates/core/src/guard.rs", "docs/plugin/notes.md"],
                MergeMode::Auto,
            ),
            (
                &["scripts/check.sh", "scripts/release/notes.sh"],
                MergeMode::Auto,
            ),
            (&["Plugin/hooks.json"], MergeMode::Auto),
            (&[], MergeMode::Auto),
        ];
        for (paths, want) in table {
            assert_eq!(loop_merge_mode(&owned(paths), &globs), want, "{paths:?}");
        }
    }

    #[test]
    fn the_code_and_rules_that_hold_a_loop_ask_and_other_sources_merge() {
        let globs = owned(&DEFAULT_ASK_PATHS);
        let table = [
            ("crates/headwork/src/ops/wait.rs", MergeMode::Ask),
            ("crates/headwork/src/ops/loop_cycle.rs", MergeMode::Ask),
            ("crates/core/src/loop_cycle.rs", MergeMode::Ask),
            ("crates/core/src/loop_config.rs", MergeMode::Ask),
            ("crates/store/src/loop_cycles.rs", MergeMode::Ask),
            ("rules/worker.md", MergeMode::Ask),
            ("crates/headwork/src/ops/standing.rs", MergeMode::Ask),
            ("crates/adapters/src/pr_files.rs", MergeMode::Ask),
            ("crates/adapters/src/forge.rs", MergeMode::Ask),
            ("crates/adapters/src/git.rs", MergeMode::Auto),
            ("crates/core/src/config.rs", MergeMode::Auto),
            ("crates/headwork/src/ops/ticket.rs", MergeMode::Auto),
            ("rules/reviewer.md", MergeMode::Auto),
        ];
        for (path, want) in table {
            assert_eq!(loop_merge_mode(&owned(&[path]), &globs), want, "{path}");
        }
    }

    #[test]
    fn every_default_that_names_one_file_names_a_file_of_the_repository() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for entry in DEFAULT_ASK_PATHS {
            if !entry.contains(['*', '?']) {
                assert!(
                    root.join(entry).is_file(),
                    "{entry} is not in the repository"
                );
            }
        }
    }

    #[test]
    fn stars_and_question_marks_stay_inside_a_segment_unless_doubled() {
        let table = [
            ("src/*.rs", "src/a.rs", true),
            ("src/*.rs", "src/a/b.rs", false),
            ("**/*.sql", "a.sql", true),
            ("**/*.sql", "a/b/c.sql", true),
            ("a/**/z", "a/z", true),
            ("a/**/z", "a/b/c/z", true),
            ("a/**/z", "a/b", false),
            ("file?.txt", "file1.txt", true),
            ("file?.txt", "file.txt", false),
            ("Cargo.toml", "Cargo.toml", true),
            ("Cargo.toml", "crates/core/Cargo.toml", false),
        ];
        for (glob, path, matches) in table {
            let paths = owned(&[path]);
            assert_eq!(
                ask_path(&paths, &owned(&[glob])).is_some(),
                matches,
                "{glob} {path}"
            );
        }
    }

    #[test]
    fn a_glob_written_another_way_still_holds() {
        let paths = owned(&[".github/workflows/gate.yml"]);
        for glob in [
            ".github",
            ".github/",
            "./.github/**",
            "/.github/**",
            ".github\\**",
            " .github/** ",
        ] {
            assert!(ask_path(&paths, &owned(&[glob])).is_some(), "{glob}");
        }
        assert!(ask_path(&paths, &owned(&["", ".git"])).is_none());
    }

    #[test]
    fn an_empty_list_asks_for_nothing() {
        assert_eq!(loop_merge_mode(&owned(&["plugin/x"]), &[]), MergeMode::Auto);
    }
}
