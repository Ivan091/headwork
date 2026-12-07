//! The dashboard's task and machine actions (`docs/dashboard.md`, section 8c).
//!
//! These are the operations only the orchestrator ran before, each a `POST` route behind the admission, write lock and
//! [`super::dash_write::EVENT_DASH_WRITE`] event of section 8a, each calling the op the CLI and the orchestrator's tools
//! call, as the user.
//!
//! An ask the tick raised is answered by one of its options ([`super::answer::answer`]); a task is closed, force-closed
//! ([`super::close::close`], [`super::close::close_forced`]) or dropped with its parts and closed; `clean` and `reap` run
//! as a dry run or for real, the dry run being what the page lists in its confirm; `park` and `resume` start the same
//! detached `headwork park` or `headwork resume` the orchestrator's tools start, so the write lock is never held for the
//! minutes a park waits; and the night switch is set. Every refusal of an op is a typed
//! [`super::refusal::Refusal`], answered 409.

use std::process::Command;

use anyhow::Result;
use headwork_adapters::git::GitHost;
use headwork_core::MachineMode;
use headwork_core::night::NightSwitch;
use headwork_store::{AskId, Store, TaskId};
use serde::{Deserialize, Serialize};

use super::Env;
use super::clean::{self, CleanOptions};
use super::reap::{self, ReapOptions};
use super::refusal::Refusal;
use super::spawn::{Outcome, Pumped, pump};

/// The shortest park deadline the dashboard takes, in seconds.
pub const PARK_DEADLINE_MIN: u64 = 30;

/// The longest park deadline the dashboard takes, in seconds.
pub const PARK_DEADLINE_MAX: u64 = 3600;

/// The event a detached park or resume start logs, as the orchestrator's tools log it.
pub const EVENT_DETACHED: &str = "detached";

/// A task or machine action a path names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionPath {
    /// `POST /api/asks/<id>/answer`.
    Answer {
        /// The ask.
        ask: i64,
    },
    /// `POST /api/tasks/<id>/close`.
    Close {
        /// The task.
        task: i64,
    },
    /// `POST /api/tasks/<id>/drop`.
    Drop {
        /// The task.
        task: i64,
    },
    /// `POST /api/clean`.
    Clean,
    /// `POST /api/reap`.
    Reap,
    /// `POST /api/park`.
    Park,
    /// `POST /api/resume`.
    Resume,
    /// `POST /api/night`.
    Night,
}

fn positive_id(id: &str) -> Option<i64> {
    if id.is_empty() || id.len() > 18 || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    id.parse().ok().filter(|id| *id > 0)
}

impl ActionPath {
    /// The action a URL path names, or `None` when it names none. A query string names none. Pure.
    #[must_use]
    pub fn of(path: &str) -> Option<Self> {
        match path {
            "/api/clean" => return Some(Self::Clean),
            "/api/reap" => return Some(Self::Reap),
            "/api/park" => return Some(Self::Park),
            "/api/resume" => return Some(Self::Resume),
            "/api/night" => return Some(Self::Night),
            _ => {}
        }
        if let Some(rest) = path.strip_prefix("/api/asks/") {
            let (id, verb) = rest.split_once('/')?;
            return (verb == "answer")
                .then(|| positive_id(id))
                .flatten()
                .map(|ask| Self::Answer { ask });
        }
        let (id, verb) = path.strip_prefix("/api/tasks/")?.split_once('/')?;
        let task = positive_id(id)?;
        match verb {
            "close" => Some(Self::Close { task }),
            "drop" => Some(Self::Drop { task }),
            _ => None,
        }
    }
}

