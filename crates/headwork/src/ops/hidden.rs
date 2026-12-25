//! What headwork tells about a host session it cannot reach, for the tick's finding and `doctor`.

use headwork_adapters::host::UnreachableSession;
use headwork_store::LivePlace;
use serde::Serialize;

/// One hidden session with the live headwork sessions recorded in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct HiddenSession {
    /// The session's name, or its socket id when the name is unknown.
    session: String,
    /// The name the host lists it under.
    listed: String,
    /// The live desk, console and task sessions recorded in a session of this name.
    rows: Vec<String>,
    /// Whether a reachable session shares the name, so the rows may sit in either.
    shares_name: bool,
    /// The command that ends it from an administrator terminal.
    command: String,
}

impl HiddenSession {
    pub(super) fn of(session: &UnreachableSession, places: &[LivePlace]) -> Self {
        let rows = places
            .iter()
            .filter(|place| {
                [&place.workspace, &place.surface]
                    .into_iter()
                    .flatten()
                    .any(|at| session.holds(at))
            })
            .map(|place| place.name.clone())
            .collect();
        Self {
            session: session.name().to_owned(),
            listed: session.listed.clone(),
            rows,
            shares_name: session.shares_name,
            command: session.command.clone(),
        }
    }

    /// One line naming the session, what is recorded in it and why it is hidden.
    pub(super) fn what(&self) -> String {
        let listed = if self.listed == self.session {
            if self.listed.len() == 12 && self.listed.chars().all(|c| c.is_ascii_hexdigit()) {
                " (its name cannot be read)".to_owned()
            } else {
                String::new()
            }
        } else {
            format!(" (listed as `{}`)", self.listed)
        };
        let rows = if self.rows.is_empty() {
            "no live session is recorded in it".to_owned()
        } else if self.shares_name {
            format!(
                "recorded in it or in the reachable session of the same name: {}",
                self.rows.join(", ")
            )
        } else {
            format!("recorded in it: {}", self.rows.join(", "))
        };
        format!(
            "the Zellij session `{}`{listed} was started from an administrator console and cannot be reached; {rows}",
            self.session
        )
    }

    /// How to end it.
    pub(super) fn fix(&self) -> String {
        format!(
            "from an administrator terminal run `{}`; what runs in it ends with it",
            self.command
        )
    }

    pub(super) fn notice(&self) -> String {
        format!("{}. To end it, {}.", self.what(), self.fix())
    }
}
