//! The terminal host (design section 4.1): workspaces, panes, screens, keys, blocked states and notifications.
//!
//! [`TerminalHost`] is all the rest of headwork sees. [`zellij::Zellij`] drives Zellij; for tests, [`fake::FakeHost`] records
//! calls and [`process::ProcessHost`] runs each pane as a child process.

pub mod fake;
pub mod process;
pub mod zellij;

use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};

pub use headwork_core::watch::{Cursor, Screen};

impl HostError {
    /// Whether the host program cannot be run at all, so no call on it can succeed.
    #[must_use]
    pub const fn cannot_run(&self) -> bool {
        matches!(self, Self::Run { .. } | Self::NotRunning)
    }

    /// Whether the host did not answer in time: the pane may exist though the command failed.
    #[must_use]
    pub const fn is_timeout(&self) -> bool {
        matches!(
            self,
            Self::TimedOut { .. }
                | Self::Unreadable {
                    timed_out: true,
                    ..
                }
        )
    }
}

/// Why a host operation failed.
#[derive(Debug, thiserror::Error)]
pub enum HostError {
    /// The host program could not be run.
    #[error("running {program}: {source}")]
    Run {
        /// The program.
        program: String,
        /// The OS error.
        #[source]
        source: std::io::Error,
    },
    /// The host answered with a failure.
    #[error("`{command}` failed: {message}")]
    Failed {
        /// The command line, without the program.
        command: String,
        /// What the host printed.
        message: String,
    },
    /// The host answered late or not at all, so the command may or may not have taken effect, or may do so later. Never a
    /// failure: a question is asked again, and what a command should have made is looked for.
    #[error("`{command}` was not answered in time and may still take effect: {message}")]
    TimedOut {
        /// The command line, without the program.
        command: String,
        /// What the host or the runner said about the timeout.
        message: String,
    },
    /// The host's answer did not parse.
    #[error("`{command}` printed something unexpected: {source}")]
    Parse {
        /// The command line, without the program.
        command: String,
        /// The parser's error.
        #[source]
        source: serde_json::Error,
    },
    /// The host is not running.
    #[error("the terminal host is not running")]
    NotRunning,
    /// Something the host should have made cannot be found.
    #[error("{0}")]
    Missing(String),
    /// A host session exists that this process may not reach: an administrator console started it.
    #[error(
        "the Zellij session `{session}`{} cannot be reached: it was started from an administrator console. End it from an \
         administrator terminal with `{command}`, then run this again",
        .id.as_ref().map_or_else(String::new, |id| format!(" (listed as `{id}`)"))
    )]
    Unreachable {
        /// The session's name.
        session: String,
        /// The name `zellij list-sessions` shows it under when that is its socket id.
        id: Option<String>,
        /// The command that ends it from an administrator terminal.
        command: String,
    },
    /// A host session exists and listing its panes failed, so nothing about them is known.
    #[error("the Zellij session `{session}` cannot be read: {reason}")]
    Unreadable {
        /// The session's name.
        session: String,
        /// Why the listing failed.
        reason: String,
        /// Whether the listing failed because the host did not answer in time.
        timed_out: bool,
    },
    /// A session was to be created from an administrator console, which would hide it from ordinary processes.
    #[error(
        "not creating the Zellij session `{session}` from an administrator console, where ordinary processes could not \
         reach it: run this from an ordinary terminal"
    )]
    Elevated {
        /// The session that was not created.
        session: String,
    },
}

impl HostError {
    /// Whether the session exists but may not be reached from this process.
    #[must_use]
    pub const fn is_unreachable(&self) -> bool {
        matches!(self, Self::Unreachable { .. })
    }

    /// Whether the state of the session is unknown: it may not be reached or cannot be read. A pane in such a session
    /// is never taken for gone or for another program's.
    #[must_use]
    pub const fn is_unknown(&self) -> bool {
        matches!(self, Self::Unreachable { .. } | Self::Unreadable { .. })
    }

