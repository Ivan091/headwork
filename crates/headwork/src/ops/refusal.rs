//! The typed refusal of a backlog op: the caller asked for something the op will not do.

use std::fmt;

/// Why an op refused, so the dashboard answers a status by kind and an error of no known kind as a server fault.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusalKind {
    /// The item, task or project asked for does not exist.
    NotFound,
    /// The item is in a state the verb does not act on.
    WrongState,
    /// A rule refuses the verb for this actor or in this setting.
    Guard,
    /// The request itself is malformed.
    BadInput,
}

impl RefusalKind {
    /// The HTTP status of a refusal of this kind.
    #[must_use]
    pub const fn status(self) -> u16 {
        match self {
            Self::NotFound | Self::WrongState | Self::Guard | Self::BadInput => 409,
        }
    }
}

/// An op's refusal: its kind and the message the user reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    kind: RefusalKind,
    message: String,
}

impl Refusal {
    /// A refusal of `kind` saying `message`.
    #[must_use]
    pub fn new(kind: RefusalKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    /// The thing asked for does not exist.
    #[must_use]
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(RefusalKind::NotFound, message)
    }

    /// The item is in the wrong state for the verb.
    #[must_use]
    pub fn wrong_state(message: impl Into<String>) -> Self {
        Self::new(RefusalKind::WrongState, message)
    }

    /// A rule refuses the verb.
    #[must_use]
    pub fn guard(message: impl Into<String>) -> Self {
        Self::new(RefusalKind::Guard, message)
    }

    /// A verb only the user runs, refused to a caller that acts as a worker.
    ///
    /// A caller that carries a session id (`HEADWORK_SESSION`) is named, so a user typing in a session's shell learns
    /// why the shell counts as that worker and where to run the verb instead.
    #[must_use]
    pub fn user_only(verb: &str, session: Option<&str>) -> Self {
        let message = session.map_or_else(
            || format!("a worker does not {verb}: ask the user"),
            |id| {
                format!(
                    "this shell carries session `{id}` (the environment variable HEADWORK_SESSION), so it acts as that \
                     worker, and a worker does not {verb}: the user runs it from a plain terminal that does not carry \
                     HEADWORK_SESSION, or from the dashboard if it offers it"
                )
            },
        );
        Self::guard(message)
    }

    /// The request is malformed.
    #[must_use]
    pub fn bad_input(message: impl Into<String>) -> Self {
        Self::new(RefusalKind::BadInput, message)
    }

    /// The kind of refusal.
    #[must_use]
    pub const fn kind(&self) -> RefusalKind {
        self.kind
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Refusal {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_says_its_message_and_keeps_its_kind() {
        let refusal = Refusal::wrong_state("#3 is done");
        assert_eq!(refusal.to_string(), "#3 is done", "message");
        assert_eq!(refusal.kind(), RefusalKind::WrongState, "kind");
        assert_eq!(refusal.kind().status(), 409, "status");
    }
}
