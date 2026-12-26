//! Plays a session's steps against the real `headwork`, as Claude Code would drive it.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use headwork_adapters::runtime::{ENV_EXE, ENV_HOME, ENV_PLUGIN_DIR, ENV_SESSION};
use headwork_adapters::spawn::Logged as _;
use headwork_core::sandbox::is_eval_home;
use serde_json::{Map, Value, json};

use crate::input::Typed;
use crate::mcp::Client;
use crate::transcript::Transcript;
use crate::{Args, DEFAULT_SCRIPT, Error, SCRIPTS_DIR, Script, Step};

/// The exit code a hook refuses with.
const REFUSED: i32 = 2;

/// The line headwork types to end a session.
const EXIT_LINE: &str = "/exit";

/// What headwork tells the session through the environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Env {
    /// The headwork home.
    pub home: PathBuf,
    /// The `headwork` program.
    pub exe: PathBuf,
}

impl Env {
    /// Reads the variables a session is started with.
    ///
    /// # Errors
    ///
    /// Fails when one of them is not set or the home is not an eval home.
    pub fn read() -> Result<Self, Error> {
        let var = |name: &'static str| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .ok_or(Error::Unset(name))
        };
        var(ENV_SESSION)?;
        var(ENV_PLUGIN_DIR)?;
        let env = Self {
            home: var(ENV_HOME)?,
            exe: var(ENV_EXE)?,
        };
        if env.home.to_str().is_some_and(is_eval_home) {
            Ok(env)
        } else {
            Err(Error::NotEval(env.home))
        }
    }
}

/// Plays the script the home holds for the session and returns the exit code. A script that ends without `exit` or `crash`
/// leaves the session idle until `/exit` is typed into its pane.
///
/// # Errors
///
/// Fails when there is no script, it does not parse, or a step does not go as it says.
pub fn play(args: &Args, env: &Env) -> Result<u8, Error> {
    let (name, script) = find_script(&env.home.join(SCRIPTS_DIR), &args.name)?;
    let launch = count_launch(&env.home.join(SCRIPTS_DIR), &name)?;
    let cwd = std::env::current_dir().map_err(Error::io("reading the current folder"))?;
    let mut transcript = Transcript::new(
        &env.home.join("claude"),
        &args.session_id,
        &cwd,
        args.model.as_deref(),
    );
    transcript.user(&args.prompt)?;
    let mut session = Session {
        args,
        env,
        cwd,
        transcript,
        typed: Typed::read(),
        mcp: None,
        step: 0,
    };
    let code = session.steps(script.steps(launch))?;
    if let Some(mcp) = session.mcp.take() {
        mcp.finish()?;
    }
    Ok(code)
}

fn find_script(folder: &Path, session: &str) -> Result<(String, Script), Error> {
    for name in [session, DEFAULT_SCRIPT] {
        let path = folder.join(format!("{name}.toml"));
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let script =
                    Script::parse(&text).map_err(|source| Error::Script { path, source })?;
                return Ok((session.to_owned(), script));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(Error::Io {
                    what: format!("reading {}", path.display()),
                    source,
                });
            }
        }
    }
    Err(Error::NoScript {
        name: session.to_owned(),
        folder: folder.to_owned(),
    })
}

/// How many launches the task had before this one, counted in `<folder>/<name>.launches`.
fn count_launch(folder: &Path, name: &str) -> Result<usize, Error> {
    let path = folder.join(format!("{name}.launches"));
    let before = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| text.trim().parse::<usize>().ok())
        .unwrap_or(0);
    std::fs::write(&path, (before + 1).to_string())
        .map_err(Error::io(format!("writing {}", path.display())))?;
    Ok(before)
}

struct Session<'a> {
    args: &'a Args,
    env: &'a Env,
    cwd: PathBuf,
    transcript: Transcript,
    typed: Typed,
    mcp: Option<Client>,
    step: usize,
}