    /// Whether no other session may be opened instead: one would be hidden or a duplicate, or the host only answers late,
    /// as it would for the other one.
    #[must_use]
    pub const fn forbids_fallback(&self) -> bool {
        matches!(
            self,
            Self::Unreachable { .. }
                | Self::Unreadable { .. }
                | Self::Elevated { .. }
                | Self::TimedOut { .. }
        )
    }
}

/// A host session whose listing failed, so that listings over all sessions leave it out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnreadSession {
    /// The session's name.
    pub session: String,
    /// Why the listing failed.
    pub reason: String,
}

/// The command that ends the session `program list-sessions` shows as `listed`, from an administrator terminal.
#[must_use]
pub fn end_session_command(program: &str, listed: &str) -> String {
    format!("{program} delete-session --force {listed}")
}

/// A host session that exists and may not be reached from this process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnreachableSession {
    /// The name the host lists it under: its name, or its socket id.
    pub listed: String,
    /// Its name when it is listed under its socket id and the host's cache tells it.
    pub cached_name: Option<String>,
    /// Whether a session that can be reached carries the same name, so their recorded places cannot be told apart.
    pub shares_name: bool,
    /// The command that ends it from an administrator terminal.
    pub command: String,
}

impl UnreachableSession {
    /// Its name as far as it is known.
    #[must_use]
    pub fn name(&self) -> &str {
        self.cached_name.as_deref().unwrap_or(&self.listed)
    }

    /// Whether the workspace or surface `place` (`<session>`, `<session>#<tab>` or `<session>:<n>`) lies in it.
    #[must_use]
    pub fn holds(&self, place: &str) -> bool {
        let session = place.split(['#', ':']).next().unwrap_or(place);
        session == self.name() || session == self.listed
    }
}

macro_rules! host_id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            /// The host's spelling.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

host_id!(
    /// A workspace, such as Zellij's session name.
    WorkspaceId
);
host_id!(
    /// A surface: one terminal tab in a pane, such as Zellij's pane id.
    SurfaceId
);
host_id!(
    /// A program the host started and tracks, such as the id of a process the host tracks.
    AgentId
);

host_id!(
    /// A pane: one region of a workspace's split layout, holding one or more surfaces as tabs.
    PaneId
);

/// Where [`TerminalHost::spawn`] puts a program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A new tab wherever the host puts it.
    Tab,
    /// A tab of this pane.
    Pane {
        /// The pane.
        pane: PaneId,
        /// Replace the pane's active tab instead of adding one.
        replace_tab: bool,
    },
}

/// A workspace's split layout: panes, and splits of two or more parts.
#[derive(Debug, Clone, PartialEq)]
pub enum PaneTree {
    /// A pane and its surfaces, in tab order.
    Leaf {
        /// The pane.
        pane: PaneId,
        /// Its surfaces.
        surfaces: Vec<SurfaceId>,
    },
    /// A split.
    Split {
        /// Its parts are stacked top to bottom rather than side by side.
        down: bool,
        /// The first part's share, from 0 to 1, when there are two parts; more parts share equally.
        ratio: f64,
        /// The parts, left to right or top to bottom.
        parts: Vec<Self>,
    },
}

/// One pane of a workspace with its size, as fractions of the workspace.
#[derive(Debug, Clone, PartialEq)]
pub struct PaneCell {
    /// The pane.
    pub pane: PaneId,
    /// Its surfaces, in tab order.
    pub surfaces: Vec<SurfaceId>,
    /// Its width, from 0 to 1.
    pub width: f64,
    /// Its height, from 0 to 1.
    pub height: f64,
}

impl PaneTree {
    /// The panes, in order (left to right, top to bottom), each with its size.
    #[must_use]
    pub fn cells(&self) -> Vec<PaneCell> {
        let mut out = Vec::new();
        self.collect(1.0, 1.0, &mut out);
        out
    }