/// A task or machine action, its body read and checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Answer an ask the tick raised with one of its options.
    Answer {
        /// The ask.
        ask: i64,
        /// The option: its number from 1 or its whole text.
        choice: String,
    },
    /// Close a task; `force` finishes one stuck in closing.
    Close {
        /// The task.
        task: i64,
        /// Force-close.
        force: bool,
    },
    /// Drop a task and its parts, and close it.
    Drop {
        /// The task.
        task: i64,
        /// The user's reason, recorded as the drop's words.
        reason: Option<String>,
    },
    /// `headwork clean`.
    Clean {
        /// Report the plan and change nothing.
        dry_run: bool,
        /// Also run `git gc` in each quiet main checkout.
        gc: bool,
    },
    /// `headwork reap`.
    Reap {
        /// Report what would be ended and end nothing.
        dry_run: bool,
    },
    /// Start a detached `headwork park`.
    Park {
        /// Seconds to wait for recaps and checkpoints; the park's own default when absent.
        deadline_s: Option<u64>,
    },
    /// Start a detached `headwork resume`.
    Resume,
    /// Hold night on or off.
    Night {
        /// The switch.
        mode: NightSwitch,
    },
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AnswerBody {
    choice: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CloseBody {
    #[serde(default)]
    force: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DropBody {
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CleanBody {
    dry_run: bool,
    #[serde(default)]
    gc: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReapBody {
    dry_run: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ParkBody {
    #[serde(default)]
    deadline_s: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyBody {}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct NightBody {
    mode: String,
}

/// Why a body was refused: a message for a 400.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadBody(pub String);

impl Action {
    /// The action `path` asks for with `body`, a JSON object already checked to start with `{`. `words` checks and
    /// folds a free text the way the backlog writes do. Pure.
    ///
    /// # Errors
    ///
    /// A [`BadBody`] for a body that does not parse, has unknown fields or passes a limit: `clean` and `reap` need
    /// `dry_run` named, so a bare `{}` never applies them.
    pub fn parse(
        path: ActionPath,
        body: &[u8],
        words: impl Fn(Option<String>) -> Result<Option<String>, BadBody>,
    ) -> Result<Self, BadBody> {
        let bad = |error: serde_json::Error| BadBody(format!("the body: {error}"));
        match path {
            ActionPath::Answer { ask } => {
                let answer: AnswerBody = serde_json::from_slice(body).map_err(bad)?;
                let choice = words(Some(answer.choice))?
                    .ok_or_else(|| BadBody("`choice` names one of the ask's options".to_owned()))?;
                Ok(Self::Answer { ask, choice })
            }
            ActionPath::Close { task } => {
                let close: CloseBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::Close {
                    task,
                    force: close.force,
                })
            }
            ActionPath::Drop { task } => {
                let drop_body: DropBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::Drop {
                    task,
                    reason: words(drop_body.reason)?,
                })
            }
            ActionPath::Clean => {
                let clean: CleanBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::Clean {
                    dry_run: clean.dry_run,
                    gc: clean.gc,
                })
            }
            ActionPath::Reap => {
                let reap: ReapBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::Reap {
                    dry_run: reap.dry_run,
                })
            }
            ActionPath::Park => {
                let park: ParkBody = serde_json::from_slice(body).map_err(bad)?;
                if let Some(seconds) = park.deadline_s
                    && !(PARK_DEADLINE_MIN..=PARK_DEADLINE_MAX).contains(&seconds)
                {
                    return Err(BadBody(format!(
                        "`deadline_s` is between {PARK_DEADLINE_MIN} and {PARK_DEADLINE_MAX} seconds"
                    )));
                }
                Ok(Self::Park {
                    deadline_s: park.deadline_s,
                })
            }
            ActionPath::Resume => {
                let _empty: EmptyBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::Resume)
            }
            ActionPath::Night => {
                let night: NightBody = serde_json::from_slice(body).map_err(bad)?;
                let mode = NightSwitch::parse(&night.mode)
                    .ok_or_else(|| BadBody("`mode` is `on` or `off`".to_owned()))?;
                Ok(Self::Night { mode })
            }
        }
    }

    /// The action's name in the [`super::dash_write::EVENT_DASH_WRITE`] event: a dry run and a force-close have names of
    /// their own, so the log tells them from the real thing.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Answer { .. } => "answer",
            Self::Close { force: false, .. } => "close",
            Self::Close { force: true, .. } => "force-close",
            Self::Drop { .. } => "drop",
            Self::Clean { dry_run: true, .. } => "clean-dry-run",
            Self::Clean { dry_run: false, .. } => "clean",
            Self::Reap { dry_run: true } => "reap-dry-run",
            Self::Reap { dry_run: false } => "reap",
            Self::Park { .. } => "park",
            Self::Resume => "resume",
            Self::Night { mode } => match mode {
                NightSwitch::On => "night-on",
                NightSwitch::Off => "night-off",
            },
        }
    }

    /// The task the action names, for the event's `task`.
    #[must_use]
    pub const fn task(&self) -> Option<i64> {
        match self {
            Self::Close { task, .. } | Self::Drop { task, .. } => Some(*task),
            Self::Answer { .. }
            | Self::Clean { .. }
            | Self::Reap { .. }
            | Self::Park { .. }
            | Self::Resume
            | Self::Night { .. } => None,
        }
    }

    /// Whether the action acts outside the store (a close, a worktree removal, a process ended or listed, a park or
    /// resume started), so it is refused over a sandbox home. Only the night switch stays in the store. Pure.
    #[must_use]
    pub const fn spawns(&self) -> bool {
        !matches!(self, Self::Night { .. })
    }
}

