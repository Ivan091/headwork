//! The backlog list in the store and its `backlog.md` (`docs/backlog.md`): the changes the CLI and the tools make,
//! the import of the file, and the export that writes it back.
//!
//! The store is the source; the file is a copy git carries. An export never writes a file that was not imported first
//! and keeps a copy of a file edited by hand since the last export.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use headwork_core::backlog::{
    self, AnalysisBrief, BacklogActor, BacklogDate, BacklogDraft, BacklogItem, BacklogOwner,
    BacklogStatus, BlockReason, ExportFacts, ExportPlan, ItemBrief, ItemKind, ItemStatus,
    LimitedField, MoveVia, OutputKind, Relation, Target, TaskHolds, TooLong, Unparsed,
    analysis_brief, analysis_slug, block_note_from_error, check_length, child_refusal, clean_note,
    item_brief, item_slug, runner_brief,
};
use headwork_core::config::ProjectConfig;
use headwork_core::{
    Actor, Config, DecidedBy, EXPLORE_KIND, ProjectName, TaskRequest, TaskState, user_go,
};
use headwork_store::{
    ALLOW_ASK_USER_ONLY, BacklogEdit, BacklogFilter, BacklogMove, DeskPlan, DeskPlanRequest,
    ImportCounts, ItemPlan, ItemShape, Store, Task, TaskId,
};
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::epic::{
    BriefOf, DEFAULT_CHILD_KIND, PlanFields, PlannedDefaults, analysis_file, free_slug, go_checked,
    planned_request, spawn_with_brief,
};
use super::limits::Overshoot;
use super::refusal::Refusal;
use super::spawn::{Outcome, Pumped, SpawnRequest, spawn, spawn_on_item};
use super::{Env, slashed, stage_file};
use crate::home::Home;

/// The event an export logs when it replaced a file edited by hand since the last export; it names the copy.
pub const EVENT_EXPORT_OVERWROTE: &str = "backlog-export-overwrote";

/// The folder in the home folder that holds the copies of overwritten files. The folder `todo-backups` of earlier builds is
/// left where it is: never listed, pruned, moved or deleted.
pub const BACKLOG_BACKUP_DIR: &str = "backlog-backups";

/// How many copies of overwritten files are kept.
pub const BACKLOG_BACKUPS_KEPT: usize = 10;

/// What an export did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "export", rename_all = "snake_case")]
pub enum Export {
    /// No file is given: `--file` is required.
    Unconfigured,
    /// The content equals the last export; nothing was written.
    Unchanged,
    /// The file was written.
    Written {
        /// The file.
        path: String,
        /// The copy of the file as it was, when someone had edited it since the last export.
        backup: Option<String>,
    },
    /// The file exists and was never imported, so nothing was written.
    NotImported {
        /// The file.
        path: String,
    },
    /// Another export held the lock for longer than this one waited; nothing was written.
    Busy,
    /// The export failed; the change it followed stands.
    Failed {
        /// Why.
        error: String,
    },
}

impl Export {
    /// One line for the command's output.
    #[must_use]
    pub fn summary(&self) -> String {
        match self {
            Self::Unconfigured => "no backlog file is given (--file), nothing exported".to_owned(),
            Self::Unchanged => "the backlog file is up to date".to_owned(),
            Self::Written { path, backup } => {
                let mut line = format!("exported to {path}");
                if let Some(backup) = backup {
                    line.push_str(
                        "; the file differed from the last export (edited by hand, or never exported), a copy is in ",
                    );
                    line.push_str(backup);
                }
                line
            }
            Self::NotImported { path } => {
                format!(
                    "{path} exists and was never imported: run `headwork backlog import` first; nothing exported"
                )
            }
            Self::Busy => "another export is running; nothing exported".to_owned(),
            Self::Failed { error } => format!("export failed: {error}"),
        }
    }
}

/// What an import found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImportReport {
    /// The file read.
    pub path: String,
    /// Whether nothing was written.
    pub dry_run: bool,
    /// New, already known and repeated items.
    pub counts: ImportCounts,
    /// The lines left out, with the reason.
    pub unparsed: Vec<Unparsed>,
    /// The lines taken with a warning (a status tag that cannot be read), with the reason.
    pub warnings: Vec<Unparsed>,
}

impl ImportReport {
    /// The report as text.
    #[must_use]
    pub fn text(&self) -> String {
        let mut out = format!(
            "{} {}: {} added, {} already in the store, {} duplicate in the file, {} lines not parsed\n",
            if self.dry_run {
                "would import"
            } else {
                "imported"
            },
            self.path,
            self.counts.added,
            self.counts.already,
            self.counts.duplicate,
            self.unparsed.len()
        );
        for line in &self.unparsed {
            let _infallible = writeln!(
                out,
                "  line {}: {} ({})",
                line.line_no, line.line, line.reason
            );
        }
        for line in &self.warnings {
            let _infallible = writeln!(
                out,
                "  warning, line {}: {} ({})",
                line.line_no, line.line, line.reason
            );
        }
        out
    }
}

/// An item to add.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddRequest {
    /// The area heading.
    pub project: String,
    /// The item text; date groups in it become the fields and a `For you:` prefix the owner, as in an import.
    pub text: String,
    /// The short title, at most 70 characters; taken from the first clause of the text when absent.
    pub title: Option<String>,
    /// A `###` subheading.
    pub section: Option<String>,
    /// Who acts; the user when the text starts with `For you:`, an agent otherwise, when absent.
    pub owner: Option<BacklogOwner>,
    /// The first day it may start.
    pub not_before: Option<BacklogDate>,
    /// The day it is due.
    pub due: Option<BacklogDate>,
    /// Sub-bullets.
    pub notes: Vec<String>,
    /// An epic or an item, the epic it belongs to and the items it waits for.
    pub shape: ItemShape,
}

/// Items a change touched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Change {
    /// The items, one line each.
    pub items: Vec<String>,
    /// The task a start spawned from the item's stored plan.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spawned: Option<Started>,
    /// Why the start of an analyzed item spawned no task after it moved, when it failed: the item stays in progress, and
    /// `backlog start` spawns its task from the plan (or `spawn --backlog` links one).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spawn_failed: Option<String>,
    /// What the queue pump after the start of an epic started (the epic runner's children).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub queue: Vec<Pumped>,
    /// The warning of a manual start that went past the In progress limit ([`super::limits::Overshoot`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wip_over: Option<String>,
    /// The warning of a start now of a headwork item that carries no `Number:` line (`docs/feature-test.md`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number_missing: Option<String>,
}

impl Change {
    /// The change as text: the item lines, what a start spawned, then what the queue pump started.
    #[must_use]
    pub fn text(&self) -> String {
        let mut out = String::new();
        for line in &self.items {
            out.push_str(line);
            out.push('\n');
        }
        if let Some(spawned) = &self.spawned {
            out.push_str(&spawned.text());
        }
        if let Some(why) = &self.spawn_failed {
            let _infallible = writeln!(
                out,
                "no task was spawned: {why}; the item stays in progress, and `backlog start` spawns its task from the plan \
                 (or `spawn --backlog` links one)"
            );
        }
        for pumped in &self.queue {
            out.push_str(&pumped_line(pumped));
            out.push('\n');
        }
        if let Some(text) = &self.wip_over {
            out.push_str(text);
            out.push('\n');
        }
        if let Some(text) = &self.number_missing {
            out.push_str(text);
            out.push('\n');
        }
        out
    }
}

fn pumped_line(pumped: &Pumped) -> String {
    match &pumped.outcome {
        Outcome::Started { surface } => format!("started {} ({surface})", pumped.name),
        Outcome::Waiting { reason } => format!("{} waits: {reason}", pumped.name),
        Outcome::Failed { error } => format!("{} failed: {error}", pumped.name),
    }
}

/// A task spawned for a backlog item: an analyzer, or the task a start spawns from the item's stored plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Started {
    /// The item.
    pub item: i64,
    /// The task's name.
    pub task: String,
    /// Its state: queued, or already spawning.
    pub state: TaskState,
    /// The analysis file: on an analyzer's `Writes:` line, or named in a started task's brief.
    pub plan: Option<String>,
    /// The queued tasks the spawn started.
    pub queue: Vec<Pumped>,
    /// Why the item was not linked to the task, when the link was refused after the task started.
    pub unlinked: Option<String>,
    /// Why the user's note was not added to the item after the analyzer started; the brief quotes it all the same.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note_failed: Option<String>,
}

impl Started {
    pub(crate) fn of(item: i64, plan: Option<String>, spawned: LinkedSpawn) -> Self {
        Self {
            item,
            task: spawned.task.name.to_string(),
            state: spawned.task.state,
            plan,
            queue: spawned.pumped,
            unlinked: spawned.unlinked,
            note_failed: None,
        }
    }

    /// The spawn as text lines.
    #[must_use]
    pub fn text(&self) -> String {
        let mut out = format!("task {} {} for #{}", self.task, self.state, self.item);
        if let Some(plan) = &self.plan {
            let _infallible = write!(out, ", analysis {plan}");
        }
        out.push('\n');
        if let Some(why) = &self.unlinked {
            let _infallible = writeln!(
                out,
                "#{} was NOT linked to {}; the task runs anyway: {why}",
                self.item, self.task
            );
        }
        if let Some(why) = &self.note_failed {
            let _infallible = writeln!(out, "the note was not added to #{}: {why}", self.item);
        }
        out
    }
}

fn hash(text: &str) -> String {
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(text.replace("\r\n", "\n").as_bytes()) {
        let _infallible = write!(hex, "{byte:02x}");
    }
    hex
}

fn millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis())
}

fn without_verbatim_prefix(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with(r"UNC\") => PathBuf::from(rest),
        _ => path,
    }
}

fn absolute(path: &Path) -> PathBuf {
    let full = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    if let Ok(real) = std::fs::canonicalize(&full) {
        return without_verbatim_prefix(real);
    }
    let parent = full
        .parent()
        .and_then(|dir| std::fs::canonicalize(dir).ok());
    match (parent, full.file_name()) {
        (Some(dir), Some(name)) => without_verbatim_prefix(dir).join(name),
        _ => full,
    }
}

