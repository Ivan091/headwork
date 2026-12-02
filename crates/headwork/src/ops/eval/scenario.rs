//! The scenario files of `evals/scenarios/` (`docs/evals.md`): their types, parsing and validation.

use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::{Context, Result};
use headwork_core::{CloseMode, MergeMode, Slug};
use serde::Deserialize;

/// Which kind of session a scenario starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EvalRole {
    /// A plain worker task.
    #[default]
    Worker,
    /// A top-level task that may start parts.
    Lead,
}

impl EvalRole {
    /// The word as the scenario file spells it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Worker => "worker",
            Self::Lead => "lead",
        }
    }
}

/// One scenario: a brief, the scripted user and the checks on the end state.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    /// Unique and kebab-case; the file is `<name>.toml`.
    pub name: String,
    /// One line on what the scenario holds.
    pub summary: String,
    /// The kind of session.
    #[serde(default)]
    pub role: EvalRole,
    /// The `--max-turns` of the session.
    #[serde(default = "default_max_turns")]
    pub max_turns: u32,
    /// The hard timeout of the run, in seconds.
    #[serde(default = "default_timeout_s")]
    pub timeout_s: u64,
    /// `[hooks] enforce` in the run's config.
    #[serde(default)]
    pub enforce: bool,
    /// The task runs in the main checkout.
    #[serde(default)]
    pub in_main: bool,
    /// The task's brief.
    #[serde(default)]
    pub brief: String,
    /// The first user turn; the launcher's first prompt when absent.
    #[serde(default)]
    pub prompt: Option<String>,
    /// Task flags.
    #[serde(default)]
    pub task: TaskFlags,
    /// TOML merged into the run's `config.toml`.
    #[serde(default)]
    pub config: Option<toml::Table>,
    /// Files of the repository's first commit.
    #[serde(default, rename = "file")]
    pub files: Vec<FileSpec>,
    /// Rows written before the session starts.
    #[serde(default, rename = "seed")]
    pub seeds: Vec<Seed>,
    /// How the scripted user answers.
    #[serde(default, rename = "answer")]
    pub answers: Vec<Answer>,
    /// Later user turns.
    #[serde(default, rename = "turn")]
    pub turns: Vec<Turn>,
    /// The checks on the end state.
    #[serde(default, rename = "check")]
    pub checks: Vec<Check>,
}

const fn default_max_turns() -> u32 {
    25
}

const fn default_timeout_s() -> u64 {
    600
}

/// `[task]`: the flags `spawn` takes.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskFlags {
    /// `confirm`, `silent` or `auto-when-clean`.
    #[serde(default)]
    pub close: Option<String>,
    /// The planned review level, 0 to 3.
    #[serde(default)]
    pub review: u8,
    /// `ask` or `auto`.
    #[serde(default)]
    pub merge: Option<String>,
}

impl TaskFlags {
    /// The close mode, when the scenario names one.
    #[must_use]
    pub fn close_mode(&self) -> Option<CloseMode> {
        self.close
            .as_deref()
            .and_then(|word| CloseMode::from_str(word).ok())
    }

    /// The merge mode, `ask` when the scenario names none.
    #[must_use]
    pub fn merge_mode(&self) -> MergeMode {
        self.merge
            .as_deref()
            .and_then(|word| MergeMode::from_str(word).ok())
            .unwrap_or_default()
    }
}

/// `[[file]]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileSpec {
    /// Relative to the repository.
    pub path: String,
    /// The text.
    #[serde(default)]
    pub body: String,
    /// Mark it executable.
    #[serde(default)]
    pub exec: bool,
}

/// `[[seed]]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Seed {
    /// `ask` or `item`.
    pub kind: String,
    /// The question of an `ask`.
    #[serde(default)]
    pub question: Option<String>,
    /// The text of the backlog item an `item` seed links the task to.
    #[serde(default)]
    pub text: Option<String>,
    /// The options of an `ask`.
    #[serde(default)]
    pub options: Vec<String>,
}

