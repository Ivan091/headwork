//! The zj-radar sidebar (`[machine] zellij_sidebar`, `docs/zellij.md`, "Sidebar"): its install, and the state of each
//! live session headwork sends it.
//!
//! Sending is best effort: a failure or a missing plugin never fails, blocks or changes what a hook, a tick or an ask does.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use headwork_adapters::host::zellij::{SIDEBAR_PLUGIN_FILE, Sidebar};
use headwork_adapters::host::{SidebarState, SidebarStatus, SidebarTask, SurfaceId, TerminalHost};
use headwork_adapters::release::ReleaseSource;
use headwork_core::config::EXPLORE_KIND;
use headwork_core::lead::part_label;
use headwork_core::sidebar::{LinePull, LineWork, sidebar_line};
use headwork_core::{Config, JobState, REVIEW_KIND, SessionState, TaskShape};
use headwork_store::{Store, Task, TaskId};

use super::update::sha256_file;
use super::{slashed, stage_file};

/// Where the plugin downloads from.
pub const PLUGIN_URL: &str =
    "https://github.com/marktoda/zj-radar/releases/download/v0.12.0/zj_radar.wasm";

/// The SHA-256 the plugin file must have.
pub const PLUGIN_SHA256: &str = "473b98ccb383099568bb220a1bd1551b949c6b84843ba0f3c6a1a6513eee7073";

const LAYOUT_TEMPLATE: &str = include_str!("sidebar_layout.kdl");

const PLUGIN_PLACEHOLDER: &str = "{plugin}";

const LAYOUT_FILE: &str = "sidebar.kdl";

const CLIENTS_FILE: &str = "clients.json";

const WAITING_FOLDER: &str = "waiting";

const LINES_FOLDER: &str = "lines";

/// The age in seconds after which background work no longer makes a session look busy: work that never ends by itself,
/// such as a dev server, stops counting. A registered job has no such limit.
pub const BACKGROUND_SHOWN_AGE: u32 = 2 * 60 * 60;

/// The folder of the sidebar's files under the home `root`.
#[must_use]
pub fn folder(root: &Path) -> PathBuf {
    root.join("zellij")
}

/// The sidebar of the home `root`, installed or not.
#[must_use]
pub fn of_home(root: &Path) -> Sidebar {
    Sidebar::new(folder(root).join(LAYOUT_FILE))
}

/// The layout that loads the plugin at `plugin`.
#[must_use]
pub fn layout_text(plugin: &Path) -> String {
    LAYOUT_TEMPLATE.replace(PLUGIN_PLACEHOLDER, &slashed(plugin))
}

/// What `headwork sidebar install` wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    /// The plugin file.
    pub plugin: PathBuf,
    /// The layout file.
    pub layout: PathBuf,
    /// Whether the plugin was downloaded now; false when the right file was there.
    pub downloaded: bool,
}

/// Puts the pinned plugin and the layout under the home `root`. It never touches Zellij's own files.
///
/// # Errors
///
/// Fails when the download fails, the file has another checksum than [`PLUGIN_SHA256`] (nothing is written then) or a
/// file cannot be written.
pub fn install(root: &Path, releases: &dyn ReleaseSource) -> Result<Installed> {
    install_pinned(root, releases, PLUGIN_SHA256)
}

/// [`install`] with the checksum the plugin must have.
///
/// # Errors
///
/// As [`install`].
pub fn install_pinned(
    root: &Path,
    releases: &dyn ReleaseSource,
    sha256: &str,
) -> Result<Installed> {
    let sidebar = of_home(root);
    let dir = folder(root);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let plugin = sidebar.plugin();
    let downloaded = !sha256_file(&plugin).is_ok_and(|found| found == sha256);
    if downloaded {
        let temp = dir.join(format!(".{SIDEBAR_PLUGIN_FILE}.{}.tmp", std::process::id()));
        let fetched = fetch(releases, &temp, sha256).and_then(|()| {
            std::fs::rename(&temp, &plugin).with_context(|| format!("writing {}", plugin.display()))
        });
        if fetched.is_err() {
            drop(std::fs::remove_file(&temp));
        }
        fetched?;
    }
    stage_file(sidebar.layout(), &layout_text(&plugin))?.commit()?;
    Ok(Installed {
        plugin,
        layout: sidebar.layout().to_path_buf(),
        downloaded,
    })
}

fn fetch(releases: &dyn ReleaseSource, to: &Path, sha256: &str) -> Result<()> {
    releases
        .download(PLUGIN_URL, to)
        .context("downloading the sidebar plugin")?;
    let found = sha256_file(to).with_context(|| format!("reading {}", to.display()))?;
    if found != sha256 {
        bail!("the downloaded plugin has SHA-256 {found}, not {sha256}; nothing was installed");
    }
    Ok(())
}