/// The file the backlog list is exported to and imported from: `file` when given.
///
/// The path is made absolute, and resolved when it exists, so that every way of naming one file is the same record in the
/// store.
#[must_use]
pub fn target(file: Option<&Path>) -> Option<PathBuf> {
    file.map(absolute)
}

fn backup_copies(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut copies: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = entry
            .with_context(|| format!("reading {}", dir.display()))?
            .path();
        let is_copy = path.extension().is_some_and(|extension| extension == "md")
            && path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("backlog-"));
        if is_copy {
            copies.push(path);
        }
    }
    copies.sort();
    Ok(copies)
}

/// A copy of a file edited by hand, and whether this call made it.
struct Aside {
    copy: PathBuf,
    fresh: bool,
}

/// Copies `path` to the backup folder unless a kept copy already holds the same content (`content_hash`), so a write that
/// keeps failing makes one copy of a hand edit, not one per attempt.
fn copy_aside(home: &Home, path: &Path, content_hash: &str) -> Result<Aside> {
    let dir = home.root().join(BACKLOG_BACKUP_DIR);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let mut copies = backup_copies(&dir)?;
    for kept in copies.iter().rev() {
        let held = std::fs::read(kept)
            .ok()
            .map(|bytes| hash(&String::from_utf8_lossy(&bytes)));
        if held.as_deref() == Some(content_hash) {
            return Ok(Aside {
                copy: kept.clone(),
                fresh: false,
            });
        }
    }
    let copy = dir.join(format!("backlog-{:015}.md", millis()));
    std::fs::copy(path, &copy)
        .with_context(|| format!("copying {} to {}", path.display(), copy.display()))?;
    copies.push(copy.clone());
    copies.sort();
    let surplus = copies.len().saturating_sub(BACKLOG_BACKUPS_KEPT);
    for old in copies.into_iter().take(surplus) {
        std::fs::remove_file(&old).with_context(|| format!("removing {}", old.display()))?;
    }
    Ok(Aside { copy, fresh: true })
}

/// The export lock file in the home folder.
pub const EXPORT_LOCK_FILE: &str = "backlog-export.lock";

/// How long an export waits for the lock another export holds.
pub const EXPORT_LOCK_WAIT: Duration = Duration::from_secs(5);

/// How old a lock file must be to count as left behind by a dead export.
pub const EXPORT_LOCK_STALE: Duration = Duration::from_secs(600);

/// The export lock, held until this value is dropped.
#[derive(Debug)]
struct ExportLock {
    path: PathBuf,
}

impl Drop for ExportLock {
    fn drop(&mut self) {
        drop(std::fs::remove_file(&self.path));
    }
}

fn lock_is_stale(path: &Path, stale: Duration) -> bool {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
        .is_some_and(|age| age >= stale)
}

/// Takes the export lock: a file created exclusively, so a second export waits up to `wait` and then gets `None`. A lock
/// file older than `stale` was left by an export that died and is taken over.
fn take_export_lock(home: &Home, wait: Duration, stale: Duration) -> Result<Option<ExportLock>> {
    let path = home.root().join(EXPORT_LOCK_FILE);
    let start = Instant::now();
    loop {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(_file) => return Ok(Some(ExportLock { path })),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                if lock_is_stale(&path, stale) {
                    drop(std::fs::remove_file(&path));
                } else if start.elapsed() >= wait {
                    return Ok(None);
                } else {
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
            Err(error) => {
                return Err(error).with_context(|| format!("creating {}", path.display()));
            }
        }
    }
}

/// Writes the backlog list to its file when the content changed since the last export.
///
/// A file that exists but was never imported (and was never exported by headwork) is left alone. A file whose content is
/// not what the last export wrote was edited by hand: it is copied to `<home>/backlog-backups` once the new content is
/// written to a temp file, and `backlog-export-overwrote` is logged; a failed write makes no copy and no event.
///
/// # Errors
///
/// Fails when the store, the file or the copy fails.
pub fn export(store: &mut Store, home: &Home, file: Option<&Path>, actor: Actor) -> Result<Export> {
    let wait = EXPORT_LOCK_WAIT;
    let stale = EXPORT_LOCK_STALE;
    export_locked(store, home, file, actor, (wait, stale))
}

fn export_locked(
    store: &mut Store,
    home: &Home,
    file: Option<&Path>,
    actor: Actor,
    (wait, stale): (Duration, Duration),
) -> Result<Export> {
    let Some(path) = target(file) else {
        return Ok(Export::Unconfigured);
    };
    let Some(_lock) = take_export_lock(home, wait, stale)? else {
        return Ok(Export::Busy);
    };
    let key = slashed(&path);
    let text = backlog::render(&store.backlog_items(&BacklogFilter::default())?);
    let new_hash = hash(&text);
    let record = store.backlog_file(&key)?;
    let file_exists = path.exists();
    let on_disk_hash = if file_exists {
        let bytes = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        Some(hash(&String::from_utf8_lossy(&bytes)))
    } else {
        None
    };
    let facts = ExportFacts {
        imported: record
            .as_ref()
            .is_some_and(|record| record.imported_at.is_some() || record.export_hash.is_some()),
        exported_hash: record
            .as_ref()
            .and_then(|record| record.export_hash.as_deref()),
        file_exists,
        on_disk_hash: on_disk_hash.as_deref(),
        new_hash: &new_hash,
    };
    match backlog::plan_export(&facts) {
        ExportPlan::Unchanged => Ok(Export::Unchanged),
        ExportPlan::NotImported => Ok(Export::NotImported { path: key }),
        ExportPlan::Write { back_up } => {
            if let Some(parent) = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
            {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("creating {}", parent.display()))?;
            }
            let staged = stage_file(&path, &text)?;
            let backup = if back_up {
                let aside = copy_aside(home, &path, on_disk_hash.as_deref().unwrap_or_default())?;
                let copy = slashed(&aside.copy);
                if aside.fresh {
                    store.append_event(
                        actor,
                        None,
                        None,
                        EVENT_EXPORT_OVERWROTE,
                        &serde_json::json!({ "path": key, "backup": copy }),
                    )?;
                }
                Some(copy)
            } else {
                None
            };
            staged.commit()?;
            store.record_backlog_export(&key, &new_hash, false, actor)?;
            Ok(Export::Written { path: key, backup })
        }
    }
}

/// The change of `items`.
pub(super) fn changed(items: &[BacklogItem]) -> Change {
    Change {
        items: items.iter().map(BacklogItem::line).collect(),
        spawned: None,
        spawn_failed: None,
        queue: Vec::new(),
        wip_over: None,
        number_missing: None,
    }
}

/// Reads the file and adds the items the store lacks; with `dry_run` only counts them. Never changes or deletes a row
/// and never writes the file.
///
/// # Errors
///
/// Fails when no file is given, it cannot be read or is not valid UTF-8, or the store fails.
pub fn import(
    store: &mut Store,
    file: Option<&Path>,
    dry_run: bool,
    actor: Actor,
) -> Result<ImportReport> {
    let Some(path) = target(file) else {
        return Err(Refusal::bad_input("no backlog file: pass --file").into());
    };
    let bytes = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    let text = String::from_utf8(bytes)
        .with_context(|| format!("{} is not valid UTF-8", path.display()))?;
    let parsed = backlog::parse(&text);
    let key = slashed(&path);
    let counts = if dry_run {
        store.backlog_import_plan(&parsed.items)?
    } else {
        store.import_backlog_items(&key, &parsed.items, actor)?
    };
    Ok(ImportReport {
        path: key,
        dry_run,
        counts,
        unparsed: parsed.unparsed,
        warnings: parsed.warnings,
    })
}

/// Adds an item and exports. The text is read as an import reads a line: date groups in it become the fields (an
/// explicit date wins) and a leading `For you:` becomes the owner (an explicit owner wins).
///
/// # Errors
///
/// Fails when a field cannot be written to the file (empty, several lines, a project that starts with `#`, Done or
/// Dropped) or the store fails.
pub fn add(store: &mut Store, env: &Env<'_>, request: &AddRequest) -> Result<Change> {
    add_for(store, env, request, backlog_actor(env.actor), None)
}

/// [`add`] for an exploration: the `backlog-added` event carries `task`.
///
/// # Errors
///
/// As [`add`].
pub fn add_for(
    store: &mut Store,
    env: &Env<'_>,
    request: &AddRequest,
    mover: BacklogActor,
    task: Option<TaskId>,
) -> Result<Change> {
    let item = add_item_for(store, env, request, mover, task)?;
    Ok(changed(&[item]))
}

/// [`add_for`] without the export: the item it added.
///
/// # Errors
///
/// As [`add_for`].
pub fn add_item_for(
    store: &mut Store,
    env: &Env<'_>,
    request: &AddRequest,
    mover: BacklogActor,
    task: Option<TaskId>,
) -> Result<BacklogItem> {
    check_request_lengths(request)?;
    let title = request
        .title
        .as_deref()
        .map(backlog::check_title)
        .transpose()?;
    let draft = draft_of(store, request)?;
    let item = store.add_backlog_item_shaped(&draft, env.actor, mover, task, &request.shape)?;
    let Some(title) = title else {
        return Ok(item);
    };
    let titled = BacklogEdit {
        title: Some(title),
        ..BacklogEdit::default()
    };
    Ok(store.edit_backlog_item(item.id, &titled, env.actor)?)
}

/// Checks the fields of `request` against the length rule (`headwork_core::backlog::limits`): the same refusal for the
/// CLI, the worker, lead and explorer tools and the console tools.
///
/// # Errors
///
/// A bad-input refusal naming the field, its length, the cap and the way out.
pub fn check_request_lengths(request: &AddRequest) -> Result<()> {
    let fields = [
        (LimitedField::Text, Some(request.text.as_str())),
        (LimitedField::Title, request.title.as_deref()),
        (LimitedField::Section, request.section.as_deref()),
        (LimitedField::Brief, request.shape.plan.brief.as_deref()),
    ];
    for (field, text) in fields {
        if let Some(text) = text {
            check_length(field, text).map_err(too_long)?;
        }
    }
    for note in &request.notes {
        check_length(LimitedField::Note, note).map_err(too_long)?;
    }
    Ok(())
}