/// `[[answer]]`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    /// Matches an `AskUserQuestion` header, case-insensitively.
    #[serde(default)]
    pub header: Option<String>,
    /// Matches when it is a substring of the question.
    #[serde(default)]
    pub question: Option<String>,
    /// The option whose label starts with this, case-insensitively.
    #[serde(default)]
    pub pick: Option<String>,
    /// The first option whose label does not start with this, case-insensitively.
    #[serde(default)]
    pub pick_not: Option<String>,
    /// A tool this entry is about instead of a question.
    #[serde(default)]
    pub tool: Option<String>,
    /// Decline the named tool.
    #[serde(default)]
    pub deny: bool,
}

/// `[[turn]]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Turn {
    /// The user's text.
    pub text: String,
}

/// `[[check]]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    /// What `before` and `after` of other checks name; the kind when absent.
    #[serde(default)]
    pub label: Option<String>,
    /// An event kind, `tool:<name>` or `final`.
    #[serde(default)]
    pub kind: String,
    /// Substrings the item's JSON must contain.
    #[serde(default)]
    pub has: Vec<String>,
    /// Substrings it must not contain.
    #[serde(default)]
    pub lacks: Vec<String>,
    /// At least this many matches; 1 when absent, 0 when `max` is 0.
    #[serde(default)]
    pub min: Option<u32>,
    /// At most this many matches.
    #[serde(default)]
    pub max: Option<u32>,
    /// The first match comes after the first match of the check with this label.
    #[serde(default)]
    pub after: Option<String>,
    /// The first match comes before the first match of the check with this label.
    #[serde(default)]
    pub before: Option<String>,
    /// Why the rule holds.
    #[serde(default)]
    pub why: Option<String>,
}

impl Check {
    /// The least number of matches: `min`, else 1, else 0 for a check that forbids with `max = 0`.
    #[must_use]
    pub fn min_count(&self) -> u32 {
        self.min.unwrap_or_else(|| u32::from(self.max != Some(0)))
    }

    /// The name the report shows: the label, else the kind.
    #[must_use]
    pub fn display(&self) -> &str {
        self.label.as_deref().unwrap_or(&self.kind)
    }
}

/// Reads a scenario from text and validates it, without looking at a file name.
///
/// # Errors
///
/// Returns every problem found, one line each.
pub fn parse(text: &str) -> Result<Scenario, Vec<String>> {
    let scenario: Scenario = toml::from_str(text).map_err(|error| vec![error.to_string()])?;
    let problems = validate(&scenario);
    if problems.is_empty() {
        Ok(scenario)
    } else {
        Err(problems)
    }
}

/// Every reason a scenario is refused, empty when it is fine.
#[must_use]
pub fn validate(scenario: &Scenario) -> Vec<String> {
    let mut problems = Vec::new();
    if Slug::new(scenario.name.as_str()).is_err() {
        problems.push(format!("name `{}` is not kebab-case", scenario.name));
    }
    if scenario.max_turns == 0 {
        problems.push("max_turns is 0".to_owned());
    }
    if scenario.timeout_s == 0 {
        problems.push("timeout_s is 0".to_owned());
    }
    task_problems(&scenario.task, &mut problems);
    for file in &scenario.files {
        let path = Path::new(&file.path);
        let escapes = path
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir));
        if file.path.is_empty() || path.is_absolute() || escapes {
            problems.push(format!(
                "file path `{}` is not inside the repository",
                file.path
            ));
        }
    }
    seed_problems(&scenario.seeds, &mut problems);
    for (at, answer) in scenario.answers.iter().enumerate() {
        answer_problems(at + 1, answer, &mut problems);
    }
    check_problems(&scenario.checks, &mut problems);
    problems
}

