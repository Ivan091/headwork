//! Doctor checks for the refusals a bad `~/.headwork/config.toml` value can trigger (`docs/internals.md`, "Doctor: config
//! refusals"). The pure ones come from [`Config::lint`]; the rest look at the disk and git, through `Probe` and the
//! home, so tests run against a temporary home and fakes.

use std::path::{Path, PathBuf};

use headwork_core::config::{
    Delivery, DoneCheckConfig, ExtraWritable, ProjectConfig, Repo, TaskVars, WorktreeCommand,
};
use headwork_core::config_lint::{ConfigLint, LintStatus};
use headwork_core::{Config, Model};

use super::{Check, Doctor};
use crate::ops::{flows, gate, slashed};

const INTERPRETERS: &[&str] = &[
    "bash",
    "sh",
    "python",
    "python3",
    "node",
    "pwsh",
    "powershell",
    "cmd",
];

const LINT_IDS: &[(&str, &str)] = &[
    (
        "models-allowed",
        "every configured model is one of the allowed models",
    ),
    (
        "kinds-known",
        "every task kind named in a list is known and the lists are usable",
    ),
    (
        "user-only-scope",
        "no user_only or long_jobs pattern is a bare common program",
    ),
];

const CONFIG_FIX: &str =
    "edit the keys named above in `~/.headwork/config.toml`, then run `headwork config check`";

/// Every config-refusal check, in order. Run only when the config loaded.
pub(super) fn checks(d: &Doctor<'_>, config: &Config) -> Vec<Check> {
    let mut checks = lint_checks(&config.lint());
    checks.push(project_main(d, config));
    checks.push(project_scripts(d, config));
    checks.push(allowed_repos(d, config));
    checks.push(writable_paths(d, config));
    checks.push(review_flows_named(d, config));
    checks.push(plugin_dir(d, config));
    checks.push(gates_dir(d, config));
    checks
}

#[derive(Debug, Default)]
struct Findings {
    fails: Vec<String>,
    warns: Vec<String>,
}

impl Findings {
    fn fail(&mut self, text: String) {
        self.fails.push(text);
    }

    fn warn(&mut self, text: String) {
        self.warns.push(text);
    }

    fn into_check(self, id: &'static str, ok: &str, fix: &str) -> Check {
        let all: Vec<String> = self.fails.iter().chain(&self.warns).cloned().collect();
        if !self.fails.is_empty() {
            Check::fail(id, all.join("; "), fix)
        } else if !self.warns.is_empty() {
            Check::warn(id, all.join("; "), fix)
        } else {
            Check::ok(id, ok)
        }
    }
}

fn lint_checks(found: &[ConfigLint]) -> Vec<Check> {
    LINT_IDS
        .iter()
        .map(|(id, ok)| {
            let mut findings = Findings::default();
            for lint in found.iter().filter(|lint| lint.id == *id) {
                let text = format!("`{}` {}", lint.key, lint.detail);
                match lint.status {
                    LintStatus::Fail => findings.fail(text),
                    LintStatus::Warn => findings.warn(text),
                }
            }
            findings.into_check(id, ok, CONFIG_FIX)
        })
        .collect()
}

fn enabled(config: &Config) -> impl Iterator<Item = (String, &ProjectConfig)> {
    config
        .projects
        .iter()
        .filter(|(_, project)| project.enabled)
        .map(|(name, project)| (name.to_string(), project))
}

fn project_main(d: &Doctor<'_>, config: &Config) -> Check {
    let mut findings = Findings::default();
    let mut count = 0;
    for (name, project) in enabled(config) {
        count += 1;
        let main = d.home.expand(&project.main);
        if !main.join(".git").exists() {
            findings.fail(format!(
                "project `{name}`: `main` {} is not a git repository",
                slashed(&main)
            ));
        }
        if let Some(parent) = worktree_parent(d, &project.worktree_path, &main)
            && !parent.is_dir()
        {
            findings.fail(format!(
                "project `{name}`: the folder {} for `worktree_path` does not exist",
                slashed(&parent)
            ));
        }
    }
    findings.into_check(
        "project-main",
        &format!("{count} enabled project(s) have a git repository and a worktree folder"),
        "fix `main` or `worktree_path` under `[project.<name>]` in `~/.headwork/config.toml`, or set `enabled = false`",
    )
}

