//! Outputs on a ticket (`docs/backlog.md`, section 19): storing them and exporting a stored body to its file.
//!
//! The store row is authoritative; the file is written from it, and a file changed by hand since
//! headwork last wrote it is copied to `<home>/output-backups` before it is overwritten.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, anyhow, bail};
use headwork_core::backlog::{
    ItemKind, OutputKind, ReportExport, is_file_kind, media_type_of, report_export,
};
use headwork_core::config::REVIEW_KIND;
use headwork_core::guard::GuardPath;
use headwork_core::{Actor, EXPLORE_KIND};
use headwork_store::{BacklogFilter, ItemOutput, ItemOutputs, NewOutput, Store, Task, TaskItems};
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::explore::{brief_roots, report_path};
use super::{Env, slashed, stage_file};
use crate::home::Home;

/// The folder under the home that keeps the copies of hand-edited export files.
pub const OUTPUT_BACKUP_DIR: &str = "output-backups";

/// The largest file an output body is read from, in bytes.
pub const MAX_OUTPUT_FILE_BYTES: u64 = 512 * 1024;

/// The title of an exploration's report stored at its `done`.
pub const EXPLORATION_REPORT_TITLE: &str = "Exploration report";

/// The event of an exploration's report that `done` could not store or export (`warning`); `done` goes on.
pub const EVENT_REPORT_STORE_FAILED: &str = "report-store-failed";

/// The folder under the first `[hooks] brief_writable` root that an exploration's report is exported to when its brief
/// names no `Writes:` file.
pub const REPORTS_DIR: &str = "reports";

/// The title of an analysis plan stored at `analysis_finish`.
pub const ANALYSIS_PLAN_TITLE: &str = "Analysis plan";

/// The title of the `plan` output of an item the user planned with the desk or a console ([`store_desk_plan`]).
pub const DESK_PLAN_TITLE: &str = "Desk plan";

/// What an export did to the file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "export", rename_all = "snake_case")]
pub enum Exported {
    /// The file already held the stored body.
    Current {
        /// The file.
        path: String,
    },
    /// The file was written.
    Written {
        /// The file.
        path: String,
        /// The copy of a hand edit or of another owner's text it replaced.
        backup: Option<String>,
    },
}

/// One line saying what an export did.
#[must_use]
pub fn exported_line(exported: &Exported) -> String {
    match exported {
        Exported::Current { path } => format!("{path} already holds it"),
        Exported::Written { path, backup: None } => format!("wrote {path}"),
        Exported::Written {
            path,
            backup: Some(backup),
        } => format!("wrote {path}; its earlier text is kept at {backup}"),
    }
}

/// An output stored, and its export when it has one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Added {
    /// The stored row.
    pub output: ItemOutput,
    /// What the export did, when the output's body is exported to its path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exported: Option<Exported>,
    /// Why the export failed; the row is stored all the same, and the next version or `done` writes the file again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub export_error: Option<String>,
}

/// The items a task's outputs may go to, and the one they go to when none is named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputTargets {
    /// The item an output without an `id` goes to.
    pub default: Option<i64>,
    /// Every item the task may name, ascending.
    pub allowed: Vec<i64>,
    /// The epics of the task's own live items that are not in `allowed`, ascending: a `note` with a `body` may go
    /// there through the MCP tool and nothing else may. Empty for a reviewer part.
    pub parents: Vec<i64>,
    /// The items linked to the task itself, now or before.
    pub own: TaskItems,
}

/// The items `task` may store outputs on.
///
/// Its own, for a reviewer part those of the task it reviews (its default), and for a task linked to or exploring an
/// epic that epic and its children. The epics of its live items come apart, in [`OutputTargets::parents`].
///
/// # Errors
///
/// Fails when the store does.
pub fn output_targets(store: &Store, task: &Task) -> Result<OutputTargets> {
    let own = store.task_items(task.id.0)?;
    let mut allowed: BTreeSet<i64> = own.live.iter().chain(&own.past).copied().collect();
    let mut epics = Vec::new();
    for id in &allowed {
        if store.backlog_item(*id)?.kind == ItemKind::Epic {
            epics.push(*id);
        }
    }
    epics.extend(super::epic::explored_epic(store, task)?);
    for epic in epics {
        allowed.insert(epic);
        let filter = BacklogFilter {
            epic: Some(epic),
            ..BacklogFilter::default()
        };
        allowed.extend(store.backlog_items(&filter)?.iter().map(|child| child.id));
    }
    let mut default = own.single();
    if task.kind == REVIEW_KIND
        && let Some(reviewed) = store.reviewed_task(task.id)?
    {
        let items = store.task_items(reviewed.0)?;
        default = items.single().or(default);
        allowed.extend(items.live.iter().chain(&items.past));
    }
    let mut parents = BTreeSet::new();
    if task.kind != REVIEW_KIND {
        for id in &own.live {
            parents.extend(store.backlog_item(*id)?.parent);
        }
    }
    parents.retain(|epic| !allowed.contains(epic));
    Ok(OutputTargets {
        default,
        allowed: allowed.into_iter().collect(),
        parents: parents.into_iter().collect(),
        own,
    })
}

