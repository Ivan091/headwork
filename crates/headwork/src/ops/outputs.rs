//! Outputs on a ticket (`docs/backlog.md`, section 19): storing them and exporting a stored body to its file.
//!
//! The store row is authoritative; the file is written from it, and a file changed by hand since
//! headwork last wrote it is copied to `<home>/output-backups` before it is overwritten.

use std::fmt::Write as _;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, anyhow, bail};
use headwork_core::backlog::{
    OutputKind, ReportExport, is_file_kind, media_type_of, report_export,
};
use headwork_core::guard::GuardPath;
use headwork_core::{Actor, EXPLORE_KIND};
use headwork_store::{ItemOutput, ItemOutputs, NewOutput, Store, Task, TaskItems};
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
        /// The copy of the hand edit it replaced.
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
        } => format!("wrote {path}; its hand edit is kept at {backup}"),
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

/// The item a task's output goes to: `named` when it is one of the task's items, else its single item
/// ([`TaskItems::single`]).
///
/// # Errors
///
/// Fails when `named` is not one of the task's items, the task has no item, or several and none is named.
pub fn item_of(store: &Store, task: &Task, named: Option<i64>) -> Result<i64> {
    let items: TaskItems = store.task_items(task.id.0)?;
    match named {
        Some(id) if items.contains(id) => Ok(id),
        Some(id) => bail!(
            "your task does not work on item #{id} (its items: {:?} now, {:?} before)",
            items.live,
            items.past
        ),
        None => items.single().ok_or_else(|| {
            if items.live.is_empty() && items.past.is_empty() {
                anyhow!("your task is linked to no backlog item; the orchestrator can store it with an `id`")
            } else {
                anyhow!(
                    "your task works on several backlog items ({:?} now, {:?} before): pass `id`",
                    items.live,
                    items.past
                )
            }
        }),
    }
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

/// The title of the preview a `Review` ask's file becomes on the ticket.
pub const REVIEW_PREVIEW_TITLE: &str = "Review preview";

/// The facts recorded for a preview or render that points at a file: its size, SHA-256 and media type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileFacts {
    /// Its size in bytes.
    pub size: u64,
    /// The SHA-256 of its bytes, in hex.
    pub sha256: String,
    /// Its media type, when the dashboard can serve files of its extension.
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

fn read_text(path: &str) -> Result<String> {
    let size = std::fs::metadata(path)
        .with_context(|| format!("reading {path}"))?
        .len();
    if size > MAX_OUTPUT_FILE_BYTES {
        bail!("{path} is {size} bytes; an output body is at most {MAX_OUTPUT_FILE_BYTES}");
    }
    std::fs::read_to_string(path).with_context(|| format!("reading {path}"))
}

/// Whether `path` lies under one of the `[hooks] brief_writable` roots, the only places an export writes to.
#[must_use]
pub fn exportable(env: &Env<'_>, path: &str) -> bool {
    GuardPath::absolute(&slashed(Path::new(path))).is_some_and(|file| {
        brief_roots(env)
            .iter()
            .any(|root| file != *root && file.is_within(root))
    })
}

/// Stores an output.
///
/// A text kind given a path under `[hooks] brief_writable` and no body takes the file's text as its body, and the file counts as
/// written by headwork; a text kind given both a body and a path under `[hooks] brief_writable` is exported there.
///
/// # Errors
///
/// Fails when the file cannot be read or the store refuses the output. An export that fails after the row is stored is
/// reported in [`Added::export_error`].
pub fn add(store: &mut Store, env: &Env<'_>, request: &OutputRequest<'_>) -> Result<Added> {
    let normal = request.path.and_then(|path| normal_path(env.home, path));
    let path = normal.as_deref();
    let read = match (request.body, path) {
        (None, Some(path)) if carries_text(request.kind) => {
            if !exportable(env, path) {
                bail!(
                    "{path} is not under `[hooks] brief_writable`: give the text as `body`, or keep the file under a notes folder"
                );
            }
            Some(read_text(path)?)
        }
        _ => None,
    };
    let body = read.as_deref().or(request.body).unwrap_or_default();
    let facts_meta = match path {
        Some(path) if is_file_kind(request.kind) => Some(file_facts(path)?.into_meta(request.meta)),
        _ => None,
    };
    let meta = facts_meta.as_ref().or(request.meta);
    let output = store.add_output(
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
        env.actor,
    )?;
    let mut added = Added {
        output,
        exported: None,
        export_error: None,
    };
    match path {
        Some(path) if read.is_some() => {
            store.record_output_export(path, added.output.id, &content_hash(body))?;
        }
        Some(path)
            if carries_text(request.kind) && !body.trim().is_empty() && exportable(env, path) =>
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
/// missing or holds what headwork wrote last, and a copy to [`OUTPUT_BACKUP_DIR`] first when it changed by hand.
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
    let plan = report_export(on_disk.as_deref(), &stored, last.as_deref());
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

/// Stores the analysis plan file of `task` on `item` as a `plan` output, after `analysis_finish` wrote it.
///
/// # Errors
///
/// Fails when the file cannot be read or the store refuses the output.
pub fn store_plan(
    store: &mut Store,
    env: &Env<'_>,
    task: &Task,
    item: i64,
    path: &str,
) -> Result<ItemOutput> {
    let added = add(
        store,
        env,
        &OutputRequest {
            item_id: item,
            task_id: Some(task.id.0),
            kind: OutputKind::Plan,
            title: ANALYSIS_PLAN_TITLE,
            body: None,
            path: Some(path),
            url: None,
            meta: None,
            created_by: &task.name.to_string(),
        },
    )?;
    Ok(added.output)
}

/// The file a body-only `report` of an exploration on `item` is exported to.
///
/// The `Writes:` file of its brief when it has one, else
/// `<first [hooks] brief_writable root>/reports/<item id>-<slug of the title>.md` (so reports with other titles do not
/// replace each other, and one with the same title is a new version); `None` for a task that is not an exploration or
/// when no root is configured, so the report stays on the ticket only.
///
/// # Errors
///
/// Fails when the store does.
pub fn explorer_report_path(
    env: &Env<'_>,
    task: &Task,
    item: i64,
    title: &str,
) -> Result<Option<String>> {
    if !super::explore::is_explorer(task) {
        return Ok(None);
    }
    if let Some(path) = report_path(env, task).and_then(|path| normal_path(env.home, &path)) {
        return Ok(Some(path));
    }
    Ok(env.config.hooks.brief_writable.first().map(|dir| {
        format!(
            "{}/{REPORTS_DIR}/{}",
            slashed(&env.home.expand(dir)).trim_end_matches('/'),
            headwork_core::backlog::plan_file_name(item, title)
        )
    }))
}

/// Stores an exploration's report at its `done`.
///
/// The text of the `Writes:` file of its brief, as a `report` output on
/// the item the task works on, then exports the stored body back to the file. Nothing for a task that is not an
/// exploration, has no single item, no report file, or whose file is missing, empty or already stored as it is; an
/// analyzer's plan is stored at `analysis_finish` instead. `done` treats a failure as a warning, never as a refusal.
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
    let Some(path) = report_path(env, task).and_then(|path| normal_path(env.home, &path)) else {
        return Ok(None);
    };
    if !Path::new(&path).exists() {
        return Ok(None);
    }
    let body = read_text(&path)?;
    if body.trim().is_empty() {
        return Ok(None);
    }
    let unchanged = store.item_outputs(item)?.current.iter().any(|output| {
        output.kind == OutputKind::Report.as_str()
            && output.path.as_deref() == Some(path.as_str())
            && output.body == body
    });
    if unchanged {
        return Ok(None);
    }
    let report_env = Env {
        actor: Actor::Worker,
        ..*env
    };
    let added = add(
        store,
        &report_env,
        &OutputRequest {
            item_id: item,
            task_id: Some(task.id.0),
            kind: OutputKind::Report,
            title: EXPLORATION_REPORT_TITLE,
            body: Some(&body),
            path: Some(&path),
            url: None,
            meta: None,
            created_by: &task.name.to_string(),
        },
    )?;
    Ok(Some(added))
}

/// Attaches the file a `Review` ask shows to the item the task works on, as a `preview` output, and returns it.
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
        },
    )?;
    Ok(Some(added.output))
}