/// Starts a detached process and returns its id: the system's in the server, a fake in tests.
pub trait Detach: std::fmt::Debug {
    /// Starts `command` detached from the caller.
    ///
    /// # Errors
    ///
    /// Fails when the process does not start.
    fn detach(&self, command: &mut Command) -> Result<u32>;
}

/// Starts processes detached through [`headwork_adapters::proc::spawn_detached`].
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemDetach;

impl Detach for SystemDetach {
    fn detach(&self, command: &mut Command) -> Result<u32> {
        Ok(headwork_adapters::proc::spawn_detached(command)?.0)
    }
}

/// What an action answers: its status, its body as JSON, and the failures after it ran that turn a 200 into a 500 or
/// ride along it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Acted {
    /// The body.
    pub body: serde_json::Value,
    /// What went wrong after the action ran, each answered as part of a 500 `error`.
    pub problems: Vec<String>,
    /// What went wrong elsewhere, a `warning` beside a 200.
    pub warnings: Vec<String>,
}

impl Acted {
    fn of(value: &impl Serialize) -> Result<Self> {
        Ok(Self {
            body: serde_json::to_value(value)?,
            problems: Vec::new(),
            warnings: Vec::new(),
        })
    }

    /// The queue pump after a task action: a pane it could not open, or the pump failing, is a warning, since the
    /// action itself was done.
    fn pumped(mut self, pumped: Result<Vec<Pumped>>) -> Self {
        match pumped {
            Ok(queue) => {
                for started in queue {
                    if let Outcome::Failed { error } = started.outcome {
                        self.warnings.push(format!(
                            "{}: queued task's pane could not be opened: {error}",
                            started.name
                        ));
                    }
                }
            }
            Err(error) => self
                .warnings
                .push(format!("the queue did not run: {error:#}")),
        }
        self
    }
}

