//! The soft rules hooks inject: `global.md`, the role's `orchestrator.md` or `worker.md`, and the project's
//! `<project>.md`.
//!
//! Each file comes from the rules folder (`machine.rules_dir`, else `<home>/rules`); `orchestrator.md` and `worker.md`
//! fall back to `root.md` and `child.md` there, their names before 2026-11-14, then to the copies built into the binary
//! from the repository's `rules/`. Placeholders such as `{name}` and `{close}` are filled per session, and
//! `{orchestrator}` with the orchestrator's address, which is part of the hash so a new address reaches every session.
//! `{stray}`, `{kill}` and `{tick_install}` take the words of the OS headwork runs on ([`Platform`]).
//! A role file headwork wrote is recorded by hash in `.managed` and refreshed while it still matches; any other copy is an
//! override and stays.
//! A keep task's rules lose their "Closing yourself" section.
//!
//! Leads (`docs/leads.md`): a lead's rules are `worker.md` and `lead.md`; a lead's and a part's `worker.md` lose the
//! "When your brief makes you a lead" section, which is the convention for plain workers. `{parent}` is where the
//! worker reports: its lead's address for a part, the orchestrator's for a lead or a plain worker.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use headwork_adapters::host::TerminalHost;
use headwork_core::config::{Delivery, EXPLORE_KIND, REVIEW_KIND};
use headwork_core::{Config, MergeMode, Platform, Role, TaskShape};
use headwork_store::{AddedRule, Store, Task, TaskId};

use super::slashed;
use crate::home::Home;

/// The built-in `orchestrator.md`.
pub const ORCHESTRATOR_RULES: &str = include_str!("../../../../rules/orchestrator.md");
/// The built-in `worker.md`.
pub const WORKER_RULES: &str = include_str!("../../../../rules/worker.md");
/// The built-in `lead.md`, added to a lead's worker rules.
pub const LEAD_RULES: &str = include_str!("../../../../rules/lead.md");
/// The built-in `explorer.md`, added to the rules of a task of kind `explore`.
pub const EXPLORER_RULES: &str = include_str!("../../../../rules/explorer.md");

/// The heading of `explorer.md`'s section for a part of an exploration; the other sections are left out for a part.
pub const EXPLORER_PART_HEADING: &str = "## You are a part of an exploration";

/// The heading of `explorer.md`'s section for an exploration that ends in a report and the `Backlog` ask; an epic explorer
/// gets [`EPIC_EXPLORER_HEADING`] instead.
pub const EXPLORER_REPORT_HEADING: &str = "## You explore: a report, then the Backlog ask";

/// The heading of `explorer.md`'s section for an epic explorer (`docs/backlog.md`, section 12), given instead of
/// [`EXPLORER_REPORT_HEADING`].
pub const EPIC_EXPLORER_HEADING: &str = "## You explore an epic";

/// The heading of `explorer.md`'s section for an item's analyzer (`docs/backlog.md`, section 15).
///
/// It is given instead of [`EXPLORER_REPORT_HEADING`] and [`EPIC_EXPLORER_HEADING`], before and after its item becomes an
/// epic.
pub const ANALYZER_HEADING: &str = "## You analyze an idea";

/// The built-in `reviewer.md`, added to the rules of a part of kind `review`.
pub const REVIEWER_RULES: &str = include_str!("../../../../rules/reviewer.md");

/// The heading of the section a keep task's rules leave out.
pub const CLOSING_HEADING: &str = "## Closing yourself";

/// The heading of `worker.md`'s section for a plain worker that leads by convention; a lead and a part leave it out.
pub const PLAIN_LEAD_HEADING: &str = "## When your brief makes you a lead";

/// The heading of `lead.md`'s section on parts: the only part of it an explore lead gets, whose `explorer.md` covers
/// the rest; a review lead gets none of `lead.md`.
pub const PARTS_HEADING: &str = "## Parts";

/// The heading of `lead.md`'s section that has a lead ask the user before it closes; left out when
/// `[leads] ask_before_close` is off, for a `silent` task and for a keep task.
pub const ASK_BEFORE_CLOSE_HEADING: &str = "## Ask before you close";

/// The heading of the section of a lead's rules that closes without a question while its task is clean.
pub const CLOSE_WHEN_CLEAN_HEADING: &str = "## Close when clean";

