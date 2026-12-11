//! The dashboard's task and machine actions (`docs/dashboard.md`, section 8c).
//!
//! These are the operations the dashboard runs, each a `POST` route behind the admission, write lock and
//! [`super::dash_write::EVENT_DASH_WRITE`] event of section 8a, each calling the op the CLI calls, as the user.
//!
//! An ask the tick raised is answered by one of its options ([`super::answer::answer`]); a task is closed, force-closed
//! ([`super::close::close`], [`super::close::close_forced`]) or dropped with its parts and closed; `clean` and `reap` run
//! as a dry run or for real, the dry run being what the page lists in its confirm; `park` and `resume` start the same
//! detached `headwork park` or `headwork resume` the dashboard starts, so the write lock is never held for the
//! minutes a park waits; the process begins the park itself, as `headwork park` does. In either mode Park refuses while
//! a park runs or is starting ([`super::park_lock::running`]); from `parking` with none, it carries the stalled park on with a new
//! deadline. Every refusal of an op is a typed [`super::refusal::Refusal`], answered 409.

use anyhow::{Context, Result};
use headwork_adapters::git::GitHost;
use headwork_core::vocabulary::{park_refusal, resume_refusal};
use headwork_core::{MachineMode, Role};
use headwork_store::{AskId, Store, TaskId};
use serde::{Deserialize, Serialize};

use super::Env;
use super::clean::{self, CleanOptions};
use super::detached::{self, Detach};
use super::park::ParkOptions;
use super::park_lock;
use super::reap::{self, ReapOptions};
use super::refusal::Refusal;
use super::spawn::{Outcome, Pumped, pump};

/// The shortest park deadline the dashboard takes, in seconds.
pub const PARK_DEADLINE_MIN: u64 = 30;

/// The longest park deadline the dashboard takes, in seconds.
pub const PARK_DEADLINE_MAX: u64 = 3600;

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
    /// `POST /api/console`: open a console, or focus one.
    Console,
    /// `POST /api/desk`: open a desk, or focus one.
    Desk,
    /// `POST /api/dispatch/pause`.
    DispatchPause,
    /// `POST /api/dispatch/resume`.
    DispatchResume,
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
            "/api/console" => return Some(Self::Console),
            "/api/desk" => return Some(Self::Desk),
            "/api/dispatch/pause" => return Some(Self::DispatchPause),
            "/api/dispatch/resume" => return Some(Self::DispatchResume),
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

impl ActionPath {
    /// The action's place in [`Self::ALL`]. The match names every variant, so a new action does not compile until it has
    /// one. The test of `ALL` checks that each entry stands at its ordinal, which catches a clash or a gap; it cannot see a
    /// variant left out of `ALL` with the ordinal `COUNT`, so a new action also goes into `ALL` and raises `COUNT`.
    /// Pure.
    #[must_use]
    pub const fn ordinal(self) -> usize {
        match self {
            Self::Answer { .. } => 0,
            Self::Close { .. } => 1,
            Self::Drop { .. } => 2,
            Self::Clean => 3,
            Self::Reap => 4,
            Self::Park => 5,
            Self::Resume => 6,
            Self::Console => 7,
            Self::DispatchPause => 8,
            Self::DispatchResume => 9,
            Self::Desk => 10,
        }
    }

    /// How many actions there are: one more than the largest [`Self::ordinal`].
    pub const COUNT: usize = 11;

    /// One action of every kind, at the place of its [`Self::ordinal`].
    pub const ALL: [Self; Self::COUNT] = [
        Self::Answer { ask: 1 },
        Self::Close { task: 1 },
        Self::Drop { task: 1 },
        Self::Clean,
        Self::Reap,
        Self::Park,
        Self::Resume,
        Self::Console,
        Self::DispatchPause,
        Self::DispatchResume,
        Self::Desk,
    ];

