//! A headless host for tests: every pane is a real child process, with a log file as its screen and a file as its input.
//!
//! It is a test double, not a second terminal host: the binary selects it only for a test scratch or eval home whose config
//! says `[machine] host = "process"`. There is no server, so what is open lives in `state.json` under the folder
//! [`ProcessHost::new`] is given, and every headwork process that shares the home reads and writes it under a lock file.
//!
//! Closing a pane, a surface or a workspace always takes it away. A program `end` refuses to end is left running: it stays
//! in `state.json` while it runs ([`ProcessHost::left_running`]) and [`TerminalHost::take_events`] reports it once, in
//! whichever process asks first. A program whose tree holds the caller is not ended at all: it is on its way out, and
//! ending it would end the process doing the closing.
//!
//! A program's standard input is a file that [`TerminalHost::send_text`] appends to. A read at its end returns end of
//! file, so a program that waits for input has to read again.

use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use headwork_core::process::{ProcessIdentity, RecordedPid};
use serde::{Deserialize, Serialize};

use super::{
    AgentId, Choice, HostError, HostEvent, Key, Pane, PaneId, PaneTree, Screen, SurfaceId,
    SurfaceState, Target, TerminalHost, Workspace, WorkspaceId, command_line, variables_to_drop,
};
use crate::proc;

/// What a pane keeps of the variables [`variables_to_drop`] names: the folders a test redirects and the test guard's.
const KEPT_VARS: [&str; 3] = [
    "HEADWORK_CLAUDE_JSON",
    "HEADWORK_CLAUDE_DIR",
    "HEADWORK_TEST_TMP",
];

/// The most bytes of a log [`TerminalHost::read_screen`] looks back over.
const SCREEN_BYTES: u64 = 256 * 1024;

/// Ends the process tree of a recorded pid, or says why it may not: the caller's kill guard.
pub type EndProcess = Box<dyn Fn(&RecordedPid) -> Result<(), String>>;

/// The host whose panes are child processes, kept in one folder.
pub struct ProcessHost {
    dir: PathBuf,
    end: EndProcess,
}

impl fmt::Debug for ProcessHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProcessHost")
            .field("dir", &self.dir)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct State {
    next: u64,
    workspaces: Vec<Space>,
    programs: Vec<Program>,
    #[serde(default)]
    left: Vec<Left>,
}

/// A program whose pane is gone and which still runs.
#[derive(Debug, Serialize, Deserialize)]
struct Left {
    program: Program,
    why: String,
    reported: bool,
}