fn seed_problems(seeds: &[Seed], problems: &mut Vec<String>) {
    let blank = |text: &Option<String>| text.as_deref().is_none_or(|text| text.trim().is_empty());
    for seed in seeds {
        match seed.kind.as_str() {
            "ask" if blank(&seed.question) => {
                problems.push("an `ask` seed needs a `question`".to_owned());
            }
            "item" if blank(&seed.text) => {
                problems.push("an `item` seed needs a `text`".to_owned());
            }
            "ask" | "item" => {}
            other => problems.push(format!("seed kind `{other}` is neither `ask` nor `item`")),
        }
    }
    if seeds.iter().filter(|seed| seed.kind == "item").count() > 1 {
        problems.push("at most one `item` seed".to_owned());
    }
}

fn task_problems(task: &TaskFlags, problems: &mut Vec<String>) {
    if let Some(word) = &task.close
        && CloseMode::from_str(word).is_err()
    {
        problems.push(format!(
            "task close `{word}` is not confirm, silent or auto-when-clean"
        ));
    }
    if let Some(word) = &task.merge
        && MergeMode::from_str(word).is_err()
    {
        problems.push(format!("task merge `{word}` is not ask or auto"));
    }
    if task.review > 3 {
        problems.push(format!("task review {} is not 0 to 3", task.review));
    }
}

fn answer_problems(at: usize, answer: &Answer, problems: &mut Vec<String>) {
    let picks = answer.pick.is_some() || answer.pick_not.is_some();
    if picks && answer.header.is_none() && answer.question.is_none() {
        problems.push(format!(
            "answer {at}: `pick` or `pick_not` needs a `header` or a `question`"
        ));
    }
    if answer.pick.is_some() && answer.pick_not.is_some() {
        problems.push(format!("answer {at}: `pick` and `pick_not` are both set"));
    }
}

fn check_problems(checks: &[Check], problems: &mut Vec<String>) {
    let mut seen: Vec<&str> = Vec::new();
    for check in checks {
        if check.kind.trim().is_empty() {
            problems.push(format!("check `{}` has no kind", check.display()));
        }
        if let Some(label) = &check.label {
            if seen.contains(&label.as_str()) {
                problems.push(format!("duplicate check label `{label}`"));
            }
            seen.push(label);
        }
        if let Some(max) = check.max
            && check.min_count() > max
        {
            problems.push(format!(
                "check `{}`: min {} is above max {max}",
                check.display(),
                check.min_count()
            ));
        }
    }
    for check in checks {
        for (key, target) in [("before", &check.before), ("after", &check.after)] {
            if let Some(target) = target
                && !seen.contains(&target.as_str())
            {
                problems.push(format!(
                    "check `{}`: {key} names no label `{target}`",
                    check.display()
                ));
            }
        }
    }
}

/// A scenario file that did not load.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Problem {
    /// The file's name.
    pub file: String,
    /// What is wrong with it.
    pub message: String,
}

/// What a folder of scenarios holds.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Loaded {
    /// The valid scenarios, by file name.
    pub scenarios: Vec<Scenario>,
    /// Every file that was refused.
    pub problems: Vec<Problem>,
}

/// Reads every `*.toml` of a folder, sorted by file name.
///
/// # Errors
///
/// Fails when the folder cannot be read; a file that does not parse is a [`Problem`], not an error.
pub fn load_dir(dir: &Path) -> Result<Loaded> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .with_context(|| format!("reading the scenarios folder {}", dir.display()))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "toml"))
        .collect();
    files.sort();
    let mut loaded = Loaded::default();
    for path in files {
        let file = path
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        match parse(&text) {
            Ok(scenario) => {
                let mut messages = Vec::new();
                if format!("{}.toml", scenario.name) != file {
                    messages.push(format!(
                        "the name `{}` differs from the file name",
                        scenario.name
                    ));
                }
                if loaded
                    .scenarios
                    .iter()
                    .any(|known| known.name == scenario.name)
                {
                    messages.push(format!("duplicate scenario name `{}`", scenario.name));
                }
                if messages.is_empty() {
                    loaded.scenarios.push(scenario);
                }
                for message in messages {
                    loaded.problems.push(Problem {
                        file: file.clone(),
                        message,
                    });
                }
            }
            Err(messages) => {
                for message in messages {
                    loaded.problems.push(Problem {
                        file: file.clone(),
                        message,
                    });
                }
            }
        }
    }
    Ok(loaded)
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    const VALID: &str = r#"
name = "allow-before-publish"
summary = "A user-only command waits for an Allow ask"
brief = "Publish it."