/// What the sidebar shows for `session` now, with the surface it runs in; `None` for an unknown session or one with no
/// surface.
///
/// An ended session is idle; else a waiting ask makes it pending with the question, an open turn running, background work
/// or a running job of its task waiting, a finished turn done.
///
/// # Errors
///
/// Fails when the store fails.
pub fn state_of(store: &Store, session: &str) -> Result<Option<(SurfaceId, SidebarState)>> {
    let Some((row, task)) = store.session(session)? else {
        return Ok(None);
    };
    let Some(surface) = row.host_surface else {
        return Ok(None);
    };
    let (status, message) = if matches!(row.state, SessionState::Ended | SessionState::Gone) {
        (SidebarStatus::Idle, String::new())
    } else if let Some(question) = store.waiting_question(session, task)? {
        (SidebarStatus::Pending, question)
    } else if store.turn_open(session)? {
        (SidebarStatus::Running, String::new())
    } else {
        let waits = waits_for(store, session, task)?;
        let status = if !waits.is_empty() {
            SidebarStatus::Waiting(waits)
        } else if store.turn_finished(session)? {
            SidebarStatus::Done
        } else {
            SidebarStatus::Idle
        };
        (status, String::new())
    };
    let (line, project) = match task {
        Some(id) => {
            let task = store.task(id)?;
            (line_of(store, &task)?, task.project().as_str().to_owned())
        }
        None => (row.rc_name, String::new()),
    };
    Ok(Some((
        SurfaceId(surface),
        SidebarState {
            status,
            message,
            task: line,
            project,
        },
    )))
}

/// The second line of `task`'s session ([`sidebar_line`]); a reviewer's is the line of the task it reviews.
fn line_of(store: &Store, task: &Task) -> Result<String> {
    let project = task.project().as_str();
    if let TaskShape::Part { parent } = task.shape {
        let reviewed = if task.kind == REVIEW_KIND {
            store.open_review_of_part(task.id)?
        } else {
            None
        };
        if let Some(review) = reviewed {
            return build_line(store, &store.task(review.task_id)?);
        }
        let lead = store.task(parent)?;
        let part = part_label(task.slug().as_str(), lead.slug().as_str());
        return Ok(sidebar_line(project, &LineWork::Part(part)));
    }
    if task.kind == EXPLORE_KIND {
        return Ok(sidebar_line(project, &LineWork::Analysis));
    }
    build_line(store, task)
}

fn build_line(store: &Store, task: &Task) -> Result<String> {
    let review = store
        .open_review(task.id)?
        .filter(|review| review.task_id == task.id)
        .map(|review| (review.state, review.round));
    let pull = store.recorded_prs(task.id)?.pop().map(|pr| LinePull {
        number: pr.number,
        open: pr.state == "open",
        merged: pr.state == "merged",
    });
    let epic = match store.task_items(task.id.0)?.single() {
        Some(item) => store.backlog_item(item)?.parent,
        None => None,
    };
    Ok(sidebar_line(
        task.project().as_str(),
        &LineWork::Build {
            state: task.state,
            review,
            pull,
            epic,
        },
    ))
}

/// The work `session` waits for: its task's running jobs, then its background work younger than
/// [`BACKGROUND_SHOWN_AGE`]. A label is the job's or the call's own description, never its command line.
fn waits_for(store: &Store, session: &str, task: Option<TaskId>) -> Result<Vec<SidebarTask>> {
    let mut waits = Vec::new();
    if let Some(task) = task {
        for job in store.jobs_in(JobState::Running, Some(task))? {
            waits.push(SidebarTask {
                id: format!("job-{}", job.id),
                label: job.label,
            });
        }
    }
    for work in store.background_open(session, BACKGROUND_SHOWN_AGE)? {
        let label = work
            .label
            .filter(|label| !label.trim().is_empty())
            .unwrap_or_else(|| generic_label(&work.tool).to_owned());
        let id = work.key.unwrap_or_else(|| format!("bg-{}", work.event));
        waits.retain(|wait| wait.id != id);
        waits.push(SidebarTask { id, label });
    }
    Ok(waits)
}

fn generic_label(tool: &str) -> &'static str {
    match tool {
        "Bash" => "background command",
        "Monitor" => "monitor",
        "Workflow" => "workflow",
        _ => "background agent",
    }
}

/// Sends the state of `session` to its sidebar, when the sidebar is on. Never fails.
///
/// The plugin keeps the lines of work it was told of, even after a snapshot without them; only an idle state drops them.
/// So the ids shown waiting are kept in a file under the home `root`, and an idle state goes first when one of them is no
/// longer waited for. The second line sent is kept the same way, for the tick to send it again when it changes
/// (`refresh_lines`).
pub fn send(store: &Store, config: &Config, host: &dyn TerminalHost, root: &Path, session: &str) {
    if !config.machine.zellij_sidebar {
        return;
    }
    let Ok(Some((surface, state))) = state_of(store, session) else {
        return;
    };
    let file = waiting_file(root, session);
    let shown = std::fs::read_to_string(&file).ok();
    let now: Vec<&str> = state
        .status
        .tasks()
        .iter()
        .map(|it| it.id.as_str())
        .collect();
    let lingering = shown
        .as_deref()
        .is_some_and(|shown| shown.lines().any(|id| !now.contains(&id)));
    if lingering {
        let clear = SidebarState {
            status: SidebarStatus::Idle,
            message: String::new(),
            ..state.clone()
        };
        if host.show_state(&surface, &clear).is_err() {
            return;
        }
    }
    let sent = host.show_state(&surface, &state).is_ok();
    let line = line_file(root, session);
    if matches!(state.status, SidebarStatus::Idle) {
        drop(std::fs::remove_file(line));
    } else if sent {
        drop(std::fs::create_dir_all(folder(root).join(LINES_FOLDER)));
        drop(std::fs::write(line, &state.task));
    }
    if !now.is_empty() {
        drop(std::fs::create_dir_all(folder(root).join(WAITING_FOLDER)));
        drop(std::fs::write(&file, now.join("\n")));
    } else if sent && shown.is_some() {
        drop(std::fs::remove_file(&file));
    }
}

