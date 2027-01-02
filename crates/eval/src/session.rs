//! Plays a session's steps against the real `headwork`, as Claude Code would drive it.

use std::ffi::OsString;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use headwork_adapters::branches::{again_while_ref_lost, lost_ref_race};
use headwork_adapters::runtime::{ENV_EXE, ENV_HOME, ENV_PLUGIN_DIR, ENV_SESSION};
use headwork_adapters::spawn::Logged as _;
use headwork_core::hook_event::HookEvent;
use headwork_core::hook_event::TIMED_OUT;
use headwork_core::names::file_name_of;
use headwork_core::sandbox::is_eval_home;
use serde_json::{Map, Value, json};

use crate::input::{Line, Typed, take_file};
use crate::mcp::Client;
use crate::transcript::Transcript;
use crate::{ANSWERS_DIR, Args, DEFAULT_SCRIPT, Error, SCRIPTS_DIR, Script, Step};

/// The exit code a hook refuses with.
const REFUSED: i32 = 2;

/// How often a tool call is asked again after its `PreToolUse` hook ran out of time, as a session retries a blocked call.
const HOOK_ATTEMPTS: u32 = 3;

/// The empty input line of Claude Code, drawn while the fake waits to be typed to. A submitted line is drawn after it, so the
/// pane no longer reads as idle until the fake waits again.
const INPUT_LINE: &str = "❯ ";

/// An `ask` step.
#[derive(Debug, Clone, Copy)]
struct Ask<'a> {
    question: &'a str,
    header: &'a str,
    options: &'a [String],
    answer: Option<&'a str>,
    save: Option<&'a str>,
}

/// What a hook said about the call it was run for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Allowed,
    /// Allowed with another input than the one asked for.
    Rewritten,
    Refused,
}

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
        Self::from_vars(|name| std::env::var_os(name))
    }

    fn from_vars(value: impl Fn(&str) -> Option<OsString>) -> Result<Self, Error> {
        let var = |name: &'static str| value(name).map(PathBuf::from).ok_or(Error::Unset(name));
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
        typed: Typed::read(std::io::stdin()),
        mcp: None,
        step: 0,
        turn_open: true,
    };
    session.steps(script.steps(launch))
}

