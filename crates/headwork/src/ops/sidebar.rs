//! The zj-radar sidebar (`[machine] zellij_sidebar`, `docs/zellij.md`, "Sidebar"): its install, and the state of each
//! live session headwork sends it.
//!
//! Sending is best effort: a failure or a missing plugin never fails, blocks or changes what a hook, a tick or an ask does.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use headwork_adapters::host::zellij::{SIDEBAR_PLUGIN_FILE, Sidebar};
use headwork_adapters::host::{SidebarState, SidebarStatus, SurfaceId, TerminalHost};
use headwork_adapters::release::ReleaseSource;
use headwork_core::{Config, SessionState};
use headwork_store::Store;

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
/// An ended session is idle; else a waiting ask makes it pending with the question, an open turn running, a finished one
/// done.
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
    } else if store.turn_finished(session)? {
        (SidebarStatus::Done, String::new())
    } else {
        (SidebarStatus::Idle, String::new())
    };
    let project = match task {
        Some(id) => store.task(id)?.project().as_str().to_owned(),
        None => String::new(),
    };
    Ok(Some((
        SurfaceId(surface),
        SidebarState {
            status,
            message,
            task: row.rc_name,
            project,
        },
    )))
}

/// Sends the state of `session` to its sidebar, when the sidebar is on. Never fails.
pub fn send(store: &Store, config: &Config, host: &dyn TerminalHost, session: &str) {
    if !config.machine.zellij_sidebar {
        return;
    }
    if let Ok(Some((surface, state))) = state_of(store, session) {
        drop(host.show_state(&surface, &state));
    }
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
            send(store, config, host, session);
        }
    }
    if current != previous {
        drop(std::fs::create_dir_all(folder(root)));
        drop(std::fs::write(&file, serde_json::to_string(&current)?));
    }
    Ok(failed)
}