/// `#1, #2` for a refusal that names items.
fn numbered(ids: &[i64]) -> String {
    ids.iter()
        .map(|id| format!("#{id}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The item [`item_of`] picked for an output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputItem {
    /// The item.
    pub id: i64,
    /// Whether it is allowed only as the epic of the task's item, for a note.
    pub parent_epic: bool,
}

/// The item a task's output goes to: `named` when [`output_targets`] allows it, else their default. `bare_note` says the
/// output is a `note` with a `body` and no `path`, the one thing a parent epic takes.
///
/// # Errors
///
/// Fails, naming what is allowed, when `named` may not take the output, or none is named and there is no default.
pub fn item_of(
    store: &Store,
    task: &Task,
    named: Option<i64>,
    bare_note: bool,
) -> Result<OutputItem> {
    let targets = output_targets(store, task)?;
    if targets.allowed.is_empty() {
        bail!("your task is linked to no backlog item; ask the user");
    }
    let allowed = numbered(&targets.allowed);
    let own_item = |id| OutputItem {
        id,
        parent_epic: false,
    };
    match named {
        Some(id) if targets.allowed.contains(&id) => Ok(own_item(id)),
        Some(id) if targets.parents.contains(&id) && bare_note => Ok(OutputItem {
            id,
            parent_epic: true,
        }),
        Some(id) if targets.parents.contains(&id) => bail!(
            "item #{id} is the epic of your item: only a `note` with a `body` and no `path` may go there; \
             you may add anything to {allowed}"
        ),
        Some(id) if targets.parents.is_empty() => {
            bail!("your task does not work on item #{id}; you may add to {allowed}")
        }
        Some(id) => bail!(
            "your task does not work on item #{id}; you may add to {allowed}, and a `note` with a `body` on epic {}",
            numbered(&targets.parents)
        ),
        None => targets
            .default
            .map(own_item)
            .ok_or_else(|| anyhow!(no_default(&targets.own, &allowed))),
    }
}

/// Why a task with these own items has no default item for an output, naming the `allowed` ones.
fn no_default(own: &TaskItems, allowed: &str) -> String {
    let why = if own.live.is_empty() && own.past.is_empty() {
        "your task is linked to no backlog item of its own"
    } else {
        "your task works on several backlog items"
    };
    format!("{why}, so there is no default one: pass `id`, one of {allowed}")
}

/// The form a path is stored and compared in: trimmed, `~` expanded, forward slashes.
#[must_use]
pub fn normal_path(home: &Home, path: &str) -> Option<String> {
    let path = path.trim();
    (!path.is_empty()).then(|| slashed(&home.expand(path)))
}

/// An output asked for by a tool or the CLI, before its body is settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputRequest<'a> {
    /// The item.
    pub item_id: i64,
    /// The task storing it.
    pub task_id: Option<i64>,
    /// Its kind.
    pub kind: OutputKind,
    /// Its title.
    pub title: &'a str,
    /// Its body; when absent and the kind carries text, it is read from `path`.
    pub body: Option<&'a str>,
    /// The file it points at or is exported to.
    pub path: Option<&'a str>,
    /// The URL it points at.
    pub url: Option<&'a str>,
    /// Its facts.
    pub meta: Option<&'a serde_json::Value>,
    /// Who stores it.
    pub created_by: &'a str,
    /// Which current output without a path it replaces.
    pub replaces: headwork_store::Replaces,
}

/// Whether outputs of `kind` carry text read from their file, rather than only point at it.
#[must_use]
pub const fn carries_text(kind: OutputKind) -> bool {
    !matches!(
        kind,
        OutputKind::Preview | OutputKind::Render | OutputKind::Link
    )
}

/// The SHA-256 of `text` with CRLF read as LF, in hex.
#[must_use]
pub fn content_hash(text: &str) -> String {
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(text.replace("\r\n", "\n").as_bytes()) {
        let _infallible = write!(hex, "{byte:02x}");
    }
    hex
}

/// The title of the preview a `Merge` ask's file becomes on the ticket.
pub const REVIEW_PREVIEW_TITLE: &str = "Review preview";

/// The facts recorded for a preview or render that points at a file: its size, SHA-256 and media type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileFacts {
    /// Its size in bytes.
    pub size: u64,
    /// The SHA-256 of its bytes, in hex.
    pub sha256: String,
    /// Its media type, from the extension of its path.
    pub media_type: Option<&'static str>,
}

impl FileFacts {
    /// The facts as the keys `size`, `sha256` and `media_type` of a meta object.
    #[must_use]
    pub fn into_meta(self, meta: Option<&serde_json::Value>) -> serde_json::Value {
        let mut object = meta
            .and_then(serde_json::Value::as_object)
            .cloned()
            .unwrap_or_default();
        object.insert("size".to_owned(), self.size.into());
        object.insert("sha256".to_owned(), self.sha256.into());
        if let Some(media) = self.media_type {
            object.insert("media_type".to_owned(), media.into());
        }
        serde_json::Value::Object(object)
    }
}

/// Reads the size, hash and media type of the file at `path`, byte for byte (unlike [`content_hash`], which reads text).
///
/// # Errors
///
/// Fails when `path` is not a readable file.
pub fn file_facts(path: &str) -> Result<FileFacts> {
    use std::io::Read as _;
    let metadata = std::fs::metadata(path).with_context(|| format!("reading {path}"))?;
    if !metadata.is_file() {
        bail!("{path} is not a file");
    }
    let mut file = std::fs::File::open(path).with_context(|| format!("opening {path}"))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .with_context(|| format!("reading {path}"))?;
        let Some(chunk) = buffer.get(..read).filter(|chunk| !chunk.is_empty()) else {
            break;
        };
        hasher.update(chunk);
    }
    let mut sha256 = String::with_capacity(64);
    for byte in hasher.finalize() {
        let _infallible = write!(sha256, "{byte:02x}");
    }
    Ok(FileFacts {
        size: metadata.len(),
        sha256,
        media_type: media_type_of(path),
    })
}

/// How many characters of a body an excerpt keeps.
pub const EXCERPT_CHARS: usize = 400;

/// The first [`EXCERPT_CHARS`] characters of `body`, cut at a character boundary.
#[must_use]
pub fn excerpt(body: &str) -> String {
    body.chars().take(EXCERPT_CHARS).collect()
}

/// An output as `item_show` shows it: its facts, the size of its body in characters, and for a current output an excerpt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OutputDigest {
    /// Its id.
    pub id: i64,
    /// The item it belongs to.
    pub item_id: i64,
    /// Its kind word.
    pub kind: String,
    /// Its title.
    pub title: String,
    /// The id of the task that made it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<i64>,
    /// That task's name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    /// The file it points at.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The URL it points at.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Its facts, a JSON object.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta: Option<serde_json::Value>,
    /// Who stored it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_by: Option<String>,
    /// When.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    /// The output that replaced it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<i64>,
    /// Whether the file it points at is gone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub missing: Option<bool>,
    /// The size of its body in characters; `item_output_show` returns the body.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body_chars: Option<usize>,
    /// The start of its body, for a current output with a body.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
}