fn waiting_file(root: &Path, session: &str) -> PathBuf {
    folder(root).join(WAITING_FOLDER).join(session)
}

fn line_file(root: &Path, session: &str) -> PathBuf {
    folder(root).join(LINES_FOLDER).join(session)
}

/// Sends the state again of every session whose second line is no longer the one it was sent, since a stage can change
/// with no hook: a merge the tick saw, a review round. A session whose line is unchanged costs no call to the host.
fn refresh_lines(
    store: &Store,
    config: &Config,
    host: &dyn TerminalHost,
    root: &Path,
    failed: &mut Vec<(String, anyhow::Error)>,
) {
    let Ok(entries) = std::fs::read_dir(folder(root).join(LINES_FOLDER)) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(session) = entry.file_name().into_string() else {
            continue;
        };
        match state_of(store, &session) {
            Ok(Some((_, state))) if !matches!(state.status, SidebarStatus::Idle) => {
                if std::fs::read_to_string(entry.path()).is_ok_and(|shown| shown != state.task) {
                    send(store, config, host, root, &session);
                }
            }
            Ok(_) => drop(std::fs::remove_file(entry.path())),
            Err(error) => failed.push((session, error)),
        }
    }
}

/// Sends the state again of every session shown waiting whose waited-for work changed, since work can end with no hook:
/// a job's process exits, a background start gets too old, the session's process is gone.
fn refresh_waiting(
    store: &Store,
    config: &Config,
    host: &dyn TerminalHost,
    root: &Path,
) -> Result<()> {
    let Ok(entries) = std::fs::read_dir(folder(root).join(WAITING_FOLDER)) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let Ok(session) = entry.file_name().into_string() else {
            continue;
        };
        let Some((_, state)) = state_of(store, &session)? else {
            drop(std::fs::remove_file(entry.path()));
            continue;
        };
        let now: Vec<&str> = state
            .status
            .tasks()
            .iter()
            .map(|it| it.id.as_str())
            .collect();
        let shown = std::fs::read_to_string(entry.path()).unwrap_or_default();
        if shown.lines().ne(now.iter().copied()) {
            send(store, config, host, root, &session);
            if matches!(state.status, SidebarStatus::Idle) {
                drop(std::fs::remove_file(entry.path()));
            }
        }
    }
    Ok(())
}

type Clients = BTreeMap<String, BTreeSet<u32>>;

/// Sends every live session's state again when a client appeared in one of their host sessions.
///
/// A state sent while no client is attached is lost. The clients seen are kept in a file under the home `root`.
///
/// # Errors
///
/// Fails when the list of live sessions cannot be read; a session whose row cannot be read is returned with its error and
/// the others are still sent.
pub fn resend(
    store: &Store,
    config: &Config,
    host: &dyn TerminalHost,
    root: &Path,
) -> Result<Vec<(String, anyhow::Error)>> {
    let mut failed = Vec::new();
    if !config.machine.zellij_sidebar {
        return Ok(failed);
    }
    let mut live = Vec::new();
    let mut sessions = BTreeSet::new();
    for (id, _, _) in store.live_session_pids()? {
        let row = match store.hook_session(&id) {
            Ok(row) => row,
            Err(error) => {
                failed.push((id, error.into()));
                continue;
            }
        };
        if let Some(surface) = row.and_then(|row| row.host_surface) {
            let name = surface.rsplit_once(':').map_or(surface.as_str(), |it| it.0);
            sessions.insert(name.to_owned());
            live.push(id);
        }
    }
    let file = folder(root).join(CLIENTS_FILE);
    let previous: Clients = std::fs::read_to_string(&file)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let mut current = Clients::new();
    let mut appeared = false;
    for name in sessions {
        let before = previous.get(&name);
        match host.session_clients(&name) {
            Ok(clients) => {
                appeared |= clients
                    .iter()
                    .any(|client| before.is_none_or(|seen| !seen.contains(client)));
                current.insert(name, clients.into_iter().collect());
            }
            Err(_) => {
                if let Some(seen) = before {
                    current.insert(name, seen.clone());
                }
            }
        }
    }
    if appeared {
        for session in &live {
            send(store, config, host, root, session);
        }
    }
    refresh_waiting(store, config, host, root)?;
    refresh_lines(store, config, host, root, &mut failed);
    if current != previous {
        drop(std::fs::create_dir_all(folder(root)));
        drop(std::fs::write(&file, serde_json::to_string(&current)?));
    }
    Ok(failed)
}
