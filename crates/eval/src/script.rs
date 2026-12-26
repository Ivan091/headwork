//! The script of a task: what each of its sessions does, one after another.

use headwork_core::hook_event::HookEvent;
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};

/// What a task's sessions do: the first launch plays the first `[[session]]`, the next one the second, and a launch past
/// the last plays the last again.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Script {
    #[serde(rename = "session")]
    sessions: Vec<Session>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Session {
    #[serde(default)]
    steps: Vec<Step>,
}

/// One step of a session, told apart by its `do`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "do", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Step {
    /// Runs `headwork hook <event>` with Claude's JSON on standard input.
    Hook {
        /// The event, such as `session-start`.
        #[serde(deserialize_with = "event")]
        event: HookEvent,
        /// Fields added to the JSON.
        #[serde(default)]
        input: Map<String, Value>,
        /// Whether the hook is meant to refuse.
        #[serde(default)]
        blocked: bool,
    },
    /// Calls a tool of `headwork mcp`.
    Mcp {
        /// The tool.
        tool: String,
        /// Its arguments.
        #[serde(default)]
        arguments: Map<String, Value>,
        /// Whether the tool is meant to fail.
        #[serde(default)]
        fails: bool,
    },
    /// Runs a program in the session's folder as a `Bash` call, between the two tool hooks.
    Run {
        /// The program and its arguments.
        argv: Vec<String>,
        /// Whether the `PreToolUse` hook is meant to refuse it, so it does not run.
        #[serde(default)]
        blocked: bool,
        /// Whether the program is meant to fail.
        #[serde(default)]
        fails: bool,
    },
    /// Writes a file as a `Write` call, under the `PreToolUse` hook.
    Write {
        /// The file, relative to the session's folder.
        path: String,
        /// Its text.
        content: String,
        /// Whether the hook is meant to refuse the write.
        #[serde(default)]
        blocked: bool,
    },
    /// Asks the user a question as an `AskUserQuestion` call, after the `PushNotification` headwork wants first.
    Ask {
        /// The question.
        question: String,
        /// Its header.
        header: String,
        /// The options' labels.
        options: Vec<String>,
        /// The answer to give at once; without it the session waits for a line typed into its pane.
        #[serde(default)]
        answer: Option<String>,
        /// A file, relative to the session's folder, the answer is written to as a `Write` call, as a session that uses
        /// what it was told does.
        #[serde(default)]
        save: Option<String>,
    },
    /// Writes a message to the transcript.
    Say {
        /// The message.
        text: String,
    },
    /// Waits for a line typed into the pane and submits it as a prompt.
    Wait {
        /// How long before the step fails; forever when absent.
        #[serde(default)]
        seconds: Option<u64>,
        /// Words the line is to hold: a line without them is submitted too and the step waits on.
        #[serde(default)]
        contains: Option<String>,
    },
    /// Does nothing for a while.
    Sleep {
        /// How long.
        seconds: f64,
    },
    /// Goes quiet for good: it reads nothing and ends only when it is ended.
    Quiet,
    /// Ends at once, as a crash does: no hook runs.
    Crash {
        /// The exit code.
        #[serde(default = "crashed")]
        code: u8,
    },
    /// Ends the session: the `SessionEnd` hook runs and the program exits.
    Exit {
        /// The exit code.
        #[serde(default)]
        code: u8,
    },
}

fn event<'de, D: Deserializer<'de>>(from: D) -> Result<HookEvent, D::Error> {
    String::deserialize(from)?
        .parse()
        .map_err(serde::de::Error::custom)
}

const fn crashed() -> u8 {
    1
}

impl Script {
    /// Reads a script.
    ///
    /// # Errors
    ///
    /// Fails on text that is not a script: an unknown step or field.
    pub fn parse(text: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(text)
    }

    /// The steps of the task's launch number `launch`, from 0.
    #[must_use]
    pub fn steps(&self, launch: usize) -> &[Step] {
        self.sessions
            .get(launch)
            .or_else(|| self.sessions.last())
            .map_or(&[], |session| &session.steps)
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "a failed fixture fails the test")]
mod tests {
    use super::*;

    #[test]
    fn a_launch_past_the_last_session_plays_the_last() {
        let script = Script::parse(
            "[[session]]\nsteps = [{ do = \"crash\" }]\n[[session]]\nsteps = [{ do = \"exit\", code = 3 }]\n",
        )
        .unwrap();
        assert_eq!(script.steps(0), [Step::Crash { code: 1 }], "first launch");
        for launch in [1, 7] {
            assert_eq!(
                script.steps(launch),
                [Step::Exit { code: 3 }],
                "launch {launch}"
            );
        }
    }

    #[test]
    fn an_unknown_step_or_field_is_refused() {
        for text in [
            "[[session]]\nsteps = [{ do = \"dance\" }]\n",
            "[[session]]\nsteps = [{ do = \"sleep\", seconds = 1, minutes = 1 }]\n",
            "steps = []\n",
            "[[session]]\nsteps = [{ do = \"hook\", event = \"stpo\" }]\n",
        ] {
            assert!(Script::parse(text).is_err(), "{text}");
        }
    }
}