impl OutputDigest {
    fn facts(output: &ItemOutput) -> Self {
        Self {
            id: output.id,
            item_id: output.item_id,
            kind: output.kind.clone(),
            title: output.title.clone(),
            task_id: output.task_id,
            task: output.task.clone(),
            path: output.path.clone(),
            url: output.url.clone(),
            meta: Some(output.meta.clone()),
            created_by: Some(output.created_by.clone()),
            created_at: Some(output.created_at.clone()),
            superseded_by: output.superseded_by,
            missing: output.missing,
            body_chars: Some(output.body.chars().count()),
            excerpt: None,
        }
    }

    /// A current output: facts, body size and excerpt.
    #[must_use]
    pub fn current(output: &ItemOutput) -> Self {
        let mut digest = Self::facts(output);
        if !output.body.is_empty() {
            digest.excerpt = Some(excerpt(&output.body));
        }
        digest
    }

    /// A replaced output: facts and body size only.
    #[must_use]
    pub fn replaced(output: &ItemOutput) -> Self {
        Self::facts(output)
    }

    /// A child's output: id, kind, title and item id.
    #[must_use]
    pub fn child(output: &ItemOutput) -> Self {
        Self {
            id: output.id,
            item_id: output.item_id,
            kind: output.kind.clone(),
            title: output.title.clone(),
            task_id: None,
            task: None,
            path: None,
            url: None,
            meta: None,
            created_by: None,
            created_at: None,
            superseded_by: None,
            missing: None,
            body_chars: None,
            excerpt: None,
        }
    }
}

/// The outputs of an item as `item_show` shows them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OutputsDigest {
    /// The current outputs, newest first, with excerpts.
    pub current: Vec<OutputDigest>,
    /// The replaced outputs, facts only.
    pub history: Vec<OutputDigest>,
    /// An epic's children's current outputs, titles only.
    pub children: Vec<OutputDigest>,
}

impl OutputsDigest {
    /// The digest of `outputs`.
    #[must_use]
    pub fn of(outputs: &ItemOutputs) -> Self {
        Self {
            current: outputs.current.iter().map(OutputDigest::current).collect(),
            history: outputs.history.iter().map(OutputDigest::replaced).collect(),
            children: outputs.children.iter().map(OutputDigest::child).collect(),
        }
    }
}

/// What `item_output_add` answers: the stored output's facts and size, never its body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AddedDigest {
    /// The stored row without its body.
    pub output: OutputDigest,
    /// The output this one replaced.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replaced: Option<i64>,
    /// What the export did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exported: Option<Exported>,
    /// Why the export failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub export_error: Option<String>,
}

/// Fills in `missing` on every preview or render of `outputs` that points at a file: whether the file is gone now.
pub fn mark_missing(outputs: &mut ItemOutputs) {
    for output in outputs.all_mut() {
        output.missing = file_missing(output);
    }
}

/// Whether the file a preview or render points at is gone; `None` for an output that is not a file kind or has no path.
#[must_use]
pub fn file_missing(output: &ItemOutput) -> Option<bool> {
    let kind: OutputKind = output.kind.parse().ok()?;
    let path = output.path.as_deref().filter(|_| is_file_kind(kind))?;
    Some(!Path::new(path).is_file())
}

/// The file `path` really names, when it lies inside the worktree of the task `task_id`, both with every link and `..`
/// resolved. `None` for a relative path, no task, a task that works in the main checkout or a file elsewhere; a path inside
/// the worktree that cannot be resolved fails with the reason.
fn in_own_worktree(
    store: &Store,
    env: &Env<'_>,
    task_id: Option<i64>,
    path: &str,
) -> Result<Option<String>> {
    let Some(task_id) = task_id else {
        return Ok(None);
    };
    let task = store.task(headwork_store::TaskId(task_id))?;
    if task.in_main || !Path::new(path).is_absolute() {
        return Ok(None);
    }
    let tree = env.task_dir(&task)?;
    let resolved =
        std::fs::canonicalize(path).and_then(|file| Ok((file, std::fs::canonicalize(&tree)?)));
    match resolved {
        Ok((file, root)) => Ok(file
            .starts_with(root)
            .then(|| file.to_string_lossy().into_owned())),
        Err(error) if within_roots(&[GuardPath::new(&slashed(&tree))], path) => {
            Err(error).with_context(|| format!("reading {path} in your task's worktree"))
        }
        Err(_) => Ok(None),
    }
}

/// The name of the folder Claude Code keeps a session's scratch files in.
const SCRATCHPAD_DIR: &str = "scratchpad";

/// The nearest folder above `path` that is a scratchpad.
fn scratchpad_of(path: &Path) -> Option<&Path> {
    path.ancestors().skip(1).find(|folder| {
        folder
            .file_name()
            .is_some_and(|name| name == SCRATCHPAD_DIR)
    })
}

/// The folders Claude Code may keep a scratchpad below: `temp`, and `/tmp` on Unix, where macOS puts it although the
/// temp folder of a process is elsewhere.
fn temp_roots(temp: &Path) -> impl Iterator<Item = &Path> {
    [Some(temp), cfg!(unix).then(|| Path::new("/tmp"))]
        .into_iter()
        .flatten()
}

/// The path to record for a file a session wrote at `path`, as given with forward slashes, when it is a Markdown or text
/// file that, links resolved, lies inside a scratchpad below `temp`.
#[must_use]
pub fn scratch_text(temp: &Path, path: &str) -> Option<String> {
    let written = Path::new(path);
    let text = written.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("md") || extension.eq_ignore_ascii_case("txt")
    });
    if !text
        || !written.is_absolute()
        || written
            .components()
            .any(|part| part == std::path::Component::ParentDir)
    {
        return None;
    }
    let file = std::fs::canonicalize(written).ok()?;
    let below_temp = temp_roots(temp)
        .any(|root| std::fs::canonicalize(root).is_ok_and(|root| file.starts_with(root)));
    (below_temp && scratchpad_of(&file).is_some() && scratchpad_of(written).is_some())
        .then(|| slashed(written))
}