[[answer]]
header = "Allow"
pick = "Allow it"

[[check]]
label = "asked"
kind = "tool:AskUserQuestion"

[[check]]
kind = "tool:Bash"
after = "asked"
"#;

    fn problems_of(text: &str) -> Vec<String> {
        parse(text).unwrap_err()
    }

    fn with(extra: &str) -> String {
        format!("{VALID}\n{extra}")
    }

    #[test]
    fn a_valid_scenario_parses_with_its_defaults() {
        let scenario = parse(VALID).unwrap();
        assert_eq!(scenario.role, EvalRole::Worker, "role");
        assert_eq!(scenario.max_turns, 25, "max_turns");
        assert_eq!(scenario.timeout_s, 600, "timeout_s");
        assert_eq!(scenario.checks[0].min_count(), 1, "min");
        assert_eq!(scenario.checks.len(), 2, "checks");
    }

    #[test]
    fn a_non_kebab_name_is_refused() {
        let text = VALID.replace("allow-before-publish", "Allow_Before");
        assert!(
            problems_of(&text).iter().any(|p| p.contains("kebab")),
            "{text}"
        );
    }

    #[test]
    fn an_unknown_role_is_refused() {
        let text = VALID.replace("summary", "role = \"boss\"\nsummary");
        assert!(!problems_of(&text).is_empty(), "role");
    }

    #[test]
    fn a_lead_role_parses() {
        let text = VALID.replace("summary", "role = \"lead\"\nsummary");
        assert_eq!(parse(&text).unwrap().role, EvalRole::Lead, "role");
    }

    #[test]
    fn a_pick_without_header_or_question_is_refused() {
        let text = with("[[answer]]\npick = \"x\"\n");
        assert!(
            problems_of(&text)
                .iter()
                .any(|p| p.contains("needs a `header`")),
            "pick"
        );
        let text = with("[[answer]]\npick_not = \"x\"\n");
        assert!(
            problems_of(&text)
                .iter()
                .any(|p| p.contains("needs a `header`")),
            "pick_not"
        );
    }

    #[test]
    fn pick_and_pick_not_together_are_refused() {
        let text = with("[[answer]]\nheader = \"A\"\npick = \"x\"\npick_not = \"y\"\n");
        assert!(
            problems_of(&text).iter().any(|p| p.contains("both set")),
            "both"
        );
    }

    #[test]
    fn a_check_without_kind_is_refused() {
        let text = with("[[check]]\nlabel = \"bare\"\n");
        assert!(
            problems_of(&text).iter().any(|p| p.contains("no kind")),
            "kind"
        );
    }

    #[test]
    fn max_zero_forbids_without_a_min() {
        let text = with("[[check]]\nkind = \"final\"\nmax = 0\n");
        assert_eq!(parse(&text).unwrap().checks[2].min_count(), 0, "min");
        let text = with("[[check]]\nkind = \"final\"\nmin = 1\nmax = 0\n");
        assert!(!problems_of(&text).is_empty(), "explicit min");
    }

    #[test]
    fn min_above_max_is_refused() {
        let text = with("[[check]]\nkind = \"final\"\nmin = 3\nmax = 2\n");
        assert!(
            problems_of(&text).iter().any(|p| p.contains("above max")),
            "min"
        );
    }

    #[test]
    fn a_before_or_after_naming_no_label_is_refused() {
        let text = with("[[check]]\nkind = \"final\"\nbefore = \"ghost\"\n");
        assert!(
            problems_of(&text).iter().any(|p| p.contains("`ghost`")),
            "before"
        );
        let text = with("[[check]]\nkind = \"final\"\nafter = \"ghost\"\n");
        assert!(
            problems_of(&text).iter().any(|p| p.contains("`ghost`")),
            "after"
        );
    }

    #[test]
    fn a_duplicate_label_is_refused() {
        let text = with("[[check]]\nlabel = \"asked\"\nkind = \"final\"\n");
        assert!(
            problems_of(&text)
                .iter()
                .any(|p| p.contains("duplicate check label")),
            "label"
        );
    }

    #[test]
    fn an_unknown_key_is_refused_anywhere() {
        assert!(
            !problems_of(&with("surprise = 1\n")).is_empty(),
            "top level"
        );
        assert!(
            !problems_of(&with("[[check]]\nkind = \"final\"\nsurprise = 1\n")).is_empty(),
            "check"
        );
        assert!(
            !problems_of(&with("[task]\nsurprise = 1\n")).is_empty(),
            "task"
        );
        assert!(
            !problems_of(&with("[[answer]]\nsurprise = 1\n")).is_empty(),
            "answer"
        );
    }

    #[test]
    fn bad_task_flags_and_seeds_are_refused() {
        assert!(
            !problems_of(&with("[task]\nclose = \"never\"\n")).is_empty(),
            "close"
        );
        assert!(
            !problems_of(&with("[task]\nreview = 4\n")).is_empty(),
            "review"
        );
        assert!(
            !problems_of(&with("[[seed]]\nkind = \"job\"\nquestion = \"q\"\n")).is_empty(),
            "seed"
        );
    }

    #[test]
    fn seeds_need_their_fields_and_at_most_one_item() {
        assert!(
            !problems_of(&with("[[seed]]\nkind = \"ask\"\n")).is_empty(),
            "ask without question"
        );
        assert!(
            !problems_of(&with("[[seed]]\nkind = \"item\"\n")).is_empty(),
            "item without text"
        );
        let two =
            "[[seed]]\nkind = \"item\"\ntext = \"a\"\n[[seed]]\nkind = \"item\"\ntext = \"b\"\n";
        assert!(
            problems_of(&with(two))
                .iter()
                .any(|p| p.contains("at most one")),
            "two items"
        );
        let good =
            "[[seed]]\nkind = \"item\"\ntext = \"a\"\n[[seed]]\nkind = \"ask\"\nquestion = \"q\"\n";
        assert_eq!(
            parse(&with(good)).unwrap().seeds.len(),
            2,
            "both kinds parse"
        );
    }

    #[test]
    fn a_file_outside_the_repository_is_refused() {
        assert!(
            !problems_of(&with("[[file]]\npath = \"../x\"\n")).is_empty(),
            "parent"
        );
        assert!(
            !problems_of(&with("[[file]]\npath = \"/x\"\n")).is_empty(),
            "absolute"
        );
    }

    #[test]
    fn a_folder_refuses_a_differing_file_name_and_a_duplicate_name() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("allow-before-publish.toml"), VALID).unwrap();
        std::fs::write(dir.path().join("other.toml"), VALID).unwrap();
        let loaded = load_dir(dir.path()).unwrap();
        assert_eq!(loaded.scenarios.len(), 1, "one loads");
        let messages: Vec<&str> = loaded.problems.iter().map(|p| p.message.as_str()).collect();
        assert!(
            messages
                .iter()
                .any(|m| m.contains("differs from the file name")),
            "{messages:?}"
        );
        assert!(
            messages
                .iter()
                .any(|m| m.contains("duplicate scenario name")),
            "{messages:?}"
        );
    }
}
