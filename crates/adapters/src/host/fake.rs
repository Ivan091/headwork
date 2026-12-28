//! A terminal host in memory that records every call, for tests of spawn and close.
//!
//! Each workspace holds a [`PaneTree`]: a new workspace is one empty pane, a split halves a pane (the first one, or any
//! pane side by side) and opens a shell in the new half, and a pane whose last surface closes leaves the tree, its
//! sibling taking its place.

use std::cell::RefCell;
use std::path::Path;

use super::{
    AgentId, Choice, Cursor, HostError, HostEvent, Key, Pane, PaneId, PaneTree, Screen,
    SidebarState, SurfaceId, SurfaceState, Target, TerminalHost, UnreachableSession, UnreadSession,
    Workspace, WorkspaceId, command_line,
};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Snapshot {
    #[default]
    Off,
    Stale,
    Fresh,
}

/// What a test does while a screen is read, as a hook that runs at the same time would.
struct DuringRead(Box<dyn FnOnce()>);

impl std::fmt::Debug for DuringRead {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DuringRead")
    }
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag switches one independent behaviour of the fake"
)]
#[derive(Debug, Default)]
struct State {
    during_read: Option<DuringRead>,
    next: u32,
    workspaces: Vec<Workspace>,
    trees: Vec<(WorkspaceId, PaneTree)>,
    panes: Vec<Pane>,
    states: Vec<SurfaceState>,
    calls: Vec<String>,
    groups: Vec<(Option<String>, String)>,
    screens: Vec<(SurfaceId, Screen)>,
    unreadable: Vec<SurfaceId>,
    refusing_keys: Vec<SurfaceId>,
    refusing_texts: Vec<SurfaceId>,
    stray_splits: bool,
    leave_on_exit: Vec<SurfaceId>,
    states_fail_once_typed: bool,
    unread_once_typed: Option<(WorkspaceId, String)>,
    typed: bool,
    notify_error: Option<&'static str>,
    spawn_error: Option<&'static str>,
    spawn_late: bool,
    ping_error: Option<&'static str>,
    unrunnable: bool,
    events: Vec<HostEvent>,
    notes: Vec<String>,
    deleted: Option<()>,
    resets: Vec<String>,
    control_session: Option<&'static str>,
    shown: Vec<(SurfaceId, SidebarState)>,
    show_error: Option<&'static str>,
    show_error_of: Option<&'static str>,
    clients: Vec<(String, Vec<u32>)>,
    hides: bool,
    refuses_open: Vec<String>,
    doubted: Vec<SurfaceId>,
    hidden: Vec<(WorkspaceId, UnreachableSession)>,
    unread: Vec<(WorkspaceId, String)>,
    broken: Vec<WorkspaceId>,
    stranded: Vec<WorkspaceId>,
    unlisted: Vec<WorkspaceId>,
    snapshot: Snapshot,
    reads: u32,
}

impl State {
    fn id(&mut self, prefix: &str) -> String {
        self.next += 1;
        format!("{prefix}-{}", self.next)
    }

    fn tree(&mut self, workspace: &WorkspaceId) -> Option<&mut PaneTree> {
        self.trees
            .iter_mut()
            .find(|(ws, _)| ws == workspace)
            .map(|(_, tree)| tree)
    }

    fn holds(&self, workspace: &WorkspaceId, surface: &SurfaceId) -> bool {
        self.trees
            .iter()
            .any(|(ws, tree)| ws == workspace && surfaces_of(tree).contains(surface))
    }

    fn surface_refusal(&self, surface: &SurfaceId) -> Result<(), HostError> {
        self.hidden
            .iter()
            .map(|(workspace, _)| workspace)
            .chain(self.unread.iter().map(|(workspace, _)| workspace))
            .find(|workspace| self.holds(workspace, surface))
            .map_or(Ok(()), |workspace| self.refusal(workspace))
    }

    fn answer(&self, workspace: &WorkspaceId) -> Result<(), HostError> {
        self.refusal(workspace)?;
        if self.broken.contains(workspace) {
            return Err(HostError::Failed {
                command: format!("list-surfaces {workspace}"),
                message: "the workspace does not answer".to_owned(),
            });
        }
        Ok(())
    }

    fn refusal(&self, workspace: &WorkspaceId) -> Result<(), HostError> {
        self.hidden
            .iter()
            .find(|(hidden, _)| hidden == workspace)
            .map_or(Ok(()), |(_, session)| Err(unreachable_error(session)))?;
        self.unread
            .iter()
            .find(|(unread, _)| unread == workspace)
            .map_or(Ok(()), |(_, reason)| {
                Err(HostError::Unreadable {
                    session: workspace.as_str().to_owned(),
                    reason: reason.clone(),
                    timed_out: false,
                })
            })
    }

    fn add_to_first_pane(&mut self, workspace: &WorkspaceId, surface: SurfaceId) {
        if let Some(surfaces) = self.tree(workspace).and_then(first_leaf) {
            surfaces.push(surface);
        }
    }

    fn remove_surface(&mut self, surface: &SurfaceId) {
        for (_, tree) in &mut self.trees {
            remove(tree, surface);
        }
    }
}