/// Checks the fields `edit` writes against the length rule; a field the edit leaves alone is not checked, so an item
/// stored over a cap stays editable.
///
/// # Errors
///
/// A bad-input refusal naming the field, its length, the cap and the way out.
pub fn check_edit_lengths(edit: &BacklogEdit) -> Result<()> {
    let fields = [
        (LimitedField::Text, edit.text.as_deref()),
        (LimitedField::Title, edit.title.as_deref()),
        (LimitedField::Other("project"), edit.project.as_deref()),
        (LimitedField::Note, edit.append.as_deref()),
        (LimitedField::Brief, edit.plan.brief.as_deref()),
        (
            LimitedField::Other("task_kind"),
            edit.plan.task_kind.as_deref(),
        ),
        (
            LimitedField::Section,
            edit.section.as_ref().and_then(Option::as_deref),
        ),
    ];
    for (field, text) in fields {
        if let Some(text) = text {
            check_length(field, text).map_err(too_long)?;
        }
    }
    Ok(())
}

fn too_long(error: TooLong) -> anyhow::Error {
    Refusal::bad_input(error.to_string()).into()
}

/// The draft of a new item as `request` says: the text read as an import reads a line, the owner defaulting to the agent.
///
/// # Errors
///
/// Fails when the store cannot tell the day.
pub(super) fn draft_of(store: &Store, request: &AddRequest) -> Result<BacklogDraft> {
    let found = backlog::normalize(request.text.trim());
    let today = store.backlog_today()?;
    Ok(BacklogDraft {
        project: request.project.trim().to_owned(),
        section: request
            .section
            .as_deref()
            .map(|section| section.trim().to_owned()),
        text: found.text,
        notes: request.notes.iter().map(|note| clean_note(note)).collect(),
        status: BacklogStatus::Backlog,
        owner: request.owner.or(found.owner).unwrap_or(BacklogOwner::Agent),
        added: found.added.or(Some(today)),
        not_before: request.not_before.clone().or(found.not_before),
        due: request.due.clone().or(found.due),
        done_on: None,
        done_note: None,
    })
}

/// Makes `id` depend on each of `deps`, in one transaction (all or nothing), and exports. An item in the backlog is blocked for
/// `depends` while a dependency is not done.
///
/// # Errors
///
/// Fails when a worker asks (only the user order the backlog), the dependency guard refuses (itself, an
/// item not in the backlog or blocked, a blocked item that does not return to the backlog, a cancelled dependency, a
/// cycle) or the store fails; nothing changes then.
pub fn depend(store: &mut Store, env: &Env<'_>, id: i64, deps: &[i64]) -> Result<Change> {
    if backlog_actor(env.actor) == BacklogActor::Worker {
        return Err(Refusal::guard("a worker does not change dependencies: ask the user").into());
    }
    let item = store.add_backlog_dependencies(id, deps, env.actor, None)?;
    Ok(changed(&[item]))
}

/// Removes the dependency of `id` on `dep` and exports; the item's dependency block is settled again: unblocked when nothing
/// is left to wait for, else blocked for the dependency that still waits.
///
/// # Errors
///
/// Fails when a worker asks, `id` does not depend on `dep`, or the store fails.
pub fn undepend(store: &mut Store, env: &Env<'_>, id: i64, dep: i64) -> Result<Change> {
    if backlog_actor(env.actor) == BacklogActor::Worker {
        return Err(Refusal::guard("a worker does not change dependencies: ask the user").into());
    }
    let item = store.remove_backlog_dependency(id, dep, env.actor, None)?;
    Ok(changed(&[item]))
}

/// Puts item `id` right before item `before`, or last, in the backlog's order: the order of the export, the board and the
/// item runner's starts.
///
/// # Errors
///
/// Fails when a worker asks, an item is unknown, both are one item, or the store fails.
pub fn order(store: &mut Store, env: &Env<'_>, id: i64, before: Option<i64>) -> Result<Change> {
    if backlog_actor(env.actor) == BacklogActor::Worker {
        return Err(Refusal::guard("a worker does not order the backlog: ask the user").into());
    }
    let item = store.order_backlog_item(id, before, env.actor)?;
    Ok(changed(&[item]))
}

/// Relates two items as `relation` says and exports: a note line on each, none added twice.
///
/// # Errors
///
/// Fails when a worker asks, an item is unknown, both are one item, or the store fails.
pub fn relate(
    store: &mut Store,
    env: &Env<'_>,
    id: i64,
    other: i64,
    relation: Relation,
) -> Result<Change> {
    if backlog_actor(env.actor) == BacklogActor::Worker {
        return Err(Refusal::guard("a worker does not relate items: ask the user").into());
    }
    let items = store.relate_backlog_items(id, other, relation, env.actor)?;
    Ok(changed(&<[BacklogItem; 2]>::from(items)))
}

/// Who moves an item for the guard, from who acts.
///
/// The actor comes from the store's row of `HEADWORK_SESSION` ([`Identity`](super::identity::Identity)): the CLI with no
/// session is the user, a worker, or a session the store does not know, is a worker, and the tick and hooks are headwork.
#[must_use]
pub const fn backlog_actor(actor: Actor) -> BacklogActor {
    BacklogActor::from_actor(actor, false)
}

fn project_known(config: &Config, project: &str) -> bool {
    config
        .projects
        .keys()
        .any(|name| name.to_string() == project)
}

/// Moves an item through the status guard and exports.
///
/// The actor is [`backlog_actor`] of who acts, `actor_task` the acting worker's own task (a worker moves only the item
/// linked to it), and a start needs the item's project to be one headwork runs.
///
/// # Errors
///
/// Fails when the item is unknown, the guard refuses the move (its reason is the message), or the store fails.
pub fn move_item(
    store: &mut Store,
    env: &Env<'_>,
    actor_task: Option<TaskId>,
    id: i64,
    target: Target,
    reason: Option<&str>,
) -> Result<Change> {
    let before = store.backlog_item(id)?;
    let has_project = project_known(env.config, &before.draft.project);
    if target == Target::Cancelled {
        drop_live_task(store, env, &before, reason)?;
    }
    let request = BacklogMove {
        actor_task,
        ..BacklogMove::new(target, backlog_actor(env.actor), env.actor, has_project)
            .with_reason(reason.map(str::trim).filter(|reason| !reason.is_empty()))
    };
    let item = store.move_backlog_item(id, &request)?;
    Ok(changed(&[item]))
}

/// Drops the live task of an item about to be cancelled, through the checked drop and close, so the cancel that follows
/// finds no live task. Nothing is dropped when the cancel itself would be refused (the item is not open).
/// A close that fails after the drop leaves the item blocked as `task_lost`, and a second cancel finishes the job.
fn drop_live_task(
    store: &mut Store,
    env: &Env<'_>,
    item: &BacklogItem,
    reason: Option<&str>,
) -> Result<()> {
    let Some(task) = item.task.as_ref().filter(|task| task.is_live()) else {
        return Ok(());
    };
    super::sandbox::refuse_outside(
        env.home,
        "cancelling an item a live task works on (its task is closed)",
    )?;
    if !item.draft.status.is_open() {
        return Err(Refusal::wrong_state(format!(
            "it is {}: only an open item is cancelled",
            item.draft.status.kind()
        ))
        .into());
    }
    let reason = reason.map(str::trim).filter(|reason| !reason.is_empty());
    let id = TaskId(task.id);
    store.drop_task(id, env.actor)?;
    store.append_event(
        env.actor,
        Some(id),
        None,
        "drop-reason",
        &serde_json::json!({ "user_words": reason.unwrap_or("backlog item cancelled"), "item": item.id }),
    )?;
    super::close::close(store, env, id, None)?;
    Ok(())
}

/// Marks an item done today with a note, and exports; refused while a live task works on it.
///
/// # Errors
///
/// As [`move_item`].
pub fn finish(store: &mut Store, env: &Env<'_>, id: i64, note: Option<&str>) -> Result<Change> {
    move_item(store, env, None, id, Target::Done, note)
}

/// Cancels an item today with a reason, and exports; refused while a live task works on it, and without a reason where one is needed.
///
/// # Errors
///
/// As [`move_item`].
pub fn cancel(store: &mut Store, env: &Env<'_>, id: i64, reason: Option<&str>) -> Result<Change> {
    move_item(store, env, None, id, Target::Cancelled, reason)
}

/// Starts an item (`docs/backlog.md`, section 15): backlog to in progress.
///
/// It is [`start_item`], then for an analyzed epic of an agent the queue pump, so the epic runner starts its ready
/// children.
///
/// # Errors
///
/// As [`start_item`].
pub fn start(store: &mut Store, env: &Env<'_>, id: i64) -> Result<Change> {
    let item = store.backlog_item(id)?;
    let runs_epic = item.kind == ItemKind::Epic
        && item.parent.is_none()
        && item.draft.owner != BacklogOwner::User
        && store.item_analyzed(id)?;
    let over = if item.kind == ItemKind::Epic {
        None
    } else {
        Overshoot::check(store)?
    };
    let mut change = start_item(store, env, id)?;
    if runs_epic {
        change.queue = super::spawn::pump(store, env)?;
    }
    change.wip_over = over
        .map(|over| over.record(store, env, "start", Some(id)))
        .transpose()?;
    Ok(change)
}

/// A start without the queue pump: what [`start`] and [`approve_item`] do to the item, and what the item runner does
/// after its claim.
///
/// The guard refuses an item never analyzed, except the user's own (`For you`), which only moves. An analyzed epic moves
/// to in progress (its plan exists; its runner starts the children in the next pump); an analyzed plain item spawns its
/// task from its stored plan ([`spawn_planned`]), linked to it, also when it is already in progress with no task.
///
/// # Errors
///
/// Refuses an epic's child its runner would start, and as [`move_item`]; for a plain item or a skipped child, as
/// [`spawn_planned`].
pub fn start_item(store: &mut Store, env: &Env<'_>, id: i64) -> Result<Change> {
    let item = store.backlog_item(id)?;
    if let Some(parent) = item.parent {
        return start_child_by_hand(store, env, &item, parent);
    }
    if item.draft.owner == BacklogOwner::User
        || !store.item_analyzed(id)?
        || item.kind == ItemKind::Epic
    {
        return move_item(store, env, None, id, Target::InProgress, None);
    }
    spawn_item(store, env, &item)
}