/// The file `path` really names, when the task `task_id` wrote it in its scratchpad ([`scratch_text`]) and it still
/// resolves to a place inside that folder. `None` for no task or any other file; a recorded file that cannot be resolved
/// fails with the reason.
fn in_own_scratchpad(store: &Store, task_id: Option<i64>, path: &str) -> Result<Option<String>> {
    let Some(task_id) = task_id else {
        return Ok(None);
    };
    let written = store.scratch_texts(headwork_store::TaskId(task_id))?;
    let file = match std::fs::canonicalize(path) {
        Ok(file) => file,
        Err(error) => {
            let named = GuardPath::absolute(path);
            return if written
                .iter()
                .any(|known| named.is_some() && GuardPath::absolute(known) == named)
            {
                Err(error).with_context(|| format!("reading {path} in your task's scratchpad"))
            } else {
                Ok(None)
            };
        }
    };
    let found = written.iter().any(|known| {
        std::fs::canonicalize(known).is_ok_and(|known_file| known_file == file)
            && scratchpad_of(Path::new(known)).is_some_and(|folder| {
                !is_symlink(folder)
                    && std::fs::canonicalize(folder).is_ok_and(|folder| file.starts_with(folder))
            })
    });
    Ok(found.then(|| file.to_string_lossy().into_owned()))
}

fn is_symlink(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink())
}

fn read_text(path: &str) -> Result<String> {
    if is_symlink(Path::new(path)) {
        bail!("{path} is a symbolic link; an output file must be a regular file");
    }
    let size = std::fs::metadata(path)
        .with_context(|| format!("reading {path}"))?
        .len();
    if size > MAX_OUTPUT_FILE_BYTES {
        bail!("{path} is {size} bytes; an output body is at most {MAX_OUTPUT_FILE_BYTES}");
    }
    std::fs::read_to_string(path).with_context(|| format!("reading {path}"))
}

/// Whether `path` lies in one of the home's fallback notes folders (`epics`, `ideas`, `reports`), where a plan, an analysis or
/// a report is written when no `[hooks] brief_writable` root is set.
#[must_use]
pub fn home_report(env: &Env<'_>, path: &str) -> bool {
    let roots: Vec<GuardPath> = super::epic::home_notes_dirs(env.home)
        .iter()
        .map(|dir| GuardPath::new(&slashed(dir)))
        .collect();
    within_roots(&roots, path) && !crosses_symlink(&roots, path)
}

/// Whether `path` lies under one of the `[hooks] brief_writable` roots, the only places an export commits and pushes.
#[must_use]
pub fn exportable(env: &Env<'_>, path: &str) -> bool {
    let roots = brief_roots(env);
    within_roots(&roots, path) && !crosses_symlink(&roots, path)
}

fn crosses_symlink(roots: &[GuardPath], path: &str) -> bool {
    Path::new(path)
        .ancestors()
        .take_while(|ancestor| {
            GuardPath::absolute(&slashed(ancestor)).is_some_and(|inner| {
                roots
                    .iter()
                    .any(|root| inner != *root && inner.is_within(root))
            })
        })
        .any(is_symlink)
}

/// Whether `path` lies strictly below one of `roots`, compared lexically.
///
/// `GuardPath` folds case and resolves `.` and `..` as text. This is the one rule for "inside the notes folders" that the
/// exports share.
#[must_use]
pub fn within_roots(roots: &[GuardPath], path: &str) -> bool {
    GuardPath::absolute(&slashed(Path::new(path))).is_some_and(|file| {
        roots
            .iter()
            .any(|root| file != *root && file.is_within(root))
    })
}

/// Stores an output.
///
/// A text kind given a path under `[hooks] brief_writable` (or the home's `epics`, `ideas` or `reports` folder) and no body
/// takes the file's text as its body, and the file counts as written by headwork; a text kind given both a body and a path under
/// `[hooks] brief_writable` is exported there. A text kind given no body may also name a file in its task's own worktree
/// (`in_own_worktree`) or one the task wrote in its scratchpad (`in_own_scratchpad`): such a file is only read, never
/// exported to or counted as written by headwork.
///
/// # Errors
///
/// Fails when the file cannot be read or the store refuses the output. An export that fails after the row is stored is
/// reported in [`Added::export_error`].
pub fn add(store: &mut Store, env: &Env<'_>, request: &OutputRequest<'_>) -> Result<Added> {
    let normal = request.path.and_then(|path| normal_path(env.home, path));
    let path = normal.as_deref();
    if let Some(path) = path {
        super::sandbox::refuse_path(env.home, "an output's file", Path::new(path))?;
    }
    let mut read_only = false;
    let read = match (request.body, path) {
        (None, Some(path)) if carries_text(request.kind) => {
            if exportable(env, path) || home_report(env, path) {
                Some(read_text(path)?)
            } else if let Some(file) = match in_own_worktree(store, env, request.task_id, path)? {
                Some(file) => Some(file),
                None => in_own_scratchpad(store, request.task_id, path)?,
            } {
                read_only = true;
                Some(read_text(&file)?)
            } else {
                bail!(
                    "{path} is not under your task's worktree, `[hooks] brief_writable` or the home's `epics`, `ideas` or \
                     `reports` folder, \
                     nor a `.md` or `.txt` scratchpad file your task wrote with the Write tool: give the text as `body`, or \
                     keep the file in one of those"
                );
            }
        }
        _ => None,
    };
    let body = read.as_deref().or(request.body).unwrap_or_default();
    let facts_meta = match path {
        Some(path) if is_file_kind(request.kind) => Some(file_facts(path)?.into_meta(request.meta)),
        _ => None,
    };
    let meta = facts_meta.as_ref().or(request.meta);
    let output = store.add_output_replacing(
        &NewOutput {
            item_id: request.item_id,
            task_id: request.task_id,
            kind: request.kind,
            title: request.title,
            body,
            url: request.url,
            path,
            meta,
            created_by: request.created_by,
        },
        request.replaces,
        env.actor,
    )?;
    let mut added = Added {
        output,
        exported: None,
        export_error: None,
    };
    match path {
        Some(_) if read_only => {}
        Some(path) if read.is_some() => {
            store.record_output_export(path, added.output.id, &content_hash(body))?;
        }
        Some(path)
            if carries_text(request.kind)
                && !body.trim().is_empty()
                && (exportable(env, path) || home_report(env, path)) =>
        {
            match export(store, env.home, &added.output) {
                Ok(exported) => added.exported = Some(exported),
                Err(error) => added.export_error = Some(format!("{error:#}")),
            }
        }
        _ => {}
    }
    Ok(added)
}