fn unreachable_error(session: &UnreachableSession) -> HostError {
    HostError::Unreachable {
        session: session.name().to_owned(),
        id: session.cached_name.as_ref().map(|_| session.listed.clone()),
        command: session.command.clone(),
    }
}

fn surfaces_of(tree: &PaneTree) -> Vec<SurfaceId> {
    tree.cells()
        .into_iter()
        .flat_map(|cell| cell.surfaces)
        .collect()
}

fn first_leaf(tree: &mut PaneTree) -> Option<&mut Vec<SurfaceId>> {
    match tree {
        PaneTree::Leaf { surfaces, .. } => Some(surfaces),
        PaneTree::Split { parts, .. } => parts.first_mut().and_then(first_leaf),
    }
}

fn leaf_mut<'a>(
    tree: &'a mut PaneTree,
    wanted: &dyn Fn(&PaneId, &[SurfaceId]) -> bool,
) -> Option<&'a mut PaneTree> {
    let hit = match &*tree {
        PaneTree::Leaf { pane, surfaces } => Some(wanted(pane, surfaces)),
        PaneTree::Split { .. } => None,
    };
    match hit {
        Some(true) => Some(tree),
        Some(false) => None,
        None => match tree {
            PaneTree::Split { parts, .. } => {
                parts.iter_mut().find_map(|part| leaf_mut(part, wanted))
            }
            PaneTree::Leaf { .. } => None,
        },
    }
}

fn remove(tree: &mut PaneTree, surface: &SurfaceId) {
    match tree {
        PaneTree::Leaf { surfaces, .. } => surfaces.retain(|s| s != surface),
        PaneTree::Split { parts, .. } => {
            for part in parts.iter_mut() {
                remove(part, surface);
            }
            parts.retain(
                |part| !matches!(part, PaneTree::Leaf { surfaces, .. } if surfaces.is_empty()),
            );
            if parts.len() == 1
                && let Some(only) = parts.pop()
            {
                *tree = only;
            } else if parts.is_empty() {
                *tree = PaneTree::Leaf {
                    pane: PaneId(String::new()),
                    surfaces: Vec::new(),
                };
            }
        }
    }
}

/// The base of the pids the fake host makes up: odd and above any real Windows pid, which are multiples of four, so a
/// test that ends a made-up pid can never hit a real process.
pub const FAKE_PID_BASE: u32 = 4_000_000_001;

/// A host in memory. Spawned panes run until they are killed or their surface is closed.
#[derive(Debug, Default)]
pub struct FakeHost {
    state: RefCell<State>,
}

impl FakeHost {
    /// An empty host.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Queues `note` for the next [`TerminalHost::take_notes`], as a real host does when it falls back.
    pub fn queue_note(&self, note: &str) {
        self.state.borrow_mut().notes.push(note.to_owned());
    }

    /// The same host keeping the desk and the consoles in one shared session, `headwork-control`, as Zellij does with
    /// project sessions.
    #[must_use]
    pub fn with_control_session(self) -> Self {
        self.state.borrow_mut().control_session = Some("headwork-control");
        self
    }

    /// Every state [`TerminalHost::show_state`] got so far, oldest first, with those it refused.
    #[must_use]
    pub fn shown_states(&self) -> Vec<(SurfaceId, SidebarState)> {
        self.state.borrow().shown.clone()
    }

    /// Makes `show_state` fail from now on, as a host whose pipe fails does.
    pub fn fail_show_state(&self) {
        self.state.borrow_mut().show_error = Some("the pipe failed");
    }

    /// Makes `show_state` fail for states whose status word is `word`, and no others.
    pub fn fail_show_state_of(&self, word: &'static str) {
        self.state.borrow_mut().show_error_of = Some(word);
    }

    /// Makes `show_state` work again.
    pub fn heal_show_state(&self) {
        let mut state = self.state.borrow_mut();
        state.show_error = None;
        state.show_error_of = None;
    }

    /// Sets the clients [`TerminalHost::session_clients`] answers for `session`; none until set.
    pub fn set_clients(&self, session: &str, clients: &[u32]) {
        let mut state = self.state.borrow_mut();
        state.clients.retain(|(name, _)| name != session);
        state.clients.push((session.to_owned(), clients.to_vec()));
    }

    /// Makes `workspace` a session this process cannot reach: listings leave it out and questions about it fail.
    pub fn hide(&self, workspace: &WorkspaceId, session: UnreachableSession) {
        self.forget();
        self.state
            .borrow_mut()
            .hidden
            .push((workspace.clone(), session));
    }

    /// Makes listing the session of `workspace` fail, as a timeout or output that does not parse does: listings leave it
    /// out, questions about it are [`HostError::Unreadable`] and [`TerminalHost::unread_sessions`] names it.
    pub fn fail_listing(&self, workspace: &WorkspaceId, reason: &str) {
        self.forget();
        self.state
            .borrow_mut()
            .unread
            .push((workspace.clone(), reason.to_owned()));
    }

    /// Makes the listing of `workspace` work again after `fail_listing`.
    pub fn heal_listing(&self, workspace: &WorkspaceId) {
        self.forget();
        self.state
            .borrow_mut()
            .unread
            .retain(|(unread, _)| unread != workspace);
    }