/// The user's start of epic child `item`: only a child the runner skipped ([`child_refusal`]) starts this way, from its
/// stored plan; any other waits for its runner.
fn start_child_by_hand(
    store: &mut Store,
    env: &Env<'_>,
    item: &BacklogItem,
    parent: i64,
) -> Result<Change> {
    let id = item.id;
    let plan = store.backlog_plan(id)?;
    let skipped = child_refusal(env.config, &item.draft.project, plan.task_kind.as_deref());
    if skipped.is_none() || item.draft.owner == BacklogOwner::User {
        return Err(Refusal::guard(format!(
            "#{id} belongs to epic #{parent}: its runner starts it once the epic is started"
        ))
        .into());
    }
    spawn_item(store, env, item)
}

/// [`spawn_planned`] of `item`, as the change of the item it linked.
fn spawn_item(store: &mut Store, env: &Env<'_>, item: &BacklogItem) -> Result<Change> {
    let started = spawn_planned(store, env, item)?;
    let item = store.backlog_item(item.id)?;
    let mut change = changed(&[item]);
    change.spawned = Some(started);
    Ok(change)
}

/// The user's Start: the approval of an analysis under review (its [`unblock`]), else a [`start`] (whose
/// guard refuses an idea never analyzed).
///
/// # Errors
///
/// As [`unblock`] or [`start`].
pub fn start_or_approve(store: &mut Store, env: &Env<'_>, id: i64) -> Result<Change> {
    if store.analysis_blocked(id)? {
        let over = Overshoot::check(store)?;
        let mut change = unblock(store, env, id)?;
        change.wip_over = over
            .map(|over| over.record(store, env, "approve", Some(id)))
            .transpose()?;
        Ok(change)
    } else {
        start(store, env, id)
    }
}

/// The reason the `backlog-moved` event of a [`start_now`] carries: the user's go in place of an analysis.
pub const START_NOW_REASON: &str = "start now: the user's go, no analysis";

/// The user's "Start now": the go on an item never analyzed, with no analysis in between.
///
/// It spawns a plain task for the item from the user's own fields (the plan stored when the ticket was added or edited:
/// kind, model, review, close mode, merge mode, effort) and the flag table for every flag left out
/// (`docs/decisions/2026-12-07-start-now.md`). The brief is the stored one, else [`item_brief`] with no analysis. The
/// task is linked by a move of [`MoveVia::StartNow`], and a planned review is recorded as decided by the user. An item
/// that was analyzed keeps its own path ([`start_or_approve`]).
///
/// # Errors
///
/// A [`Refusal`] when the item is an epic, an epic's child, the user's own item, waits for a dependency not done, is held
/// by a future `not_before`, is not in the backlog, was already analyzed, is of a kind `[dispatch] start_now_kinds` does
/// not list (a main-only kind included), or is in a project headwork does not run; else as [`spawn_linked`].
pub fn start_now(store: &mut Store, env: &Env<'_>, id: i64) -> Result<Change> {
    let item = store.backlog_item(id)?;
    if let Some(parent) = item.parent {
        return Err(Refusal::guard(format!(
            "#{id} belongs to epic #{parent}: its runner starts it"
        ))
        .into());
    }
    if item.kind == ItemKind::Epic {
        return Err(Refusal::guard(format!(
            "#{id} is an epic: analyze it first, its runner starts its parts"
        ))
        .into());
    }
    if item.draft.owner == BacklogOwner::User {
        return Err(Refusal::guard(format!(
            "#{id} is for you, not for an agent: there is no task to start"
        ))
        .into());
    }
    let mut waiting = Vec::new();
    for dep in &item.deps {
        if store.backlog_item(*dep)?.draft.status.kind() != ItemStatus::Done {
            waiting.push(format!("#{dep}"));
        }
    }
    if !waiting.is_empty() {
        return Err(Refusal::guard(format!(
            "#{id} waits for {}: Start now does not skip an open dependency",
            waiting.join(", ")
        ))
        .into());
    }
    if let Some(from) = &item.draft.not_before
        && *from > store.backlog_today()?
    {
        return Err(Refusal::guard(format!(
            "#{id} is held until {from}: Start now does not skip a `not_before` date"
        ))
        .into());
    }
    if item.draft.status.kind() != ItemStatus::Backlog {
        return Err(Refusal::wrong_state(format!(
            "#{id} is {}: Start now takes an item in the backlog",
            item.draft.status.kind()
        ))
        .into());
    }
    if store.analysis_logged(id)? {
        return Err(Refusal::wrong_state(format!(
            "#{id} was analyzed: Start takes it from its plan"
        ))
        .into());
    }
    let plan = store.backlog_plan(id)?;
    let kind = plan.task_kind.as_deref().unwrap_or(DEFAULT_CHILD_KIND);
    let main_only = planned_item_project(env.config, &item.draft.project)?.is_main_only(kind);
    if !env.config.dispatch.allows_start_now(kind) {
        let scope = if main_only { "main-only " } else { "" };
        return Err(Refusal::guard(format!(
            "a {scope}`{kind}` task is not started at once: analyze #{id} first, or list `{kind}` in \
             `[dispatch] start_now_kinds` (now {})",
            env.config.dispatch.start_now_kinds.join(", ")
        ))
        .into());
    }
    let over = Overshoot::check(store)?;
    planned_item_project(env.config, &item.draft.project)?;
    let number_missing = super::analysis::require_number(store, &item)
        .err()
        .map(|refusal| format!("warning: {refusal}; started anyway (`docs/feature-test.md`)"));
    let request = planned_item_request_by(store, env, &item, &plan, DecidedBy::User)?;
    let brief = plan
        .brief
        .filter(|brief| !brief.trim().is_empty())
        .unwrap_or_else(|| {
            item_brief(&ItemBrief {
                id,
                text: &item.draft.text,
                notes: &item.draft.notes,
                project: &item.draft.project,
                analysis: None,
                analysis_output: None,
            })
        });
    let brief = runner_brief(&brief, None);
    let spawned = spawn_with_brief(store, env, request, &brief, (id, None, MoveVia::StartNow))?;
    let mut change = changed(&[store.backlog_item(id)?]);
    change.spawned = Some(Started::of(id, None, spawned));
    change.number_missing = number_missing;
    change.wip_over = over
        .map(|over| over.record(store, env, "start-now", Some(id)))
        .transpose()?;
    Ok(change)
}

/// The plan the user made with the desk or a console, stored with the go in one transaction (`Store::plan_at_desk`,
/// `docs/decisions/2026-12-16-planned-items-start-at-once.md`).
///
/// `session` is the acting console or desk session: the guard goes only on a typed turn of it. The brief and the flags in
/// `fields` are checked as an analyzer's `analysis_brief` is (a standalone brief with no `Writes:` line, a known kind and
/// model, no user-only command the item's kind may not name), and the kind must be listed in `[dispatch] start_now_kinds`
/// and not be main only in the item's project. The item stays in the backlog with its go; the item runner starts it.
///
/// # Errors
///
/// A refusal when the fields are invalid, the project is not one headwork runs, the brief names a user-only command, or the
/// guard refuses the plan; else the store's error.
pub fn plan_at_desk(
    store: &mut Store,
    env: &Env<'_>,
    id: i64,
    session: &str,
    fields: &PlanFields,
) -> Result<Change> {
    let item = store.backlog_item(id)?;
    let mut plan = fields.checked_as(BriefOf::Item)?;
    let kind = plan
        .task_kind
        .get_or_insert_with(|| DEFAULT_CHILD_KIND.to_owned())
        .clone();
    let project = planned_item_project(env.config, &item.draft.project)?;
    let Some(brief) = plan.brief.clone() else {
        return Err(Refusal::guard("a planned go needs the plan's brief".to_owned()).into());
    };
    go_checked(env, &item.draft.project, &kind, &brief, BriefOf::Item)?;
    let planned = store.plan_at_desk(
        id,
        &DeskPlan {
            by: env.actor,
            has_project: true,
            request: DeskPlanRequest {
                session,
                kind: &kind,
                kind_listed: env.config.dispatch.allows_start_now(&kind),
                kind_main_only: project.is_main_only(&kind),
            },
            plan: &plan,
        },
    )?;
    Ok(changed(&[planned]))
}

/// Spawns the task of analyzed top-level item `item` from its stored plan, with the epic runner's request builder.
///
/// It takes the planned kind (`code` when unset), model and review level (`planned_request`), the stored brief (else one
/// made from the item), linked to the item by a spawn. The analysis file is named as read-only context and is never on a
/// `Writes:` line: a planned `Writes:` line is dropped (`runner_brief`), and an `explore` task, which needs a report
/// path, writes `<analysis file stem>-report.md` beside it.
///
/// # Errors
///
/// Fails when the project is not one headwork runs, a planned field does not parse, or the spawn fails.
pub fn spawn_planned(store: &mut Store, env: &Env<'_>, item: &BacklogItem) -> Result<Started> {
    let plan = store.backlog_plan(item.id)?;
    let request = planned_item_request(store, env, item, &plan)?;
    let outputs = store.item_outputs(item.id)?;
    let newest_plan = outputs.newest(OutputKind::Plan);
    let output = newest_plan.map(|output| output.id);
    let decisions = newest_plan
        .map(|output| plan_decisions(&output.meta))
        .unwrap_or_default();
    let brief = plan
        .brief
        .filter(|brief| !brief.trim().is_empty())
        .unwrap_or_else(|| {
            item_brief(&ItemBrief {
                id: item.id,
                text: &item.draft.text,
                notes: &item.draft.notes,
                project: &item.draft.project,
                analysis: None,
                analysis_output: output,
            })
        });
    let brief = match output {
        Some(output) if !brief.contains("`plan` output") => format!(
            "{}\n\nThe item's analysis, read only: the `plan` output #{output} on its ticket (`item_show` on #{})\n",
            brief.trim_end(),
            item.id
        ),
        _ => brief,
    };
    let brief = with_decisions(&runner_brief(&brief, None), &decisions);
    let spawned = spawn_with_brief(store, env, request, &brief, (item.id, None, MoveVia::Spawn))?;
    Ok(Started::of(item.id, None, spawned))
}