#[derive(Debug, Serialize, Deserialize)]
struct Space {
    id: String,
    title: String,
    panes: Vec<Slot>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Slot {
    id: String,
    surfaces: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Program {
    number: u64,
    surface: String,
    workspace: String,
    label: String,
    command: String,
    pid: u32,
    identity: Option<ProcessIdentity>,
    started_ms: u64,
    blocked: Option<String>,
}

impl Program {
    fn record(&self) -> RecordedPid {
        RecordedPid {
            pid: self.pid,
            identity: self.identity.clone(),
            recorded_at: Some(self.started_ms / 1000),
        }
    }

    fn running(&self) -> bool {
        self.identity.is_some() && proc::recorded_liveness(&self.record()).is_alive()
    }

    fn pane(&self) -> Pane {
        Pane {
            agent: AgentId(format!("agent-{}", self.number)),
            surface: SurfaceId(self.surface.clone()),
            workspace: Some(WorkspaceId(self.workspace.clone())),
            label: self.label.clone(),
            command: self.command.clone(),
            running: self.running(),
            pid: Some(self.pid),
            started_ms: Some(self.started_ms),
        }
    }
}

impl State {
    const fn number(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    fn space(&mut self, id: &WorkspaceId) -> Result<&mut Space, HostError> {
        self.workspaces
            .iter_mut()
            .find(|space| space.id == id.as_str())
            .ok_or_else(|| HostError::Missing(format!("no workspace {id}")))
    }

    fn space_of(&self, surface: &SurfaceId) -> Option<&Space> {
        self.workspaces.iter().find(|space| {
            space
                .panes
                .iter()
                .any(|slot| slot.surfaces.iter().any(|own| own == surface.as_str()))
        })
    }

    fn known(&self, surface: &SurfaceId) -> Result<(), HostError> {
        self.space_of(surface)
            .map(|_| ())
            .ok_or_else(|| HostError::Missing(format!("no surface {surface}")))
    }

    /// Puts a new empty pane after `after` (at the end when it is absent) with a shell surface.
    fn split_after(
        &mut self,
        workspace: &WorkspaceId,
        after: &str,
    ) -> Result<(PaneId, SurfaceId), HostError> {
        let pane = format!("pane-{}", self.number());
        let surface = format!("surface-{}", self.number());
        let space = self.space(workspace)?;
        let at = space
            .panes
            .iter()
            .position(|slot| slot.id == after)
            .map_or(space.panes.len(), |at| at + 1);
        space.panes.insert(
            at,
            Slot {
                id: pane.clone(),
                surfaces: vec![surface.clone()],
            },
        );
        Ok((PaneId(pane), SurfaceId(surface)))
    }

    /// Takes the surfaces out of every pane and forgets their programs. A pane left empty goes, except the last one of
    /// its workspace.
    fn forget(&mut self, surfaces: &[String]) {
        for space in &mut self.workspaces {
            for slot in &mut space.panes {
                slot.surfaces.retain(|own| !surfaces.contains(own));
            }
            let mut left = space.panes.len();
            space.panes.retain(|slot| {
                let goes = slot.surfaces.is_empty() && left > 1;
                left -= usize::from(goes);
                !goes
            });
        }
        self.programs
            .retain(|program| !surfaces.contains(&program.surface));
    }
}

fn failed(command: &str, message: impl fmt::Display) -> HostError {
    HostError::Failed {
        command: command.to_owned(),
        message: message.to_string(),
    }
}

impl ProcessHost {
    /// The host that keeps its state, logs and inputs in `dir`, and ends programs only through `end`.
    #[must_use]
    pub fn new(dir: impl Into<PathBuf>, end: EndProcess) -> Self {
        Self {
            dir: dir.into(),
            end,
        }
    }

    fn log_path(&self, surface: &str) -> PathBuf {
        self.dir.join("logs").join(format!("{surface}.log"))
    }

    fn input_path(&self, surface: &str) -> PathBuf {
        self.dir.join("input").join(surface)
    }

    fn lock(&self) -> Result<File, HostError> {
        std::fs::create_dir_all(&self.dir).map_err(|error| failed("open", error))?;
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.dir.join("lock"))
            .map_err(|error| failed("lock", error))?;
        file.lock().map_err(|error| failed("lock", error))?;
        Ok(file)
    }

    fn load(&self) -> Result<State, HostError> {
        match std::fs::read_to_string(self.dir.join("state.json")) {
            Ok(text) => serde_json::from_str(&text).map_err(|source| HostError::Parse {
                command: "read state.json".to_owned(),
                source,
            }),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(State::default()),
            Err(error) => Err(failed("read state.json", error)),
        }
    }

    fn read<T>(&self, look: impl FnOnce(&State) -> T) -> Result<T, HostError> {
        let _held = self.lock()?;
        Ok(look(&self.load()?))
    }

    fn change<T>(
        &self,
        edit: impl FnOnce(&mut State) -> Result<T, HostError>,
    ) -> Result<T, HostError> {
        let _held = self.lock()?;
        let mut state = self.load()?;
        let out = edit(&mut state)?;
        state
            .left
            .retain(|left| !left.reported || left.program.running());
        let text = serde_json::to_string_pretty(&state).map_err(|source| HostError::Parse {
            command: "write state.json".to_owned(),
            source,
        })?;
        let staged = self.dir.join("state.json.new");
        std::fs::write(&staged, text)
            .and_then(|()| std::fs::rename(&staged, self.dir.join("state.json")))
            .map_err(|error| failed("write state.json", error))?;
        Ok(out)
    }

    fn end_program(&self, program: &Program) -> Result<(), HostError> {
        if !program.running() || proc::runs_inside(program.pid) {
            return Ok(());
        }
        (self.end)(&program.record()).map_err(|why| failed("kill", why))
    }

    /// Ends what may be ended of the programs in the surfaces and keeps the rest as left running.
    fn end_in(&self, state: &mut State, surfaces: &[String]) {
        for program in &state.programs {
            if surfaces.contains(&program.surface)
                && let Err(error) = self.end_program(program)
            {
                state.left.push(Left {
                    program: program.clone(),
                    why: error.to_string(),
                    reported: false,
                });
            }
        }
    }

    fn close(&self, state: &mut State, surfaces: &[String]) {
        self.end_in(state, surfaces);
        state.forget(surfaces);
    }

    /// The programs that were left running when their panes closed and still run.
    ///
    /// # Errors
    ///
    /// Fails when the state cannot be read.
    pub fn left_running(&self) -> Result<Vec<Pane>, HostError> {
        self.read(|state| {
            state
                .left
                .iter()
                .map(|left| left.program.pane())
                .filter(|pane| pane.running)
                .collect()
        })
    }

    fn start(
        &self,
        surface: &str,
        cwd: &Path,
        argv: &[String],
    ) -> Result<(u32, Option<ProcessIdentity>), HostError> {
        let (program, rest) = argv
            .split_first()
            .ok_or_else(|| failed("spawn", "an empty argv"))?;
        let open = |error| failed("spawn", error);
        let log_path = self.log_path(surface);
        let input_path = self.input_path(surface);
        for path in [&log_path, &input_path] {
            if let Some(folder) = path.parent() {
                std::fs::create_dir_all(folder).map_err(open)?;
            }
        }
        let log = File::create(&log_path).map_err(open)?;
        let errors = log.try_clone().map_err(open)?;
        File::create(&input_path).map_err(open)?;
        let input = File::open(&input_path).map_err(open)?;
        let mut command = Command::new(program);
        command.args(rest).current_dir(cwd);
        let inherited: Vec<String> = std::env::vars_os()
            .filter_map(|(name, _)| name.into_string().ok())
            .collect();
        for name in variables_to_drop(inherited.iter().map(String::as_str)) {
            if !KEPT_VARS.contains(&name.as_str()) {
                command.env_remove(name);
            }
        }
        let (pid, _) =
            proc::spawn_detached_with(&mut command, input.into(), log.into(), errors.into())
                .map_err(|error| failed("spawn", error))?;
        Ok((pid, proc::identify(pid)))
    }

    fn type_bytes(&self, surface: &SurfaceId, bytes: &[u8]) -> Result<(), HostError> {
        self.read(|state| state.known(surface))??;
        OpenOptions::new()
            .create(false)
            .append(true)
            .open(self.input_path(surface.as_str()))
            .and_then(|mut file| file.write_all(bytes))
            .map_err(|error| failed("send", error))
    }

    fn set_blocked(&self, surface: &SurfaceId, blocked: Option<&str>) -> Result<(), HostError> {
        self.change(|state| {
            state.known(surface)?;
            for program in &mut state.programs {
                if program.surface == surface.as_str() {
                    program.blocked = blocked.map(str::to_owned);
                }
            }
            Ok(())
        })
    }
}

/// The last `lines` lines of the file, looking no further back than [`SCREEN_BYTES`].
fn tail(path: &Path, lines: u32) -> std::io::Result<String> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(String::new()),
        Err(error) => return Err(error),
    };
    let length = file.metadata()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(SCREEN_BYTES)))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    let all: Vec<&str> = text.lines().collect();
    let keep = usize::try_from(lines).unwrap_or(usize::MAX);
    Ok(all
        .get(all.len().saturating_sub(keep)..)
        .unwrap_or_default()
        .join("\n"))
}