    /// Leaves `workspace` without a terminal, as a Zellij tab whose last program ended with no client attached: it lists
    /// no surface, and the next [`TerminalHost::ensure_workspace`] of its title replaces it.
    pub fn strand(&self, workspace: &WorkspaceId) {
        self.forget();
        let mut state = self.state.borrow_mut();
        state
            .trees
            .iter_mut()
            .filter(|(open, _)| open == workspace)
            .filter_map(|(_, tree)| first_leaf(tree))
            .for_each(Vec::clear);
        state.stranded.push(workspace.clone());
    }

    /// Makes only the surfaces of `workspace` fail to list, while it still exists.
    pub fn fail_surfaces(&self, workspace: &WorkspaceId) {
        self.forget();
        self.state.borrow_mut().unlisted.push(workspace.clone());
    }

    /// Makes asking whether `workspace` exists, or which surfaces it holds, fail with an ordinary [`HostError`], as a
    /// failure that concerns one task's place only does.
    pub fn fail_workspace(&self, workspace: &WorkspaceId) {
        self.state.borrow_mut().broken.push(workspace.clone());
    }

    /// Answers as an administrator console does: a session created now would be hidden.
    pub fn run_elevated(&self) {
        self.state.borrow_mut().hides = true;
    }

    /// Makes [`TerminalHost::check_can_open`] refuse the group or title `name` as an elevated process would.
    pub fn refuse_opening(&self, name: &str) {
        self.state.borrow_mut().refuses_open.push(name.to_owned());
    }

    /// Makes [`TerminalHost::ensure_not_lost`] refuse `surface`, as a hidden session of unknown name does.
    pub fn doubt(&self, surface: &SurfaceId) {
        self.state.borrow_mut().doubted.push(surface.clone());
    }

    /// Ends every session [`FakeHost::hide`] hid, with everything in them.
    pub fn end_hidden(&self) {
        self.forget();
        let mut state = self.state.borrow_mut();
        let gone = std::mem::take(&mut state.hidden);
        for (workspace, _) in gone {
            let surfaces: Vec<SurfaceId> = state
                .trees
                .iter()
                .filter(|(ws, _)| ws == &workspace)
                .flat_map(|(_, tree)| surfaces_of(tree))
                .collect();
            state.panes.retain(|pane| !surfaces.contains(&pane.surface));
            state.workspaces.retain(|open| open.id != workspace);
            state.trees.retain(|(ws, _)| ws != &workspace);
        }
    }

    /// Every [`TerminalHost::ensure_workspace_in`] so far: the group asked for and the title.
    #[must_use]
    pub fn groups(&self) -> Vec<(Option<String>, String)> {
        self.state.borrow().groups.clone()
    }

    /// Every call so far, one line each, such as `spawn ws-1 me-sim/sand in S:/w tab`.
    #[must_use]
    pub fn calls(&self) -> Vec<String> {
        self.state.borrow().calls.clone()
    }

    /// Adds a running pane that some other tool started, in a workspace with this title.
    pub fn add_foreign_pane(&self, workspace: &str, label: &str, pid: u32) -> Pane {
        let (ws, _) = self
            .ensure_workspace(workspace, Path::new("."))
            .unwrap_or_else(|_| (WorkspaceId(String::new()), false));
        let mut state = self.state.borrow_mut();
        let surface = SurfaceId(state.id("surf"));
        let pane = Pane {
            agent: AgentId(state.id("agent")),
            surface: surface.clone(),
            workspace: Some(ws.clone()),
            label: label.to_owned(),
            command: "claude".to_owned(),
            running: true,
            pid: Some(pid),
            started_ms: Some(u64::from(state.next)),
        };
        state.add_to_first_pane(&ws, surface);
        state.panes.push(pane.clone());
        pane
    }

    /// Adds a surface that holds no host agent, such as a Claude pane the host restored after a restart.
    pub fn add_restored_surface(&self, workspace: &str) -> SurfaceId {
        let (ws, _) = self
            .ensure_workspace(workspace, Path::new("."))
            .unwrap_or_else(|_| (WorkspaceId(String::new()), false));
        let mut state = self.state.borrow_mut();
        let surface = SurfaceId(state.id("surf"));
        state.add_to_first_pane(&ws, surface.clone());
        surface
    }

    /// Restarts the host as a Zellij session reset does: every workspace, pane and surface is gone and the numbering
    /// starts from 0 again, so the next ids repeat the first ones. `session` is what [`TerminalHost::take_reset_sessions`]
    /// reports afterwards.
    pub fn reset_numbering(&self, session: &str) {
        let mut state = self.state.borrow_mut();
        state.next = 0;
        state.workspaces.clear();
        state.trees.clear();
        state.panes.clear();
        state.states.clear();
        state.screens.clear();
        state.resets.push(session.to_owned());
        state.calls.push(format!("reset {session}"));
    }

    /// Adds a surface state, as `agent-state` reports it.
    pub fn add_state(&self, state: SurfaceState) {
        self.state.borrow_mut().states.push(state);
    }