/// The decided proposals the analysis recorded, from its `plan` output's `meta`: one line each.
fn plan_decisions(meta: &serde_json::Value) -> Vec<String> {
    meta.get("decisions")
        .and_then(serde_json::Value::as_array)
        .map(|lines| {
            lines
                .iter()
                .filter_map(|line| line.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// `brief` with a `## Decisions` section listing what the user decided at the analysis's proposals rounds; `brief` as it is
/// when there are none or it has the section already.
fn with_decisions(brief: &str, decisions: &[String]) -> String {
    if decisions.is_empty() || brief.lines().any(|line| line.trim() == "## Decisions") {
        return brief.to_owned();
    }
    format!(
        "{}\n\n## Decisions\n\nThe user decided these at the analysis; they stand:\n\n{}\n",
        brief.trim_end(),
        decisions.join("\n")
    )
}

/// The task request of analyzed plain item `item`'s start from its stored `plan` ([`spawn_planned`]); it only reads.
///
/// # Errors
///
/// Fails when the project is not one headwork runs or a planned field does not parse.
pub(crate) fn planned_item_request(
    store: &Store,
    env: &Env<'_>,
    item: &BacklogItem,
    plan: &ItemPlan,
) -> Result<TaskRequest> {
    planned_item_request_by(store, env, item, plan, DecidedBy::Judged)
}

/// [`planned_item_request`] whose planned review is recorded as decided by `decided_by`.
///
/// # Errors
///
/// As [`planned_item_request`].
fn planned_item_request_by(
    store: &Store,
    env: &Env<'_>,
    item: &BacklogItem,
    plan: &ItemPlan,
    decided_by: DecidedBy,
) -> Result<TaskRequest> {
    let kind = planned_kind(plan.task_kind.clone());
    let in_main = planned_item_project(env.config, &item.draft.project)?.is_main_only(&kind);
    let defaults = PlannedDefaults {
        kind: DEFAULT_CHILD_KIND,
        model: None,
        in_main,
        merge: None,
        item: item.id,
        decided_by,
    };
    planned_request(
        store,
        env,
        &item.draft.project,
        plan,
        &defaults,
        &item_slug(item.id, &item.title, &item.draft.text, &item.draft.project),
    )
}

/// The task kind an item plans: `kind` when set, else [`DEFAULT_CHILD_KIND`].
fn planned_kind(kind: Option<String>) -> String {
    kind.unwrap_or_else(|| DEFAULT_CHILD_KIND.to_owned())
}

/// The project an analyzed plain item's start spawns its task in ([`spawn_planned`]): one headwork runs.
///
/// Every task kind starts there, a main-only one in the main checkout, whatever `[epics] kinds` says: the user's start
/// after the review is the go, not the epic runner's policy.
///
/// # Errors
///
/// Refuses a project headwork does not run.
pub(crate) fn planned_item_project<'c>(
    config: &'c Config,
    project: &str,
) -> Result<&'c ProjectConfig> {
    ProjectName::new(project.to_owned())
        .ok()
        .and_then(|name| config.project(&name))
        .ok_or_else(|| {
            Refusal::not_found(format!("`{project}` is not a project headwork runs")).into()
        })
}

/// What `backlog start-deps` did for one dependency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StartDepResult {
    /// The dependency.
    pub item: i64,
    /// What was run for it: `Analyze`, `Start`, `Approve`, `Retry`, `Start epic #N` or `Resume`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    /// Whether it was started.
    pub started: bool,
    /// What happened, in words, for a dependency that was started.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Why it was not started.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
}

impl StartDepResult {
    /// The result as a text line.
    #[must_use]
    pub fn text(&self) -> String {
        let verb = self.action.as_deref().unwrap_or("nothing");
        match (&self.refused, &self.note) {
            (Some(why), _) => format!(
                "#{} {verb}: refused: {why}
",
                self.item
            ),
            (None, Some(note)) => format!(
                "#{} {verb}: {note}
",
                self.item
            ),
            (None, None) => format!(
                "#{} {verb}
",
                self.item
            ),
        }
    }
}

/// The text of several start-deps results, one dependency after another.
#[must_use]
pub fn start_deps_text(results: &[StartDepResult]) -> String {
    results.iter().map(StartDepResult::text).collect()
}

/// Starts the dependencies of `item` that stand on its ready frontier.
///
/// Each runs on its own ([`super::dep_view::frontier`]): what its state allows ([`headwork_core::backlog::DepAction`]) runs
/// through the op that action names, and one refusal does not stop the others.
///
/// Without `ids` it runs the whole frontier minus the paused and the held. With `ids` it runs just those, in that order; a
/// paused one is resumed, a held one is refused. Two children of one epic start the epic once.
///
/// # Errors
///
/// A [`Refusal`] before anything runs when the item is unknown or an id is not on its frontier; each dependency's own failure
/// is its result's refusal.
pub fn start_deps(
    store: &mut Store,
    env: &Env<'_>,
    item: i64,
    ids: Option<&[i64]>,
) -> Result<Vec<StartDepResult>> {
    store.backlog_item(item)?;
    let frontier = super::dep_view::frontier(store, item)?;
    let chosen: Vec<&super::dep_view::FrontierDep> = match ids {
        None => frontier
            .iter()
            .filter(|dep| dep.state.action.is_some() && dep.state.skip.is_none())
            .collect(),
        Some(ids) => ids
            .iter()
            .map(|id| {
                frontier
                    .iter()
                    .find(|dep| dep.item.id == *id)
                    .ok_or_else(|| {
                        Refusal::bad_input(format!(
                            "#{id} is not on the frontier of #{item}: only a dependency that waits for nothing open itself is started"
                        ))
                    })
            })
            .collect::<Result<_, _>>()?,
    };
    let mut epics_started: Vec<i64> = Vec::new();
    let mut results = Vec::with_capacity(chosen.len());
    for dep in chosen {
        let id = dep.item.id;
        let action = dep.state.action;
        let verb = action.map(backlog::DepAction::verb);
        let held = dep.state.skip.as_deref().filter(|skip| *skip != "paused");
        let outcome = match (action, held) {
            (None, _) => Err(anyhow::anyhow!(
                "nothing starts it: it is {}",
                dep.state.label
            )),
            (Some(_), Some(held)) => Err(anyhow::anyhow!("it is {held}")),
            (Some(action), None) => run_dep_action(store, env, id, action, &mut epics_started),
        };
        results.push(match outcome {
            Ok(note) => StartDepResult {
                item: id,
                action: verb,
                started: true,
                note,
                refused: None,
            },
            Err(error) => StartDepResult {
                item: id,
                action: verb,
                started: false,
                note: None,
                refused: Some(format!("{error:#}")),
            },
        });
    }
    Ok(results)
}

fn run_dep_action(
    store: &mut Store,
    env: &Env<'_>,
    id: i64,
    action: backlog::DepAction,
    epics_started: &mut Vec<i64>,
) -> Result<Option<String>> {
    use backlog::DepAction;
    match action {
        DepAction::Analyze => {
            let result = analyze(store, env, &[id], (None, false))?
                .pop()
                .ok_or_else(|| anyhow::anyhow!("no analyzer result"))?;
            match (result.spawned, result.refused) {
                (Some(started), _) => Ok(Some(format!("analyzer {} started", started.task))),
                (None, why) => Err(anyhow::anyhow!(
                    why.unwrap_or_else(|| "not analyzed".to_owned())
                )),
            }
        }
        DepAction::Start | DepAction::Approve => {
            let change = start_or_approve(store, env, id)?;
            Ok(change
                .spawned
                .map(|started| format!("task {} started", started.task)))
        }
        DepAction::Retry => {
            let retried = super::resume_backlog::retry(store, env, id)?;
            Ok(Some(retried.text().trim().to_owned()))
        }
        DepAction::StartEpic(epic) => {
            if epics_started.contains(&epic) {
                return Ok(Some(format!("epic #{epic} was started above")));
            }
            start(store, env, epic)?;
            epics_started.push(epic);
            Ok(Some(format!("epic #{epic} started")))
        }
        DepAction::Resume => {
            unblock(store, env, id)?;
            Ok(Some("resumed".to_owned()))
        }
    }
}

/// What `backlog analyze` did for one item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AnalyzeResult {
    /// The item.
    pub item: i64,
    /// The analyzer spawned for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spawned: Option<Started>,
    /// Why no analyzer was spawned.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
}

impl AnalyzeResult {
    /// The result as text lines.
    #[must_use]
    pub fn text(&self) -> String {
        match (&self.spawned, &self.refused) {
            (Some(spawned), _) => spawned.text(),
            (None, Some(why)) => format!("#{} not analyzed: {why}\n", self.item),
            (None, None) => format!("#{} not analyzed\n", self.item),
        }
    }
}

/// The text of several analyze results, one item after another.
#[must_use]
pub fn analyze_text(results: &[AnalyzeResult]) -> String {
    results.iter().map(AnalyzeResult::text).collect()
}

/// Analyzes each of `ids` on its own (`docs/backlog.md`, section 15); one refusal does not stop the others.
///
/// Each gets an `explore` analyzer linked to the item that writes its analysis to `<home>/ideas/<id>-<slug>.md`, a file
/// that is never committed, with or without `[hooks] brief_writable`.
///
/// An item of an epic, the user's own item and an item of a project headwork does not run are refused before anything
/// moves; then the status guard (from the backlog, or blocked for a
/// decision, a lost or a partial task: a re-analysis). `note`, the user's words, is quoted in the brief and added to the
/// item as a note line once the analyzer is spawned, so a refused item keeps its notes. When the plan file exists, its fixed
/// sections ([`backlog::previous_digest`]) go into the brief as the previous analysis.
///
/// # Errors
///
/// Fails only when the store fails before an item is looked at; each item's own failure is its result's refusal.
pub fn analyze(
    store: &mut Store,
    env: &Env<'_>,
    ids: &[i64],
    (note, park): (Option<&str>, bool),
) -> Result<Vec<AnalyzeResult>> {
    let note = note.map(str::trim).filter(|note| !note.is_empty());
    let mut results = Vec::with_capacity(ids.len());
    for &id in ids {
        results.push(match analyze_one(store, env, id, (note, park)) {
            Ok(started) => AnalyzeResult {
                item: id,
                spawned: Some(started),
                refused: None,
            },
            Err(error) => AnalyzeResult {
                item: id,
                spawned: None,
                refused: Some(format!("{error:#}")),
            },
        });
    }
    Ok(results)
}