fn worktree_parent(d: &Doctor<'_>, template: &str, main: &Path) -> Option<PathBuf> {
    let main_text = slashed(main);
    let vars = TaskVars {
        slug: "slug",
        branch: "branch",
        main: &main_text,
        worktree: "worktree",
    };
    let path = d.home.expand(&vars.expand(template).ok()?);
    path.parent().map(Path::to_path_buf)
}

/// The program a command runs: its first word, past an interpreter and its flags. `None` when the word is shell
/// syntax and the check cannot tell.
fn program_of<'a>(words: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let mut words = words.into_iter();
    let mut first = words.next()?;
    while is_interpreter(first) {
        first = loop {
            let next = words.next()?;
            if !next.starts_with('-') {
                break next;
            }
        };
    }
    let word = first.trim_matches(['"', '\'']);
    let opaque = word.is_empty() || word.contains(['$', '`', '(', '|', '&', ';', '<', '>']);
    (!opaque).then(|| word.to_owned())
}

fn is_interpreter(word: &str) -> bool {
    let name = word
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(word)
        .to_lowercase();
    let stem = name.strip_suffix(".exe").unwrap_or(&name);
    INTERPRETERS.contains(&stem)
}

#[derive(Debug, PartialEq, Eq)]
enum Resolved {
    Found,
    Missing,
    Unknown,
}

fn resolve(d: &Doctor<'_>, program: Option<String>, main: &Path) -> Resolved {
    let Some(program) = program else {
        return Resolved::Unknown;
    };
    let found = if program.contains(['/', '\\']) || program.starts_with('~') {
        let path = d.home.expand(&program);
        let path = if path.is_absolute() {
            path
        } else {
            main.join(path)
        };
        path.is_file()
    } else {
        d.probe.which(&program).is_some() || main.join(&program).is_file()
    };
    if found {
        Resolved::Found
    } else {
        Resolved::Missing
    }
}

fn project_scripts(d: &Doctor<'_>, config: &Config) -> Check {
    let mut findings = Findings::default();
    for (name, project) in enabled(config) {
        let main = d.home.expand(&project.main);
        let main_text = slashed(&main);
        let vars = TaskVars {
            slug: "slug",
            branch: "branch",
            main: &main_text,
            worktree: "worktree",
        };
        for (key, template) in script_templates(project) {
            let program = vars
                .expand(template)
                .ok()
                .and_then(|text| program_of(text.split_whitespace()));
            match resolve(d, program, &main) {
                Resolved::Found => {}
                Resolved::Missing => findings.fail(format!(
                    "project `{name}`: `{key}` runs `{}` which is neither in {} nor on PATH",
                    template.trim(),
                    main_text
                )),
                Resolved::Unknown => findings.warn(format!(
                    "project `{name}`: cannot tell whether `{key}` (`{}`) resolves",
                    template.trim()
                )),
            }
        }
        if let Some(DoneCheckConfig { command, .. }) = &project.done_check {
            let program = program_of(command.iter().map(String::as_str));
            if resolve(d, program, &main) != Resolved::Found {
                findings.warn(format!(
                    "project `{name}`: `done_check.command` `{}` does not resolve in {main_text} or on PATH, \
                     so the check answers only Unsure",
                    command.join(" ")
                ));
            }
        }
    }
    findings.into_check(
        "project-scripts",
        "the delivery, worktree and done-check programs resolve",
        "fix `deliver`, `worktree_new`, `worktree_remove` or `done_check.command` under `[project.<name>]`, \
         or add the script to the main checkout",
    )
}

fn script_templates(project: &ProjectConfig) -> Vec<(&'static str, &str)> {
    let mut found = Vec::new();
    if let Delivery::Command(text) = &project.deliver {
        found.push(("deliver", text.as_str()));
    }
    if let WorktreeCommand::Command(text) = &project.worktree_new {
        found.push(("worktree_new", text.as_str()));
    }
    if let WorktreeCommand::Command(text) = &project.worktree_remove {
        found.push(("worktree_remove", text.as_str()));
    }
    found
}

