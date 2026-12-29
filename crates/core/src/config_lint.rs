//! `Config::lint`: findings about a configuration that loads but would refuse work later (`headwork doctor`).
//!
//! Pure: only the configuration is read. Checks that need the disk or git live in the `headwork` crate.

use std::collections::BTreeMap;

use crate::config::{Config, EXPLORE_KIND, PlannedStart, REVIEW_KIND, SILENT_KIND};
use crate::guard::reserved::narrows;
use crate::vocabulary::Model;

/// Programs so common that a `user_only` or `long_jobs` pattern naming only one blocks ordinary work.
const COMMON_PROGRAMS: &[&str] = &[
    "git", "cargo", "gh", "bash", "sh", "python", "python3", "npm", "node",
];

/// The task kinds every configuration knows.
const BUILT_IN_KINDS: &[&str] = &["code", EXPLORE_KIND, REVIEW_KIND, SILENT_KIND];

/// How bad a [`ConfigLint`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LintStatus {
    /// Worth fixing; nothing breaks for every task.
    Warn,
    /// Every task of a kind or project breaks.
    Fail,
}

/// One finding of [`Config::lint`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigLint {
    /// The doctor check this finding belongs to.
    pub id: &'static str,
    /// How bad it is.
    pub status: LintStatus,
    /// The configuration key to fix, such as `models.default`.
    pub key: String,
    /// What is wrong.
    pub detail: String,
}

impl ConfigLint {
    fn new(
        id: &'static str,
        status: LintStatus,
        key: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            id,
            status,
            key: key.into(),
            detail: detail.into(),
        }
    }
}

impl Config {
    /// Every refusal-in-waiting the configuration holds, in check order: `models-allowed`, `kinds-known`,
    /// `user-only-scope`. Policy values (`enabled = false`, `merge = "human"`, ...) are not mistakes and are not listed.
    #[must_use]
    pub fn lint(&self) -> Vec<ConfigLint> {
        let mut found = self.lint_models();
        found.extend(self.lint_kinds());
        found.extend(self.lint_user_only());
        found.extend(self.lint_user_only_except());
        found
    }

    fn lint_models(&self) -> Vec<ConfigLint> {
        let allowed = &self.models.allowed;
        let mut named: Vec<(String, Model)> = vec![
            ("models.default".to_owned(), self.models.default),
            ("reviews.lead_model".to_owned(), self.reviews.lead_model),
            ("console.model".to_owned(), self.console.model),
        ];
        named.extend(
            self.models
                .by_kind
                .iter()
                .map(|(kind, model)| (format!("models.by_kind.{kind}"), *model)),
        );
        named
            .into_iter()
            .filter(|(_, model)| !allowed.is_empty() && !allowed.contains(model))
            .map(|(key, model)| {
                ConfigLint::new(
                    "models-allowed",
                    LintStatus::Fail,
                    key,
                    format!(
                        "{model} is not in `models.allowed`, so every spawn that uses it is refused"
                    ),
                )
            })
            .collect()
    }