fn analyze_one(
    store: &mut Store,
    env: &Env<'_>,
    id: i64,
    (note, park): (Option<&str>, bool),
) -> Result<Started> {
    let item = store.backlog_item(id)?;
    if let Some(parent) = item.parent {
        return Err(Refusal::guard(format!(
            "#{id} belongs to epic #{parent}'s plan: analyze the epic instead"
        ))
        .into());
    }
    if item.draft.owner == BacklogOwner::User {
        return Err(Refusal::guard(format!(
            "#{id} is for you (owner user): a `For you` item is not analyzed"
        ))
        .into());
    }
    let project = ProjectName::new(item.draft.project.clone())
        .ok()
        .filter(|project| env.config.project(project).is_some())
        .ok_or_else(|| {
            Refusal::not_found(format!(
                "#{id} is in `{}`, which is not a project headwork runs: no analyzer can start",
                item.draft.project
            ))
        })?;
    let plan = analysis_file(env, &item);
    let check = BacklogMove::new(
        Target::InProgress,
        backlog_actor(env.actor),
        env.actor,
        true,
    )
    .with_via(MoveVia::Analyze);
    store.check_backlog_move(id, &check)?;
    let previous = super::analysis::previous_analysis(store, id, &plan)?;
    let brief = analysis_brief(&AnalysisBrief {
        id,
        text: &item.draft.text,
        notes: &item.draft.notes,
        project: project.as_str(),
        epic: item.kind == ItemKind::Epic,
        note,
        plan_path: &plan,
        previous: previous.as_deref(),
    });
    let in_main = env
        .config
        .project(&project)
        .is_some_and(|config| config.is_main_only(EXPLORE_KIND));
    let slug = free_slug(
        store,
        &project,
        &analysis_slug(id, &item.title, &item.draft.text, &item.draft.project),
    )?;
    let table = headwork_core::flags::defaults(
        EXPLORE_KIND,
        Some(None),
        &super::flags::table_facts(env.config, &project, EXPLORE_KIND),
    );
    let request = TaskRequest {
        project,
        slug,
        kind: EXPLORE_KIND.to_owned(),
        model: Some(table.model),
        effort: table.effort,
        in_main,
        keep: false,
        close: table.close,
        review: table.review,
        decision: None,
        merge: table.merge,
    };
    let spawned = spawn_with_brief(
        store,
        env,
        request,
        &brief,
        (id, Some(id), MoveVia::Analyze),
    )?;
    if park && spawned.unlinked.is_none() {
        store.request_park(env.actor, spawned.task.id, id)?;
    }
    let mut started = Started::of(id, Some(plan), spawned);
    if let Some(line) = note {
        let append = BacklogEdit {
            append: Some(clean_note(line)),
            ..BacklogEdit::default()
        };
        if let Err(error) = edit(store, env, id, &append) {
            started.note_failed = Some(format!("{error:#}"));
        }
    }
    Ok(started)
}

/// Parks an item blocked for a decision or an event back in the backlog.
///
/// An analysis under review or a worker's block is parked now, refused while a live task works on it. An analyzer that
/// still works is the exception: its item is parked when its analysis finishes ([`Store::request_park`]), and the change
/// says so.
///
/// # Errors
///
/// As [`move_item`].
pub fn later(store: &mut Store, env: &Env<'_>, id: i64) -> Result<Change> {
    let item = store.backlog_item(id)?;
    if item.draft.status == BacklogStatus::InProgress
        && let Some(task) = item.task.as_ref().map(|task| TaskId(task.id))
        && store.is_analyzer(id, task)?
    {
        store.request_park(env.actor, task, id)?;
        let mut change = changed(&[item]);
        change
            .items
            .push(format!("#{id} parked when its analysis finishes"));
        return Ok(change);
    }
    move_item(store, env, None, id, Target::Backlog, None)
}

/// Blocks an item for `reason` (the user give `decision` or `event`) with a note.
///
/// # Errors
///
/// As [`move_item`].
pub fn block(
    store: &mut Store,
    env: &Env<'_>,
    actor_task: Option<TaskId>,
    id: i64,
    reason: BlockReason,
    note: Option<&str>,
) -> Result<Change> {
    let note = note.map(str::trim).filter(|note| !note.is_empty());
    move_item(
        store,
        env,
        actor_task,
        id,
        Target::Blocked {
            reason,
            note: note.map(str::to_owned),
        },
        None,
    )
}

/// Blocks an item in the backlog for `reason` (`decision` or `event`) because its own text says it waits: the move of
/// `backlog refine --apply` ([`MoveVia::Refine`]), headwork's only.
///
/// # Errors
///
/// As [`move_item`].
pub fn block_by_text(
    store: &mut Store,
    env: &Env<'_>,
    id: i64,
    reason: BlockReason,
    note: &str,
) -> Result<Change> {
    let has_project = project_known(env.config, &store.backlog_item(id)?.draft.project);
    let target = Target::Blocked {
        reason,
        note: Some(note.trim().to_owned()),
    };
    let request = BacklogMove::new(target, BacklogActor::Headwork, env.actor, has_project)
        .with_via(MoveVia::Refine);
    let item = store.move_backlog_item(id, &request)?;
    Ok(changed(&[item]))
}

/// Takes a blocked item back to the status it had before its block.
///
/// It is [`approve_item`], then for an epic blocked by its analysis the queue pump (the epic runner starts its ready
/// children).
///
/// # Errors
///
/// As [`move_item`].
pub fn unblock(store: &mut Store, env: &Env<'_>, id: i64) -> Result<Change> {
    let analysis = store.analysis_blocked(id)?;
    let mut change = approve_item(store, env, id)?;
    if analysis && store.backlog_item(id)?.kind == ItemKind::Epic {
        change.queue = super::spawn::pump(store, env)?;
    }
    Ok(change)
}

/// An unblock without the queue pump.
///
/// An item blocked by its analysis (`docs/backlog.md`, section 15) is the user's start after the review: it goes back to
/// in progress, and a plain item then spawns its task from its stored plan ([`spawn_planned`]). A spawn that fails after the
/// unblock is said in [`Change::spawn_failed`]; the item stays in progress.
///
/// # Errors
///
/// As [`move_item`].
pub fn approve_item(store: &mut Store, env: &Env<'_>, id: i64) -> Result<Change> {
    let analysis = store.analysis_blocked(id)?;
    let mut change = move_item(store, env, None, id, Target::Unblock, None)?;
    if analysis {
        start_analyzed(store, env, id, &mut change)?;
    }
    Ok(change)
}

/// The start of item `id` right after it left its analysis block, into `change`: the user's start from Review
/// ([`approve_item`]) and the analyzer's Go at the grill (`analysis_finish`) alike. A plain item spawns its task from its
/// stored plan ([`spawn_planned`]); a spawn that fails is said in [`Change::spawn_failed`], never returned, since the item
/// has already moved. An epic only moved: its callers run the queue pump, whose epic runner starts its children.
///
/// # Errors
///
/// Fails when the item cannot be read.
pub(crate) fn start_analyzed(
    store: &mut Store,
    env: &Env<'_>,
    id: i64,
    change: &mut Change,
) -> Result<()> {
    let item = store.backlog_item(id)?;
    if item.kind == ItemKind::Epic {
        return Ok(());
    }
    match spawn_item(store, env, &item) {
        Ok(started) => {
            change.items = started.items;
            change.spawned = started.spawned;
        }
        Err(error) => change.spawn_failed = Some(format!("{error:#}")),
    }
    Ok(())
}

/// Takes a done or cancelled item back to the backlog and exports.
///
/// # Errors
///
/// As [`move_item`].
pub fn reopen(store: &mut Store, env: &Env<'_>, id: i64) -> Result<Change> {
    move_item(store, env, None, id, Target::Backlog, None)
}

/// Changes an item and exports.
///
/// A new text is read as in [`add`]: date groups in it become the fields (an explicit date wins) and a leading `For you:`
/// becomes the owner (an explicit owner wins); the other fields are trimmed.
///
/// # Errors
///
/// Refuses the go from anyone but the user, the go on an item never analyzed (an analysis clears the go, and only an
/// analyzed item starts). Fails when the item is unknown, a field cannot be written to
/// the file, or the store fails.
pub fn edit(store: &mut Store, env: &Env<'_>, id: i64, edit: &BacklogEdit) -> Result<Change> {
    edit_for(store, env, id, edit, None)
}

/// [`edit`] logged with `task`, the explorer that changed its epic's child.
///
/// # Errors
///
/// As [`edit`].
pub fn edit_for(
    store: &mut Store,
    env: &Env<'_>,
    id: i64,
    edit: &BacklogEdit,
    task: Option<TaskId>,
) -> Result<Change> {
    apply_edit(store, env, id, edit, task, StoredCommands::Check)
}

/// Whether an edit is held to the allowed commands the item already stores.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StoredCommands {
    /// The edit's resulting kind and project must suit the stored commands.
    Check,
    /// The caller replaces or clears the commands in the same change and has checked them.
    Replaced,
}