/// The heading of `worker.md`'s section that has a worker merge its own pull request when clean; left out unless the task
/// has `merge: auto`.
pub const MERGE_WHEN_CLEAN_HEADING: &str = "## Merge when clean";

/// The file in the rules folder that records the hash of each role file headwork wrote, one `<name> <hash>` line each.
///
/// A role file whose content still has its recorded hash is a copy headwork owns: it is replaced when the built-in changes.
/// A role file with another hash was edited by hand and stays an override.
pub const MANAGED_FILE: &str = ".managed";

/// The most `additionalContext` a hook may return before Claude moves it to a file.
pub const CONTEXT_LIMIT: usize = 10_000;

/// The most the built-in rules of any role may render to: three quarters of [`CONTEXT_LIMIT`], leaving room for the
/// digest, a project's file and the rules added with `rule_add`.
///
/// The hook tests render every built-in role and task shape against it, so built-in rules that outgrow it fail the
/// gate instead of reaching a session as a pointer to the files.
pub const RULES_BUDGET: usize = CONTEXT_LIMIT / 4 * 3;

const _: () = assert!(
    ORCHESTRATOR_RULES.len() <= RULES_BUDGET,
    "the built-in orchestrator rules outgrew RULES_BUDGET"
);

/// The rules files as read, with a hash of all of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleFiles {
    dir: PathBuf,
    global: Option<String>,
    orchestrator: String,
    worker: String,
    lead: String,
    reviewer: String,
    explorer: String,
    address: String,
    projects: Vec<(String, String)>,
    added: Vec<AddedRule>,
    managed: BTreeMap<String, String>,
    legacy_orchestrator: Option<String>,
    legacy_worker: Option<String>,
    hash: String,
}

/// What a worker's rules are filled with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card<'a> {
    /// The task.
    pub task: &'a Task,
    /// Its folder: the worktree, or the main checkout.
    pub dir: &'a Path,
    /// For a part, its lead's address (the lead's task name); `None` reports to the orchestrator.
    pub parent: Option<&'a str>,
    /// Whether the task explores an epic: its explorer rules are the epic section instead of the report one.
    pub epic: bool,
    /// Whether the task analyzes a backlog item: its explorer rules are the analyzer section alone, whatever `epic` says.
    pub analyzer: bool,
}

impl RuleFiles {
    /// Reads the rules folder; `added` are the rules added with `rule_add`, which join the files, and `address` is where
    /// workers send their messages to the orchestrator (see [`orchestrator_address`]).
    ///
    /// # Errors
    ///
    /// Fails when a file exists and cannot be read.
    pub fn load(home: &Home, config: &Config, added: &[AddedRule], address: &str) -> Result<Self> {
        let dir = config
            .machine
            .rules_dir
            .as_deref()
            .map_or_else(|| home.root().join("rules"), |dir| home.expand(dir));
        let read = |name: &str| read_file(&dir, name);
        let managed = read_managed(&dir)?;
        let own = |name: &str| -> Result<Option<String>> {
            Ok(read(name)?.filter(|text| !is_managed(&managed, name, text)))
        };
        let global = read("global.md")?;
        let own_orchestrator = own("orchestrator.md")?;
        let legacy_orchestrator = match own_orchestrator {
            Some(_) => None,
            None => read("root.md")?,
        };
        let orchestrator = own_orchestrator
            .or_else(|| legacy_orchestrator.clone())
            .unwrap_or_else(|| ORCHESTRATOR_RULES.to_owned());
        let own_worker = own("worker.md")?;
        let legacy_worker = match own_worker {
            Some(_) => None,
            None => read("child.md")?,
        };
        let worker = own_worker
            .or_else(|| legacy_worker.clone())
            .unwrap_or_else(|| WORKER_RULES.to_owned());
        let lead = own("lead.md")?.unwrap_or_else(|| LEAD_RULES.to_owned());
        let reviewer = own("reviewer.md")?.unwrap_or_else(|| REVIEWER_RULES.to_owned());
        let explorer = own("explorer.md")?.unwrap_or_else(|| EXPLORER_RULES.to_owned());
        let mut projects = Vec::new();
        for name in config.projects.keys() {
            if let Some(text) = read(&format!("{name}.md"))? {
                projects.push((name.to_string(), text));
            }
        }
        let mut all = format!(
            "{}\u{0}{orchestrator}\u{0}{worker}\u{0}{lead}\u{0}{reviewer}\u{0}{explorer}\u{0}{address}",
            global.as_deref().unwrap_or_default()
        );
        for (name, text) in &projects {
            all.extend(["\u{0}", name.as_str(), "\u{0}", text.as_str()]);
        }
        for rule in added {
            all.extend(["\u{0}", rule.scope.as_str(), "\u{0}", rule.body.as_str()]);
        }
        Ok(Self {
            dir,
            global,
            orchestrator,
            worker,
            lead,
            reviewer,
            explorer,
            address: address.to_owned(),
            projects,
            added: added.to_vec(),
            managed,
            legacy_orchestrator,
            legacy_worker,
            hash: format!("{:016x}", fnv1a(all.as_bytes())),
        })
    }