    /// Sets what a surface's screen shows from now on; a surface never set shows nothing.
    pub fn set_screen(&self, surface: &SurfaceId, text: &str) {
        let mut state = self.state.borrow_mut();
        state.screens.retain(|(s, _)| s != surface);
        state.screens.push((surface.clone(), Screen::plain(text)));
    }

    /// Sets what a surface's screen shows, with the cursor on line `line` of the text after `column` characters.
    pub fn set_screen_with_cursor(
        &self,
        surface: &SurfaceId,
        text: &str,
        line: usize,
        column: usize,
    ) {
        let mut state = self.state.borrow_mut();
        state.screens.retain(|(s, _)| s != surface);
        state.screens.push((
            surface.clone(),
            Screen {
                text: text.to_owned(),
                cursor: Some(Cursor { line, column }),
            },
        ));
    }

    /// Makes reading this surface's screen fail from now on, as a host that errors on one pane does.
    pub fn fail_screen(&self, surface: &SurfaceId) {
        self.state.borrow_mut().unreadable.push(surface.clone());
    }

    /// Runs `action` once while the next screen is read: what happens between a caller's look and what it does then.
    pub fn during_next_read(&self, action: impl FnOnce() + 'static) {
        self.state.borrow_mut().during_read = Some(DuringRead(Box::new(action)));
    }

    /// Makes [`TerminalHost::session_deleted`] answer `deleted`.
    pub fn set_session_deleted(&self, deleted: bool) {
        self.state.borrow_mut().deleted = deleted.then_some(());
    }

    /// Makes `ping` fail (`true`) or answer (`false`) from now on, as a host that is not running and then starts again.
    pub fn set_down(&self, down: bool) {
        self.state.borrow_mut().ping_error = down.then_some("the host is not running");
    }

    /// Makes every call on the host program fail (`true`) as one that cannot be run at all does: `ping` with
    /// [`HostError::NotRunning`], every other with [`HostError::Run`].
    pub fn set_unrunnable(&self, unrunnable: bool) {
        self.state.borrow_mut().unrunnable = unrunnable;
    }

    /// Makes `spawn` fail from now on, as a host whose `run` prints no pane id does.
    pub fn fail_spawn(&self) {
        self.state.borrow_mut().spawn_error = Some("`zellij run` printed ``, not a pane id");
    }

    /// Lets `spawn` work again after [`FakeHost::fail_spawn`].
    pub fn heal_spawn(&self) {
        self.state.borrow_mut().spawn_error = None;
    }

    /// Makes the next `spawn` open its pane and still answer with a timeout, as a slow host does.
    pub fn answer_spawn_late(&self) {
        self.state.borrow_mut().spawn_late = true;
    }

    /// Makes `notify` fail from now on, as a host whose notification channel is down does.
    pub fn fail_notify(&self) {
        self.state.borrow_mut().notify_error = Some("the host does not take notifications");
    }

    /// Makes sending a key to this surface fail from now on, as a host whose pane takes text but refuses Enter does.
    pub fn fail_keys(&self, surface: &SurfaceId) {
        self.state.borrow_mut().refusing_keys.push(surface.clone());
    }

    /// Makes sending text to this surface fail from now on, as a host whose pane does not take input does.
    pub fn fail_texts(&self, surface: &SurfaceId) {
        self.state.borrow_mut().refusing_texts.push(surface.clone());
    }

    /// Makes sending text to this surface work again after `fail_texts`.
    pub fn heal_texts(&self, surface: &SurfaceId) {
        self.state
            .borrow_mut()
            .refusing_texts
            .retain(|refusing| refusing != surface);
    }

    /// Marks a pane's program as exited, as if it ended by itself.
    pub fn exit(&self, agent: &AgentId) {
        let mut state = self.state.borrow_mut();
        state
            .panes
            .iter_mut()
            .filter(|pane| &pane.agent == agent)
            .for_each(|pane| pane.running = false);
    }

    /// Gives the workspace `workspace` another title, as a tab left open under the name an older headwork gave it.
    pub fn retitle_workspace(&self, workspace: &WorkspaceId, title: &str) {
        self.state
            .borrow_mut()
            .workspaces
            .iter_mut()
            .filter(|w| &w.id == workspace)
            .for_each(|w| title.clone_into(&mut w.title));
    }

    /// Moves a surface into the first pane of the workspace titled `workspace` (created when missing), as a user who
    /// drags a tab elsewhere; its program keeps running and the pane list follows it.
    pub fn move_surface(&self, surface: &SurfaceId, workspace: &str) {
        let (ws, _) = self
            .ensure_workspace(workspace, Path::new("."))
            .unwrap_or_else(|_| (WorkspaceId(String::new()), false));
        let mut state = self.state.borrow_mut();
        state.remove_surface(surface);
        state.add_to_first_pane(&ws, surface.clone());
        state
            .panes
            .iter_mut()
            .filter(|pane| &pane.surface == surface)
            .for_each(|pane| pane.workspace = Some(ws.clone()));
    }

    /// Makes every later split land outside the workspace it was meant for; the new pane then belongs to a workspace no one listed.
    pub fn stray_splits(&self) {
        self.state.borrow_mut().stray_splits = true;
    }