    fn collect(&self, width: f64, height: f64, out: &mut Vec<PaneCell>) {
        match self {
            Self::Leaf { pane, surfaces } => out.push(PaneCell {
                pane: pane.clone(),
                surfaces: surfaces.clone(),
                width,
                height,
            }),
            Self::Split { down, ratio, parts } => {
                let shares = shares(*ratio, parts.len());
                for (part, share) in parts.iter().zip(shares) {
                    if *down {
                        part.collect(width, height * share, out);
                    } else {
                        part.collect(width * share, height, out);
                    }
                }
            }
        }
    }
}

fn shares(ratio: f64, parts: usize) -> Vec<f64> {
    if parts == 2 {
        let first = ratio.clamp(0.0, 1.0);
        return vec![first, 1.0 - first];
    }
    let each = u32::try_from(parts).map_or(0.0, |n| 1.0 / f64::from(n.max(1)));
    vec![each; parts]
}

/// A workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Workspace {
    /// The id.
    pub id: WorkspaceId,
    /// The title; headwork names workspaces after projects.
    pub title: String,
}

/// A program the host started in a surface.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Pane {
    /// The host's id for the program.
    pub agent: AgentId,
    /// The surface it runs in.
    pub surface: SurfaceId,
    /// The workspace, when the host says.
    pub workspace: Option<WorkspaceId>,
    /// The label it was started with; headwork uses `<project>/<slug>`.
    pub label: String,
    /// The command line it runs.
    pub command: String,
    /// Whether it still runs.
    pub running: bool,
    /// Its process id.
    pub pid: Option<u32>,
    /// When it started, in milliseconds since the epoch.
    pub started_ms: Option<u64>,
}

/// What a surface's program is doing, as the host sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SurfaceState {
    /// The surface.
    pub surface: SurfaceId,
    /// The host's word, such as `working`, `idle` or `blocked`.
    pub state: String,
    /// The Claude session the host identified in it.
    pub session_id: Option<String>,
    /// Why it is blocked.
    pub blocked_reason: Option<String>,
}

/// A key to send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// Enter.
    Enter,
    /// Escape.
    Escape,
    /// A printable key.
    Char(char),
    /// A key with Ctrl held.
    Ctrl(char),
}

/// One answer of a blocked state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Choice {
    /// A stable id.
    pub id: String,
    /// What the button says.
    pub label: String,
    /// The key the button sends, such as `1`.
    pub key: String,
}

/// Something a host did on its own that the caller records as an event of the given kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostEvent {
    /// The event kind, such as `host-session-touched`.
    pub kind: &'static str,
    /// What happened, for the event's data.
    pub text: String,
}

/// What the sidebar shows a Claude session doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebarStatus {
    /// A turn runs.
    Running,
    /// It waits on the user.
    Pending,
    /// Its turn is over and it waits for background work it started: these, never empty.
    Waiting(Vec<SidebarTask>),
    /// Its turn finished.
    Done,
    /// Nothing to show.
    Idle,
}

impl SidebarStatus {
    /// The word of the sidebar's status payload.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Running | Self::Waiting(_) => "running",
            Self::Pending => "pending",
            Self::Done => "done",
            Self::Idle => "idle",
        }
    }
}

/// One piece of work a waiting session waits for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidebarTask {
    /// What tells it from the session's other work.
    pub id: String,
    /// What it is, in a few words; never a command line.
    pub label: String,
}

impl SidebarStatus {
    /// The work it waits for; none unless [`SidebarStatus::Waiting`].
    #[must_use]
    pub fn tasks(&self) -> &[SidebarTask] {
        match self {
            Self::Waiting(tasks) => tasks,
            Self::Running | Self::Pending | Self::Done | Self::Idle => &[],
        }
    }
}

/// The state of one surface's Claude session, as [`TerminalHost::show_state`] sends it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidebarState {
    /// What the session does.
    pub status: SidebarStatus,
    /// The question it waits on; empty otherwise.
    pub message: String,
    /// The second line: project, stage and pull request or epic; a session of no task has its shown name here.
    pub task: String,
    /// Its project; empty for a session of none.
    pub project: String,
}