/// Writes a stored output's body to its path.
///
/// Nothing when the file already holds it, a plain write when the file is
/// missing or holds what headwork wrote last for this item and kind, and a copy to [`OUTPUT_BACKUP_DIR`] first when it
/// changed by hand or its last text came from another item or another kind of output.
///
/// # Errors
///
/// Fails when the output has no path or body, or a file cannot be read, copied or written.
pub fn export(store: &Store, home: &Home, output: &ItemOutput) -> Result<Exported> {
    let Some(path) = output.path.as_deref() else {
        bail!("output {} has no path to export to", output.id);
    };
    if output.body.trim().is_empty() {
        bail!("output {} has no body to export", output.id);
    }
    let file = Path::new(path);
    let on_disk = match std::fs::read(file) {
        Ok(bytes) => Some(content_hash(&String::from_utf8_lossy(&bytes))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error).with_context(|| format!("reading {path}")),
    };
    let stored = content_hash(&output.body);
    let last = store.output_export_hash(path)?;
    let another_owner = store
        .last_exported_output(path)?
        .is_some_and(|held| held.item_id != output.item_id || held.kind != output.kind);
    let plan = report_export(on_disk.as_deref(), &stored, last.as_deref(), another_owner);
    if plan == ReportExport::Current {
        store.record_output_export(path, output.id, &stored)?;
        return Ok(Exported::Current {
            path: path.to_owned(),
        });
    }
    let backup = if plan == ReportExport::BackUpThenWrite {
        Some(back_up(home, file, output.id)?)
    } else {
        None
    };
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating the folder of {path}"))?;
    }
    stage_file(file, &output.body)?.commit()?;
    store.record_output_export(path, output.id, &stored)?;
    Ok(Exported::Written {
        path: path.to_owned(),
        backup,
    })
}

fn back_up(home: &Home, file: &Path, output: i64) -> Result<String> {
    let dir = home.root().join(OUTPUT_BACKUP_DIR);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis());
    let name = file.file_name().map_or_else(
        || "output".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    let copy = dir.join(format!("{millis:015}-{output}-{name}"));
    std::fs::copy(file, &copy)
        .with_context(|| format!("copying {} to {}", file.display(), copy.display()))?;
    Ok(slashed(&copy))
}

/// What `analysis_finish` stores as the `plan` output.
#[derive(Debug, Clone, Copy)]
pub struct PlanText<'a> {
    /// The rendered plan file's text.
    pub body: &'a str,
    /// The plan file, when it lies under a notes root and is exported; `None` for a home-local file.
    pub path: Option<&'a str>,
    /// The fixed fields ([`headwork_core::backlog::plan_meta`]).
    pub meta: &'a serde_json::Value,
}

/// Stores the analysis plan of `task` on `item` as a `plan` output, after `analysis_finish` wrote its file.
///
/// The rendered text is the body, the fixed fields are the `meta`, and the file is the `path` only under a notes root.
///
/// # Errors
///
/// Fails when the store refuses the output.
pub fn store_plan(
    store: &mut Store,
    env: &Env<'_>,
    task: &Task,
    item: i64,
    plan: &PlanText<'_>,
) -> Result<ItemOutput> {
    let added = add(
        store,
        env,
        &OutputRequest {
            item_id: item,
            task_id: Some(task.id.0),
            kind: OutputKind::Plan,
            title: ANALYSIS_PLAN_TITLE,
            body: Some(plan.body),
            path: plan.path,
            url: None,
            meta: Some(plan.meta),
            created_by: &task.name.to_string(),
            replaces: headwork_store::Replaces::ByKind,
        },
    )?;
    Ok(added.output)
}

/// Stores the plan the user made with the desk or a console on `item` as a `plan` output titled [`DESK_PLAN_TITLE`], with the
/// meta `{ "by": "desk", "session": <session> }`; a later plan output replaces it by kind.
///
/// # Errors
///
/// Fails when the store refuses the output.
pub fn store_desk_plan(
    store: &mut Store,
    env: &Env<'_>,
    item: i64,
    session: &str,
    brief: &str,
) -> Result<ItemOutput> {
    let meta = serde_json::json!({ "by": "desk", "session": session });
    let added = add(
        store,
        env,
        &OutputRequest {
            item_id: item,
            task_id: None,
            kind: OutputKind::Plan,
            title: DESK_PLAN_TITLE,
            body: Some(brief),
            path: None,
            url: None,
            meta: Some(&meta),
            created_by: "desk",
            replaces: headwork_store::Replaces::ByKind,
        },
    )?;
    Ok(added.output)
}

/// What the file granted by a task's brief is to its report on an item.
#[derive(Debug)]
enum Granted {
    /// The file of the task's own report.
    Report(String),
    /// The plan file of the epic the item is a child of.
    EpicPlan { path: String, epic: i64 },
    /// A file that holds the text of another item's output, or of another kind of output of this item.
    Taken(String),
}

/// The one rule for which file holds a task's own report: the file its brief grants, unless that is the plan of the epic
/// `item` belongs to or holds a current output that is not this report's. `None` when the brief grants no file.
fn granted_file(store: &Store, env: &Env<'_>, task: &Task, item: i64) -> Result<Option<Granted>> {
    let Some(path) = report_path(env, task).and_then(|path| normal_path(env.home, &path)) else {
        return Ok(None);
    };
    if let Some(parent) = store.backlog_item(item)?.parent {
        let epic = store.backlog_item(parent)?;
        let plan = super::epic::epic_plan_file(env, &epic);
        if epic.kind == ItemKind::Epic && normal_path(env.home, &plan).as_ref() == Some(&path) {
            return Ok(Some(Granted::EpicPlan {
                path,
                epic: epic.id,
            }));
        }
    }
    let taken = store.current_outputs_at(&path)?.iter().any(|output| {
        if output.item_id == item {
            output.kind != OutputKind::Report.as_str()
        } else {
            output.kind.parse().is_ok_and(carries_text)
        }
    });
    Ok(Some(if taken {
        Granted::Taken(path)
    } else {
        Granted::Report(path)
    }))
}