    /// Makes the Claude session in `surface` leave when `/exit` is typed into it: its surface state goes away, as the
    /// host's does once a restored `claude` exits.
    pub fn leave_on_exit(&self, surface: &SurfaceId) {
        self.state.borrow_mut().leave_on_exit.push(surface.clone());
    }

    /// Makes `surface_states` fail once anything has been typed into any surface, as a host that stops answering in the
    /// middle of an exit ladder.
    pub fn fail_states_once_typed(&self) {
        self.state.borrow_mut().states_fail_once_typed = true;
    }

    /// Makes listing the session of `workspace` fail as [`FakeHost::fail_listing`] does, from the first text typed into any
    /// surface on, as a session that stops being readable in the middle of an exit ladder.
    pub fn fail_listing_once_typed(&self, workspace: &WorkspaceId, reason: &str) {
        self.state.borrow_mut().unread_once_typed = Some((workspace.clone(), reason.to_owned()));
    }

    /// How many times a read-only listing (workspaces, panes, surfaces, surface states) reached the host so far: inside
    /// a pass, one read serves every later listing until a call that changes panes or sessions.
    #[must_use]
    pub fn host_reads(&self) -> u32 {
        self.state.borrow().reads
    }

    fn read(&self) {
        let mut state = self.state.borrow_mut();
        if state.snapshot == Snapshot::Fresh {
            return;
        }
        state.reads += 1;
        if state.snapshot == Snapshot::Stale {
            state.snapshot = Snapshot::Fresh;
        }
    }

    fn forget(&self) {
        let mut state = self.state.borrow_mut();
        if state.snapshot == Snapshot::Fresh {
            state.snapshot = Snapshot::Stale;
        }
    }

    fn runnable(&self) -> Result<(), HostError> {
        if !self.state.borrow().unrunnable {
            return Ok(());
        }
        Err(HostError::Run {
            program: "zellij".to_owned(),
            source: std::io::Error::from(std::io::ErrorKind::NotFound),
        })
    }

    fn record(&self, call: String) {
        self.state.borrow_mut().calls.push(call);
    }
}

impl TerminalHost for FakeHost {
    fn begin_pass(&self) {
        let mut state = self.state.borrow_mut();
        state.snapshot = Snapshot::Stale;
    }

    fn end_pass(&self) {
        let mut state = self.state.borrow_mut();
        state.snapshot = Snapshot::Off;
    }

    fn ping(&self) -> Result<(), HostError> {
        if self.state.borrow().unrunnable {
            return Err(HostError::NotRunning);
        }
        self.record("ping".to_owned());
        if let Some(message) = self.state.borrow().ping_error {
            return Err(HostError::Failed {
                command: "ping".to_owned(),
                message: message.to_owned(),
            });
        }
        Ok(())
    }

    fn unreachable_sessions(&self) -> Result<Vec<UnreachableSession>, HostError> {
        self.runnable()?;
        self.read();
        Ok(self
            .state
            .borrow()
            .hidden
            .iter()
            .map(|(_, session)| session.clone())
            .collect())
    }

    fn unread_sessions(&self) -> Result<Vec<UnreadSession>, HostError> {
        self.read();
        Ok(self
            .state
            .borrow()
            .unread
            .iter()
            .map(|(workspace, reason)| UnreadSession {
                session: workspace.as_str().to_owned(),
                reason: reason.clone(),
            })
            .collect())
    }

    fn would_hide_sessions(&self) -> bool {
        self.state.borrow().hides
    }

    fn check_can_open(&self, group: Option<&str>, title: &str) -> Result<(), HostError> {
        self.runnable()?;
        let state = self.state.borrow();
        let asked = group.into_iter().chain([title]);
        asked
            .into_iter()
            .find(|name| state.refuses_open.iter().any(|refused| refused == name))
            .map_or(Ok(()), |name| {
                Err(HostError::Elevated {
                    session: name.to_owned(),
                })
            })
    }

    fn ensure_not_lost(&self, surface: &SurfaceId) -> Result<(), HostError> {
        self.runnable()?;
        self.ensure_reachable(surface)?;
        if self.state.borrow().doubted.contains(surface) {
            return Err(HostError::Unreachable {
                session: surface.to_string(),
                id: None,
                command: "zellij delete-session --force 0123456789ab".to_owned(),
            });
        }
        Ok(())
    }

    fn ensure_reachable(&self, surface: &SurfaceId) -> Result<(), HostError> {
        self.runnable()?;
        self.state.borrow().surface_refusal(surface)
    }

    fn workspace_exists(&self, workspace: &WorkspaceId) -> Result<bool, HostError> {
        self.runnable()?;
        self.state.borrow().answer(workspace)?;
        Ok(self.workspaces()?.iter().any(|open| &open.id == workspace))
    }

    fn workspaces(&self) -> Result<Vec<Workspace>, HostError> {
        self.runnable()?;
        self.read();
        let state = self.state.borrow();
        Ok(state
            .workspaces
            .iter()
            .filter(|open| state.refusal(&open.id).is_ok())
            .cloned()
            .collect())
    }

    fn ensure_workspace_in(
        &self,
        group: Option<&str>,
        title: &str,
        cwd: &Path,
    ) -> Result<(WorkspaceId, bool), HostError> {
        self.runnable()?;
        self.state
            .borrow_mut()
            .groups
            .push((group.map(str::to_owned), title.to_owned()));
        self.ensure_workspace(title, cwd)
    }