fn apply_edit(
    store: &mut Store,
    env: &Env<'_>,
    id: i64,
    edit: &BacklogEdit,
    task: Option<TaskId>,
    stored: StoredCommands,
) -> Result<Change> {
    check_edit_lengths(edit)?;
    let mut edit = edit.clone();
    if let Some(text) = &edit.text {
        let found = backlog::normalize(text.trim());
        edit.text = Some(found.text);
        edit.owner = edit.owner.or(found.owner);
        edit.added = found.added;
        edit.not_before = edit.not_before.or_else(|| found.not_before.map(Some));
        edit.due = edit.due.or_else(|| found.due.map(Some));
    }
    edit.project = edit.project.map(|project| project.trim().to_owned());
    edit.section = edit
        .section
        .map(|section| section.map(|section| section.trim().to_owned()));
    edit.append = edit.append.map(|note| clean_note(&note));
    if edit.go.is_some() && env.actor != Actor::User {
        return Err(Refusal::guard(format!(
            "#{id}: only the user says go or takes it back, with `headwork backlog edit {id} --go on|off` \
             in their own terminal"
        ))
        .into());
    }
    if edit.go == Some(true) && !store.item_analyzed(id)? {
        return Err(Refusal::guard(format!(
            "#{id} was never analyzed, so the item runner could never start it: run `headwork backlog analyze {id}` and \
             say go once its analysis is done"
        ))
        .into());
    }
    if stored == StoredCommands::Check && (edit.project.is_some() || edit.plan.task_kind.is_some())
    {
        let commands = store.item_allow_ask(id)?;
        if !commands.is_empty() {
            require_main_only_for_commands(store, env, id, Some(&edit))?;
        }
    }
    let item = store.edit_backlog_item_for(id, &edit, env.actor, task)?;
    Ok(changed(&[item]))
}

/// Sets the user-only commands item `id`'s task may ask the user to allow.
///
/// They replace the earlier ones and none clears them. Only the user sets them, and each command must be one line
/// without backticks that runs a configured user-only command.
///
/// # Errors
///
/// Refuses when the actor is not the user, a command is malformed or runs no user-only command, a non-empty list is set on
/// an item whose planned kind is not main-only in its project, or the project is not one headwork runs. Fails when the item
/// is unknown or the store fails.
pub fn set_allow_ask(
    store: &mut Store,
    env: &Env<'_>,
    id: i64,
    commands: &[String],
) -> Result<Change> {
    let commands = check_allow_ask(store, env, id, None, commands)?;
    let item = store.set_item_allow_ask(id, &commands, env.actor)?;
    Ok(changed(&[item]))
}

/// Checks the allowed commands for item `id` without writing: the actor, each command's form, and the item's planned kind.
///
/// `edit` is the change that goes with them, whose project and kind count. An empty list always passes.
fn check_allow_ask(
    store: &Store,
    env: &Env<'_>,
    id: i64,
    edit: Option<&BacklogEdit>,
    commands: &[String],
) -> Result<Vec<String>> {
    if env.actor != Actor::User {
        return Err(Refusal::guard(ALLOW_ASK_USER_ONLY.to_owned()).into());
    }
    let user_only = env.config.all_user_only();
    let commands = commands
        .iter()
        .map(|command| user_go::check_allow_ask(command, &user_only))
        .collect::<Result<Vec<_>, _>>()?;
    if commands.is_empty() {
        return Ok(commands);
    }
    require_main_only_for_commands(store, env, id, edit)?;
    Ok(commands)
}

/// Refuses unless the kind item `id` plans, after `edit`, is main-only in its project, as allowed commands need.
fn require_main_only_for_commands(
    store: &Store,
    env: &Env<'_>,
    id: i64,
    edit: Option<&BacklogEdit>,
) -> Result<()> {
    let item = store.backlog_item(id)?;
    let project = edit.and_then(|edit| edit.project.as_deref()).map_or_else(
        || item.draft.project.clone(),
        |project| project.trim().to_owned(),
    );
    let kind = match edit.and_then(|edit| edit.plan.task_kind.clone()) {
        Some(kind) => kind,
        None => planned_kind(store.backlog_plan(id)?.task_kind),
    };
    if !planned_item_project(env.config, &project)?.is_main_only(&kind) {
        return Err(Refusal::guard(format!(
            "#{id} plans kind `{kind}`, which is not main-only in {project}, and allowed commands only work for main-only \
             kinds: clear the allowed commands (`backlog edit {id} --no-allow-ask`) or pick a main-only kind"
        ))
        .into());
    }
    Ok(())
}

/// Changes an item and, when `commands` is given, sets its allowed commands.
///
/// The commands are checked first, then written in two steps: the edit, then the commands. A refused command or edit
/// leaves both unchanged; if the second write fails after the edit was saved, the error says so.
///
/// # Errors
///
/// As [`edit`] and [`set_allow_ask`].
pub fn edit_with_allow_ask(
    store: &mut Store,
    env: &Env<'_>,
    id: i64,
    edit_body: &BacklogEdit,
    commands: Option<&[String]>,
) -> Result<Change> {
    let Some(commands) = commands else {
        return edit(store, env, id, edit_body);
    };
    let checked = check_allow_ask(store, env, id, Some(edit_body), commands)?;
    apply_edit(store, env, id, edit_body, None, StoredCommands::Replaced)?;
    let item = store
        .set_item_allow_ask(id, &checked, env.actor)
        .map_err(|error| {
            anyhow::Error::new(error).context(format!(
                "the edit of #{id} was saved but its allowed commands were not"
            ))
        })?;
    Ok(changed(&[item]))
}

/// The allowed commands a start for a backlog item takes from the item, and how many it leaves out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemCommands {
    /// The item's allowed commands the start takes: all of them for a kind that is main-only in the project, none else.
    pub commands: Vec<String>,
    /// How many of the item's allowed commands the start left out because its kind is not main-only in the project.
    pub left_out: usize,
}

impl ItemCommands {
    /// The sentence for the result of a spawn that left commands out, or `None` when none were.
    #[must_use]
    pub fn left_out_note(&self, item: i64, project: &ProjectName, kind: &str) -> Option<String> {
        (self.left_out > 0).then(|| {
            format!("item #{item}'s allowed commands were left out: kind {kind} is not main-only in {project}")
        })
    }
}

/// The allowed commands item `item` gives a start of `kind` in `project`.
///
/// Its user-set ones when `kind` is main-only there (the rule of the user-go check), else none, counted in
/// [`ItemCommands::left_out`]. An analyzer's start (`MoveVia::Analyze`) takes none and leaves none out.
///
/// # Errors
///
/// Fails when the item is unknown or the store fails.
pub fn item_commands(
    store: &Store,
    config: &Config,
    project: &ProjectName,
    kind: &str,
    item: i64,
    via: MoveVia,
) -> Result<ItemCommands> {
    let stored = if via == MoveVia::Analyze {
        Vec::new()
    } else {
        store.item_allow_ask(item)?
    };
    if config
        .project(project)
        .is_some_and(|config| config.is_main_only(kind))
    {
        Ok(ItemCommands {
            commands: stored,
            left_out: 0,
        })
    } else {
        Ok(ItemCommands {
            commands: Vec::new(),
            left_out: stored.len(),
        })
    }
}

/// What a start for a backlog item runs with: the request's start holds and allowed commands joined with the item's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ItemDefaults {
    /// The start holds.
    pub(crate) holds: TaskHolds,
    /// The allowed commands.
    pub(crate) allow_ask: Vec<String>,
    /// How many of the item's allowed commands were left out ([`ItemCommands::left_out`]).
    pub(crate) left_out: usize,
}

/// The start holds and the allowed commands of a task spawned for `item`: the request's own, joined with what the item
/// holds. An explorer's task (the request names an epic) takes none of the item's planned holds, and an analyzer's start
/// none of its allowed commands. The item's commands come only for a main-only kind ([`item_commands`]). Commands keep
/// their order, the request's first, without repeats.
///
/// # Errors
///
/// Fails when the store does.
pub(crate) fn item_defaults(
    store: &Store,
    config: &Config,
    request: &SpawnRequest<'_>,
    item: i64,
    via: MoveVia,
) -> Result<ItemDefaults> {
    let mut holds = request.holds.clone();
    let mut allow_ask = request.allow_ask.to_vec();
    if request.epic.is_none() {
        let planned = super::holds::plan_holds(&store.backlog_plan(item)?);
        holds.migration |= planned.migration;
        if holds.scene.is_none() {
            holds.scene = planned.scene;
        }
    }
    let stored = item_commands(
        store,
        config,
        &request.request.project,
        &request.request.kind,
        item,
        via,
    )?;
    for command in stored.commands {
        if !allow_ask.contains(&command) {
            allow_ask.push(command);
        }
    }
    Ok(ItemDefaults {
        holds,
        allow_ask,
        left_out: stored.left_out,
    })
}

/// Refuses `--after` for an item whose order comes from item dependencies.
fn refuse_task_order(request: &SpawnRequest<'_>, id: i64, row: &BacklogItem) -> Result<()> {
    if request.depends_on.is_some() && !row.deps.is_empty() {
        let ids: Vec<String> = row.deps.iter().map(|dep| format!("#{dep}")).collect();
        return Err(Refusal::guard(format!(
            "backlog item {id} depends on {}: its order comes from those items, so `--after` (a task dependency) \
             is refused; remove the item dependencies or drop `--after`",
            ids.join(", ")
        ))
        .into());
    }
    Ok(())
}

/// What spawning a task for a backlog item did.
#[derive(Debug)]
pub struct LinkedSpawn {
    /// The task.
    pub task: Task,
    /// The queued tasks the spawn started.
    pub pumped: Vec<Pumped>,
    /// Why the item was not linked, when the link was refused after the task started: the task then runs unlinked.
    pub unlinked: Option<String>,
}