/// A terminal multiplexer.
pub trait TerminalHost: fmt::Debug {
    /// Fails when the host is not running.
    ///
    /// # Errors
    ///
    /// Returns [`HostError::NotRunning`] or the failure.
    fn ping(&self) -> Result<(), HostError>;

    /// The sessions that exist but may not be reached from this process. The listings over all sessions leave them out.
    ///
    /// # Errors
    ///
    /// Returns the host's failure.
    fn unreachable_sessions(&self) -> Result<Vec<UnreachableSession>, HostError> {
        Ok(Vec::new())
    }

    /// The sessions whose listing fails for a reason other than a refused access. The listings over all sessions leave
    /// them out.
    ///
    /// # Errors
    ///
    /// Returns the host's failure.
    fn unread_sessions(&self) -> Result<Vec<UnreadSession>, HostError> {
        Ok(Vec::new())
    }

    /// Whether a session this process created would be hidden from ordinary processes, so that nothing may be ended
    /// that would have to be created again.
    fn would_hide_sessions(&self) -> bool {
        false
    }

    /// Fails, changing nothing, when [`TerminalHost::ensure_workspace_in`] with these arguments would refuse because the
    /// session cannot be reached or may not be created from this process.
    ///
    /// # Errors
    ///
    /// Returns [`HostError::Unreachable`], [`HostError::Elevated`] or the host's failure.
    fn check_can_open(&self, group: Option<&str>, title: &str) -> Result<(), HostError> {
        let _ = (group, title);
        Ok(())
    }

    /// Fails with [`HostError::Unreachable`] or [`HostError::Unreadable`] when the session holding `surface` may not be
    /// reached or read, so that a surface missing from a listing is not taken for a closed one.
    ///
    /// # Errors
    ///
    /// Returns that error, or the host's failure.
    fn ensure_reachable(&self, surface: &SurfaceId) -> Result<(), HostError> {
        let _ = surface;
        Ok(())
    }

    /// [`TerminalHost::ensure_reachable`] before a pane's task is declared lost, which also fails while a session that
    /// cannot be reached and may be the pane's stands beside a reachable one of its name.
    ///
    /// # Errors
    ///
    /// As [`TerminalHost::ensure_reachable`].
    fn ensure_not_lost(&self, surface: &SurfaceId) -> Result<(), HostError> {
        self.ensure_reachable(surface)
    }

    /// Every workspace.
    ///
    /// # Errors
    ///
    /// Returns the host's failure.
    fn workspaces(&self) -> Result<Vec<Workspace>, HostError>;

    /// The workspace with this title, created in `cwd` when missing. Returns the id and whether it was created. A host
    /// may replace one that holds no terminal, which counts as created.
    ///
    /// # Errors
    ///
    /// Returns the host's failure.
    #[track_caller]
    fn ensure_workspace(&self, title: &str, cwd: &Path) -> Result<(WorkspaceId, bool), HostError>;

    /// [`TerminalHost::ensure_workspace`] for a workspace that belongs to `group`, a project: a host that keeps a
    /// group's workspaces together (Zellij with `zellij_sessions = "project"`: one session per project, one tab per
    /// workspace; with `"one"`: the session `headwork-all`, a tab `<group>/<title>`) puts it there. `None`, and every
    /// other host, gives a workspace of its own.
    ///
    /// # Errors
    ///
    /// Returns the host's failure.
    fn ensure_workspace_in(
        &self,
        group: Option<&str>,
        title: &str,
        cwd: &Path,
    ) -> Result<(WorkspaceId, bool), HostError> {
        let _ = group;
        self.ensure_workspace(title, cwd)
    }

    /// [`TerminalHost::ensure_workspace`] for the desk or a console: a host that keeps one shared control place (Zellij
    /// with `zellij_sessions = "project"`: the session `headwork-control`, one tab per desk or console, titled
    /// `title`; with `"one"`: the same tabs in `headwork-all`) puts it there. Every other host gives the workspace named
    /// `workspace`, shared by all of that role.
    ///
    /// # Errors
    ///
    /// Returns the host's failure.
    fn ensure_control_tab(
        &self,
        workspace: &str,
        title: &str,
        cwd: &Path,
    ) -> Result<(WorkspaceId, bool), HostError> {
        let _ = title;
        self.ensure_workspace(workspace, cwd)
    }

