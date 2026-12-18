//! Restarts the desks and consoles an install left on an older build (docs/hot-reload.md).
//!
//! A desk or console records a [`EVENT_BUILD`] event when it starts, like a task. Its MCP server follows a new build
//! by itself, but its rules, plugin files and launcher stay old until a new session. Once it is quiet, the tick
//! restarts it in place: detached, conversation continued, title kept.

use anyhow::Result;
use headwork_core::Role;
use headwork_store::Store;
use serde_json::{Value, json};

use super::Env;
use super::console::live_sessions;
use super::control::{Verb, detached_args};
use super::install::Stamp;
use super::reload::{EVENT_BUILD, Freshness, classify};
use super::update::UpdateStarter;

/// The event a restart of a stale desk or console leaves: `session`, `title`, `from`, `to` (the installed stamp), `at_ms`.
pub const EVENT_DESK_RESTART: &str = "desk-restart";

/// Seconds a session must have had no hook before it counts as quiet.
pub const QUIET_S: u64 = 300;

/// Seconds without a hook after which a turn with no stop counts as over: an interrupted turn fires no `Stop`, and a session
/// that was mid-conversation at the install has no stop event yet.
pub const TURN_STALE_S: u64 = 3600;

/// Milliseconds a started restart gets to take effect before it counts as failed.
pub const RESTART_GRACE_MS: u64 = 180_000;

/// What the stage did about one session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// A detached restart was started.
    Started {
        /// The session id.
        session: String,
    },
    /// The restart did not start or did not take effect; it is not tried again for this installed build.
    Failed {
        /// The session id.
        session: String,
        /// What went wrong, naming the session.
        message: String,
    },
}

fn text(value: Option<&Value>, key: &str) -> Option<String> {
    value?.get(key)?.as_str().map(str::to_owned)
}

/// Restarts every live desk and console whose newest build is not the installed one and which is quiet.
///
/// Quiet: the last turn ended in a stop (or none began), no hook came for [`QUIET_S`] seconds and no ask of the session is
/// open. A restart that was started for the installed build and has not taken effect after [`RESTART_GRACE_MS`] is
/// reported as failed and not tried again.
///
/// # Errors
///
/// Fails when the store fails.
pub fn restart_stale(
    store: &mut Store,
    env: &Env<'_>,
    starter: &dyn UpdateStarter,
    now_ms: u64,
) -> Result<Vec<Outcome>> {
    let mut outcomes = Vec::new();
    for role in [Role::Desk, Role::Console] {
        for row in live_sessions(store, role)? {
            let build = store.session_event(&row.id, EVENT_BUILD)?;
            let fresh = classify(&[(row.rc_name.clone(), build.clone())], |exe| {
                Stamp::of(exe).ok()
            });
            if fresh.iter().all(|one| one.freshness == Freshness::Current) {
                continue;
            }
            let program =
                text(build.as_ref(), "exe").map_or_else(|| env.exe.to_path_buf(), Into::into);
            let Ok(installed) = Stamp::of(&program) else {
                continue;
            };
            let to = installed.to_string();
            let from = text(build.as_ref(), "stamp");
            let prior = store.session_event(&row.id, EVENT_DESK_RESTART)?;
            if text(prior.as_ref(), "to").as_deref() == Some(to.as_str()) {
                let at_ms = prior
                    .as_ref()
                    .and_then(|data| data.get("at_ms"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                if now_ms.saturating_sub(at_ms) >= RESTART_GRACE_MS {
                    let why = text(prior.as_ref(), "error")
                        .unwrap_or_else(|| "it still runs the older build".to_owned());
                    outcomes.push(Outcome::Failed {
                        session: row.id.clone(),
                        message: format!(
                            "the restart of {} onto the installed build did not work: {why}; it is not tried again for this build",
                            row.rc_name
                        ),
                    });
                }
                continue;
            }
            if store.ask_open(&row.id, None)? {
                continue;
            }
            let clock = store.session_clock(&row.id)?;
            let silent_s = clock.idle_age_s.unwrap_or(clock.started_age_s);
            let silence_needed = if store.turn_open(&row.id)? {
                TURN_STALE_S
            } else {
                QUIET_S
            };
            if silent_s < silence_needed {
                continue;
            }
            let args = detached_args(role, &row.id, Verb::Restart { fresh: false });
            let result = starter.start(&args);
            let outcome = match &result {
                Ok(done) => json!({ "pid": done.pid }),
                Err(error) => json!({ "error": format!("{error:#}") }),
            };
            store.append_event(
                env.actor,
                None,
                Some(&row.id),
                EVENT_DESK_RESTART,
                &json!({
                    "session": row.id,
                    "title": row.rc_name,
                    "role": role.as_str(),
                    "from": from,
                    "to": to,
                    "at_ms": now_ms,
                    "pid": outcome.get("pid"),
                    "error": outcome.get("error"),
                }),
            )?;
            outcomes.push(match result {
                Ok(_) => Outcome::Started { session: row.id },
                Err(error) => Outcome::Failed {
                    message: format!("the restart of {} did not start: {error:#}", row.rc_name),
                    session: row.id,
                },
            });
        }
    }
    Ok(outcomes)
}