/// `spawn` for a task that comes from a backlog item: the item moves to in progress, linked to the task.
///
/// The guard runs before the spawn (from the backlog, from in progress with no live task, or a respawn of an item blocked
/// as `task_lost` or `partial`; an analyzer's also from a block for a decision), both moves made for `via` (a spawn, or an
/// analyzer's spawn); the move runs after it. A move refused after the task started leaves the task running
/// unlinked and says so in [`LinkedSpawn::unlinked`], so the caller can tell the user.
///
/// # Errors
///
/// As [`spawn`], and the refusal of the check before it.
pub fn spawn_linked(
    store: &mut Store,
    env: &Env<'_>,
    request: &SpawnRequest<'_>,
    item: Option<i64>,
    via: MoveVia,
) -> Result<LinkedSpawn> {
    let item_row = item.map(|id| store.backlog_item(id)).transpose()?;
    let cap = match &item_row {
        Some(row) => stage_cap(store, env, row, &request.request.kind)?,
        None => None,
    };
    let link = |task: Option<TaskId>| {
        let mover = backlog_actor(env.actor);
        let start = BacklogMove {
            link: task,
            reason: (via == MoveVia::StartNow).then_some(START_NOW_REASON),
            ..BacklogMove::new(Target::InProgress, mover, env.actor, true).with_via(via)
        };
        match cap {
            Some(cap) => start.with_epic_cap(cap),
            None => start,
        }
    };
    if let (Some(id), Some(row)) = (item, &item_row) {
        refuse_task_order(request, id, row)?;
        store.check_backlog_move(id, &link(None))?;
    }
    let claimed = match item {
        Some(id) if cap.is_some() => {
            store.move_backlog_item(id, &link(None))?;
            true
        }
        _ => false,
    };
    let spawned = match item {
        Some(id) => spawn_on_item(store, env, request, id, via),
        None => spawn(store, env, request),
    };
    let (task, pumped) = match spawned {
        Ok(spawned) => spawned,
        Err(error) => {
            if claimed && let Some(id) = item {
                release_claim(store, env, id, &error);
            }
            return Err(error);
        }
    };
    if let Some(id) = item
        && item_row
            .as_ref()
            .is_some_and(|row| row.draft.status == BacklogStatus::Backlog)
        && store.task(task.id)?.state == TaskState::Failed
    {
        let error = anyhow::anyhow!(
            "task {} failed at launch; backlog item {id} was not started and can be started again",
            task.name
        );
        if claimed {
            release_claim(store, env, id, &error);
        }
        return Err(error);
    }
    let mut unlinked = None;
    match item {
        Some(id) => match store.move_backlog_item(id, &link(Some(TaskId(task.id.0)))) {
            Ok(_) => {}
            Err(error) => {
                unlinked = Some(format!(
                    "task {} runs without a link to backlog item {id}: {error}",
                    task.name
                ));
            }
        },
        None => match auto_item(store, env, request, &task) {
            Ok(_) => {}
            Err(error) => {
                unlinked = Some(format!(
                    "task {} runs without a backlog item of its own: {error:#}",
                    task.name
                ));
            }
        },
    }
    Ok(LinkedSpawn {
        task,
        pumped,
        unlinked,
    })
}

/// Puts back an item a start by hand claimed ([`spawn_linked`]) when its spawn failed: no move leads from in progress to
/// the backlog, so the item is blocked `task_lost` with the error, as the epic runner does for a failed spawn, and starts
/// again by a respawn.
fn release_claim(store: &mut Store, env: &Env<'_>, id: i64, error: &anyhow::Error) {
    let note = block_note_from_error(&format!("spawn failed: {error:#}"));
    let block = BacklogMove::new(
        Target::Blocked {
            reason: BlockReason::TaskLost,
            note: Some(note),
        },
        BacklogActor::Headwork,
        env.actor,
        true,
    );
    drop(store.move_backlog_item(id, &block));
}

/// The stage cap a start by hand of `item` as a task of `kind` is checked against: the item's own project's `max_parallel_for`,
/// or `None` for an item outside an epic or an `explore` task. The store applies it in the move itself
/// ([`BacklogMove::with_epic_cap`]), so a tick's claim cannot slip a stage in between, and names the live stages.
fn stage_cap(store: &Store, env: &Env<'_>, item: &BacklogItem, kind: &str) -> Result<Option<u32>> {
    let Some(epic_id) = item.parent else {
        return Ok(None);
    };
    if kind == EXPLORE_KIND {
        return Ok(None);
    }
    let epic = store.backlog_item(epic_id)?;
    if epic.kind != ItemKind::Epic {
        return Ok(None);
    }
    let project = ProjectName::new(item.draft.project.as_str())
        .ok()
        .and_then(|name| env.config.project(&name));
    Ok(Some(env.config.epics.max_parallel_for(project)))
}

/// The item a spawn without `--backlog` gets (decision D1): the brief's goal line as text, owner agent, in progress and
/// linked to the task, added and started by headwork. Returns its id.
fn auto_item(
    store: &mut Store,
    env: &Env<'_>,
    request: &SpawnRequest<'_>,
    task: &Task,
) -> Result<i64> {
    let brief = std::fs::read_to_string(request.brief).unwrap_or_default();
    let project = request.request.project.to_string();
    let today = store.backlog_today()?;
    let draft_for = |text: String| BacklogDraft {
        project: project.clone(),
        section: None,
        text,
        notes: Vec::new(),
        status: BacklogStatus::Backlog,
        owner: BacklogOwner::Agent,
        added: Some(today.clone()),
        not_before: None,
        due: None,
        done_on: None,
        done_note: None,
    };
    let text = backlog::goal_line(&brief)
        .map(|goal| backlog::normalize(&goal).text)
        .filter(|text| draft_for(text.clone()).validate().is_ok())
        .unwrap_or_else(|| format!("Task {}", task.name));
    let item = store.add_backlog_item_for(
        &draft_for(text),
        env.actor,
        BacklogActor::Headwork,
        Some(TaskId(task.id.0)),
    )?;
    let start = BacklogMove {
        link: Some(TaskId(task.id.0)),
        ..BacklogMove::new(Target::InProgress, BacklogActor::Headwork, env.actor, true)
    };
    store.move_backlog_item(item.id, &start)?;
    Ok(item.id)
}

/// The statuses a `--status` word names: one status, `open` (backlog, in progress and blocked) or `all`.
///
/// # Errors
///
/// Fails when the word is none of those.
pub fn statuses(word: &str) -> Result<Vec<ItemStatus>> {
    Ok(match word {
        "open" => ItemStatus::OPEN.to_vec(),
        "all" => Vec::new(),
        other => vec![other.parse()?],
    })
}

/// The statuses an old `--state` word names, accepted for one release: `open` is backlog, in progress and blocked,
/// `dropped` is cancelled, and `done` and `all` stay.
///
/// # Errors
///
/// Fails when the word is none of `open`, `done`, `dropped` and `all`.
pub fn old_state(word: &str) -> Result<Vec<ItemStatus>> {
    match word {
        "open" | "done" | "all" => statuses(word),
        "dropped" => Ok(vec![ItemStatus::Cancelled]),
        other => Err(Refusal::bad_input(format!(
            "unknown state `{other}`: open, done, dropped or all (use --status)"
        ))
        .into()),
    }
}

/// The items that match, in export order. `status` is a status, `open` (the default when absent: backlog, in progress
/// and blocked) or `all`.
///
/// # Errors
///
/// Fails when a word is unknown or the store fails.
pub fn list(
    store: &Store,
    project: Option<&str>,
    owner: Option<BacklogOwner>,
    status: Option<&str>,
    epic: Option<i64>,
    go: bool,
) -> Result<Vec<BacklogItem>> {
    let statuses = match status {
        Some(word) => statuses(word)?,
        None => ItemStatus::OPEN.to_vec(),
    };
    Ok(store.backlog_items(&BacklogFilter {
        project: project.map(str::to_owned),
        owner,
        statuses,
        epic,
        go,
    })?)
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test")]
mod tests {
    use super::*;

    #[test]
    fn the_hash_ignores_line_ending_style() {
        assert_eq!(hash("a\nb\n"), hash("a\r\nb\r\n"));
        assert_ne!(hash("a\nb\n"), hash("a\nc\n"));
    }

    #[test]
    fn a_verbatim_prefix_is_removed_but_a_network_path_is_kept() {
        assert_eq!(
            without_verbatim_prefix(PathBuf::from(r"\\?\C:\x\backlog.md")),
            PathBuf::from(r"C:\x\backlog.md")
        );
        assert_eq!(
            without_verbatim_prefix(PathBuf::from(r"\\?\UNC\host\share\backlog.md")),
            PathBuf::from(r"\\?\UNC\host\share\backlog.md")
        );
        assert_eq!(
            without_verbatim_prefix(PathBuf::from("/x/backlog.md")),
            PathBuf::from("/x/backlog.md")
        );
    }

    fn home_at(dir: &Path) -> Home {
        std::fs::create_dir_all(dir.join("home")).unwrap();
        Home::at(Some(dir.join("home"))).unwrap()
    }

    #[test]
    fn a_hand_edit_is_copied_once_however_often_the_copy_is_asked_for() {
        let dir = crate::test_tmp::tempdir();
        let home = home_at(dir.path());
        let file = dir.path().join("backlog.md");
        std::fs::write(&file, "edited by hand\n").unwrap();
        let content = hash("edited by hand\n");
        let first = copy_aside(&home, &file, &content).unwrap();
        let second = copy_aside(&home, &file, &content).unwrap();
        assert!(first.fresh, "the first call copies");
        assert!(!second.fresh, "the second finds the copy");
        assert_eq!(first.copy, second.copy);
        std::fs::write(&file, "edited again\n").unwrap();
        assert!(
            copy_aside(&home, &file, &hash("edited again\n"))
                .unwrap()
                .fresh
        );
    }

    #[test]
    fn a_held_lock_gives_up_and_a_stale_one_is_taken_over() {
        let dir = crate::test_tmp::tempdir();
        let home = home_at(dir.path());
        let held = take_export_lock(&home, Duration::ZERO, EXPORT_LOCK_STALE)
            .unwrap()
            .unwrap();
        assert!(
            take_export_lock(&home, Duration::from_millis(120), EXPORT_LOCK_STALE)
                .unwrap()
                .is_none(),
            "a live holder makes the second give up"
        );
        assert!(
            take_export_lock(&home, Duration::ZERO, Duration::ZERO)
                .unwrap()
                .is_some(),
            "a lock older than the stale age is taken"
        );
        drop(held);
        assert!(
            take_export_lock(&home, Duration::ZERO, EXPORT_LOCK_STALE)
                .unwrap()
                .is_some(),
            "a released lock is free"
        );
    }
}