impl Session<'_> {
    fn steps(&mut self, steps: &[Step]) -> Result<u8, Error> {
        for (at, step) in steps.iter().enumerate() {
            self.step = at + 1;
            note(&format!("step {}: {step:?}", self.step));
            if let Some(code) = self.one(step)? {
                return Ok(code);
            }
        }
        loop {
            let Some(line) = self.typed.line(None) else {
                return Ok(0);
            };
            if let Some(code) = self.submit(&line)? {
                return Ok(code);
            }
        }
    }

    /// Plays one step; `Some` is the exit code of a step that ends the session.
    fn one(&mut self, step: &Step) -> Result<Option<u8>, Error> {
        match step {
            Step::Hook {
                event,
                input,
                blocked,
            } => {
                let refused = self.hook(event, input.clone())?;
                self.expect(refused == *blocked, || {
                    format!("the hook `{event}` refused: {refused}")
                })?;
            }
            Step::Mcp {
                tool,
                arguments,
                fails,
            } => self.mcp(tool, arguments, *fails)?,
            Step::Run {
                argv,
                blocked,
                fails,
            } => self.run(argv, *blocked, *fails)?,
            Step::Write {
                path,
                content,
                blocked,
            } => self.write(path, content, *blocked)?,
            Step::Ask {
                question,
                header,
                options,
                answer,
            } => {
                self.ask(question, header, options, answer.as_deref())?;
            }
            Step::Say { text } => self.transcript.assistant(text)?,
            Step::Wait { seconds } => {
                let line = self.typed.line(seconds.map(Duration::from_secs));
                let line = line.ok_or_else(|| self.failed("nothing was typed in time"))?;
                return self.submit(&line);
            }
            Step::Sleep { seconds } => {
                let time = Duration::try_from_secs_f64(*seconds)
                    .map_err(|error| self.failed(error.to_string()))?;
                thread::sleep(time);
            }
            Step::Quiet => loop {
                thread::sleep(Duration::from_secs(3600));
            },
            Step::Crash { code } => return Ok(Some(*code)),
            Step::Exit { code } => return self.end(*code).map(Some),
        }
        Ok(None)
    }

    /// Takes a typed line: `/exit` ends the session, anything else is a prompt.
    fn submit(&mut self, line: &str) -> Result<Option<u8>, Error> {
        if line == EXIT_LINE {
            return self.end(0).map(Some);
        }
        self.transcript.user(line)?;
        self.hook("user-prompt-submit", object(json!({ "prompt": line })))?;
        Ok(None)
    }

    fn end(&self, code: u8) -> Result<u8, Error> {
        self.hook(
            "session-end",
            object(json!({ "reason": "prompt_input_exit" })),
        )?;
        Ok(code)
    }

    /// Runs one hook and says whether it refused.
    fn hook(&self, event: &str, extra: Map<String, Value>) -> Result<bool, Error> {
        let name: String = event
            .split('-')
            .flat_map(|word| {
                let mut letters = word.chars();
                letters
                    .next()
                    .map(|first| first.to_ascii_uppercase())
                    .into_iter()
                    .chain(letters)
            })
            .collect();
        let mut input = object(json!({
            "session_id": self.args.session_id,
            "transcript_path": self.transcript.path(),
            "cwd": self.cwd,
            "permission_mode": self.args.permission_mode,
            "hook_event_name": name,
        }));
        if event == "session-start" {
            let source = if self.args.resume {
                "resume"
            } else {
                "startup"
            };
            input.insert("source".to_owned(), source.into());
        }
        input.extend(extra);
        let what = format!("running the hook `{event}`");
        let mut child = Command::new(&self.env.exe)
            .args(["hook", event])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn_logged()
            .map_err(Error::io(what.clone()))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(Value::Object(input).to_string().as_bytes())
                .map_err(Error::io(what.clone()))?;
        }
        let output = child.wait_with_output().map_err(Error::io(what))?;
        let said = String::from_utf8_lossy(&output.stdout);
        note(said.trim());
        note(String::from_utf8_lossy(&output.stderr).trim());
        match output.status.code() {
            Some(0) => Ok(refuses(&said)),
            Some(REFUSED) => Ok(true),
            _ => Err(self.failed(format!("the hook `{event}` ended with {}", output.status))),
        }
    }

    fn mcp(
        &mut self,
        tool: &str,
        arguments: &Map<String, Value>,
        fails: bool,
    ) -> Result<(), Error> {
        let client = match &mut self.mcp {
            Some(client) => client,
            empty => empty.insert(Client::start(&self.env.exe)?),
        };
        let (text, failed) = client.call(tool, &Value::Object(arguments.clone()))?;
        note(&text);
        self.transcript.assistant(&format!("{tool}: {text}"))?;
        self.expect(failed == fails, || {
            format!("the tool `{tool}` answered: {text}")
        })
    }

    /// The `PreToolUse` hook of a call; says whether the call goes on, and fails when that is not what the step says.
    fn permitted(&mut self, tool: &str, tool_input: &Value, blocked: bool) -> Result<bool, Error> {
        self.transcript
            .assistant(&format!("{tool}: {tool_input}"))?;
        let refused = self.hook(
            "pre-tool-use",
            object(json!({ "tool_name": tool, "tool_input": tool_input })),
        )?;
        self.expect(refused == blocked, || {
            format!("the `{tool}` call was refused: {refused}")
        })?;
        Ok(!refused)
    }

    fn done_with(&self, tool: &str, tool_input: &Value, response: &Value) -> Result<(), Error> {
        let input =
            json!({ "tool_name": tool, "tool_input": tool_input, "tool_response": response });
        self.hook("post-tool-use", object(input))?;
        Ok(())
    }

    fn run(&mut self, argv: &[String], blocked: bool, fails: bool) -> Result<(), Error> {
        let call = json!({ "command": command_line(argv) });
        if !self.permitted("Bash", &call, blocked)? {
            return Ok(());
        }
        let (program, rest) = argv
            .split_first()
            .ok_or_else(|| self.failed("an empty argv"))?;
        let output = Command::new(program)
            .args(rest)
            .current_dir(&self.cwd)
            .stdin(Stdio::null())
            .output_logged()
            .map_err(Error::io(format!("running {program}")))?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        note(stdout.trim());
        note(stderr.trim());
        self.expect(output.status.success() != fails, || {
            format!("`{program}` ended with {}", output.status)
        })?;
        self.done_with(
            "Bash",
            &call,
            &json!({ "stdout": stdout, "stderr": stderr, "interrupted": false }),
        )
    }

    fn write(&mut self, path: &str, content: &str, blocked: bool) -> Result<(), Error> {
        let file = self.cwd.join(path);
        let call = json!({ "file_path": file, "content": content });
        if !self.permitted("Write", &call, blocked)? {
            return Ok(());
        }
        let what = format!("writing {}", file.display());
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder).map_err(Error::io(what.clone()))?;
        }
        std::fs::write(&file, content).map_err(Error::io(what))
    }

    fn ask(
        &mut self,
        question: &str,
        header: &str,
        options: &[String],
        answer: Option<&str>,
    ) -> Result<(), Error> {
        let options: Vec<Value> = options
            .iter()
            .map(|label| json!({ "label": label, "description": label }))
            .collect();
        let call = json!({
            "questions": [{ "question": question, "header": header, "options": options, "multiSelect": false }]
        });
        let push = json!({ "message": question, "status": "proactive" });
        self.permitted("PushNotification", &push, false)?;
        self.done_with("PushNotification", &push, &json!({ "sent": true }))?;
        self.permitted("AskUserQuestion", &call, false)?;
        let answer = match answer {
            Some(answer) => answer.to_owned(),
            None => self
                .typed
                .line(None)
                .ok_or_else(|| self.failed("the pane's input ended"))?,
        };
        let answers = Map::from_iter([(question.to_owned(), Value::String(answer))]);
        self.done_with("AskUserQuestion", &call, &json!({ "answers": answers }))
    }

    fn failed(&self, why: impl Into<String>) -> Error {
        Error::Step {
            step: self.step,
            why: why.into(),
        }
    }

    fn expect(&self, met: bool, why: impl FnOnce() -> String) -> Result<(), Error> {
        if met { Ok(()) } else { Err(self.failed(why())) }
    }
}

/// Writes a line to the pane, whose log is what a failed case is read from.
fn note(line: &str) {
    if !line.is_empty() {
        drop(writeln!(std::io::stdout(), "{line}"));
    }
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Array(_) => {
            Map::new()
        }
    }
}

/// Whether a hook that exited with 0 refused in its JSON: a denied tool call or a blocked stop.
fn refuses(stdout: &str) -> bool {
    serde_json::from_str::<Value>(stdout.trim()).is_ok_and(|reply| {
        reply["decision"] == "block" || reply["hookSpecificOutput"]["permissionDecision"] == "deny"
    })
}

/// The argv as the one command line a `Bash` call holds.
fn command_line(argv: &[String]) -> String {
    argv.iter()
        .map(|arg| {
            let plain = !arg.is_empty()
                && arg
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_./=:@".contains(c));
            if plain {
                arg.clone()
            } else {
                format!("'{}'", arg.replace('\'', "'\\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}