    /// The rules folder.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// What the rules folder lacks or has stale: the built-in role files that are missing or are older copies headwork
    /// wrote itself, and `added.md` when it differs from the rules added with `rule_add`. A role file edited by hand is
    /// an override and is not listed (see [`RuleFiles::overrides`]). Empty when the folder is as [`RuleFiles::render`]'s
    /// pointer says.
    #[must_use]
    pub fn folder_problems(&self) -> Vec<String> {
        self.folder_wanted()
            .into_iter()
            .filter(|(name, text, role)| {
                let current = std::fs::read_to_string(self.dir.join(name)).ok();
                current.is_none_or(|found| {
                    found != *text && (!*role || is_managed(&self.managed, name, &found))
                })
            })
            .map(|(name, _, _)| name.to_owned())
            .collect()
    }

    /// The role files in the rules folder that were edited by hand and differ from the built-in, so they shadow it.
    #[must_use]
    pub fn overrides(&self) -> Vec<String> {
        self.folder_wanted()
            .into_iter()
            .filter(|(_, _, role)| *role)
            .filter(|(name, text, _)| {
                std::fs::read_to_string(self.dir.join(name))
                    .is_ok_and(|found| found != *text && !is_managed(&self.managed, name, &found))
            })
            .map(|(name, _, _)| name.to_owned())
            .collect()
    }

    /// Writes what [`RuleFiles::folder_problems`] lists: missing role files, role files that are still the copy headwork
    /// wrote (never overwriting an override) and a current `added.md`. The hash of each role file written, and of each
    /// role file already equal to the built-in, is recorded in [`MANAGED_FILE`], merged with what is on disk. Returns the
    /// names written.
    ///
    /// # Errors
    ///
    /// Fails when the folder or a file cannot be written.
    pub fn sync_folder(&self) -> Result<Vec<String>> {
        let problems = self.folder_problems();
        let wanted = self.folder_wanted();
        let unrecorded = |name: &str, text: &str, role: bool| {
            role && std::fs::read_to_string(self.dir.join(name))
                .is_ok_and(|found| found == text && !is_managed(&self.managed, name, &found))
        };
        if problems.is_empty()
            && !wanted
                .iter()
                .any(|(name, text, role)| unrecorded(name, text, *role))
        {
            return Ok(problems);
        }
        std::fs::create_dir_all(&self.dir)
            .with_context(|| format!("creating {}", self.dir.display()))?;
        let mut managed = read_managed(&self.dir)?;
        for (name, text, role) in &wanted {
            if problems.iter().any(|problem| problem == name) {
                let path = self.dir.join(name);
                std::fs::write(&path, text)
                    .with_context(|| format!("writing {}", path.display()))?;
                if *role {
                    managed.insert((*name).to_owned(), hash_of(text));
                    self.write_managed(&managed)?;
                }
            } else if unrecorded(name, text, *role) {
                managed.insert((*name).to_owned(), hash_of(text));
                self.write_managed(&managed)?;
            }
        }
        Ok(problems)
    }

    fn write_managed(&self, managed: &BTreeMap<String, String>) -> Result<()> {
        let lines = managed
            .iter()
            .fold(String::new(), |mut lines, (name, hash)| {
                lines.extend([
                    name.as_str(),
                    " ",
                    hash.as_str(),
                    "
",
                ]);
                lines
            });
        let path = self.dir.join(MANAGED_FILE);
        std::fs::write(&path, lines).with_context(|| format!("writing {}", path.display()))
    }

