//! Who ended a session whose launcher reports that `claude` exited: the user, or whatever killed it.
//!
//! A user's own exit leaves code 0 and a `SessionEnd` with a user reason; a pane or session killed under `claude`
//! leaves a non-zero code and no such reason. See `docs/decisions/2026-12-17-host-kill-is-lost.md`.

use crate::SessionState;

/// The `SessionEnd` reasons that mean the user left `claude` on purpose.
pub const USER_EXIT_REASONS: [&str; 2] = ["prompt_input_exit", "logout"];

/// What the launcher's exit report says about the end of a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitVerdict {
    /// The user ended the session.
    UserEnded,
    /// `claude` was killed or crashed: the session is lost.
    Lost,
}

impl ExitVerdict {
    /// Decides from the exit `code` and the `reason` of the session's last `SessionEnd`.
    ///
    /// The user ended it when the code is 0 or the reason is a user exit; conversation switches such as `clear` and
    /// `resume` are not.
    #[must_use]
    pub fn of(code: Option<i32>, reason: Option<&str>) -> Self {
        let user_reason = reason.is_some_and(|reason| USER_EXIT_REASONS.contains(&reason));
        if code == Some(0) || user_reason {
            Self::UserEnded
        } else {
            Self::Lost
        }
    }

    /// The state the session is left in.
    #[must_use]
    pub const fn session_state(self) -> SessionState {
        match self {
            Self::UserEnded => SessionState::Ended,
            Self::Lost => SessionState::Gone,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ExitVerdict::{self, Lost, UserEnded};

    #[test]
    fn the_verdict_follows_the_code_and_the_last_reason() {
        let table: [(Option<i32>, Option<&str>, ExitVerdict); 12] = [
            (Some(0), None, UserEnded),
            (Some(0), Some("prompt_input_exit"), UserEnded),
            (Some(0), Some("other"), UserEnded),
            (Some(1), None, Lost),
            (Some(1), Some("other"), Lost),
            (Some(1), Some("clear"), Lost),
            (Some(1), Some("resume"), Lost),
            (Some(1), Some("prompt_input_exit"), UserEnded),
            (Some(1), Some("logout"), UserEnded),
            (None, None, Lost),
            (None, Some("logout"), UserEnded),
            (Some(-1), None, Lost),
        ];
        for (code, reason, expected) in table {
            assert_eq!(
                ExitVerdict::of(code, reason),
                expected,
                "{code:?} {reason:?}"
            );
        }
    }
}