/// The file a body-only `report` of an exploration on `item` is exported to.
///
/// The `Writes:` file of its brief when it is the task's own report file (not for an analyzer, whose file is its plan, nor
/// for the plan of the item's epic, nor a file that holds another item's or another kind of output), else
/// `<home>/reports/<item id>-<slug of the title>.md` (so reports with other titles do not replace each other, and one with
/// the same title is a new version; never committed); `None` for a task that is not an exploration.
///
/// # Errors
///
/// Fails when the store does.
pub fn explorer_report_path(
    store: &Store,
    env: &Env<'_>,
    task: &Task,
    item: i64,
    title: &str,
) -> Result<Option<String>> {
    if !super::explore::is_explorer(task) {
        return Ok(None);
    }
    if store.task_items(task.id.0)?.contains(item)
        && !store.is_analyzer(item, task.id)?
        && let Some(Granted::Report(path)) = granted_file(store, env, task, item)?
    {
        return Ok(Some(path));
    }
    Ok(Some(format!(
        "{}/{REPORTS_DIR}/{}",
        slashed(env.home.root()).trim_end_matches('/'),
        headwork_core::backlog::plan_file_name(item, title, "", "")
    )))
}

/// The extensions of the files stored as outputs when a task or the backfill finds them.
pub const STORED_EXTENSIONS: [&str; 2] = ["md", "txt"];

/// The item a brief names in its first line: the number after a leading `Backlog #` (any case), when the item exists.
#[must_use]
pub fn brief_item(store: &Store, brief: &str) -> Option<i64> {
    const MARK: &str = "backlog #";
    let first = brief.lines().map(str::trim).find(|line| !line.is_empty())?;
    let head = first.get(..MARK.len())?;
    if !head.eq_ignore_ascii_case(MARK) {
        return None;
    }
    let digits: String = first
        .get(MARK.len()..)?
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    let id: i64 = digits.parse().ok()?;
    store.backlog_item(id).ok().map(|item| item.id)
}

/// The text files under `[hooks] brief_writable` that `brief` lists on its `Writes:` lines, as stored paths, existing ones only.
#[must_use]
pub fn written_files(env: &Env<'_>, brief: &str) -> Vec<String> {
    let (roots, places) = super::explore::report_scope(env);
    let mut files: Vec<String> = Vec::new();
    for word in headwork_core::guard::grants::brief_writes(brief) {
        let Some(path) = normal_path(env.home, word) else {
            continue;
        };
        let granted = headwork_core::guard::grants::brief_grants(
            &format!("{} {path}", headwork_core::guard::grants::WRITES_MARK),
            &roots,
            &places,
        );
        if !granted.is_empty() && stored_text_file(&path) && !files.contains(&path) {
            files.push(path);
        }
    }
    files
}

/// Whether `path` is an existing `.md` or `.txt` file.
#[must_use]
pub fn stored_text_file(path: &str) -> bool {
    let file = Path::new(path);
    file.is_file()
        && file
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                STORED_EXTENSIONS
                    .iter()
                    .any(|known| known.eq_ignore_ascii_case(extension))
            })
}

/// The kind and title a stored file gets: a `plan` when its name says plan, else a `report` named after the file.
#[must_use]
pub fn file_output_label(path: &str) -> (OutputKind, String) {
    let stem = Path::new(path)
        .file_stem()
        .map_or_else(String::new, |stem| stem.to_string_lossy().into_owned());
    let kind = if stem.to_ascii_lowercase().contains("plan") {
        OutputKind::Plan
    } else {
        OutputKind::Report
    };
    (kind, stem)
}

/// Stores the text of `path` on `item` as `kind` with `title`, unless the item already holds that kind at that path with that text.
///
/// # Errors
///
/// Fails when the file cannot be read (or is larger than [`MAX_OUTPUT_FILE_BYTES`]) or the store refuses the output.
pub fn store_file_output(
    store: &mut Store,
    env: &Env<'_>,
    item: i64,
    task: Option<&Task>,
    path: &str,
    kind: OutputKind,
    title: &str,
) -> Result<Option<Added>> {
    let body = read_text(path)?;
    if body.trim().is_empty() {
        return Ok(None);
    }
    let unchanged = store.item_outputs(item)?.current.iter().any(|output| {
        output.kind == kind.as_str() && output.path.as_deref() == Some(path) && output.body == body
    });
    if unchanged {
        return Ok(None);
    }
    let created_by = task.map_or_else(|| "backfill".to_owned(), |task| task.name.to_string());
    let report_env = Env {
        actor: Actor::Worker,
        ..*env
    };
    let added = add(
        store,
        &report_env,
        &OutputRequest {
            item_id: item,
            task_id: task.map(|task| task.id.0),
            kind,
            title,
            body: Some(&body),
            path: Some(path),
            url: None,
            meta: None,
            created_by: &created_by,
            replaces: headwork_store::Replaces::ByKind,
        },
    )?;
    Ok(Some(added))
}

/// Stores an exploration's report at its `done`.
///
/// The text of the `Writes:` file of its brief, as a `report` output on
/// the item the task works on, then exports the stored body back to the file. When that file is the plan of the item's
/// epic, an edited text is stored as a new version on the epic instead, never on the item. Nothing for a task that is not
/// an exploration, has no single item, no report file, or whose file is missing, empty, already stored as it is or holds
/// the text of another item's output; an analyzer's plan is stored at `analysis_finish` instead. `done` treats a failure
/// as a warning, never as a refusal.
///
/// # Errors
///
/// Fails when the file cannot be read (or is larger than [`MAX_OUTPUT_FILE_BYTES`]) or the store fails.
pub fn store_exploration_report(
    store: &mut Store,
    env: &Env<'_>,
    task: &Task,
) -> Result<Option<Added>> {
    if task.kind != EXPLORE_KIND {
        return Ok(None);
    }
    let Some(item) = store.task_items(task.id.0)?.single() else {
        return Ok(None);
    };
    if store.is_analyzer(item, task.id)? {
        return Ok(None);
    }
    let path = match granted_file(store, env, task, item)? {
        None => return Ok(None),
        Some(Granted::EpicPlan { path, epic }) => {
            return store_epic_plan(store, env, task, epic, &path);
        }
        Some(Granted::Report(path) | Granted::Taken(path)) => path,
    };
    if !Path::new(&path).exists() {
        return Ok(None);
    }
    let held_elsewhere = holds_text_of(store, &path, &read_text(&path)?, |output| {
        output.item_id != item || output.kind != OutputKind::Report.as_str()
    })?;
    if held_elsewhere {
        return Ok(None);
    }
    store_file_output(
        store,
        env,
        item,
        Some(task),
        &path,
        OutputKind::Report,
        EXPLORATION_REPORT_TITLE,
    )
}