    fn ensure_workspace(&self, title: &str, _cwd: &Path) -> Result<(WorkspaceId, bool), HostError> {
        self.runnable()?;
        self.forget();
        let mut state = self.state.borrow_mut();
        let held = &mut *state;
        held.workspaces
            .retain(|w| w.title != title || !held.stranded.contains(&w.id));
        if let Some(found) = state.workspaces.iter().find(|w| w.title == title) {
            return Ok((found.id.clone(), false));
        }
        let id = WorkspaceId(state.id("ws"));
        let pane = PaneId(state.id("pane"));
        state.workspaces.push(Workspace {
            id: id.clone(),
            title: title.to_owned(),
        });
        state.trees.push((
            id.clone(),
            PaneTree::Leaf {
                pane,
                surfaces: Vec::new(),
            },
        ));
        state.calls.push(format!("new-workspace {title}"));
        state.events.push(HostEvent {
            kind: "host-session-touched",
            text: title.to_owned(),
        });
        Ok((id, true))
    }

    fn take_reset_sessions(&self) -> Vec<String> {
        std::mem::take(&mut self.state.borrow_mut().resets)
    }

    fn take_notes(&self) -> Vec<String> {
        std::mem::take(&mut self.state.borrow_mut().notes)
    }

    fn take_events(&self) -> Vec<HostEvent> {
        std::mem::take(&mut self.state.borrow_mut().events)
    }

    fn touch_untouched(&self) -> Result<(), HostError> {
        self.runnable()?;
        self.forget();
        self.record("touch-untouched".to_owned());
        Ok(())
    }

    fn session_deleted(&self, _surface: &SurfaceId) -> bool {
        self.state.borrow().deleted.is_some()
    }

    fn spawn(
        &self,
        workspace: &WorkspaceId,
        cwd: &Path,
        label: &str,
        argv: &[String],
        target: &Target,
    ) -> Result<Pane, HostError> {
        self.runnable()?;
        self.forget();
        let mut state = self.state.borrow_mut();
        if let Some(message) = state.spawn_error {
            return Err(HostError::Missing(message.to_owned()));
        }
        let surface = SurfaceId(state.id("surf"));
        let pane = Pane {
            agent: AgentId(state.id("agent")),
            surface: surface.clone(),
            workspace: Some(workspace.clone()),
            label: label.to_owned(),
            command: command_line(argv),
            running: true,
            pid: Some(FAKE_PID_BASE + state.next * 2),
            started_ms: Some(u64::from(state.next)),
        };
        let place = match target {
            Target::Tab => {
                state.add_to_first_pane(workspace, surface);
                "tab".to_owned()
            }
            Target::Pane {
                pane: id,
                replace_tab,
            } => {
                let tree = state
                    .tree(workspace)
                    .ok_or_else(|| HostError::Missing(format!("no workspace {workspace}")))?;
                let leaf = leaf_mut(tree, &|p, _| p == id)
                    .ok_or_else(|| HostError::Missing(format!("no pane {id} in {workspace}")))?;
                if let PaneTree::Leaf { surfaces, .. } = leaf {
                    if *replace_tab {
                        surfaces.pop();
                    }
                    surfaces.push(surface);
                }
                if *replace_tab {
                    format!("pane {id} replace")
                } else {
                    format!("pane {id}")
                }
            }
        };
        state.panes.push(pane.clone());
        state.calls.push(format!(
            "spawn {workspace} {label} in {} {place}",
            cwd.display()
        ));
        if std::mem::take(&mut state.spawn_late) {
            return Err(HostError::TimedOut {
                command: "run".to_owned(),
                message: "no reply".to_owned(),
            });
        }
        Ok(pane)
    }

    fn layout(&self, workspace: &WorkspaceId) -> Result<PaneTree, HostError> {
        self.runnable()?;
        self.state
            .borrow_mut()
            .tree(workspace)
            .cloned()
            .ok_or_else(|| HostError::Missing(format!("no workspace {workspace}")))
    }

    fn split(&self, beside: &SurfaceId, down: bool) -> Result<(PaneId, SurfaceId), HostError> {
        self.runnable()?;
        self.forget();
        let mut state = self.state.borrow_mut();
        let pane = PaneId(state.id("pane"));
        let shell = SurfaceId(state.id("surf"));
        if state.stray_splits {
            state.trees.push((
                WorkspaceId("ws-elsewhere".to_owned()),
                PaneTree::Leaf {
                    pane: pane.clone(),
                    surfaces: vec![shell.clone()],
                },
            ));
            state.calls.push(format!("split {beside} elsewhere"));
            return Ok((pane, shell));
        }
        let tree = state
            .trees
            .iter_mut()
            .map(|(_, tree)| tree)
            .find(|tree| surfaces_of(tree).contains(beside))
            .ok_or_else(|| HostError::Missing(format!("no surface {beside}")))?;
        let found = leaf_mut(tree, &|_, _| true)
            .ok_or_else(|| HostError::Missing(format!("no pane beside {beside}")))?;
        let old = std::mem::replace(
            found,
            PaneTree::Leaf {
                pane: PaneId(String::new()),
                surfaces: Vec::new(),
            },
        );
        *found = PaneTree::Split {
            down,
            ratio: 0.5,
            parts: vec![
                old,
                PaneTree::Leaf {
                    pane: pane.clone(),
                    surfaces: vec![shell.clone()],
                },
            ],
        };
        let direction = if down { "down" } else { "right" };
        state.calls.push(format!("split {beside} {direction}"));
        Ok((pane, shell))
    }

