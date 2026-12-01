//! Outputs on a ticket (`docs/backlog.md`, section 18): storing them and exporting a stored body to its file.
//!
//! The store row is authoritative; the file is written from it, and a file changed by hand since
//! headwork last wrote it is copied to `<home>/output-backups` before it is overwritten.

use std::fmt::Write as _;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, bail};
use headwork_core::backlog::{OutputKind, ReportExport, report_export};
use headwork_core::guard::GuardPath;
use headwork_core::{Actor, EXPLORE_KIND};
use headwork_store::{ItemOutput, NewOutput, Store, Task};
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
/// Fails when the file cannot be read, the store refuses the output, or the export fails.
pub fn add(store: &mut Store, env: &Env<'_>, request: &OutputRequest<'_>) -> Result<Added> {
    let path = request.path.map(str::trim).filter(|path| !path.is_empty());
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
    let output = store.add_output(
        &NewOutput {
            item_id: request.item_id,
            task_id: request.task_id,
            kind: request.kind,
            title: request.title,
            body,
            url: request.url,
            path,
            meta: request.meta,
            created_by: request.created_by,
        },
        env.actor,
    )?;
    let exported = match path {
        Some(path) if read.is_some() => {
            store.record_output_export(path, output.id, &content_hash(body))?;
            None
        }
        Some(path)
            if carries_text(request.kind) && !body.trim().is_empty() && exportable(env, path) =>
        {
            Some(export(store, env.home, &output)?)
        }
        _ => None,
    };
    Ok(Added { output, exported })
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

/// Stores an exploration's report at its `done`.
///
/// The text of the `Writes:` file of its brief, as a `report` output on
/// the item the task works on, then exports the stored body back to the file. Nothing for a task that is not an
/// exploration, has no item, no report file, or whose file is missing or empty; an analyzer's plan is stored at
/// `analysis_finish` instead.
///
/// # Errors
///
/// Fails when the file cannot be read, the store refuses the output, or the export fails.
pub fn store_exploration_report(
    store: &mut Store,
    env: &Env<'_>,
    task: &Task,
) -> Result<Option<Added>> {
    if task.kind != EXPLORE_KIND {
        return Ok(None);
    }
    let Some(item) = store.own_item(task.id.0)? else {
        return Ok(None);
    };
    if store.is_analyzer(item, task.id)? {
        return Ok(None);
    }
    let Some(path) = report_path(env, task) else {
        return Ok(None);
    };
    let body = match std::fs::read_to_string(&path) {
        Ok(text) if !text.trim().is_empty() => text,
        Ok(_) => return Ok(None),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("reading {path}")),
    };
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