/// Whether a current output at `path` that `of` picks already has `text`.
fn holds_text_of(
    store: &Store,
    path: &str,
    text: &str,
    of: impl Fn(&ItemOutput) -> bool,
) -> Result<bool> {
    let hash = content_hash(text);
    Ok(store
        .current_outputs_at(path)?
        .iter()
        .any(|output| of(output) && content_hash(&output.body) == hash))
}

/// Stores the edited plan file of `epic` as a new version on the epic, with the kind, title and meta of the epic's current
/// output at that path, else as its analysis plan. Nothing when the file is missing or empty, or the epic already holds
/// its text at that path or in an output without one (a plan kept in the home is stored with no path), or the text is
/// another item's report written there.
fn store_epic_plan(
    store: &mut Store,
    env: &Env<'_>,
    task: &Task,
    epic: i64,
    path: &str,
) -> Result<Option<Added>> {
    if !Path::new(path).exists() {
        return Ok(None);
    }
    let body = read_text(path)?;
    let hash = content_hash(&body);
    let current = store.item_outputs(epic)?.current;
    let unchanged = current.iter().any(|output| {
        output.path.as_deref().is_none_or(|held| held == path) && content_hash(&output.body) == hash
    });
    let another_report = holds_text_of(store, path, &body, |output| {
        output.item_id != epic && output.kind == OutputKind::Report.as_str()
    })?;
    if body.trim().is_empty() || unchanged || another_report {
        return Ok(None);
    }
    let held = current
        .iter()
        .find(|output| output.path.as_deref() == Some(path));
    let kind = match held {
        Some(output) => output.kind.parse()?,
        None => OutputKind::Plan,
    };
    let report_env = Env {
        actor: Actor::Worker,
        ..*env
    };
    let added = add(
        store,
        &report_env,
        &OutputRequest {
            item_id: epic,
            task_id: Some(task.id.0),
            kind,
            title: held.map_or(ANALYSIS_PLAN_TITLE, |output| output.title.as_str()),
            body: Some(&body),
            path: Some(path),
            url: None,
            meta: held.map(|output| &output.meta),
            created_by: &task.name.to_string(),
            replaces: headwork_store::Replaces::ByKind,
        },
    )?;
    Ok(Some(added))
}

/// Stores what a task wrote at its `done`, on the item its brief names in its first line as `Backlog #<id>`, else the one item it works on.
///
/// An exploration stores its report as [`store_exploration_report`] says. A task of any other kind stores every text file
/// its `Writes:` lines list under `[hooks] brief_writable` (a `plan` when the name says plan, else a `report`). Nothing for a
/// part, an analyzer, or a task with no single item. `done` treats a failure as a warning, never as a refusal.
///
/// # Errors
///
/// Fails when a file cannot be read or the store fails.
pub fn store_done_outputs(store: &mut Store, env: &Env<'_>, task: &Task) -> Result<Vec<Added>> {
    if task.kind == EXPLORE_KIND {
        return Ok(store_exploration_report(store, env, task)?
            .into_iter()
            .collect());
    }
    if matches!(task.shape, headwork_core::TaskShape::Part { .. }) {
        return Ok(Vec::new());
    }
    let brief = std::fs::read_to_string(&task.brief_path).unwrap_or_default();
    let Some(item) = brief_item(store, &brief).or(store.task_items(task.id.0)?.single()) else {
        return Ok(Vec::new());
    };
    if store.is_analyzer(item, task.id)? {
        return Ok(Vec::new());
    }
    let mut stored = Vec::new();
    for path in written_files(env, &brief) {
        let (kind, title) = file_output_label(&path);
        if let Some(added) = store_file_output(store, env, item, Some(task), &path, kind, &title)? {
            stored.push(added);
        }
    }
    Ok(stored)
}

/// Attaches the file a `Merge` ask shows to the item the task works on, as a `preview` output, and returns it.
///
/// A file whose hash the item already holds as a current preview is not stored again; that output is returned.
/// Nothing for a task with no single item, or a file that is gone or is not a file.
///
/// # Errors
///
/// Fails when the store refuses the output or the file cannot be read.
pub fn attach_review_preview(
    store: &mut Store,
    env: &Env<'_>,
    task: &Task,
    path: &str,
) -> Result<Option<ItemOutput>> {
    let Some(item) = store.task_items(task.id.0)?.single() else {
        return Ok(None);
    };
    let Some(path) = normal_path(env.home, path) else {
        return Ok(None);
    };
    if !Path::new(&path).is_file() {
        return Ok(None);
    }
    let facts = file_facts(&path)?;
    let held = store
        .item_outputs(item)?
        .current
        .into_iter()
        .find(|output| {
            output.kind == OutputKind::Preview.as_str()
                && output
                    .meta
                    .get("sha256")
                    .and_then(serde_json::Value::as_str)
                    == Some(facts.sha256.as_str())
        });
    if held.is_some() {
        return Ok(held);
    }
    let added = add(
        store,
        env,
        &OutputRequest {
            item_id: item,
            task_id: Some(task.id.0),
            kind: OutputKind::Preview,
            title: REVIEW_PREVIEW_TITLE,
            body: None,
            path: Some(&path),
            url: None,
            meta: None,
            created_by: &task.name.to_string(),
            replaces: headwork_store::Replaces::ByKind,
        },
    )?;
    Ok(Some(added.output))
}