    fn split_pane(
        &self,
        workspace: &WorkspaceId,
        pane: &PaneId,
    ) -> Result<(PaneId, SurfaceId), HostError> {
        self.runnable()?;
        self.forget();
        let mut state = self.state.borrow_mut();
        let new = PaneId(state.id("pane"));
        let shell = SurfaceId(state.id("surf"));
        let tree = state
            .trees
            .iter_mut()
            .find(|(ws, _)| ws == workspace)
            .map(|(_, tree)| tree)
            .ok_or_else(|| HostError::Missing(format!("no workspace {workspace}")))?;
        let found = leaf_mut(tree, &|id, _| id == pane)
            .ok_or_else(|| HostError::Missing(format!("no pane {pane}")))?;
        let old = std::mem::replace(
            found,
            PaneTree::Leaf {
                pane: PaneId(String::new()),
                surfaces: Vec::new(),
            },
        );
        *found = PaneTree::Split {
            down: false,
            ratio: 0.5,
            parts: vec![
                old,
                PaneTree::Leaf {
                    pane: new.clone(),
                    surfaces: vec![shell.clone()],
                },
            ],
        };
        state.calls.push(format!("split-pane {pane} right"));
        Ok((new, shell))
    }

    fn close_pane(&self, pane: &PaneId) -> Result<(), HostError> {
        self.runnable()?;
        self.forget();
        let mut state = self.state.borrow_mut();
        let doomed: Vec<SurfaceId> = state
            .trees
            .iter()
            .flat_map(|(_, tree)| tree.cells())
            .filter(|cell| &cell.pane == pane)
            .flat_map(|cell| cell.surfaces)
            .collect();
        for surface in &doomed {
            state.remove_surface(surface);
        }
        state.calls.push(format!("close-pane {pane}"));
        Ok(())
    }

    fn panes(&self) -> Result<Vec<Pane>, HostError> {
        self.runnable()?;
        self.read();
        let state = self.state.borrow();
        Ok(state
            .panes
            .iter()
            .filter(|pane| state.surface_refusal(&pane.surface).is_ok())
            .cloned()
            .collect())
    }

    fn surfaces(&self, workspace: &WorkspaceId) -> Result<Vec<SurfaceId>, HostError> {
        self.runnable()?;
        self.read();
        self.state.borrow().answer(workspace)?;
        if self.state.borrow().unlisted.contains(workspace) {
            return Err(HostError::Failed {
                command: "list-panes".to_owned(),
                message: "the listing failed".to_owned(),
            });
        }
        Ok(self
            .state
            .borrow()
            .trees
            .iter()
            .filter(|(ws, _)| ws == workspace)
            .flat_map(|(_, tree)| surfaces_of(tree))
            .collect())
    }

    fn surface_states(&self) -> Result<Vec<SurfaceState>, HostError> {
        self.runnable()?;
        self.read();
        let state = self.state.borrow();
        if state.states_fail_once_typed && state.typed {
            return Err(HostError::Failed {
                command: "agent-state".to_owned(),
                message: "the host does not answer".to_owned(),
            });
        }
        Ok(state
            .states
            .iter()
            .filter(|shown| state.surface_refusal(&shown.surface).is_ok())
            .cloned()
            .collect())
    }

    fn read_screen(&self, surface: &SurfaceId, lines: u32) -> Result<Screen, HostError> {
        self.runnable()?;
        self.record(format!("read-screen {surface} {lines}"));
        self.ensure_reachable(surface)?;
        let during = self.state.borrow_mut().during_read.take();
        if let Some(DuringRead(action)) = during {
            action();
        }
        if self.state.borrow().unreadable.contains(surface) {
            return Err(HostError::Failed {
                command: format!("read-screen {surface}"),
                message: "the pane does not answer".to_owned(),
            });
        }
        Ok(self
            .state
            .borrow()
            .screens
            .iter()
            .find(|(s, _)| s == surface)
            .map(|(_, screen)| screen.clone())
            .unwrap_or_default())
    }

    fn send_text(&self, surface: &SurfaceId, text: &str) -> Result<(), HostError> {
        self.runnable()?;
        self.record(format!("send {surface} {text}"));
        if self.state.borrow().refusing_texts.contains(surface) {
            return Err(HostError::Failed {
                command: format!("send {surface}"),
                message: "the pane refuses text".to_owned(),
            });
        }
        let mut state = self.state.borrow_mut();
        state.typed = true;
        if let Some(unread) = state.unread_once_typed.take() {
            state.unread.push(unread);
        }
        if text == "/exit" && state.leave_on_exit.contains(surface) {
            state.states.retain(|s| &s.surface != surface);
        }
        Ok(())
    }