    /// The one host session that holds the desk and every console as tabs, when the host keeps such a place (Zellij
    /// with `zellij_sessions = "project"`: `headwork-control`; with `"one"`: `headwork-all`); `None` for every other
    /// host.
    fn control_session(&self) -> Option<String> {
        None
    }

    /// Makes the calling terminal a client of the host session `session`, in the foreground, and returns when the
    /// client ends. Only a host that has a [`TerminalHost::control_session`] does it.
    ///
    /// # Errors
    ///
    /// Returns the host's failure, or [`HostError::Missing`] where the host cannot attach a terminal.
    fn attach_terminal(&self, session: &str) -> Result<(), HostError> {
        Err(HostError::Missing(format!(
            "this host cannot attach the terminal to {session}"
        )))
    }

    /// Ends the one session a host kept to its own session holds, live or exited, with every tab in it, and drops its
    /// saved state. Returns whether nothing of it was left to end, so a caller repeats the call until it is `true`. A
    /// host that shares its sessions ends nothing and returns `true`.
    ///
    /// # Errors
    ///
    /// Returns an error when the host cannot be reached or refuses the command.
    fn end_own_session(&self) -> Result<bool, HostError> {
        Ok(true)
    }

    /// Ends the shared control place and the sessions of the per-role workspaces `workspaces` (the desk's and the
    /// consoles'), so the next [`TerminalHost::ensure_control_tab`] makes them again. Returns the names of the
    /// sessions ended. A host with no such sessions ends nothing. Task sessions are never touched.
    ///
    /// # Errors
    ///
    /// Returns the first failure, after trying every session.
    #[track_caller]
    fn end_control_sessions(&self, workspaces: &[&str]) -> Result<Vec<String>, HostError> {
        let _ = workspaces;
        Ok(Vec::new())
    }

    /// Tells the sidebar in the session of `surface` what that surface's Claude session does now. A host with no
    /// sidebar does nothing, and a session that cannot be reached is skipped.
    ///
    /// # Errors
    ///
    /// Returns the host's failure.
    fn show_state(&self, surface: &SurfaceId, state: &SidebarState) -> Result<(), HostError> {
        let _ = (surface, state);
        Ok(())
    }

    /// The clients attached to the host session `session`; none for a host that does not tell, or a session that is
    /// gone.
    ///
    /// # Errors
    ///
    /// Returns the host's failure.
    fn session_clients(&self, session: &str) -> Result<Vec<u32>, HostError> {
        let _ = session;
        Ok(Vec::new())
    }

    /// Starts a pass: the host may answer its read-only listings (sessions, the panes of a session) from what it read
    /// first until [`TerminalHost::end_pass`], and forgets what it read whenever a call changes panes or sessions. No
    /// state outlives the pass. A host with nothing to save does nothing.
    fn begin_pass(&self) {}

    /// Ends the pass [`TerminalHost::begin_pass`] started and forgets what it read.
    fn end_pass(&self) {}

    /// Whether `workspace` is open. Zellij answers for a tab id (`<session>#<tab_id>`) whatever `zellij_sessions` says,
    /// so workspaces recorded under one setting are still found under the other.
    ///
    /// # Errors
    ///
    /// Returns the host's failure.
    fn workspace_exists(&self, workspace: &WorkspaceId) -> Result<bool, HostError> {
        Ok(self.workspaces()?.iter().any(|open| &open.id == workspace))
    }

    /// The host sessions the host deleted and created again since the last call: it numbers surfaces from 0 in a new
    /// session, so the places recorded in the old one now name other panes. Empty for a host whose ids are never reused.
    fn take_reset_sessions(&self) -> Vec<String> {
        Vec::new()
    }

