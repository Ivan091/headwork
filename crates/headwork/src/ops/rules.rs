//! The soft rules hooks inject: `global.md`, `worker.md` and the project's `<project>.md`.
//!
//! Each file comes from the rules folder (`<home>/rules`); `worker.md` falls back to `child.md` there, its name before
//! 2026-11-14, then to the copy built into the binary from the repository's `rules/`. Placeholders such as `{name}` and
//! `{close}` are filled per session.
//! `{stray}`, `{kill}` and `{tick_install}` take the words of the OS headwork runs on ([`Platform`]).
//! A role file headwork wrote is recorded by hash in `.managed` and refreshed while it still matches; any other copy is an
//! override and stays.
//! A keep task's rules lose their "Closing yourself" section and gain "Standing session", which other tasks lose. A keep
//! task with a loop also gains "Improvement loop", with `{loop}` filled with its goal and metric.
//!
//! Leads (`docs/leads.md`): a lead's rules are `worker.md` and `lead.md`; a lead's and a part's `worker.md` lose the
//! "When your brief makes you a lead" section, which is the convention for plain workers. `{parent}` is a part's
//! lead's address, the lead's shown name.
//!
//! Delivery: Claude Code moves a hook string over [`CONTEXT_LIMIT`] characters to a file and shows a preview, and each
//! hook string is measured on its own. So [`delivery`] sends rules that fit as one string, cuts longer ones at a `## `
//! heading into two parts for the `session-start` and `session-rules` hooks, and only when two are not enough writes one
//! rendered file under `rules/rendered/` and points at it. Every file written in the rules folder is renamed into place,
//! since the two hooks read it at the same time.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use headwork_core::config::{Delivery, EXPLORE_KIND, REVIEW_KIND};
use headwork_core::{Config, MergeMode, Platform, Role, TaskShape};
use headwork_store::{Task, TaskId};

use super::slashed;
use crate::home::Home;

/// The built-in `worker.md`.
pub const WORKER_RULES: &str = include_str!("../../../../rules/worker.md");
/// The built-in `lead.md`, added to a lead's worker rules.
pub const LEAD_RULES: &str = include_str!("../../../../rules/lead.md");
/// The built-in `explorer.md`, added to the rules of a task of kind `explore`.
pub const EXPLORER_RULES: &str = include_str!("../../../../rules/explorer.md");
/// The built-in `console.md`, the rules of the console session (`headwork console`).
pub const CONSOLE_RULES: &str = include_str!("../../../../rules/console.md");

/// The built-in `desk.md`, the rules of the desk session (`headwork desk`).
pub const DESK_RULES: &str = include_str!("../../../../rules/desk.md");

/// What the rules of a part of a lead gain: where it sends its report.
pub const PART_RULES: &str = "## You are a part of a lead

Your lead is the session `{parent}`. Send it your report and tell it when you are stuck with `SendMessage`; the lead
passes on to the user what matters.";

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

/// The heading of the section only a keep task's rules keep.
pub const STANDING_HEADING: &str = "## Standing session";

/// The heading of `lead.md`'s section on the lead as the user's counterpart; a loop leaves it out, since it picks its own
/// work and confirms no scope.
pub const LEAD_HEADING: &str = "## You are the lead of this task";

/// The heading of `lead.md`'s section on parts and their review levels; a loop leaves it out.
pub const PARTS_HEADING: &str = "## Silent or confirm, and review";

/// The most characters of a loop's goal its rules show.
const GOAL_SHOWN: usize = 500;

/// The heading of the section only the rules of a keep task with a loop keep.
pub const LOOP_HEADING: &str = "## Improvement loop";

/// The heading of `worker.md`'s section for a plain worker that leads by convention; a lead and a part leave it out.
pub const PLAIN_LEAD_HEADING: &str = "## When your brief makes you a lead";

/// The heading of `lead.md`'s section that has a lead ask the user before it closes; left out when
/// `[leads] ask_before_close` is off, for a `silent` task and for a keep task.
pub const ASK_BEFORE_CLOSE_HEADING: &str = "## Ask before you close";