    /// The URL path that names this action. The match names every variant, so a new one does not compile until it has
    /// its path. Pure.
    #[must_use]
    pub fn sample(self) -> String {
        match self {
            Self::Answer { ask } => format!("/api/asks/{ask}/answer"),
            Self::Close { task } => format!("/api/tasks/{task}/close"),
            Self::Drop { task } => format!("/api/tasks/{task}/drop"),
            Self::Clean => "/api/clean".to_owned(),
            Self::Reap => "/api/reap".to_owned(),
            Self::Park => "/api/park".to_owned(),
            Self::Resume => "/api/resume".to_owned(),
            Self::Console => "/api/console".to_owned(),
            Self::Desk => "/api/desk".to_owned(),
            Self::DispatchPause => "/api/dispatch/pause".to_owned(),
            Self::DispatchResume => "/api/dispatch/resume".to_owned(),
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
    /// Open a console in the host, or focus one (`headwork console`): the newest live one, the live one `session` names, or
    /// with `new` another one, in `project`'s main checkout when given.
    Console {
        /// Start another console even while one runs.
        new: bool,
        /// The project whose main checkout the console runs in.
        project: Option<String>,
        /// The live console to focus instead of the newest.
        session: Option<String>,
    },
    /// Open a desk in the host, or focus one (`headwork desk`), as [`Action::Console`] does for a console.
    Desk {
        /// Start another desk even while one runs.
        new: bool,
        /// The project whose main checkout the desk runs in.
        project: Option<String>,
        /// The live desk to focus instead of the newest.
        session: Option<String>,
    },
    /// Pause dispatch.
    DispatchPause {
        /// Why, shown wherever the pause is.
        note: Option<String>,
    },
    /// Resume dispatch and run the queue and the runners once.
    DispatchResume,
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
struct PauseBody {
    #[serde(default)]
    note: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyBody {}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ConsoleBody {
    #[serde(default)]
    new: bool,
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    session: Option<String>,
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
            ActionPath::Console => {
                let console: ConsoleBody = serde_json::from_slice(body).map_err(bad)?;
                let project = words(console.project)?;
                let session = words(console.session)?;
                if session.is_some() && (console.new || project.is_some()) {
                    return Err(BadBody(
                        "`session` focuses a live console and excludes `new` and `project`"
                            .to_owned(),
                    ));
                }
                Ok(Self::Console {
                    new: console.new,
                    project,
                    session,
                })
            }
            ActionPath::Desk => {
                let desk: ConsoleBody = serde_json::from_slice(body).map_err(bad)?;
                let project = words(desk.project)?;
                let session = words(desk.session)?;
                if session.is_some() && (desk.new || project.is_some()) {
                    return Err(BadBody(
                        "`session` focuses a live desk and excludes `new` and `project`".to_owned(),
                    ));
                }
                Ok(Self::Desk {
                    new: desk.new,
                    project,
                    session,
                })
            }
            ActionPath::DispatchPause => {
                let pause: PauseBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::DispatchPause {
                    note: words(pause.note)?,
                })
            }
            ActionPath::DispatchResume => {
                let _empty: EmptyBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::DispatchResume)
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
            Self::Console { .. } => "console",
            Self::Desk { .. } => "desk",
            Self::DispatchPause { .. } => "dispatch-pause",
            Self::DispatchResume => "dispatch-resume",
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
            | Self::Console { .. }
            | Self::Desk { .. }
            | Self::DispatchPause { .. }
            | Self::DispatchResume => None,
        }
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
    pub(super) fn of(value: &impl Serialize) -> Result<Self> {
        Ok(Self {
            body: serde_json::to_value(value)?,
            problems: Vec::new(),
            warnings: Vec::new(),
        })
    }

    /// A report that says something failed: a problem (500) for a real run, a warning beside a 200 for a dry run, which
    /// only lists what a real run would do and must stay readable to be confirmed.
    fn failure(&mut self, dry_run: bool, text: &str) {
        let list = if dry_run {
            &mut self.warnings
        } else {
            &mut self.problems
        };
        list.push(text.to_owned());
    }

    /// The queue pump after a task action: a pane it could not open, or the pump failing, is a warning, since the
    /// action itself was done.
    pub(super) fn pumped(mut self, pumped: Result<Vec<Pumped>>) -> Self {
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
    super::sandbox::refuse_outside(env.home, &format!("the dashboard's {}", action.name()))?;
    match action {
        Action::Answer { ask, choice } => {
            let report = super::answer::answer(store, env, AskId(*ask), choice)?;
            Ok(Acted::of(&report)?.pumped(pump(store, env)))
        }
        Action::Close { task, force } => {
            let id = TaskId(*task);
            let report = if *force {
                super::close::close_forced(store, env, git, id, None)?
            } else {
                super::close::close(store, env, id, None)?
            };
            let mut acted = Acted::of(&report)?;
            if let Err(error) = super::prs::refresh_dependencies(store, env, git) {
                acted
                    .warnings
                    .push(format!("dependencies were not refreshed: {error:#}"));
            }
            Ok(acted.pumped(pump(store, env)))
        }
        Action::Drop { task, reason } => {
            let words = reason.as_deref().unwrap_or("dropped from the dashboard");
            let report = super::close::drop_and_close(store, env, TaskId(*task), words)?;
            Ok(Acted::of(&report)?.pumped(pump(store, env)))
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
                acted.failure(
                    *dry_run,
                    "a project could not be read or a removal or `git gc` failed: see the report",
                );
            }
            Ok(acted)
        }
        Action::Reap { dry_run } => {
            let report = reap::reap(store, env, ReapOptions { dry_run: *dry_run })?;
            let mut acted = Acted::of(&report)?;
            if report.failed() {
                acted.failure(*dry_run, "a process could not be ended: see the report");
            }
            Ok(acted)
        }
        Action::Park { deadline_s } => park(store, env, detach, *deadline_s),
        Action::DispatchPause { note } => {
            let text = super::dispatch::pause(store, note.as_deref(), env.actor)?;
            Ok(Acted::of(
                &serde_json::json!({ "dispatch": store.dispatch()?, "text": text }),
            )?)
        }
        Action::DispatchResume => {
            let resumed = super::dispatch::resume(store, env)?;
            Ok(Acted::of(
                &serde_json::json!({ "dispatch": store.dispatch()?, "text": resumed.text }),
            )?
            .pumped(Ok(resumed.pumped)))
        }
        Action::Resume => {
            if let Some(why) = resume_refusal(store.machine_mode()?) {
                return Err(Refusal::wrong_state(why).into());
            }
            started(store, env, detach, "resume", &serde_json::json!({}))
        }
        Action::Console {
            new,
            project,
            session,
        } => open_session(
            store,
            env,
            Role::Console,
            *new,
            project.as_deref(),
            session.as_deref(),
        ),
        Action::Desk {
            new,
            project,
            session,
        } => open_session(
            store,
            env,
            Role::Desk,
            *new,
            project.as_deref(),
            session.as_deref(),
        ),
    }
}

/// Opens a console or a desk in the host, or focuses one: the live session `session` names, else the newest, else a new one
/// (always a new one with `new`), with the model and effort of `[console]` or `[desk]`.
fn open_session(
    store: &mut Store,
    env: &Env<'_>,
    role: Role,
    new: bool,
    project: Option<&str>,
    session: Option<&str>,
) -> Result<Acted> {
    let opened = if let Some(session) = session {
        super::console::focus_session_of(store, env.host, role, session)?
    } else {
        let defaults = match role {
            Role::Desk => super::console::ConsoleStart::desk_from_config(&env.config.desk),
            Role::Console | Role::Worker => {
                super::console::ConsoleStart::from_config(&env.config.console)
            }
        };
        super::console::open(
            env.home,
            store,
            env.host,
            env.exe,
            &super::console::ConsoleStart {
                new,
                project: project.map(ToOwned::to_owned),
                ..defaults
            },
        )?
    };
    Acted::of(&opened)
}

/// Starts a park, or carries a stalled one on. Stricter than the op: [`super::park::park`] carries on any `parking`
/// machine whose `park.lock` it gets, but the dashboard starts a process only when no park runs or is starting
/// ([`park_lock::running`]: a live process holds that lock, or a park was started within the grace), and refuses with a
/// 409 when one does.
///
/// From `normal` it only starts the detached `headwork park`, which takes the lock and begins the park itself (the
/// store's compare-and-set from `normal`), as `headwork park` by hand does; the start marker makes a second click a 409
/// until the process holds the lock. A process that dies before it begins leaves the machine `normal`, so nothing is
/// taken back. From a stalled `parking` it moves the deadline and starts a process that carries the park on. Two
/// processes that race for the lock end with the second refusing.
fn park(
    store: &mut Store,
    env: &Env<'_>,
    detach: &dyn Detach,
    deadline_s: Option<u64>,
) -> Result<Acted> {
    let mode = store.machine_mode()?;
    if let Some(why) = park_refusal(mode) {
        return Err(Refusal::wrong_state(why).into());
    }
    if park_lock::running(env.home.root())? {
        return Err(
            Refusal::wrong_state("a park is running or starting: wait for it to finish").into(),
        );
    }
    let seconds = deadline_s.unwrap_or_else(|| ParkOptions::default().deadline.as_secs());
    let args = serde_json::json!({ "deadline_s": seconds });
    if mode == MachineMode::Normal {
        return started(store, env, detach, "park", &args);
    }
    let record = store
        .current_park()?
        .context("the machine is parking but no park is recorded")?;
    store.extend_park(record.id, seconds)?;
    started(store, env, detach, "park", &args)
}

/// Starts the detached `headwork park` or `headwork resume`: `{started, pid, log}`.
fn started(
    store: &Store,
    env: &Env<'_>,
    detach: &dyn Detach,
    command: &'static str,
    args: &serde_json::Value,
) -> Result<Acted> {
    let started = detached::start(store, env, detach, command, args, Some("dashboard"))?;
    let mut acted = Acted::of(&started)?;
    acted.warnings.extend(started.warning);
    Ok(acted)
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
            ("/api/dispatch/pause", Some(ActionPath::DispatchPause)),
            ("/api/dispatch/resume", Some(ActionPath::DispatchResume)),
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
    fn the_list_of_actions_holds_every_action_once_at_its_ordinal() {
        for (place, action) in ActionPath::ALL.into_iter().enumerate() {
            assert_eq!(action.ordinal(), place, "{action:?} stands at its ordinal");
        }
        assert_eq!(
            ActionPath::ALL.len(),
            ActionPath::COUNT,
            "the count matches the list"
        );
    }

    #[test]
    fn every_listed_action_has_a_path_that_names_it() {
        for path in ActionPath::ALL {
            assert_eq!(ActionPath::of(&path.sample()), Some(path), "{path:?}");
        }
    }

    fn console(body: &str) -> Result<Action, BadBody> {
        Action::parse(ActionPath::Console, body.as_bytes(), words)
    }

    #[test]
    fn the_console_body_carries_new_project_and_session() {
        assert_eq!(
            console("{}").unwrap(),
            Action::Console {
                new: false,
                project: None,
                session: None
            }
        );
        assert_eq!(
            console(r#"{"new":true,"project":"  demo  "}"#).unwrap(),
            Action::Console {
                new: true,
                project: Some("demo".to_owned()),
                session: None
            }
        );
        assert_eq!(
            console(r#"{"session":"s-1","project":""}"#).unwrap(),
            Action::Console {
                new: false,
                project: None,
                session: Some("s-1".to_owned())
            }
        );
    }

    #[test]
    fn the_console_body_refuses_a_session_with_new_or_a_project_and_unknown_fields() {
        for body in [
            r#"{"new":true,"session":"s-1"}"#,
            r#"{"project":"demo","session":"s-1"}"#,
            r#"{"x":1}"#,
        ] {
            assert!(console(body).is_err(), "{body}");
        }
    }

    fn acted() -> Acted {
        Acted::of(&serde_json::json!({})).unwrap()
    }

    #[test]
    fn a_pump_that_fails_or_whose_pane_fails_is_a_warning_and_never_a_problem() {
        let failed = acted().pumped(Err(anyhow::anyhow!("store gone")));
        assert!(failed.problems.is_empty(), "{failed:?}");
        assert_eq!(failed.warnings.len(), 1, "{failed:?}");
        assert!(failed.warnings[0].contains("store gone"), "{failed:?}");
        let pane = acted().pumped(Ok(vec![Pumped {
            name: "demo-next".to_owned(),
            outcome: Outcome::Failed {
                error: "no pane".to_owned(),
            },
        }]));
        assert!(pane.problems.is_empty(), "{pane:?}");
        assert_eq!(pane.warnings.len(), 1, "{pane:?}");
        assert!(pane.warnings[0].contains("demo-next"), "{pane:?}");
        let quiet = acted().pumped(Ok(Vec::new()));
        assert!(
            quiet.warnings.is_empty() && quiet.problems.is_empty(),
            "{quiet:?}"
        );
    }

    #[test]
    fn a_failed_dry_run_is_a_warning_and_a_failed_real_run_a_problem() {
        let mut dry = acted();
        dry.failure(true, "x");
        assert_eq!((dry.problems.len(), dry.warnings.len()), (0, 1), "{dry:?}");
        let mut real = acted();
        real.failure(false, "x");
        assert_eq!(
            (real.problems.len(), real.warnings.len()),
            (1, 0),
            "{real:?}"
        );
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
    }
}
