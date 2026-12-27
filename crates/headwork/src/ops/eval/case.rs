//! A case folder `evals/cases/<case>/` of the checkout: `case.toml`, `seed/`, `ticket.md`, `answers.toml`, `script.toml`,
//! `scripts/` and `hidden/`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use headwork_core::Slug;
use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::suite::Tier;
use super::user::Sheet;

/// The folder of a checkout the cases lie in.
pub(super) const CASES_DIR: &str = "evals/cases";

/// The longest item title `backlog add` takes.
const TITLE_CHARS: usize = 70;

/// `case.toml`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Spec {
    /// The hidden test's command.
    pub(super) check: Vec<String>,
    /// What the forge's CI runs on a pushed branch.
    #[serde(default = "default_ci")]
    pub(super) ci: Vec<String>,
    /// How long a run may take, and the hidden test.
    #[serde(default = "default_timeout")]
    pub(super) timeout_s: u64,
    /// How long an ask may wait before it is a mark.
    #[serde(default = "default_ask_timeout")]
    pub(super) ask_timeout_s: u64,
    /// The review level of the items, 0 (the default) for none: the fake claude cannot play a review.
    #[serde(default)]
    pub(super) review: u8,
    /// The ticket is an epic, which the user's own start moves on, and `[[item]]` are its children.
    #[serde(default)]
    pub(super) epic: bool,
    /// The items added after the ticket's.
    #[serde(default, rename = "item")]
    pub(super) items: Vec<Item>,
    /// The comments the runner leaves on pull requests, as the user would.
    #[serde(default, rename = "comment")]
    pub(super) comments: Vec<Comment>,
    /// How many sessions after a task's first the run is to have, over all its tasks; another number is a mark. Any
    /// number passes when absent.
    #[serde(default)]
    pub(super) restarts: Option<usize>,
    /// The faults the runner causes in the fake tier; the live tier takes them from `[live]`.
    #[serde(default)]
    pub(super) faults: Faults,
    /// The items are meant to conflict, so the report says whether they did.
    #[serde(default)]
    pub(super) conflict: bool,
    /// How the live tier plays the case; without it that tier refuses the case.
    #[serde(default)]
    pub(super) live: Option<LiveSpec>,
}

/// `[live]`.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LiveSpec {
    /// `timeout_s` of a run by the real claude.
    pub(super) timeout_s: u64,
    /// [`Faults::kill_after_commit`] of a run by the real claude.
    #[serde(default)]
    pub(super) kill_after_commit: bool,
    /// [`Faults::fail_first_ci`] of a run by the real claude.
    #[serde(default)]
    pub(super) fail_first_ci: bool,
}

/// What the runner breaks in a run, since a real claude would just do the work.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Faults {
    /// Ends the session's `claude` once a branch holds its first commit.
    pub(super) kill_after_commit: bool,
    /// The forge's first CI run fails.
    pub(super) fail_first_ci: bool,
}

/// One `[[item]]`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Item {
    /// The item's text and title.
    pub(super) text: String,
    /// The item's brief, when the text does not say enough.
    #[serde(default)]
    pub(super) brief: Option<String>,
    /// The `[[item]]` entries it waits for, numbered from 1; an epic's children only.
    #[serde(default)]
    pub(super) after: Vec<usize>,
}

/// One `[[comment]]`, posted once its pull request exists and every running session waits at its input line.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Comment {
    /// The pull request's number.
    pub(super) pr: i64,
    /// What it says.
    pub(super) body: String,
}

fn default_ci() -> Vec<String> {
    vec!["git".to_owned(), "--version".to_owned()]
}

const fn default_timeout() -> u64 {
    1200
}

const fn default_ask_timeout() -> u64 {
    600
}

/// The ticket of a case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Ticket {
    /// The first non-empty line without its leading `#`: the item's text.
    pub(super) text: String,
    /// The same, cut to a title's length.
    pub(super) title: String,
}

impl Ticket {
    fn parse(body: &str) -> Option<Self> {
        let text = body
            .lines()
            .map(|line| line.trim().trim_start_matches('#').trim())
            .find(|line| !line.is_empty())?
            .to_owned();
        let title = text.chars().take(TITLE_CHARS).collect::<String>();
        Some(Self {
            title: title.trim_end().to_owned(),
            text,
        })
    }
}