fn allowed_repos(d: &Doctor<'_>, config: &Config) -> Check {
    let mut findings = Findings::default();
    for (name, project) in enabled(config).filter(|(_, project)| !project.allowed_repos.is_empty())
    {
        let main = d.home.expand(&project.main);
        if !main.join(".git").exists() {
            continue;
        }
        let main_text = slashed(&main);
        let origin = d
            .probe
            .run("git", &["-C", &main_text, "remote", "get-url", "origin"])
            .and_then(|text| text.lines().next().and_then(Repo::from_remote));
        let list = project
            .allowed_repos
            .iter()
            .map(Repo::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        match origin {
            None => findings.warn(format!(
                "project `{name}`: cannot read `origin` of {main_text}"
            )),
            Some(origin)
                if !project
                    .allowed_repos
                    .iter()
                    .any(|repo| repo.as_str().eq_ignore_ascii_case(origin.as_str())) =>
            {
                findings.fail(format!(
                    "project `{name}`: `allowed_repos` ({list}) lacks the origin {origin}, so every push and close is refused"
                ));
            }
            Some(_) => {}
        }
    }
    findings.into_check(
        "allowed-repos",
        "each `allowed_repos` holds the origin of its main checkout",
        "add the origin as `owner/name` to `allowed_repos` under `[project.<name>]`",
    )
}

fn covers(root: &str, main: &str) -> bool {
    let norm = |text: &str| text.replace('\\', "/").trim_end_matches('/').to_lowercase();
    let (root, main) = (norm(root), norm(main));
    main == root || main.starts_with(&format!("{root}/"))
}

fn writable_paths(d: &Doctor<'_>, config: &Config) -> Check {
    let mut findings = Findings::default();
    let mut missing = |key: String, path: &str| {
        let expanded = d.home.expand(path);
        if !expanded.exists() {
            findings.warn(format!("`{key}` {} does not exist", slashed(&expanded)));
        }
    };
    config
        .hooks
        .writable
        .iter()
        .for_each(|path| missing("hooks.writable".to_owned(), path));
    config
        .hooks
        .brief_writable
        .iter()
        .for_each(|path| missing("hooks.brief_writable".to_owned(), path));
    for (name, project) in &config.projects {
        project
            .read_only_paths
            .iter()
            .for_each(|path| missing(format!("project.{name}.read_only_paths"), path));
        project
            .extra_writable
            .iter()
            .for_each(|ExtraWritable { path, .. }| {
                missing(format!("project.{name}.extra_writable"), path);
            });
    }
    for (name, project) in enabled(config) {
        let main = slashed(&d.home.expand(&project.main));
        for path in &project.read_only_paths {
            let expanded = slashed(&d.home.expand(path));
            if covers(&expanded, &main) {
                findings.fail(format!(
                    "project `{name}`: `read_only_paths` entry {expanded} is the main checkout or a parent of it, so every write is refused"
                ));
            }
        }
    }
    findings.into_check(
        "writable-paths",
        "the writable and read-only paths exist and none covers a main checkout",
        "fix or create the path named above under `[hooks]` or `[project.<name>]` in `~/.headwork/config.toml`",
    )
}

fn review_flows_named(d: &Doctor<'_>, config: &Config) -> Check {
    let allowed: Vec<Model> = if config.models.allowed.is_empty() {
        Model::ALL.to_vec()
    } else {
        config.models.allowed.clone()
    };
    let mut findings = Findings::default();
    for (kind, flow) in &config.reviews.flows {
        if let Err(problem) = flows::load_flow(d.home.root(), flow, &allowed) {
            findings.fail(format!("`reviews.flows.{kind}` = `{flow}`: {problem}"));
        }
    }
    findings.into_check(
        "review-flows-named",
        "every flow `reviews.flows` names exists",
        "name a flow `headwork flow check` lists, or add its file under <home>/flows",
    )
}

fn plugin_dir(d: &Doctor<'_>, config: &Config) -> Check {
    let Some(dir) = config.hooks.plugin_dir.as_deref() else {
        return Check::ok("plugin-dir", "`hooks.plugin_dir` is not set");
    };
    let path = d.home.expand(dir);
    if path.join("hooks/hooks.json").is_file() {
        Check::ok(
            "plugin-dir",
            format!("{} holds hooks/hooks.json", slashed(&path)),
        )
    } else {
        Check::fail(
            "plugin-dir",
            format!(
                "`hooks.plugin_dir` {} is not a folder holding hooks/hooks.json",
                slashed(&path)
            ),
            "point `plugin_dir` under `[hooks]` at the repository's `plugin` folder, or remove it",
        )
    }
}

fn gates_dir(d: &Doctor<'_>, config: &Config) -> Check {
    gate::gate_dir(d.home, &config.gates).map_or_else(
        || {
            Check::warn(
                "gates-dir",
                "no gate slot folder resolves, so `gate run` runs without a slot",
                "set `dir` under `[gates]` or `HEADWORK_GATE_DIR`",
            )
        },
        |dir| Check::ok("gates-dir", format!("slots live in {}", slashed(&dir))),
    )
}