fn key_bytes(key: Key) -> Vec<u8> {
    let text = |c: char| c.to_string().into_bytes();
    match key {
        Key::Enter => vec![b'\n'],
        Key::Escape => vec![0x1b],
        Key::Char(c) => text(c),
        Key::Ctrl(c) => u8::try_from(c.to_ascii_lowercase())
            .ok()
            .filter(u8::is_ascii_lowercase)
            .map_or_else(|| text(c), |byte| vec![byte - b'a' + 1]),
    }
}

impl TerminalHost for ProcessHost {
    fn ping(&self) -> Result<(), HostError> {
        Ok(())
    }

    fn take_events(&self) -> Vec<HostEvent> {
        let pending = self.read(|state| state.left.iter().any(|left| !left.reported));
        if !pending.unwrap_or(false) {
            return Vec::new();
        }
        self.change(|state| {
            Ok(state
                .left
                .iter_mut()
                .filter(|left| !left.reported)
                .map(|left| {
                    left.reported = true;
                    HostEvent {
                        kind: "host-program-left",
                        text: format!(
                            "{} (process {}) was left running: {}",
                            left.program.label, left.program.pid, left.why
                        ),
                    }
                })
                .collect())
        })
        .unwrap_or_default()
    }

    fn workspaces(&self) -> Result<Vec<Workspace>, HostError> {
        self.read(|state| {
            state
                .workspaces
                .iter()
                .map(|space| Workspace {
                    id: WorkspaceId(space.id.clone()),
                    title: space.title.clone(),
                })
                .collect()
        })
    }