    /// What the host did on its own since the last call, such as deleting an exited session before creating it again;
    /// the caller records it as an event. Empty for a host that does nothing of the kind.
    fn take_notes(&self) -> Vec<String> {
        Vec::new()
    }

    /// The events the host raised on its own since the last call (a Zellij session touched, a touch that failed); the
    /// caller records them. Empty for a host that raises none.
    fn take_events(&self) -> Vec<HostEvent> {
        Vec::new()
    }

    /// Gives every live session the host made one Enter of client input (Zellij deletes a session that never had
    /// one when the user switches away from it). Sessions with a client attached are left for a later call, and a session already
    /// touched is never touched again.
    /// A host with no such rule does nothing.
    ///
    /// # Errors
    ///
    /// Returns the host's failure.
    fn touch_untouched(&self) -> Result<(), HostError> {
        Ok(())
    }

    /// Whether the session that held `surface` is gone without the host having closed it: a host that deletes sessions
    /// of its own accord answers yes for one it never closed. `false` for a host that does not.
    fn session_deleted(&self, surface: &SurfaceId) -> bool {
        let _ = surface;
        false
    }

    /// Starts `argv` in a new surface of the workspace, labelled `label`. The program runs directly, not through a
    /// shell. `target` says which pane, and whether it replaces that pane's active tab (the shell of a fresh workspace
    /// or of a new split, so the pane holds only the program and closes with it).
    ///
    /// # Errors
    ///
    /// Returns the host's failure, or [`HostError::Missing`] when the started program cannot be found afterwards.
    fn spawn(
        &self,
        workspace: &WorkspaceId,
        cwd: &Path,
        label: &str,
        argv: &[String],
        target: &Target,
    ) -> Result<Pane, HostError>;

    /// The split layout of a workspace.
    ///
    /// # Errors
    ///
    /// Returns the host's failure.
    fn layout(&self, workspace: &WorkspaceId) -> Result<PaneTree, HostError>;

    /// Splits the first pane of the workspace that holds `beside` in two, side by side or `down`, and returns the new
    /// pane with the shell surface it opened. Other panes keep their surfaces. It reaches no other pane
    /// ([`TerminalHost::split_pane`] does, side by side only).
    ///
    /// # Errors
    ///
    /// Returns the host's failure.
    fn split(&self, beside: &SurfaceId, down: bool) -> Result<(PaneId, SurfaceId), HostError>;

    /// Splits `pane` of `workspace` side by side into equal halves and returns the new right pane with the shell
    /// surface it opened. The pane keeps its surfaces in the left half; other panes keep theirs. It works on
    /// any pane, but only side by side.
    ///
    /// # Errors
    ///
    /// Returns the host's failure.
    fn split_pane(
        &self,
        workspace: &WorkspaceId,
        pane: &PaneId,
    ) -> Result<(PaneId, SurfaceId), HostError>;

    /// Closes a pane with its surfaces.
    ///
    /// # Errors
    ///
    /// Returns the host's failure.
    fn close_pane(&self, pane: &PaneId) -> Result<(), HostError>;

    /// Every program the host started, running or exited.
    ///
    /// # Errors
    ///
    /// Returns the host's failure.
    fn panes(&self) -> Result<Vec<Pane>, HostError>;

    /// The surfaces of a workspace.
    ///
    /// # Errors
    ///
    /// Returns the host's failure.
    fn surfaces(&self, workspace: &WorkspaceId) -> Result<Vec<SurfaceId>, HostError>;

    /// What every surface's program is doing.
    ///
    /// # Errors
    ///
    /// Returns the host's failure.
    fn surface_states(&self) -> Result<Vec<SurfaceState>, HostError>;

    /// The last `lines` lines of a surface's screen, with the cursor where the host tells it.
    ///
    /// # Errors
    ///
    /// Returns the host's failure.
    fn read_screen(&self, surface: &SurfaceId, lines: u32) -> Result<Screen, HostError>;