fn find_script(folder: &Path, session: &str) -> Result<(String, Script), Error> {
    for name in [file_name_of(session).as_str(), DEFAULT_SCRIPT] {
        let path = folder.join(format!("{name}.toml"));
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let script =
                    Script::parse(&text).map_err(|source| Error::Script { path, source })?;
                return Ok((file_name_of(session), script));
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
    let what = format!("counting the launches in {}", path.display());
    let before = match std::fs::read_to_string(&path) {
        Ok(text) => text
            .trim()
            .parse::<usize>()
            .map_err(|error| Error::io(what.clone())(std::io::Error::other(error)))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
        Err(error) => return Err(Error::io(what)(error)),
    };
    std::fs::write(&path, (before + 1).to_string()).map_err(Error::io(what))?;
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
    turn_open: bool,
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
            self.prompt()?;
            match self.typed.line(None) {
                None => return Ok(0),
                Some(Line::Exit) => return self.end(0),
                Some(Line::Text(text)) => self.submit(&text)?,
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
                let refused = self.hook(*event, input.clone())? == Verdict::Refused;
                if *event == HookEvent::SessionStart {
                    for beside in [HookEvent::SessionRules, HookEvent::SessionContext] {
                        self.hook(beside, input.clone())?;
                    }
                }
                self.turn_open &= *event != HookEvent::Stop;
                let name = event.command_name();
                self.expect(refused == *blocked, || {
                    format!("the hook `{name}` refused: {refused}")
                })?;
            }
            Step::Mcp {
                tool,
                arguments,
                fails,
            } => return self.mcp(tool, arguments, *fails),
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
                save,
            } => {
                let ask = Ask {
                    question,
                    header,
                    options,
                    answer: answer.as_deref(),
                    save: save.as_deref(),
                };
                return self.ask(&ask);
            }
            Step::Say { text } => self.transcript.assistant(text)?,
            Step::Wait { seconds, contains } => {
                return self.wait(seconds.map(Duration::from_secs), contains.as_deref());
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

    /// Ends the turn and draws the empty input line, by which headwork knows the pane takes a typed line.
    fn prompt(&mut self) -> Result<(), Error> {
        self.end_turn()?;
        note(INPUT_LINE);
        Ok(())
    }

    /// Takes typed lines until one holds `contains`, at most `within` in all.
    fn wait(
        &mut self,
        within: Option<Duration>,
        contains: Option<&str>,
    ) -> Result<Option<u8>, Error> {
        let started = Instant::now();
        loop {
            self.prompt()?;
            let left = within.map(|within| within.saturating_sub(started.elapsed()));
            match self.typed.line(left) {
                None => return Err(self.failed(late(within, contains))),
                Some(Line::Exit) => return self.end(0).map(Some),
                Some(Line::Text(text)) => {
                    self.submit(&text)?;
                    if contains.is_none_or(|words| text.contains(words)) {
                        return Ok(None);
                    }
                }
            }
        }
    }

    fn submit(&mut self, text: &str) -> Result<(), Error> {
        note(&format!("{INPUT_LINE}{text}"));
        self.transcript.user(text)?;
        self.turn_open = true;
        self.hook(
            HookEvent::UserPromptSubmit,
            object(json!({ "prompt": text })),
        )?;
        Ok(())
    }

    /// Runs the `Stop` hook when a turn is open, as Claude Code does before it waits for the user. What the hook says is
    /// left in the pane's log: the script alone decides what the session does next.
    fn end_turn(&mut self) -> Result<(), Error> {
        if std::mem::take(&mut self.turn_open) {
            self.hook(HookEvent::Stop, Map::new())?;
        }
        Ok(())
    }

    fn end(&self, code: u8) -> Result<u8, Error> {
        self.hook(
            HookEvent::SessionEnd,
            object(json!({ "reason": "prompt_input_exit" })),
        )?;
        Ok(code)
    }

    /// Runs one hook and says what it said.
    fn hook(&self, event: HookEvent, extra: Map<String, Value>) -> Result<Verdict, Error> {
        let mut input = object(json!({
            "session_id": self.args.session_id,
            "transcript_path": self.transcript.path(),
            "cwd": self.cwd,
            "permission_mode": self.args.permission_mode,
            "hook_event_name": event.claude_name(),
        }));
        if event.claude_name() == HookEvent::SessionStart.claude_name()
            && !extra.contains_key("source")
        {
            let source = if self.args.resume {
                "resume"
            } else {
                "startup"
            };
            input.insert("source".to_owned(), source.into());
        }
        input.extend(extra);
        let name = event.command_name();
        let what = format!("running the hook `{name}`");
        let input = Value::Object(input).to_string();
        let mut attempt = 1;
        let output = loop {
            let output = self.run_hook(name, &what, &input)?;
            let complained = String::from_utf8_lossy(&output.stderr);
            if !asks_again(output.status.code(), &complained, attempt) {
                break output;
            }
            note(complained.trim());
            attempt += 1;
        };
        let said = String::from_utf8_lossy(&output.stdout);
        note(said.trim());
        let complained = String::from_utf8_lossy(&output.stderr);
        note(complained.trim());
        match output.status.code() {
            Some(0) => Ok(verdict(&said)),
            Some(REFUSED) => Ok(Verdict::Refused),
            code if goes_on(code, &complained) => Ok(Verdict::Allowed),
            _ => Err(self.failed(format!("the hook `{name}` ended with {}", output.status))),
        }
    }

    /// Runs one hook program over `input`.
    fn run_hook(&self, name: &str, what: &str, input: &str) -> Result<Output, Error> {
        let child = Command::new(&self.env.exe)
            .args(["hook", name])
            .args((name == HookEvent::SessionStart.command_name()).then_some("--split"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn_logged()
            .map_err(Error::io(what.to_owned()))?;
        let (output, fed) = feed(child, input.as_bytes()).map_err(Error::io(what.to_owned()))?;
        if let Err(error) = fed {
            return Err(self.failed(format!(
                "the hook `{name}` did not read its input ({error}); it ended with {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(output)
    }

    /// Calls a tool. `/exit` typed while it runs ends the session, as it does Claude's: after `done`, headwork types it
    /// before the server answers.
    fn mcp(
        &mut self,
        tool: &str,
        arguments: &Map<String, Value>,
        fails: bool,
    ) -> Result<Option<u8>, Error> {
        let client = match &mut self.mcp {
            Some(client) => client,
            empty => empty.insert(Client::start(&self.env.exe)?),
        };
        let typed = &mut self.typed;
        let arguments = Value::Object(arguments.clone());
        let answer = client.call(tool, &arguments, || typed.asked_to_exit())?;
        let Some((text, failed)) = answer else {
            return self.end(0).map(Some);
        };
        note(&text);
        self.transcript.assistant(&format!("{tool}: {text}"))?;
        self.expect(failed == fails, || {
            format!("the tool `{tool}` answered: {text}")
        })?;
        Ok(None)
    }

    /// The `PreToolUse` hook of a call; says whether the call goes on, and fails when that is not what the step says.
    fn permitted(&mut self, tool: &str, tool_input: &Value, blocked: bool) -> Result<bool, Error> {
        self.transcript
            .assistant(&format!("{tool}: {tool_input}"))?;
        let call = object(json!({ "tool_name": tool, "tool_input": tool_input }));
        let verdict = self.hook(HookEvent::PreToolUse, call)?;
        self.expect(verdict != Verdict::Rewritten, || {
            format!("the hook rewrote the `{tool}` call, which the script cannot follow")
        })?;
        let refused = verdict == Verdict::Refused;
        self.expect(refused == blocked, || {
            format!("the `{tool}` call was refused: {refused}")
        })?;
        Ok(!refused)
    }

    fn done_with(&self, tool: &str, tool_input: &Value, response: &Value) -> Result<(), Error> {
        let input =
            json!({ "tool_name": tool, "tool_input": tool_input, "tool_response": response });
        self.hook(HookEvent::PostToolUse, object(input))?;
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
        let output = program_output(program, rest, &self.cwd)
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

    fn ask(&mut self, ask: &Ask<'_>) -> Result<Option<u8>, Error> {
        let Ask {
            question,
            header,
            options,
            answer,
            save,
        } = *ask;
        let options: Vec<Value> = options
            .iter()
            .map(|label| json!({ "label": label, "description": label }))
            .collect();
        let call = json!({
            "questions": [{ "question": question, "header": header, "options": options, "multiSelect": false }]
        });
        let filed = self
            .env
            .home
            .join(ANSWERS_DIR)
            .join(file_name_of(&self.args.name));
        if answer.is_none() {
            take_file(&filed).map_err(Error::io("dropping a stale answer"))?;
        }
        let push = json!({ "message": question, "status": "proactive" });
        self.permitted("PushNotification", &push, false)?;
        self.done_with("PushNotification", &push, &json!({ "sent": true }))?;
        self.permitted("AskUserQuestion", &call, false)?;
        let answer = match answer {
            Some(answer) => answer.to_owned(),
            None => match self
                .typed
                .line_or_file(&filed)
                .map_err(Error::io("reading the answer"))?
            {
                None => return Err(self.failed("the pane's input ended")),
                Some(Line::Exit) => return self.end(0).map(Some),
                Some(Line::Text(text)) => text,
            },
        };
        let answers = Map::from_iter([(question.to_owned(), Value::String(answer.clone()))]);
        self.done_with("AskUserQuestion", &call, &json!({ "answers": answers }))?;
        if let Some(path) = save {
            self.write(path, &format!("{answer}\n"), false)?;
        }
        Ok(None)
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

/// Runs the program of a `run` step in `cwd`. A `git fetch` that lost a ref to another fetch of the repository, such as
/// the one `headwork` runs as it closes the task before, is run again, as a worker would; any other failure is the
/// step's.
fn program_output(program: &str, args: &[String], cwd: &Path) -> std::io::Result<Output> {
    let run = || {
        Command::new(program)
            .args(args)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .output_logged()
    };
    if program != "git" || args.first().is_none_or(|first| first != "fetch") {
        return run();
    }
    again_while_ref_lost(run, |ran| {
        ran.as_ref().is_ok_and(|output| {
            let complained = String::from_utf8_lossy(&output.stderr);
            let lost = !output.status.success() && lost_ref_race(&complained);
            if lost {
                note(complained.trim());
            }
            lost
        })
    })
}

/// Writes `input` to the child's standard input, closes it and waits for the child. A child that ends without reading
/// fails the write; its status and what it said come back beside that error, as they say why.
fn feed(mut child: Child, input: &[u8]) -> std::io::Result<(Output, std::io::Result<()>)> {
    let fed = child
        .stdin
        .take()
        .map_or(Ok(()), |mut stdin| stdin.write_all(input));
    Ok((child.wait_with_output()?, fed))
}

/// Why a `wait` step failed: the words it waited for and its limit.
fn late(within: Option<Duration>, contains: Option<&str>) -> String {
    let line = contains.map_or_else(
        || "no line".to_owned(),
        |words| format!("no line holding `{words}`"),
    );
    let limit = within.map_or_else(
        || "before the pane's input ended".to_owned(),
        |within| format!("within {} s", within.as_secs()),
    );
    format!("{line} was typed {limit}")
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

/// What a hook that exited with 0 said in its JSON: a denied tool call or a blocked stop, a replaced tool input, or neither.
fn verdict(stdout: &str) -> Verdict {
    let Ok(reply) = serde_json::from_str::<Value>(stdout.trim()) else {
        return Verdict::Allowed;
    };
    let specific = &reply["hookSpecificOutput"];
    if reply["decision"] == "block" || specific["permissionDecision"] == "deny" {
        Verdict::Refused
    } else if specific["updatedInput"].is_null() {
        Verdict::Allowed
    } else {
        Verdict::Rewritten
    }
}

/// Whether a session goes on after a hook that ended this way: Claude Code does after headwork's time limit, which a
/// loaded machine reaches. Any other failure stays a failed step.
fn goes_on(code: Option<i32>, stderr: &str) -> bool {
    code == Some(1) && stderr.contains(TIMED_OUT)
}

/// Whether a hook is run again: its time limit, not a rule, refused the call, and attempts are left.
fn asks_again(code: Option<i32>, stderr: &str, attempt: u32) -> bool {
    code == Some(REFUSED) && stderr.contains(TIMED_OUT) && attempt < HOOK_ATTEMPTS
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

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "a failed fixture fails the test")]
mod tests {
    use super::*;
    use crate::test_tmp::tempdir;

    #[test]
    fn a_late_wait_names_the_words_and_the_limit() {
        let two_minutes = Some(Duration::from_secs(120));
        assert_eq!(
            late(two_minutes, Some("PR #1")),
            "no line holding `PR #1` was typed within 120 s"
        );
        assert_eq!(late(two_minutes, None), "no line was typed within 120 s");
        assert_eq!(
            late(None, None),
            "no line was typed before the pane's input ended"
        );
    }

    #[test]
    fn only_headworks_own_hook_time_limit_is_passed_over() {
        let late = "headwork hook SessionEnd: timed out: no answer within 4000 ms";
        assert!(goes_on(Some(1), late), "too slow");
        assert!(
            !goes_on(Some(1), "headwork hook Stop: no such table"),
            "broken"
        );
        assert!(!goes_on(Some(101), late), "a panic");
        assert!(!goes_on(None, late), "ended from outside");
    }

    #[test]
    fn only_a_call_the_time_limit_refused_is_asked_again() {
        let late = format!("headwork hook PreToolUse: {TIMED_OUT} 4000 ms");
        assert!(asks_again(Some(REFUSED), &late, 1), "no rule judged it");
        assert!(
            !asks_again(Some(REFUSED), "a rule says no", 1),
            "a rule did"
        );
        assert!(!asks_again(Some(1), &late, 1), "not a refusal");
        assert!(!asks_again(Some(REFUSED), &late, HOOK_ATTEMPTS), "given up");
    }

    fn vars(home: &str, without: &str) -> Result<Env, Error> {
        Env::from_vars(|name| {
            (name != without).then(|| {
                if name == ENV_HOME {
                    home.into()
                } else {
                    "x".into()
                }
            })
        })
    }

    #[test]
    fn only_an_eval_home_with_every_variable_is_played_in() {
        let home = "/c/target/headwork-eval/demo";
        assert!(vars(home, "").is_ok(), "an eval home");
        for other in [
            "/home/u/.headwork",
            "/c/target/headwork-dev/demo",
            "/c/target/headwork-eval",
        ] {
            assert!(matches!(vars(other, ""), Err(Error::NotEval(_))), "{other}");
        }
        for name in [ENV_SESSION, ENV_PLUGIN_DIR, ENV_HOME, ENV_EXE] {
            assert!(
                matches!(vars(home, name), Err(Error::Unset(unset)) if unset == name),
                "{name}"
            );
        }
    }

    #[test]
    fn the_sessions_own_script_comes_before_the_default() {
        let dir = tempdir();
        let script = |name: &str, step: &str| {
            let text = format!("[[session]]\nsteps = [{{ do = \"{step}\" }}]\n");
            std::fs::write(dir.path().join(format!("{name}.toml")), text).unwrap();
        };
        assert!(
            matches!(
                find_script(dir.path(), "thing"),
                Err(Error::NoScript { .. })
            ),
            "none yet"
        );
        script(DEFAULT_SCRIPT, "quiet");
        let (name, found) = find_script(dir.path(), "thing").unwrap();
        assert_eq!(
            (name.as_str(), found.steps(0)),
            ("thing", &[Step::Quiet][..]),
            "counted per session"
        );
        script("thing", "crash");
        let (_, found) = find_script(dir.path(), "thing").unwrap();
        assert_eq!(found.steps(0), [Step::Crash { code: 1 }], "its own");
    }

    #[test]
    fn each_launch_of_a_name_counts_on_from_the_last() {
        let dir = tempdir();
        for (name, before) in [("a", 0), ("a", 1), ("b", 0), ("a", 2)] {
            assert_eq!(count_launch(dir.path(), name).unwrap(), before, "{name}");
        }
        std::fs::write(dir.path().join("a.launches"), "many").unwrap();
        assert!(
            count_launch(dir.path(), "a").is_err(),
            "an unreadable count is not a first launch"
        );
    }

    #[test]
    fn a_hook_reply_is_read_as_allowed_rewritten_or_refused() {
        for (reply, said) in [
            ("", Verdict::Allowed),
            (
                r#"{"hookSpecificOutput":{"additionalContext":"x"}}"#,
                Verdict::Allowed,
            ),
            (r#"{"decision":"block","reason":"x"}"#, Verdict::Refused),
            (
                r#"{"hookSpecificOutput":{"permissionDecision":"deny"}}"#,
                Verdict::Refused,
            ),
            (
                r#"{"hookSpecificOutput":{"updatedInput":{"command":"x"}}}"#,
                Verdict::Rewritten,
            ),
        ] {
            assert_eq!(verdict(reply), said, "{reply}");
        }
    }

    #[test]
    fn a_command_line_quotes_what_a_shell_would_split() {
        let argv = ["git", "commit", "-m", "a b", "it's", ""].map(str::to_owned);
        assert_eq!(command_line(&argv), r"git commit -m 'a b' 'it'\''s' ''");
    }

    fn git(folder: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .current_dir(folder)
            .status_logged()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    /// A clone in `folder` whose every fetch adds a line to `folder/fetches` and, the first time, fails with `complaint`.
    fn clone_that_fails_once(folder: &Path, complaint: &str) -> PathBuf {
        git(folder, &["init", "--quiet", "origin"]);
        git(
            &folder.join("origin"),
            &["commit", "--quiet", "--allow-empty", "-m", "a"],
        );
        git(folder, &["clone", "--quiet", "origin", "clone"]);
        let at = folder.to_string_lossy().replace('\\', "/");
        let script = format!(
            "echo x >> '{at}/fetches'\nif mkdir '{at}/failed' 2>/dev/null; then echo \"{complaint}\" >&2; exit 1; fi\n\
             exec git upload-pack \"$@\"\n"
        );
        std::fs::write(folder.join("upload-pack.sh"), script).unwrap();
        let clone = folder.join("clone");
        let upload = format!("sh '{at}/upload-pack.sh'");
        git(&clone, &["config", "remote.origin.uploadpack", &upload]);
        clone
    }

    #[test]
    fn only_a_fetch_that_lost_a_ref_is_run_again() {
        for (complaint, succeeds, fetches) in [
            (
                "error: cannot lock ref 'refs/remotes/origin/master': is at ebd7b52 but expected a972875",
                true,
                2,
            ),
            ("fatal: the repository is broken", false, 1),
        ] {
            let dir = tempdir();
            let clone = clone_that_fails_once(dir.path(), complaint);
            let args = ["fetch".to_owned(), "origin".to_owned()];
            let output = program_output("git", &args, &clone).unwrap();
            assert_eq!(output.status.success(), succeeds, "{complaint}");
            let ran = std::fs::read_to_string(dir.path().join("fetches")).unwrap();
            assert_eq!(ran.lines().count(), fetches, "{complaint}");
        }
    }

    #[test]
    fn a_git_command_other_than_fetch_is_not_run_again() {
        let dir = tempdir();
        let complaint = "error: cannot lock ref 'r': is at a but expected b";
        let clone = clone_that_fails_once(dir.path(), complaint);
        let args = ["ls-remote".to_owned(), "origin".to_owned()];
        let output = program_output("git", &args, &clone).unwrap();
        assert!(!output.status.success(), "the failure is the step's");
        let ran = std::fs::read_to_string(dir.path().join("fetches")).unwrap();
        assert_eq!(ran.lines().count(), 1, "run once");
    }

    #[test]
    fn a_child_that_does_not_read_keeps_its_status_and_what_it_said() {
        let child = Command::new("git")
            .args(["no-such-command"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn_logged()
            .unwrap();
        let (output, fed) = feed(child, &vec![b'x'; 4 << 20]).unwrap();
        assert!(fed.is_err(), "nothing read the input");
        assert!(!output.status.success(), "its status");
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(said.contains("no-such-command"), "{said}");
    }
}