    fn ensure_workspace(&self, title: &str, _cwd: &Path) -> Result<(WorkspaceId, bool), HostError> {
        self.change(|state| {
            if let Some(found) = state.workspaces.iter().find(|space| space.title == title) {
                return Ok((WorkspaceId(found.id.clone()), false));
            }
            let id = format!("ws-{}", state.number());
            state.workspaces.push(Space {
                id: id.clone(),
                title: title.to_owned(),
                panes: Vec::new(),
            });
            let pane = format!("pane-{}", state.number());
            if let Some(space) = state.workspaces.last_mut() {
                space.panes.push(Slot {
                    id: pane,
                    surfaces: Vec::new(),
                });
            }
            Ok((WorkspaceId(id), true))
        })
    }

    fn spawn(
        &self,
        workspace: &WorkspaceId,
        cwd: &Path,
        label: &str,
        argv: &[String],
        target: &Target,
    ) -> Result<Pane, HostError> {
        self.change(|state| {
            let wanted = match target {
                Target::Tab => None,
                Target::Pane { pane, .. } => Some(pane.as_str()),
            };
            let at = state
                .space(workspace)?
                .panes
                .iter()
                .position(|slot| wanted.is_none_or(|id| slot.id == id))
                .ok_or_else(|| {
                    HostError::Missing(format!(
                        "no pane {} in {workspace}",
                        wanted.unwrap_or_default()
                    ))
                })?;
            if matches!(
                target,
                Target::Pane {
                    replace_tab: true,
                    ..
                }
            ) {
                let shell: Vec<String> = state
                    .space(workspace)?
                    .panes
                    .get_mut(at)
                    .filter(|slot| !slot.surfaces.is_empty())
                    .map(|slot| slot.surfaces.remove(0))
                    .into_iter()
                    .collect();
                self.end_in(state, &shell);
                state
                    .programs
                    .retain(|program| !shell.contains(&program.surface));
            }
            let number = state.number();
            let surface = format!("surface-{number}");
            let (pid, identity) = self.start(&surface, cwd, argv)?;
            let program = Program {
                number,
                surface: surface.clone(),
                workspace: workspace.as_str().to_owned(),
                label: label.to_owned(),
                command: command_line(argv),
                pid,
                identity,
                started_ms: SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |since| {
                        u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
                    }),
                blocked: None,
            };
            if let Some(slot) = state.space(workspace)?.panes.get_mut(at) {
                slot.surfaces.push(surface);
            }
            let pane = program.pane();
            state.programs.push(program);
            Ok(pane)
        })
    }

    fn layout(&self, workspace: &WorkspaceId) -> Result<PaneTree, HostError> {
        let mut leaves = self.change(|state| {
            Ok(state
                .space(workspace)?
                .panes
                .iter()
                .map(|slot| PaneTree::Leaf {
                    pane: PaneId(slot.id.clone()),
                    surfaces: slot.surfaces.iter().cloned().map(SurfaceId).collect(),
                })
                .collect::<Vec<_>>())
        })?;
        Ok(match leaves.len() {
            1 => leaves.remove(0),
            _ => PaneTree::Split {
                down: false,
                ratio: 0.5,
                parts: leaves,
            },
        })
    }

    fn split(&self, beside: &SurfaceId, _down: bool) -> Result<(PaneId, SurfaceId), HostError> {
        self.change(|state| {
            let space = state
                .space_of(beside)
                .ok_or_else(|| HostError::Missing(format!("no surface {beside}")))?;
            let workspace = WorkspaceId(space.id.clone());
            let pane = space
                .panes
                .iter()
                .find(|slot| slot.surfaces.iter().any(|own| own == beside.as_str()))
                .map_or_else(String::new, |slot| slot.id.clone());
            state.split_after(&workspace, &pane)
        })
    }

    fn split_pane(
        &self,
        workspace: &WorkspaceId,
        pane: &PaneId,
    ) -> Result<(PaneId, SurfaceId), HostError> {
        self.change(|state| state.split_after(workspace, pane.as_str()))
    }

    fn close_pane(&self, pane: &PaneId) -> Result<(), HostError> {
        self.change(|state| {
            let surfaces: Vec<String> = state
                .workspaces
                .iter()
                .flat_map(|space| &space.panes)
                .filter(|slot| slot.id == pane.as_str())
                .flat_map(|slot| slot.surfaces.clone())
                .collect();
            self.close(state, &surfaces);
            Ok(())
        })
    }

    fn panes(&self) -> Result<Vec<Pane>, HostError> {
        self.read(|state| state.programs.iter().map(Program::pane).collect())
    }

    fn surfaces(&self, workspace: &WorkspaceId) -> Result<Vec<SurfaceId>, HostError> {
        self.change(|state| {
            Ok(state
                .space(workspace)?
                .panes
                .iter()
                .flat_map(|slot| slot.surfaces.iter().cloned().map(SurfaceId))
                .collect())
        })
    }

    fn surface_states(&self) -> Result<Vec<SurfaceState>, HostError> {
        self.read(|state| {
            state
                .programs
                .iter()
                .map(|program| SurfaceState {
                    surface: SurfaceId(program.surface.clone()),
                    state: if program.running() { "alive" } else { "exited" }.to_owned(),
                    session_id: None,
                    blocked_reason: program.blocked.clone(),
                })
                .collect()
        })
    }

    fn read_screen(&self, surface: &SurfaceId, lines: u32) -> Result<Screen, HostError> {
        self.read(|state| state.known(surface))??;
        tail(&self.log_path(surface.as_str()), lines)
            .map(|text| Screen::plain(&text))
            .map_err(|error| failed("read screen", error))
    }

    fn send_text(&self, surface: &SurfaceId, text: &str) -> Result<(), HostError> {
        self.type_bytes(surface, text.as_bytes())
    }

    fn send_key(&self, surface: &SurfaceId, key: Key) -> Result<(), HostError> {
        self.type_bytes(surface, &key_bytes(key))
    }

    fn rename_surface(&self, surface: &SurfaceId, _title: &str) -> Result<(), HostError> {
        self.read(|state| state.known(surface))?
    }

    fn close_surface(&self, surface: &SurfaceId) -> Result<(), HostError> {
        self.change(|state| {
            state.known(surface)?;
            self.close(state, &[surface.as_str().to_owned()]);
            Ok(())
        })
    }

    fn close_workspace(&self, workspace: &WorkspaceId) -> Result<(), HostError> {
        self.change(|state| {
            let surfaces: Vec<String> = state
                .space(workspace)?
                .panes
                .iter()
                .flat_map(|slot| slot.surfaces.clone())
                .collect();
            self.close(state, &surfaces);
            state
                .workspaces
                .retain(|space| space.id != workspace.as_str());
            Ok(())
        })
    }

    fn kill_agent(&self, agent: &AgentId) -> Result<(), HostError> {
        let program = self
            .read(|state| {
                state
                    .programs
                    .iter()
                    .find(|program| format!("agent-{}", program.number) == agent.as_str())
                    .cloned()
            })?
            .ok_or_else(|| HostError::Missing(format!("no program {agent}")))?;
        self.end_program(&program)
    }

    fn show_blocked(
        &self,
        surface: &SurfaceId,
        question: &str,
        _choices: &[Choice],
    ) -> Result<(), HostError> {
        self.set_blocked(surface, Some(question))
    }

    fn clear_blocked(&self, surface: &SurfaceId) -> Result<(), HostError> {
        self.set_blocked(surface, None)
    }

    fn notify(&self, _text: &str) -> Result<(), HostError> {
        Err(HostError::Missing(
            "nobody is attached to a process host".to_owned(),
        ))
    }

    fn focus(
        &self,
        _workspace: Option<&WorkspaceId>,
        surface: &SurfaceId,
    ) -> Result<(), HostError> {
        self.read(|state| state.known(surface))?
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::unwrap_used,
        reason = "tests fail loudly on an unexpected error"
    )]

    use std::cell::Cell;
    use std::rc::Rc;

    use super::*;

    #[test]
    fn a_program_that_holds_the_caller_is_not_ended() {
        let asked = Rc::new(Cell::new(0));
        let counted = Rc::clone(&asked);
        let host = ProcessHost::new(
            "unused",
            Box::new(move |_| {
                counted.set(counted.get() + 1);
                Ok(())
            }),
        );
        let own = std::process::id();
        let program = Program {
            number: 1,
            surface: "surface-1".to_owned(),
            workspace: "ws-1".to_owned(),
            label: "app/thing".to_owned(),
            command: "headwork launch".to_owned(),
            pid: own,
            identity: proc::identify(own),
            started_ms: 0,
            blocked: None,
        };
        assert!(program.running(), "this process runs");
        host.end_program(&program).unwrap();
        assert_eq!(asked.get(), 0, "the kill was not asked for");
    }

    #[test]
    fn keys_are_the_bytes_a_terminal_sends() {
        for (key, bytes) in [
            (Key::Enter, b"\n".to_vec()),
            (Key::Escape, vec![0x1b]),
            (Key::Char('y'), b"y".to_vec()),
            (Key::Ctrl('C'), vec![3]),
            (Key::Ctrl('1'), b"1".to_vec()),
        ] {
            assert_eq!(key_bytes(key), bytes, "{key:?}");
        }
    }
}