    /// Types text into a surface, without Enter.
    ///
    /// # Errors
    ///
    /// Returns the host's failure.
    fn send_text(&self, surface: &SurfaceId, text: &str) -> Result<(), HostError>;

    /// Sends one key to a surface.
    ///
    /// # Errors
    ///
    /// Returns the host's failure.
    fn send_key(&self, surface: &SurfaceId, key: Key) -> Result<(), HostError>;

    /// Sets the title a surface shows as its tab and in the sidebar. The program running in it cannot overwrite it.
    ///
    /// # Errors
    ///
    /// Returns the host's failure.
    fn rename_surface(&self, surface: &SurfaceId, title: &str) -> Result<(), HostError>;

    /// Closes a surface.
    ///
    /// # Errors
    ///
    /// Returns the host's failure.
    #[track_caller]
    fn close_surface(&self, surface: &SurfaceId) -> Result<(), HostError>;

    /// Closes a workspace with everything in it.
    ///
    /// # Errors
    ///
    /// Returns the host's failure.
    #[track_caller]
    fn close_workspace(&self, workspace: &WorkspaceId) -> Result<(), HostError>;

    /// Ends a program the host started.
    ///
    /// # Errors
    ///
    /// Returns the host's failure.
    #[track_caller]
    fn kill_agent(&self, agent: &AgentId) -> Result<(), HostError>;

    /// Marks a surface as waiting on the user, with buttons that send keys.
    ///
    /// # Errors
    ///
    /// Returns the host's failure.
    fn show_blocked(
        &self,
        surface: &SurfaceId,
        question: &str,
        choices: &[Choice],
    ) -> Result<(), HostError>;

    /// Clears a surface's blocked state.
    ///
    /// # Errors
    ///
    /// Returns the host's failure.
    fn clear_blocked(&self, surface: &SurfaceId) -> Result<(), HostError>;

    /// Shows a notification. `Ok` means somebody could see it: a host nobody is attached to answers with an error.
    ///
    /// # Errors
    ///
    /// Returns the host's failure.
    fn notify(&self, text: &str) -> Result<(), HostError>;

    /// Brings a surface to the front: selects its workspace (when given) and focuses the surface. Unlike everything
    /// else here it takes the user's view, so only a command the user ran asks for it (`headwork console`).
    ///
    /// # Errors
    ///
    /// Returns the host's failure.
    fn focus(&self, workspace: Option<&WorkspaceId>, surface: &SurfaceId) -> Result<(), HostError>;
}

const PREFIXES_TO_DROP: [&str; 3] = ["CLAUDE", "ZELLIJ", "CMUX_"];

const HEADWORK_PREFIX: &str = "HEADWORK_";

const KEPT_HEADWORK_VARIABLE: &str = "HEADWORK_HOME";

/// The variables of the creating process that must not reach a session's server or a pane.
///
/// Task and tool variables of whichever process happened to create it would otherwise sit in every pane started later.
/// Names that start with `CLAUDE`, `ZELLIJ`, `CMUX_` or `HEADWORK_` go, except `HEADWORK_HOME`.
#[must_use]
pub fn variables_to_drop<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    names
        .into_iter()
        .filter(|name| {
            let upper = name.to_ascii_uppercase();
            if upper == KEPT_HEADWORK_VARIABLE {
                return false;
            }
            upper.starts_with(HEADWORK_PREFIX)
                || PREFIXES_TO_DROP
                    .iter()
                    .any(|prefix| upper.starts_with(prefix))
        })
        .map(str::to_owned)
        .collect()
}

/// Joins an argv into one Windows command line, quoting arguments with spaces or quotes the way the C runtime parses
/// them back.
#[must_use]
pub fn command_line(argv: &[String]) -> String {
    argv.iter()
        .map(|arg| quote(arg))
        .collect::<Vec<_>>()
        .join(" ")
}

fn quote(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_owned();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0_usize;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            other => {
                out.push_str(&"\\".repeat(backslashes));
                out.push(other);
                backslashes = 0;
            }
        }
    }
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    out
}