    fn folder_wanted(&self) -> Vec<(&'static str, String, bool)> {
        let mut wanted = vec![
            (
                "orchestrator.md",
                self.legacy_orchestrator
                    .clone()
                    .unwrap_or_else(|| ORCHESTRATOR_RULES.to_owned()),
                true,
            ),
            (
                "worker.md",
                self.legacy_worker
                    .clone()
                    .unwrap_or_else(|| WORKER_RULES.to_owned()),
                true,
            ),
            ("lead.md", LEAD_RULES.to_owned(), true),
            ("reviewer.md", REVIEWER_RULES.to_owned(), true),
            ("explorer.md", EXPLORER_RULES.to_owned(), true),
        ];
        let added: Vec<String> = self
            .added
            .iter()
            .map(|rule| format!("- ({}) {}", rule.scope, rule.body.trim()))
            .collect();
        wanted.push((
            "added.md",
            format!(
                "## Rules added with rule_add

{}
",
                added.join(
                    "
"
                )
            ),
            false,
        ));
        if self.added.is_empty() {
            wanted.pop();
        }
        wanted
    }

    /// The worker rules' section headed `heading`, as the files hold it; empty when the worker file has no such section.
    #[must_use]
    pub fn worker_section(&self, heading: &str) -> String {
        section(&self.worker, heading)
    }

    /// The hash of every rules file; a change bumps the rules version.
    #[must_use]
    pub fn hash(&self) -> &str {
        &self.hash
    }

    /// The rules a session gets, placeholders filled. A text over [`CONTEXT_LIMIT`] becomes a short pointer to the
    /// files instead.
    #[must_use]
    pub fn render(
        &self,
        role: Role,
        config: &Config,
        exe: &Path,
        card: Option<&Card<'_>>,
    ) -> String {
        let mut parts: Vec<String> = Vec::new();
        if let Some(global) = &self.global {
            parts.push(global.clone());
        }
        match role {
            Role::Orchestrator => parts.push(self.orchestrator.clone()),
            Role::Worker => {
                let keep = card.is_some_and(|card| card.task.keep);
                let shape = card.map_or(TaskShape::Plain, |card| card.task.shape);
                let asks = card.is_none_or(|card| config.leads.asks_before_close(card.task.close));
                let clean =
                    card.is_some_and(|card| config.leads.closes_when_clean(card.task.close));
                let mut worker = if keep {
                    without_closing(&self.worker)
                } else {
                    self.worker.clone()
                };
                if !matches!(shape, TaskShape::Plain) {
                    worker = without_section(&worker, PLAIN_LEAD_HEADING);
                }
                if card.is_none_or(|card| card.task.merge != MergeMode::Auto) {
                    worker = without_section(&worker, MERGE_WHEN_CLEAN_HEADING);
                }
                parts.push(worker);
                let kind = card.map(|card| card.task.kind.as_str());
                if shape.is_lead() && kind == Some(EXPLORE_KIND) {
                    parts.push(section(&self.lead, PARTS_HEADING));
                }
                if shape.is_lead() && kind != Some(REVIEW_KIND) && kind != Some(EXPLORE_KIND) {
                    let mut lead = self.lead.clone();
                    if keep || !clean {
                        lead = without_section(&lead, CLOSE_WHEN_CLEAN_HEADING);
                    }
                    if keep || !asks {
                        lead = without_section(&lead, ASK_BEFORE_CLOSE_HEADING);
                    }
                    parts.push(lead);
                }
                if card.is_some_and(|card| card.task.kind == REVIEW_KIND) {
                    parts.push(self.reviewer.clone());
                }
                if let Some(card) = card.filter(|card| card.task.kind == EXPLORE_KIND) {
                    parts.push(explorer_rules(&self.explorer, shape, card.focus()));
                }
                if let Some(card) = card
                    && let Some((_, text)) = self
                        .projects
                        .iter()
                        .find(|(name, _)| name == card.task.project().as_str())
                {
                    parts.push(text.clone());
                }
            }
        }
        let project = card.map(|card| card.task.project().as_str());
        let scopes = ["global", role.as_str()].into_iter().chain(project);
        let added: Vec<String> = scopes
            .flat_map(|scope| self.added.iter().filter(move |rule| rule.scope == scope))
            .map(|rule| format!("- {}", rule.body.trim()))
            .collect();
        if !added.is_empty() {
            parts.push(format!(
                "## Rules added by the orchestrator\n\n{}",
                added.join("\n")
            ));
        }
        let parent = card.and_then(|card| card.parent).unwrap_or(&self.address);
        let text = fill(&parts.join("\n\n"), config, exe, card)
            .replace(&slot("parent"), parent)
            .replace(&slot("orchestrator"), &self.address);
        if text.len() <= CONTEXT_LIMIT {
            return text;
        }
        let dir = slashed(&self.dir);
        let added = if self.added.is_empty() {
            String::new()
        } else {
            format!(", {dir}/added.md (rules added with rule_add)")
        };
        format!(
            "headwork: your rules are longer than a hook may inject. Read them now, in this order: {dir}/global.md (if \
             present), {dir}/{}.md, your project's file there (if present){added}.",
            role.as_str()
        )
    }
}