/// One case, read.
#[derive(Debug, Clone)]
pub(super) struct Case {
    /// Its name, kebab-case.
    pub(super) name: String,
    /// Its folder.
    pub(super) dir: PathBuf,
    /// Its `case.toml`.
    pub(super) spec: Spec,
    /// Its `ticket.md`.
    pub(super) ticket: Ticket,
    /// Its `answers.toml`, empty when there is none.
    pub(super) sheet: Sheet,
}

impl Case {
    fn read(root: &Path, name: &str, tier: Tier) -> Result<Self> {
        Slug::new(name)
            .with_context(|| format!("`{name}` is not a case name: give a kebab-case one"))?;
        let dir = root.join(name);
        let mut spec: Spec = parse(&dir.join("case.toml"))?;
        if spec.check.is_empty() {
            bail!("case `{name}`: `check` in case.toml names no command");
        }
        if spec.epic && spec.items.is_empty() {
            bail!("case `{name}`: an `epic` needs an `[[item]]` for its child");
        }
        for (at, item) in spec.items.iter().enumerate() {
            if !item.after.is_empty() && !spec.epic {
                bail!("case `{name}`: `after` orders the children of an `epic` only");
            }
            if item.after.iter().any(|&before| before == 0 || before > at) {
                bail!("case `{name}`: `after` names an earlier `[[item]]`, numbered from 1");
            }
        }
        if tier == Tier::Live {
            let live = spec.live.with_context(|| {
                format!("case `{name}` has no `[live]` table: name others with `--cases`")
            })?;
            spec.timeout_s = live.timeout_s;
            spec.faults = Faults {
                kill_after_commit: live.kill_after_commit,
                fail_first_ci: live.fail_first_ci,
            };
        }
        let ticket_path = dir.join("ticket.md");
        let body = std::fs::read_to_string(&ticket_path)
            .with_context(|| format!("reading {}", ticket_path.display()))?;
        let ticket = Ticket::parse(&body)
            .with_context(|| format!("{} holds no text", ticket_path.display()))?;
        let answers = dir.join("answers.toml");
        let sheet = if answers.is_file() {
            parse(&answers)?
        } else {
            Sheet::default()
        };
        let script = (
            dir.join("script.toml"),
            "script.toml (the fake tier plays it)",
        );
        let hidden = (dir.join("hidden"), "hidden/ (the hidden test's files)");
        for (path, what) in (tier == Tier::Fake)
            .then_some(script)
            .into_iter()
            .chain([hidden])
        {
            if !path.exists() {
                bail!("case `{name}` has no {what}");
            }
        }
        Ok(Self {
            name: name.to_owned(),
            dir,
            spec,
            ticket,
            sheet,
        })
    }
}

fn parse<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))
}

/// The cases of `checkout` named by `names`, or all of them, sorted by name, as `tier` plays them.
pub(super) fn load(checkout: &Path, names: &[String], tier: Tier) -> Result<Vec<Case>> {
    let root = checkout.join(CASES_DIR);
    let mut wanted: Vec<String> = if names.is_empty() {
        let mut found = Vec::new();
        if root.is_dir() {
            for entry in
                std::fs::read_dir(&root).with_context(|| format!("reading {}", root.display()))?
            {
                let entry = entry.with_context(|| format!("reading {}", root.display()))?;
                if entry.path().is_dir() {
                    found.push(entry.file_name().to_string_lossy().into_owned());
                }
            }
        }
        found
    } else {
        for name in names {
            if Slug::new(name).is_err() || !root.join(name).is_dir() {
                bail!("there is no case `{name}` in {}", root.display());
            }
        }
        names.to_vec()
    };
    wanted.sort();
    wanted.dedup();
    if wanted.is_empty() {
        bail!("no case in {}", root.display());
    }
    wanted
        .iter()
        .map(|name| Case::read(&root, name, tier))
        .collect()
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "a failed fixture fails the test")]
mod tests {
    use super::*;
    use crate::test_tmp::tempdir;

    fn load(checkout: &Path, names: &[String]) -> Result<Vec<Case>> {
        super::load(checkout, names, Tier::Fake)
    }

    fn write_case(checkout: &Path, name: &str, case: &str) {
        let dir = checkout.join(CASES_DIR).join(name);
        std::fs::create_dir_all(dir.join("hidden")).unwrap();
        std::fs::write(dir.join("case.toml"), case).unwrap();
        std::fs::write(dir.join("ticket.md"), "\n# Add a greeting\n\nMore.\n").unwrap();
        std::fs::write(dir.join("script.toml"), "").unwrap();
    }

