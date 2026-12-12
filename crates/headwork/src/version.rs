//! Which build this is: the release version and commit a release build is given, and the store schema it knows
//! (`docs/autoupdate.md`, "Versions").
//!
//! The release workflow builds with `HEADWORK_VERSION` (the release version, such as `2026.12.10.1`) and `HEADWORK_COMMIT`
//! (the built commit) in the environment; any other build has neither and calls itself `dev`. The package version stays
//! `0.1.0` across builds.

use headwork_store::MIGRATIONS;

/// The release version this build was given, when it is a release build.
#[must_use]
pub fn release() -> Option<&'static str> {
    given(option_env!("HEADWORK_VERSION"))
}

/// The commit this build was made from, when it is a release build.
#[must_use]
pub fn commit() -> Option<&'static str> {
    given(option_env!("HEADWORK_COMMIT"))
}

/// The version this build reports everywhere (`--version`, MCP `serverInfo`, the snapshot): the release version, or the package
/// version for a build the release workflow did not make.
#[must_use]
pub fn number() -> &'static str {
    release().unwrap_or(env!("CARGO_PKG_VERSION"))
}

/// What `--version` prints after the program's name: `2026.12.5 (<commit>, schema <n>)`, or `0.1.0 (dev, schema <n>)`
/// for a build the release workflow did not make.
#[must_use]
pub fn text() -> String {
    format!(
        "{} ({}, schema {})",
        number(),
        commit().unwrap_or("dev"),
        MIGRATIONS.len()
    )
}

fn given(value: Option<&'static str>) -> Option<&'static str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_names_the_version_the_commit_and_the_schema() {
        let text = text();
        assert!(text.starts_with(number()), "{text}");
        assert!(text.contains(commit().unwrap_or("dev")), "{text}");
        assert!(
            text.ends_with(&format!(", schema {})", MIGRATIONS.len())),
            "{text}"
        );
    }

    #[test]
    fn the_number_is_the_release_version_or_the_package_version() {
        assert_eq!(
            number(),
            release().unwrap_or(env!("CARGO_PKG_VERSION")),
            "release when given, package otherwise"
        );
    }

    #[test]
    fn blank_values_count_as_absent() {
        assert_eq!(given(None), None, "unset");
        assert_eq!(given(Some("")), None, "empty");
        assert_eq!(given(Some("  ")), None, "blank");
        assert_eq!(given(Some("0.1.7")), Some("0.1.7"), "set");
    }
}
