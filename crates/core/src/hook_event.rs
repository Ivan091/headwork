//! The events of Claude Code's hooks that headwork handles.

/// What `headwork hook` says when its own time limit ran out, before the limit in milliseconds.
pub const TIMED_OUT: &str = "timed out: no answer within";

use std::str::FromStr;

/// The hook events headwork handles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookEvent {
    /// The session started, resumed, cleared or compacted.
    SessionStart,
    /// A prompt arrived: from the user, a schedule or another session.
    UserPromptSubmit,
    /// A tool is about to run.
    PreToolUse,
    /// A tool ran.
    PostToolUse,
    /// The turn is ending.
    Stop,
    /// The session ended.
    SessionEnd,
}

/// A name that is no hook event.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown hook event `{0}`")]
pub struct UnknownHookEvent(String);

impl HookEvent {
    /// Every event.
    pub const ALL: [Self; 6] = [
        Self::SessionStart,
        Self::UserPromptSubmit,
        Self::PreToolUse,
        Self::PostToolUse,
        Self::Stop,
        Self::SessionEnd,
    ];

    /// Claude's name of the event.
    #[must_use]
    pub const fn claude_name(self) -> &'static str {
        match self {
            Self::SessionStart => "SessionStart",
            Self::UserPromptSubmit => "UserPromptSubmit",
            Self::PreToolUse => "PreToolUse",
            Self::PostToolUse => "PostToolUse",
            Self::Stop => "Stop",
            Self::SessionEnd => "SessionEnd",
        }
    }

    /// The name `headwork hook` takes.
    #[must_use]
    pub const fn command_name(self) -> &'static str {
        match self {
            Self::SessionStart => "session-start",
            Self::UserPromptSubmit => "user-prompt-submit",
            Self::PreToolUse => "pre-tool-use",
            Self::PostToolUse => "post-tool-use",
            Self::Stop => "stop",
            Self::SessionEnd => "session-end",
        }
    }
}

impl FromStr for HookEvent {
    type Err = UnknownHookEvent;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|event| text == event.command_name() || text == event.claude_name())
            .ok_or_else(|| UnknownHookEvent(text.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::HookEvent;

    #[test]
    fn both_names_of_every_event_parse_and_nothing_else_does() {
        for event in HookEvent::ALL {
            for name in [event.command_name(), event.claude_name()] {
                assert_eq!(name.parse(), Ok(event), "{name}");
            }
        }
        assert!("stpo".parse::<HookEvent>().is_err(), "a typo");
    }
}