    #[test]
    fn cases_load_sorted_with_defaults_and_unknown_names_are_errors() {
        let dir = tempdir();
        assert!(load(dir.path(), &[]).is_err(), "no case");
        write_case(dir.path(), "beta", "check = [\"git\"]\ntimeout_s = 5\n");
        write_case(dir.path(), "alpha", "check = [\"git\"]\n");
        let cases = load(dir.path(), &[]).unwrap();
        let names: Vec<&str> = cases.iter().map(|case| case.name.as_str()).collect();
        assert_eq!(names, ["alpha", "beta"], "sorted");
        assert_eq!(cases[0].spec.timeout_s, 1200, "default");
        assert_eq!(cases[0].spec.ask_timeout_s, 600, "the mark comes first");
        assert_eq!(cases[0].spec.ci, ["git", "--version"], "default CI");
        assert_eq!(cases[0].spec.review, 0, "no review");
        assert_eq!(cases[1].spec.timeout_s, 5, "given");
        assert_eq!(cases[0].ticket.title, "Add a greeting", "without the hash");
        assert!(load(dir.path(), &["gamma".to_owned()]).is_err(), "unknown");
        assert_eq!(
            load(dir.path(), &["beta".to_owned()]).unwrap().len(),
            1,
            "one"
        );
    }

    #[test]
    fn an_unknown_field_or_a_missing_part_is_an_error() {
        let dir = tempdir();
        write_case(dir.path(), "a", "check = [\"git\"]\nchek = 1\n");
        assert!(load(dir.path(), &[]).is_err(), "unknown field");
        write_case(dir.path(), "a", "check = []\n");
        assert!(load(dir.path(), &[]).is_err(), "no command");
        write_case(dir.path(), "a", "check = [\"git\"]\n");
        for items in [
            "epic = true\n",
            "[[item]]\ntext = \"x\"\nafter = [1]\n",
            "epic = true\n[[item]]\ntext = \"x\"\nafter = [1]\n",
            "[[item]]\ntext = \"x\"\nnote = \"y\"\n",
        ] {
            write_case(dir.path(), "a", &format!("check = [\"git\"]\n{items}"));
            assert!(load(dir.path(), &[]).is_err(), "{items}");
        }
        write_case(dir.path(), "a", "check = [\"git\"]\n");
        std::fs::remove_file(dir.path().join(CASES_DIR).join("a/script.toml")).unwrap();
        assert!(load(dir.path(), &[]).is_err(), "no script");
    }

    #[test]
    fn the_live_tier_takes_its_own_limit_needs_no_script_and_refuses_a_case_without_a_table() {
        let dir = tempdir();
        write_case(dir.path(), "a", "check = [\"git\"]\ntimeout_s = 5\n");
        let refused = format!(
            "{:#}",
            super::load(dir.path(), &[], Tier::Live).unwrap_err()
        );
        assert!(refused.contains("[live]"), "{refused}");
        write_case(
            dir.path(),
            "a",
            "check = [\"git\"]\ntimeout_s = 5\n[live]\ntimeout_s = 900\n",
        );
        assert_eq!(load(dir.path(), &[]).unwrap()[0].spec.timeout_s, 5, "fake");
        std::fs::remove_file(dir.path().join(CASES_DIR).join("a/script.toml")).unwrap();
        let live = super::load(dir.path(), &[], Tier::Live).unwrap();
        assert_eq!(live[0].spec.timeout_s, 900, "live");
        assert_eq!(live[0].spec.faults, Faults::default(), "none asked");
    }

    #[test]
    fn each_tier_takes_its_own_faults() {
        let dir = tempdir();
        write_case(
            dir.path(),
            "a",
            "check = [\"git\"]\n[faults]\nfail_first_ci = true\n[live]\ntimeout_s = 9\nkill_after_commit = true\n",
        );
        let faults = |tier| super::load(dir.path(), &[], tier).unwrap()[0].spec.faults;
        let fake = Faults {
            fail_first_ci: true,
            ..Faults::default()
        };
        let live = Faults {
            kill_after_commit: true,
            ..Faults::default()
        };
        assert_eq!(faults(Tier::Fake), fake, "fake");
        assert_eq!(faults(Tier::Live), live, "live");
    }

    #[test]
    fn a_long_title_is_cut_and_the_text_is_not() {
        let line = "x".repeat(100);
        let ticket = Ticket::parse(&format!("## {line}")).unwrap();
        assert_eq!(ticket.title.len(), TITLE_CHARS, "cut");
        assert_eq!(ticket.text, line, "whole");
    }
}