/// Runs `action` with `env` (actor user): the op, then for a task action the queue pump.
///
/// # Errors
///
/// Fails with the op's typed [`Refusal`] when it refuses (409), or with the store's, host's or disk's error (500).
pub fn act(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    detach: &dyn Detach,
    action: &Action,
) -> Result<Acted> {
    if action.spawns() {
        super::sandbox::refuse_outside(env.home, &format!("the dashboard's {}", action.name()))?;
    }
    match action {
        Action::Answer { ask, choice } => {
            let report = super::answer::answer(store, env, AskId(*ask), choice)?;
            Ok(Acted::of(&report)?.pumped(pump(store, env, git)))
        }
        Action::Close { task, force } => {
            let id = TaskId(*task);
            let report = if *force {
                super::close::close_forced(store, env, git, id)?
            } else {
                super::close::close(store, env, id, None)?
            };
            let mut acted = Acted::of(&report)?;
            if let Err(error) = super::prs::refresh_dependencies(store, env, git) {
                acted
                    .warnings
                    .push(format!("dependencies were not refreshed: {error:#}"));
            }
            Ok(acted.pumped(pump(store, env, git)))
        }
        Action::Drop { task, reason } => {
            let body = drop_task(store, env, TaskId(*task), reason.as_deref())?;
            Ok(Acted::of(&body)?.pumped(pump(store, env, git)))
        }
        Action::Clean { dry_run, gc } => {
            let report = clean::clean(
                store,
                env,
                CleanOptions {
                    dry_run: *dry_run,
                    gc: *gc,
                },
            )?;
            let mut acted = Acted::of(&report)?;
            if report.failed() {
                acted
                    .problems
                    .push("a removal or `git gc` failed: see the report".to_owned());
            }
            Ok(acted)
        }
        Action::Reap { dry_run } => {
            let report = reap::reap(store, env, ReapOptions { dry_run: *dry_run })?;
            let mut acted = Acted::of(&report)?;
            if report.failed() {
                acted
                    .problems
                    .push("a process could not be ended: see the report".to_owned());
            }
            Ok(acted)
        }
        Action::Park { deadline_s } => park(store, env, detach, *deadline_s),
        Action::Resume => {
            if store.machine_mode()? == MachineMode::Parking {
                return Err(Refusal::wrong_state(
                    "a park is still running: resume once it has finished",
                )
                .into());
            }
            started(store, env, detach, "resume", &serde_json::json!({}))
        }
        Action::Night { mode } => {
            Acted::of(&super::night::set(store, env.config, env.actor, *mode)?)
        }
    }
}

/// Drops a task and its parts, records the user's reason, and closes it: `{close, parts, dropped}`.
fn drop_task(
    store: &mut Store,
    env: &Env<'_>,
    id: TaskId,
    reason: Option<&str>,
) -> Result<serde_json::Value> {
    let parts = store.parts(id)?;
    let dropped = store.drop_task(id, env.actor)?;
    store.append_event(
        env.actor,
        Some(id),
        None,
        "drop-reason",
        &serde_json::json!({ "user_words": reason.unwrap_or("dropped from the dashboard") }),
    )?;
    let report = super::close::close(store, env, id, None)?;
    let names = |ids: &[TaskId]| -> Result<Vec<String>> {
        ids.iter()
            .map(|part| Ok(store.task(*part)?.name.to_string()))
            .collect()
    };
    Ok(serde_json::json!({
        "close": report,
        "parts": names(&parts)?,
        "dropped": names(&dropped)?,
    }))
}

/// Starts a park when the machine is `normal`.
fn park(
    store: &Store,
    env: &Env<'_>,
    detach: &dyn Detach,
    deadline_s: Option<u64>,
) -> Result<Acted> {
    let mode = store.machine_mode()?;
    if mode != MachineMode::Normal {
        return Err(Refusal::wrong_state(format!(
            "the machine is {mode}: a park starts only from normal"
        ))
        .into());
    }
    let args = deadline_s.map_or_else(
        || serde_json::json!({}),
        |seconds| serde_json::json!({ "deadline_s": seconds }),
    );
    started(store, env, detach, "park", &args)
}