/// Reads the rules as [`RuleFiles::load`] does, with the store's soft rules and the orchestrator's address.
///
/// # Errors
///
/// Fails when the store fails or a rules file cannot be read.
pub fn current(
    store: &Store,
    home: &Home,
    config: &Config,
    host: &dyn TerminalHost,
) -> Result<RuleFiles> {
    let address = orchestrator_address(store, host)?;
    let files = RuleFiles::load(home, config, &store.active_rules()?, &address)?;
    files.sync_folder().ok();
    Ok(files)
}

/// Where workers send their messages to the orchestrator.
///
/// The name of the live orchestrator session in the store, else the `-n` name of an unmanaged `claude -n orchestrator`
/// or `claude -n root` the host runs, else `orchestrator`. The host is asked only when the store knows no live
/// orchestrator; a host that does not answer counts as running none.
///
/// # Errors
///
/// Fails when the store fails.
pub fn orchestrator_address(store: &Store, host: &dyn TerminalHost) -> Result<String> {
    if let Some(session) = store.live_orchestrator_session()? {
        return Ok(session.rc_name);
    }
    let panes = host.panes().unwrap_or_default();
    Ok(headwork_core::orchestrator_address(
        None,
        panes
            .iter()
            .filter(|pane| pane.running)
            .map(|pane| pane.command.as_str()),
    ))
}

/// Drops the "Closing yourself" section, up to the next heading of the same level or the end.
#[must_use]
pub fn without_closing(text: &str) -> String {
    without_section(text, CLOSING_HEADING)
}

impl Card<'_> {
    /// The section of `explorer.md` its explorer rules keep, when not the report one.
    const fn focus(&self) -> Option<&'static str> {
        if self.analyzer {
            Some(ANALYZER_HEADING)
        } else if self.epic {
            Some(EPIC_EXPLORER_HEADING)
        } else {
            None
        }
    }
}

/// `explorer.md` for a task of kind `explore`: a part gets only its own section; an analyzer (`focus` is
/// [`ANALYZER_HEADING`]) or an epic explorer ([`EPIC_EXPLORER_HEADING`]) that section alone, taken from the built-in rules
/// when the rules folder copy predates it; any other lead or plain task the report section.
fn explorer_rules(text: &str, shape: TaskShape<TaskId>, focus: Option<&str>) -> String {
    if matches!(shape, TaskShape::Part { .. }) {
        let mut out = String::new();
        let mut keep = false;
        for line in text.lines() {
            if line.starts_with("## ") {
                keep = line.trim_end() == EXPLORER_PART_HEADING;
            }
            if keep {
                out.push_str(line);
                out.push('\n');
            }
        }
        out
    } else {
        let own = focus.unwrap_or(EXPLORER_REPORT_HEADING);
        let kept = [
            EXPLORER_PART_HEADING,
            EXPLORER_REPORT_HEADING,
            EPIC_EXPLORER_HEADING,
            ANALYZER_HEADING,
        ]
        .into_iter()
        .filter(|heading| *heading != own)
        .fold(text.to_owned(), |kept, heading| {
            without_section(&kept, heading)
        });
        match focus {
            Some(heading) if !has_section(text, heading) => {
                format!("{kept}\n{}", section(EXPLORER_RULES, heading))
            }
            Some(_) | None => kept,
        }
    }
}

fn has_section(text: &str, heading: &str) -> bool {
    text.lines().any(|line| line.trim_end() == heading)
}