/// The heading of the section of a lead's rules that closes without a question while its task is clean.
pub const CLOSE_WHEN_CLEAN_HEADING: &str = "## Close when clean";

/// The heading of `worker.md`'s section that has a worker merge its own pull request when clean; left out unless the task
/// has `merge: auto`.
pub const MERGE_WHEN_CLEAN_HEADING: &str = "## Merge when clean";

/// The heading of `worker.md`'s section on PR comments; left out for an explorer, whose task has no pull request.
pub const PR_COMMENTS_HEADING: &str = "## PR comments";

/// The file in the rules folder that records the hash of each role file headwork wrote, one `<name> <hash>` line each.
///
/// A role file whose content still has its recorded hash is a copy headwork owns: it is replaced when the built-in changes.
/// A role file with another hash was edited by hand and stays an override.
pub const MANAGED_FILE: &str = ".managed";

/// The most `additionalContext` a hook may return before Claude moves it to a file.
pub const CONTEXT_LIMIT: usize = 10_000;

/// The rules files as read, with a hash of all of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleFiles {
    dir: PathBuf,
    global: Option<String>,
    worker: String,
    lead: String,
    reviewer: String,
    explorer: String,
    console: String,
    desk: String,
    projects: Vec<(String, String)>,
    managed: BTreeMap<String, String>,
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
    /// For a part, its lead's address (the lead's shown name, `sessions.rc_name`); `None` for a task that is no part.
    pub parent: Option<&'a str>,
    /// Whether the task explores an epic: its explorer rules are the epic section instead of the report one.
    pub epic: bool,
    /// Whether the task analyzes a backlog item: its explorer rules are the analyzer section alone, whatever `epic` says.
    pub analyzer: bool,
}