    fn send_key(&self, surface: &SurfaceId, key: Key) -> Result<(), HostError> {
        self.runnable()?;
        self.record(format!("send-key {surface} {key:?}"));
        if self.state.borrow().refusing_keys.contains(surface) {
            return Err(HostError::Failed {
                command: format!("send-key {surface}"),
                message: "the pane refuses keys".to_owned(),
            });
        }
        self.state.borrow_mut().typed = true;
        Ok(())
    }

    fn rename_surface(&self, surface: &SurfaceId, title: &str) -> Result<(), HostError> {
        self.runnable()?;
        self.forget();
        let mut state = self.state.borrow_mut();
        state
            .calls
            .push(format!("rename-surface {surface} {title}"));
        Ok(())
    }

    fn close_surface(&self, surface: &SurfaceId) -> Result<(), HostError> {
        self.runnable()?;
        self.forget();
        let mut state = self.state.borrow_mut();
        state.remove_surface(surface);
        state
            .panes
            .iter_mut()
            .filter(|pane| &pane.surface == surface)
            .for_each(|pane| pane.running = false);
        state.calls.push(format!("close-surface {surface}"));
        Ok(())
    }

    fn control_session(&self) -> Option<String> {
        self.state.borrow().control_session.map(ToOwned::to_owned)
    }

    fn attach_terminal(&self, session: &str) -> Result<(), HostError> {
        self.runnable()?;
        self.record(format!("attach {session}"));
        Ok(())
    }

    fn end_control_sessions(&self, workspaces: &[&str]) -> Result<Vec<String>, HostError> {
        self.runnable()?;
        self.forget();
        let mut state = self.state.borrow_mut();
        state
            .calls
            .push(format!("end-control-sessions {}", workspaces.join(",")));
        Ok(vec!["headwork-control".to_owned()])
    }

    fn close_workspace(&self, workspace: &WorkspaceId) -> Result<(), HostError> {
        self.runnable()?;
        self.forget();
        let mut state = self.state.borrow_mut();
        state.workspaces.retain(|w| &w.id != workspace);
        state.trees.retain(|(ws, _)| ws != workspace);
        state
            .panes
            .iter_mut()
            .filter(|pane| pane.workspace.as_ref() == Some(workspace))
            .for_each(|pane| pane.running = false);
        state.calls.push(format!("close-workspace {workspace}"));
        Ok(())
    }

    fn kill_agent(&self, agent: &AgentId) -> Result<(), HostError> {
        self.runnable()?;
        self.forget();
        let mut state = self.state.borrow_mut();
        state
            .panes
            .iter_mut()
            .filter(|pane| &pane.agent == agent)
            .for_each(|pane| pane.running = false);
        state.calls.push(format!("kill {agent}"));
        Ok(())
    }

    fn show_state(&self, surface: &SurfaceId, shown: &SidebarState) -> Result<(), HostError> {
        self.runnable()?;
        let mut state = self.state.borrow_mut();
        if state.surface_refusal(surface).is_err() {
            return Ok(());
        }
        state.calls.push(format!(
            "state {surface} {} {}",
            shown.status.as_str(),
            shown.task
        ));
        state.shown.push((surface.clone(), shown.clone()));
        let refused = state.show_error_of == Some(shown.status.as_str());
        let error = state
            .show_error
            .or_else(|| refused.then_some("the pipe failed"));
        error.map_or(Ok(()), |message| {
            Err(HostError::Failed {
                command: "show-state".to_owned(),
                message: message.to_owned(),
            })
        })
    }

    fn session_clients(&self, session: &str) -> Result<Vec<u32>, HostError> {
        self.runnable()?;
        self.record(format!("clients {session}"));
        self.state
            .borrow()
            .refusal(&WorkspaceId(session.to_owned()))?;
        self.ensure_reachable(&SurfaceId(session.to_owned()))?;
        Ok(self
            .state
            .borrow()
            .clients
            .iter()
            .find(|(name, _)| name == session)
            .map(|(_, clients)| clients.clone())
            .unwrap_or_default())
    }

    fn show_blocked(
        &self,
        surface: &SurfaceId,
        question: &str,
        choices: &[Choice],
    ) -> Result<(), HostError> {
        self.runnable()?;
        self.record(format!(
            "blocked {surface} {question} ({} choices)",
            choices.len()
        ));
        Ok(())
    }

    fn clear_blocked(&self, surface: &SurfaceId) -> Result<(), HostError> {
        self.runnable()?;
        self.record(format!("unblocked {surface}"));
        Ok(())
    }

    fn focus(&self, workspace: Option<&WorkspaceId>, surface: &SurfaceId) -> Result<(), HostError> {
        self.runnable()?;
        let workspace = workspace.map_or("-", WorkspaceId::as_str);
        self.record(format!("focus {workspace} {surface}"));
        Ok(())
    }

    fn notify(&self, text: &str) -> Result<(), HostError> {
        self.runnable()?;
        self.record(format!("notify {text}"));
        if let Some(message) = self.state.borrow().notify_error {
            return Err(HostError::Failed {
                command: "notify".to_owned(),
                message: message.to_owned(),
            });
        }
        Ok(())
    }
}