/// The `## ` section headed `heading` with its heading line, up to the next heading of the same level or the end; empty
/// when there is none. An epic explorer takes its section from the built-in rules when a rules folder copy predates it.
fn section(text: &str, heading: &str) -> String {
    let mut out = String::new();
    let mut keep = false;
    for line in text.lines() {
        if line.starts_with("## ") {
            keep = line.trim_end() == heading;
        }
        if keep {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Drops the `## ` section headed `heading`, up to the next heading of the same level or the end.
#[must_use]
pub fn without_section(text: &str, heading: &str) -> String {
    let mut out = Vec::new();
    let mut skipping = false;
    for line in text.lines() {
        if line.trim_end() == heading {
            skipping = true;
            continue;
        }
        if skipping && line.starts_with("## ") {
            skipping = false;
        }
        if !skipping {
            out.push(line);
        }
    }
    let mut joined = out.join("\n").trim_end().to_owned();
    joined.push('\n');
    joined
}

fn fill(text: &str, config: &Config, exe: &Path, card: Option<&Card<'_>>) -> String {
    let exe_text = slashed(exe);
    let mode = if config.hooks.enforce {
        "enforced"
    } else {
        "in shadow mode"
    };
    let mut out = text
        .replace(&slot("exe"), &exe_text)
        .replace(&slot("mode"), mode);
    out = platform_words(&out, Platform::current());
    if let Some(card) = card {
        let task = card.task;
        let name = task.name.to_string();
        let deliver = match config.project(task.project()).map(|project| &project.deliver) {
            Some(Delivery::Command(command)) => format!(
                "`{command}` from your folder; it replaces the global commit, push, create-pr, contribute and ship skills"
            ),
            Some(Delivery::Pr) | None => {
                "the global `contribute` and `ship` skills: branch, commit, push, pull request, merge".to_owned()
            }
        };
        out = out
            .replace(&slot("name"), &name)
            .replace(&slot("project"), task.project().as_str())
            .replace(&slot("brief"), &task.brief_path)
            .replace(&slot("dir"), &slashed(card.dir))
            .replace(&slot("deliver"), &deliver)
            .replace(&slot("close"), &format!("\"{exe_text}\" close {name}"));
    }
    out
}

/// Fills the placeholders that name system programs with `platform`'s words.
#[must_use]
pub fn platform_words(text: &str, platform: Platform) -> String {
    text.replace(&slot("stray"), platform.stray_shells())
        .replace(&slot("kill"), platform.kill_tools())
        .replace(&slot("tick_install"), platform.tick_install())
}

/// FNV-1a, 64 bits: enough to notice a changed file.
#[must_use]
pub fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn read_file(dir: &Path, name: &str) -> Result<Option<String>> {
    let path = dir.join(name);
    match std::fs::read_to_string(&path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}

fn read_managed(dir: &Path) -> Result<BTreeMap<String, String>> {
    Ok(read_file(dir, MANAGED_FILE)?
        .unwrap_or_default()
        .lines()
        .filter_map(|line| line.split_once(' '))
        .map(|(name, hash)| (name.to_owned(), hash.trim().to_owned()))
        .collect())
}

fn hash_of(text: &str) -> String {
    format!("{:016x}", fnv1a(text.as_bytes()))
}

fn is_managed(managed: &BTreeMap<String, String>, name: &str, text: &str) -> bool {
    managed.get(name).is_some_and(|hash| *hash == hash_of(text))
}

/// A placeholder as the rules files spell it: `{name}`.
fn slot(name: &str) -> String {
    ["{", name, "}"].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_epic_explorer_gets_the_built_in_epic_section_when_the_rules_folder_copy_lacks_it() {
        let old =
            format!("{EXPLORER_REPORT_HEADING}\n\n- report\n\n{EXPLORER_PART_HEADING}\n\n- part\n");
        let epic = explorer_rules(&old, TaskShape::Plain, Some(EPIC_EXPLORER_HEADING));
        assert!(
            epic.contains(EPIC_EXPLORER_HEADING),
            "built-in epic section added: {epic}"
        );
        assert!(
            !epic.contains(EXPLORER_REPORT_HEADING),
            "report section dropped: {epic}"
        );
        let plain = explorer_rules(&old, TaskShape::Plain, None);
        assert!(
            !plain.contains(EPIC_EXPLORER_HEADING),
            "a plain explorer gets no epic section: {plain}"
        );
    }
}