/// Starts the detached `headwork park` or `headwork resume` and logs [`EVENT_DETACHED`].
fn started(
    store: &Store,
    env: &Env<'_>,
    detach: &dyn Detach,
    command: &'static str,
    args: &serde_json::Value,
) -> Result<Acted> {
    let mut process = super::mcp::detached_command(env.exe, env.home.root(), command, args);
    let pid = detach.detach(&mut process)?;
    store.append_event(
        env.actor,
        None,
        None,
        EVENT_DETACHED,
        &serde_json::json!({ "command": command, "pid": pid, "via": "dashboard" }),
    )?;
    Acted::of(&serde_json::json!({ "started": command, "pid": pid }))
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests fail loudly on a bad fixture")]
mod tests {
    use super::*;

    #[expect(
        clippy::unnecessary_wraps,
        reason = "the parser takes a fallible check, as the server's is"
    )]
    fn words(text: Option<String>) -> Result<Option<String>, BadBody> {
        Ok(text
            .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|text| !text.is_empty()))
    }

    #[test]
    fn paths_name_the_actions_and_nothing_else() {
        let table = [
            ("/api/asks/3/answer", Some(ActionPath::Answer { ask: 3 })),
            ("/api/tasks/7/close", Some(ActionPath::Close { task: 7 })),
            ("/api/tasks/7/drop", Some(ActionPath::Drop { task: 7 })),
            ("/api/clean", Some(ActionPath::Clean)),
            ("/api/reap", Some(ActionPath::Reap)),
            ("/api/park", Some(ActionPath::Park)),
            ("/api/resume", Some(ActionPath::Resume)),
            ("/api/night", Some(ActionPath::Night)),
            ("/api/tasks/7/cancel", None),
            ("/api/tasks/0/close", None),
            ("/api/tasks/-1/close", None),
            ("/api/tasks/7/close/x", None),
            ("/api/asks/0/answer", None),
            ("/api/asks/3", None),
            ("/api/asks/3/answer?x=1", None),
            ("/api/clean/", None),
            ("/api/park?x=1", None),
        ];
        for (path, expected) in table {
            assert_eq!(ActionPath::of(path), expected, "{path}");
        }
    }

    #[test]
    fn bodies_parse_strictly() {
        let parse = |path, body: &str| Action::parse(path, body.as_bytes(), words);
        assert!(
            parse(ActionPath::Clean, "{}")
                .unwrap_err()
                .0
                .contains("dry_run"),
            "clean needs dry_run named"
        );
        assert!(parse(ActionPath::Reap, "{}").is_err(), "reap needs dry_run");
        assert_eq!(
            parse(ActionPath::Clean, r#"{"dry_run":false,"gc":true}"#).unwrap(),
            Action::Clean {
                dry_run: false,
                gc: true
            },
            "clean applies"
        );
        assert_eq!(
            parse(ActionPath::Close { task: 4 }, "{}").unwrap(),
            Action::Close {
                task: 4,
                force: false
            },
            "close defaults to no force"
        );
        assert!(
            parse(ActionPath::Close { task: 4 }, r#"{"force":true,"x":1}"#).is_err(),
            "unknown fields are refused"
        );
        assert!(
            parse(ActionPath::Answer { ask: 2 }, r#"{"choice":"  "}"#).is_err(),
            "a blank choice is refused"
        );
        assert_eq!(
            parse(ActionPath::Answer { ask: 2 }, r#"{"choice":" Keep  it "}"#).unwrap(),
            Action::Answer {
                ask: 2,
                choice: "Keep it".to_owned()
            },
            "a choice is folded to one line"
        );
        assert!(
            parse(ActionPath::Night, r#"{"mode":"auto"}"#).is_err(),
            "night is on or off"
        );
        assert!(
            parse(ActionPath::Park, r#"{"deadline_s":5}"#).is_err(),
            "a park deadline below the floor is refused"
        );
        assert_eq!(
            parse(ActionPath::Park, r#"{"deadline_s":120}"#).unwrap(),
            Action::Park {
                deadline_s: Some(120)
            },
            "a park deadline in range is kept"
        );
        assert!(
            parse(ActionPath::Resume, r#"{"x":1}"#).is_err(),
            "resume takes no fields"
        );
    }

    #[test]
    fn names_tell_a_dry_run_and_a_force_from_the_real_thing() {
        assert_eq!(
            Action::Clean {
                dry_run: true,
                gc: false
            }
            .name(),
            "clean-dry-run",
            "dry clean"
        );
        assert_eq!(Action::Reap { dry_run: false }.name(), "reap", "reap");
        assert_eq!(
            Action::Close {
                task: 1,
                force: true
            }
            .name(),
            "force-close",
            "force"
        );
        assert!(
            !Action::Night {
                mode: NightSwitch::On
            }
            .spawns(),
            "night stays in the store"
        );
        assert!(
            Action::Reap { dry_run: true }.spawns(),
            "a reap reads the machine"
        );
    }
}