impl RuleFiles {
    /// Reads the rules folder.
    ///
    /// # Errors
    ///
    /// Fails when a file exists and cannot be read.
    pub fn load(home: &Home, config: &Config) -> Result<Self> {
        let dir = home.root().join("rules");
        let read = |name: &str| read_file(&dir, name);
        let managed = read_managed(&dir)?;
        let own = |name: &str| -> Result<Option<String>> {
            Ok(read(name)?.filter(|text| !is_managed(&managed, name, text)))
        };
        let global = read("global.md")?;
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
        let console = own("console.md")?.unwrap_or_else(|| CONSOLE_RULES.to_owned());
        let desk = own("desk.md")?.unwrap_or_else(|| DESK_RULES.to_owned());
        let mut projects = Vec::new();
        for name in config.projects.keys() {
            if let Some(text) = read(&format!("{name}.md"))? {
                projects.push((name.to_string(), text));
            }
        }
        let mut all = format!(
            "{}\u{0}{worker}\u{0}{lead}\u{0}{reviewer}\u{0}{explorer}\u{0}{PART_RULES}\u{0}{console}\u{0}{desk}",
            global.as_deref().unwrap_or_default()
        );
        for (name, text) in &projects {
            all.extend(["\u{0}", name.as_str(), "\u{0}", text.as_str()]);
        }
        Ok(Self {
            dir,
            global,
            worker,
            lead,
            reviewer,
            explorer,
            console,
            desk,
            projects,
            managed,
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
    /// wrote itself. A role file edited by hand is
    /// an override and is not listed (see [`RuleFiles::overrides`]). Empty when nothing is
    /// missing or stale.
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
    /// wrote (never overwriting an override). The hash of each role file written, and of each
    /// role file already equal to the built-in, is recorded in [`MANAGED_FILE`], merged with what is on disk. Returns the
    /// names written.
    ///
    /// # Errors
    ///
    /// Fails when the folder or a file cannot be written.
    pub fn sync_folder(&self) -> Result<Vec<String>> {
        let problems = self.folder_problems();
        let wanted = self.folder_wanted();
        let stale = self.stale_managed();
        let unrecorded = |name: &str, text: &str, role: bool| {
            role && std::fs::read_to_string(self.dir.join(name))
                .is_ok_and(|found| found == text && !is_managed(&self.managed, name, &found))
        };
        if problems.is_empty()
            && stale.is_empty()
            && !wanted
                .iter()
                .any(|(name, text, role)| unrecorded(name, text, *role))
        {
            return Ok(problems);
        }
        std::fs::create_dir_all(&self.dir)
            .with_context(|| format!("creating {}", self.dir.display()))?;
        let mut managed = read_managed(&self.dir)?;
        for name in &stale {
            let path = self.dir.join(name);
            if std::fs::read_to_string(&path).is_ok_and(|found| is_managed(&managed, name, &found))
            {
                std::fs::remove_file(&path)
                    .with_context(|| format!("removing {}", path.display()))?;
            }
            managed.remove(name);
            self.write_managed(&managed)?;
        }
        for (name, text, role) in &wanted {
            if problems.iter().any(|problem| problem == name) {
                let path = self.dir.join(name);
                write_whole(&path, text)?;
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

    /// The names in [`MANAGED_FILE`] of built-in role files that no longer exist.
    #[must_use]
    pub fn stale_managed(&self) -> Vec<String> {
        let wanted = self.folder_wanted();
        self.managed
            .keys()
            .filter(|name| !wanted.iter().any(|(built_in, _, _)| built_in == name))
            .cloned()
            .collect()
    }

    /// The files in the rules folder that headwork does not inject: neither a built-in role file, `global.md`, the legacy
    /// `child.md`, nor the file of a configured project.
    #[must_use]
    pub fn orphans(&self) -> Vec<String> {
        let wanted = self.folder_wanted();
        let mut names: Vec<String> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.path().is_file())
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| name != MANAGED_FILE)
            .filter(|name| {
                Path::new(name)
                    .extension()
                    .is_none_or(|extension| extension != "tmp")
            })
            .filter(|name| !matches!(name.as_str(), "global.md" | "child.md"))
            .filter(|name| !wanted.iter().any(|(built_in, _, _)| built_in == name))
            .filter(|name| {
                !self
                    .projects
                    .iter()
                    .any(|(project, _)| format!("{project}.md") == *name)
            })
            .collect();
        names.sort();
        names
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
        write_whole(&self.dir.join(MANAGED_FILE), &lines)
    }

    /// Writes the rendered rules of `name` (a task, or a session without one) to one file and returns its pointer.
    ///
    /// # Errors
    ///
    /// Fails when the file cannot be written.
    pub fn pointer(&self, home: &Home, name: &str, rules: &str) -> Result<String> {
        let path = rendered_path(home, name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        write_whole(&path, rules)?;
        Ok(format!(
            "headwork: your rules are longer than hooks may inject. Read all of them now, before anything else: {}",
            slashed(&path)
        ))
    }

    fn folder_wanted(&self) -> Vec<(&'static str, String, bool)> {
        vec![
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
            ("console.md", CONSOLE_RULES.to_owned(), true),
            ("desk.md", DESK_RULES.to_owned(), true),
        ]
    }

    /// The worker rules' section headed `heading`, as the files hold it; empty when the worker file has no such section.
    #[must_use]
    pub fn worker_section(&self, heading: &str) -> String {
        section(&self.worker, heading)
    }

    /// [`Self::worker_section`] with its placeholders filled for `card`'s task, as [`Self::render`] fills them.
    #[must_use]
    pub fn filled_worker_section(
        &self,
        heading: &str,
        config: &Config,
        exe: &Path,
        card: Option<&Card<'_>>,
    ) -> String {
        fill(&self.worker_section(heading), config, exe, card)
    }

    /// The hash of every rules file; a change bumps the rules version.
    #[must_use]
    pub fn hash(&self) -> &str {
        &self.hash
    }

    /// The rules a session gets, placeholders filled, whole; [`delivery`] says how they are sent.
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
            Role::Console => parts.push(self.console.clone()),
            Role::Desk => parts.push(self.desk.clone()),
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
                if !keep {
                    worker = without_section(&worker, STANDING_HEADING);
                }
                let loops = keep && card.is_some_and(|card| card.task.loop_spec.is_some());
                if !loops {
                    worker = without_section(&worker, LOOP_HEADING);
                }
                let explores = card.is_some_and(|card| card.task.kind == EXPLORE_KIND);
                if explores || !matches!(shape, TaskShape::Plain) {
                    worker = without_section(&worker, PLAIN_LEAD_HEADING);
                }
                if explores || card.is_none_or(|card| card.task.merge != MergeMode::Auto) {
                    worker = without_section(&worker, MERGE_WHEN_CLEAN_HEADING);
                }
                if card.is_some_and(|card| card.task.kind == EXPLORE_KIND) {
                    worker = without_section(&worker, PR_COMMENTS_HEADING);
                }
                parts.push(worker);
                if shape.is_lead() {
                    let mut lead = self.lead.clone();
                    if keep || !clean {
                        lead = without_section(&lead, CLOSE_WHEN_CLEAN_HEADING);
                    }
                    if keep || !asks {
                        lead = without_section(&lead, ASK_BEFORE_CLOSE_HEADING);
                    }
                    if loops {
                        lead = without_section(&lead, LEAD_HEADING);
                        lead = without_section(&lead, PARTS_HEADING);
                    }
                    parts.push(lead);
                }
                if card.is_some_and(|card| card.task.kind == REVIEW_KIND) {
                    parts.push(self.reviewer.clone());
                }
                if let Some(card) = card.filter(|card| card.task.kind == EXPLORE_KIND) {
                    parts.push(explorer_rules(&self.explorer, shape, card.focus()));
                }
                if card.is_some_and(|card| card.parent.is_some()) {
                    parts.push(PART_RULES.to_owned());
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
        let parent = card.and_then(|card| card.parent).unwrap_or("your lead");
        fill(&parts.join("\n\n"), config, exe, card).replace(&slot("parent"), parent)
    }
}

/// How a rules text reaches a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delivered {
    /// One hook string holds it.
    Whole(String),
    /// Two hook strings, each opening with its part line.
    Parts(String, String),
    /// Too long for two: it goes to a file.
    TooLong(String),
}

/// The length of `text` as Claude Code counts it against [`CONTEXT_LIMIT`].
#[must_use]
pub fn chars(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The line a part of the rules opens with.
#[must_use]
pub fn part_line(part: usize) -> String {
    format!("headwork rules, part {part} of 2; both parts apply\n\n")
}

/// `text` whole when it fits one hook string, else cut before a `## ` heading into the two most even parts that both fit,
/// else too long. `footer` ends the first part and counts against its length.
#[must_use]
pub fn delivery(text: String, footer: &str) -> Delivered {
    if chars(&text) <= CONTEXT_LIMIT {
        return Delivered::Whole(text);
    }
    let cut = text
        .match_indices("\n## ")
        .filter_map(|(at, _)| text.split_at_checked(at + 1))
        .map(|(head, tail)| {
            (
                format!("{}{}{footer}", part_line(1), head.trim_end()),
                format!("{}{tail}", part_line(2)),
            )
        })
        .map(|(head, tail)| (chars(&head).max(chars(&tail)), head, tail))
        .min_by_key(|(longest, _, _)| *longest);
    match cut {
        Some((longest, head, tail)) if longest <= CONTEXT_LIMIT => Delivered::Parts(head, tail),
        _ => Delivered::TooLong(text),
    }
}

/// The folder under the rules folder that holds the rendered rules of sessions that need a file.
pub const RENDERED_DIR: &str = "rendered";

/// The rendered rules file of `name`.
#[must_use]
pub fn rendered_path(home: &Home, name: &str) -> PathBuf {
    home.root()
        .join("rules")
        .join(RENDERED_DIR)
        .join(format!("{name}.md"))
}

fn write_whole(path: &Path, text: &str) -> Result<()> {
    let mut staged = path.as_os_str().to_owned();
    staged.push(format!(".{}.tmp", std::process::id()));
    let staged = PathBuf::from(staged);
    std::fs::write(&staged, text).with_context(|| format!("writing {}", staged.display()))?;
    std::fs::rename(&staged, path).with_context(|| format!("writing {}", path.display()))
}

/// Reads the rules as [`RuleFiles::load`] does and brings the rules folder up to date.
///
/// # Errors
///
/// Fails when a rules file cannot be read.
pub fn current(home: &Home, config: &Config) -> Result<RuleFiles> {
    let files = RuleFiles::load(home, config)?;
    files.sync_folder().ok();
    Ok(files)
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
    let mode = "enforced or only logged, rule by rule";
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
        if let Some(spec) = &task.loop_spec {
            let metric = spec.metric().map_or_else(String::new, |command| {
                format!(
                    "
Metric, lower is better: `{command}`"
                )
            });
            out = out.replace(
                &slot("loop"),
                &format!("Goal: {}{metric}", shown_goal(spec.goal())),
            );
        }
    }
    out
}

/// `goal`, cut after [`GOAL_SHOWN`] characters so a long one cannot push the rules over [`CONTEXT_LIMIT`].
fn shown_goal(goal: &str) -> String {
    let mut shown: String = goal.chars().take(GOAL_SHOWN).collect();
    if shown.len() < goal.len() {
        shown.push_str("... (`loop_cycle` `start` answers with the whole goal)");
    }
    shown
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
#[expect(clippy::expect_used, clippy::panic, reason = "test assertions")]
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

    fn section_of(heading: &str, len: usize) -> String {
        format!("## {heading}\n\n{}\n\n", "x".repeat(len))
    }

    #[test]
    fn rules_that_fit_one_string_stay_whole_and_unmarked() {
        let text = section_of("a", 100);
        assert_eq!(
            delivery(text.clone(), ""),
            Delivered::Whole(text),
            "short rules are untouched"
        );
    }

    #[test]
    fn longer_rules_are_cut_at_a_heading_and_lose_nothing() {
        let sections = [
            section_of("a", 4_000),
            section_of("b", 4_000),
            section_of("c", 4_000),
        ];
        let Delivered::Parts(head, tail) = delivery(sections.concat(), "") else {
            panic!("12000 characters need two parts");
        };
        let head = head
            .strip_prefix(&part_line(1))
            .expect("part 1 opens with its line");
        let tail = tail
            .strip_prefix(&part_line(2))
            .expect("part 2 opens with its line");
        assert_eq!(
            format!("{head}\n\n{tail}"),
            sections.concat(),
            "nothing is lost"
        );
        for section in &sections {
            let body = section.trim_end();
            assert!(
                head.contains(body) || tail.contains(body),
                "each section stays whole"
            );
        }
    }

    #[test]
    fn rules_too_long_for_two_strings_go_to_a_file() {
        let text = section_of("a", 2 * CONTEXT_LIMIT);
        assert_eq!(
            delivery(text.clone(), ""),
            Delivered::TooLong(text),
            "no heading cut fits"
        );
    }

    #[test]
    fn console_and_desk_rules_add_requested_work_as_go_and_park_only_on_the_users_word() {
        for (name, rules) in [("console", CONSOLE_RULES), ("desk", DESK_RULES)] {
            for needle in [
                "`start: \"go\"` at\n  once",
                "need not say",
                "Park is the only way to hold work for later",
                "`start: \"idea\"` only",
                "\"park\", \"later\"",
                "Quick questions and lookups",
            ] {
                let flat = rules.replace("\n  ", " ").replace('\n', " ");
                let wanted = needle.replace("\n  ", " ");
                assert!(flat.contains(&wanted), "{name} rules lack {needle:?}");
            }
        }
    }
}