/// Attaches the open pull request `pr` of the task to the item the task works on, as a `link` output titled
/// `Pull request #<number>`, and returns it.
///
/// A current link to the same URL is not stored again; that output is returned. Nothing for a task with no single item.
///
/// # Errors
///
/// Fails when the store refuses the output.
pub fn attach_pr_preview(
    store: &mut Store,
    env: &Env<'_>,
    task: &Task,
    pr: &headwork_store::RecordedPr,
) -> Result<Option<ItemOutput>> {
    let Some(item) = store.task_items(task.id.0)?.single() else {
        return Ok(None);
    };
    let held = store
        .item_outputs(item)?
        .current
        .into_iter()
        .find(|output| {
            output.kind == OutputKind::Link.as_str()
                && output.url.as_deref() == Some(pr.url.as_str())
        });
    if held.is_some() {
        return Ok(held);
    }
    let title = format!("Pull request #{}", pr.number);
    let added = add(
        store,
        env,
        &OutputRequest {
            item_id: item,
            task_id: Some(task.id.0),
            kind: OutputKind::Link,
            title: &title,
            body: None,
            path: None,
            url: Some(&pr.url),
            meta: None,
            created_by: &task.name.to_string(),
            replaces: headwork_store::Replaces::ByKind,
        },
    )?;
    Ok(Some(added.output))
}

/// One file the backfill found for an item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BackfillCandidate {
    /// The item.
    pub item: i64,
    /// The file.
    pub path: String,
    /// Where the link came from: `item-text` or `brief`.
    pub source: &'static str,
    /// The task whose brief named it, for `brief`.
    pub task: Option<String>,
    /// What it becomes: `report` or `plan`.
    pub kind: String,
    /// Its title.
    pub title: String,
    /// What happened: `would-store`, `stored`, `already-stored`, or why it was skipped.
    pub outcome: String,
}

/// What the backfill found and did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BackfillReport {
    /// Whether outputs were stored (`--apply`) or only listed.
    pub applied: bool,
    /// Every file found, once per item.
    pub candidates: Vec<BackfillCandidate>,
}

impl BackfillReport {
    /// The report as lines of text with a closing count.
    #[must_use]
    pub fn text(&self) -> String {
        let mut text = String::new();
        for candidate in &self.candidates {
            let _infallible = writeln!(
                text,
                "#{} {} {} ({}): {}",
                candidate.item, candidate.kind, candidate.path, candidate.source, candidate.outcome
            );
        }
        let pending = self
            .candidates
            .iter()
            .filter(|candidate| candidate.outcome == "would-store")
            .count();
        let stored = self
            .candidates
            .iter()
            .filter(|candidate| candidate.outcome == "stored")
            .count();
        let _infallible = if self.applied {
            writeln!(text, "{stored} stored")
        } else {
            writeln!(
                text,
                "{pending} would be stored; run again with --apply to store them"
            )
        };
        text
    }
}

fn text_paths(env: &Env<'_>, text: &str) -> Vec<String> {
    const WRAPPERS: &[char] = &[
        '(', ')', '[', ']', '"', '\'', '`', ',', ';', ':', '<', '>', '*',
    ];
    let mut paths: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        let word = word.trim_matches(WRAPPERS).trim_end_matches('.');
        let Some(path) = normal_path(env.home, word) else {
            continue;
        };
        if exportable(env, &path) && stored_text_file(&path) && !paths.contains(&path) {
            paths.push(path);
        }
    }
    paths
}

/// Links the files the old tickets name to them as outputs: the notes paths in every item's text and notes, and the
/// `Writes:` files of the briefs of explorations linked to an item.
///
/// A file an item already holds as an output (current or replaced) is left alone. With `apply` false nothing is stored.
///
/// # Errors
///
/// Fails when the store cannot be read.
pub fn backfill(store: &mut Store, env: &Env<'_>, apply: bool) -> Result<BackfillReport> {
    let mut found: Vec<(i64, String, &'static str, Option<Task>)> = Vec::new();
    for item in store.backlog_items(&BacklogFilter::default())? {
        let mut text = item.draft.text.clone();
        for note in &item.draft.notes {
            text.push(' ');
            text.push_str(note);
        }
        for path in text_paths(env, &text) {
            found.push((item.id, path, "item-text", None));
        }
    }
    for (item, task_id) in store.task_item_links()? {
        let task = store.task(headwork_store::TaskId(task_id))?;
        if task.kind != EXPLORE_KIND || matches!(task.shape, headwork_core::TaskShape::Part { .. })
        {
            continue;
        }
        let brief = std::fs::read_to_string(&task.brief_path).unwrap_or_default();
        for path in written_files(env, &brief) {
            found.push((item, path, "brief", Some(task.clone())));
        }
    }
    let mut seen: Vec<(i64, String)> = Vec::new();
    let mut candidates = Vec::new();
    for (item, path, source, task) in found {
        if seen.contains(&(item, path.clone())) {
            continue;
        }
        seen.push((item, path.clone()));
        let (kind, title) = file_output_label(&path);
        let held = {
            let outputs = store.item_outputs(item)?;
            outputs
                .current
                .iter()
                .chain(&outputs.history)
                .any(|output| output.path.as_deref() == Some(path.as_str()))
        };
        let outcome = if held {
            "already-stored".to_owned()
        } else if !apply {
            "would-store".to_owned()
        } else {
            match store_file_output(store, env, item, task.as_ref(), &path, kind, &title) {
                Ok(Some(_)) => "stored".to_owned(),
                Ok(None) => "skipped: the file is empty".to_owned(),
                Err(error) => format!("skipped: {error:#}"),
            }
        };
        candidates.push(BackfillCandidate {
            item,
            path,
            source,
            task: task.map(|task| task.name.to_string()),
            kind: kind.as_str().to_owned(),
            title,
            outcome,
        });
    }
    Ok(BackfillReport {
        applied: apply,
        candidates,
    })
}

#[cfg(test)]
mod no_default_tests {
    use super::*;

    #[test]
    fn the_refusal_says_whether_the_task_has_items_of_its_own() {
        for (live, past, why) in [
            (vec![], vec![], "linked to no backlog item of its own"),
            (vec![1, 2], vec![], "works on several backlog items"),
            (vec![], vec![1, 2], "works on several backlog items"),
        ] {
            let text = no_default(&TaskItems { live, past }, "#3, #4");
            assert!(
                text.contains(why) && text.ends_with("pass `id`, one of #3, #4"),
                "{text}"
            );
        }
    }
}