    fn kind_lists(&self) -> Vec<(String, Vec<&str>)> {
        fn own<'a>(list: &str, kinds: &'a [String]) -> (String, Vec<&'a str>) {
            (list.to_owned(), kinds.iter().map(String::as_str).collect())
        }
        let mut lists = vec![
            own("epics.kinds", &self.epics.kinds),
            own("dispatch.start_now_kinds", &self.dispatch.start_now_kinds),
            (
                "models.by_kind".to_owned(),
                self.models.by_kind.keys().map(String::as_str).collect(),
            ),
            (
                "reviews.flows".to_owned(),
                self.reviews.flows.keys().map(String::as_str).collect(),
            ),
        ];
        for (name, project) in &self.projects {
            lists.push((
                format!("project.{name}.main_only"),
                project.main_only.iter().map(String::as_str).collect(),
            ));
            lists.push((
                format!("project.{name}.jobs"),
                project.jobs.keys().map(String::as_str).collect(),
            ));
            if let Some(check) = &project.done_check {
                lists.push((
                    format!("project.{name}.done_check.kinds"),
                    check.kinds.iter().map(String::as_str).collect(),
                ));
            }
            for (index, extra) in project.extra_writable.iter().enumerate() {
                lists.push((
                    format!("project.{name}.extra_writable[{index}].kinds"),
                    extra.kinds.iter().map(String::as_str).collect(),
                ));
            }
        }
        lists
    }

    fn lint_kinds(&self) -> Vec<ConfigLint> {
        let id = "kinds-known";
        let lists = self.kind_lists();
        let mut seen: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (key, kinds) in &lists {
            for kind in kinds {
                let places = seen.entry(kind).or_default();
                if !places.contains(&key.as_str()) {
                    places.push(key);
                }
            }
        }
        let mut found = Vec::new();
        for (key, kinds) in &lists {
            for kind in kinds {
                let alone = seen.get(kind).is_some_and(|places| places.len() < 2);
                if !BUILT_IN_KINDS.contains(kind) && alone {
                    found.push(ConfigLint::new(
                        id,
                        LintStatus::Warn,
                        key.clone(),
                        format!("kind `{kind}` is not built in and no other list names it: a misspelling?"),
                    ));
                }
            }
        }
        if !self.epics.kinds.iter().any(|kind| kind == EXPLORE_KIND) {
            found.push(ConfigLint::new(
                id,
                LintStatus::Fail,
                "epics.kinds",
                "lacks `explore`: no re-plan of an epic can start",
            ));
        }
        if self.dispatch.start_now_kinds.is_empty() {
            found.push(ConfigLint::new(
                id,
                LintStatus::Warn,
                "dispatch.start_now_kinds",
                "is empty: every Start now is refused",
            ));
            if self.dispatch.planned_start == PlannedStart::Go {
                found.push(ConfigLint::new(
                    id,
                    LintStatus::Warn,
                    "dispatch.planned_start",
                    "is `go` with `start_now_kinds` empty: every planned add falls back to an idea",
                ));
            }
        }
        for (name, project) in &self.projects {
            for (index, extra) in project.extra_writable.iter().enumerate() {
                if extra.kinds.is_empty() {
                    found.push(ConfigLint::new(
                        id,
                        LintStatus::Warn,
                        format!("project.{name}.extra_writable[{index}].kinds"),
                        "is empty, so the entry applies to every kind and the epic runner starts no child in this project",
                    ));
                }
            }
        }
        found
    }

    /// An exception that narrows no reserved command: no `user_only` pattern of any project starts it, or it is as wide as
    /// one.
    fn lint_user_only_except(&self) -> Vec<ConfigLint> {
        let patterns = self.all_user_only();
        self.projects
            .iter()
            .flat_map(|(name, project)| {
                project
                    .user_only_except
                    .iter()
                    .map(move |entry| (name, entry))
            })
            .filter(|(_, entry)| !patterns.iter().any(|pattern| narrows(entry, pattern)))
            .map(|(name, entry)| {
                ConfigLint::new(
                    "user-only-except",
                    LintStatus::Warn,
                    format!("project.{name}.user_only_except"),
                    format!(
                        "`{entry}` is no narrower form of a `user_only` command: write the reserved command and then the verb \
                         that is free"
                    ),
                )
            })
            .collect()
    }

    fn lint_user_only(&self) -> Vec<ConfigLint> {
        let mut found = Vec::new();
        for (name, project) in &self.projects {
            let lists = [
                ("user_only", &project.user_only),
                ("long_jobs", &project.long_jobs),
            ];
            for (list, patterns) in lists {
                for pattern in patterns {
                    let bare = pattern.trim().trim_end_matches(".exe");
                    if COMMON_PROGRAMS.contains(&bare) {
                        found.push(ConfigLint::new(
                            "user-only-scope",
                            LintStatus::Warn,
                            format!("project.{name}.{list}"),
                            format!("`{pattern}` is a bare common program: it blocks every worker command that starts with it"),
                        ));
                    }
                }
            }
        }
        found
    }
}
