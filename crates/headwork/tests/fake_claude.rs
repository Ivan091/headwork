//! The fake claude over an eval home with the process host: a spawned task runs its script and closes through the checked
//! path. This test program is the fake too, when it is started under the name `claude`.
//!
//! It has no harness, so it answers the two calls `cargo test` and nextest make of one by itself.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::ffi::{OsStr, OsString};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Output, Stdio};
use std::time::{Duration, Instant};

use headwork::home::LIVE_MARKER;
use headwork_adapters::forge::Forge;
use headwork_adapters::host::process::ProcessHost;
use headwork_adapters::host::{Key, TerminalHost as _};
use headwork_adapters::runtime::{ENV_CLAUDE_TOKEN, ENV_EVAL_TOKEN, ENV_ROLE, ENV_SESSION};
use headwork_adapters::spawn::Logged;
use headwork_core::names::file_name_of;
use headwork_core::watch::{PromptState, prompt_state};
use headwork_core::{Actor, AskKind, SessionState, TaskState};
use headwork_store::{EventFilter, NewAsk, Store, TaskId, all_models};

const HEADWORK: &str = env!("CARGO_BIN_EXE_headwork");

const CLOSES: &str = "a_scripted_task_reports_is_done_exits_and_closes";
const TYPED: &str = "typed_lines_answer_prompt_and_end_a_session";
const MISMATCH: &str = "a_step_that_goes_another_way_ends_the_program_with_70";
const TOKEN: &str = "the_login_token_of_a_live_home_is_in_no_output_and_no_file";

const SCRIPT: &str = r#"
[[session]]
steps = [
    { do = "hook", event = "session-start" },
    { do = "write", path = "notes.txt", content = "scripted\n" },
    { do = "run", argv = ["git", "add", "notes.txt"] },
    { do = "run", argv = ["git", "rm", "-f", "-q", "notes.txt"] },
    { do = "run", argv = ["git", "rev-parse", "no-such-ref"], fails = true },
    { do = "run", argv = ["headwork", "spawn", "app", "other", "brief.md"], blocked = true },
    { do = "ask", question = "Go on?", header = "Scope", options = ["Yes", "No"], answer = "Yes" },
    { do = "mcp", tool = "report", arguments = { status = "done", summary = "scripted" } },
    { do = "mcp", tool = "done", arguments = { summary = "scripted" } },
    { do = "exit" },
]
"#;

const TYPED_SCRIPT: &str = r#"
[[session]]
steps = [
    { do = "hook", event = "session-start" },
    { do = "ask", question = "Go on?", header = "Scope", options = ["Yes", "No"] },
    { do = "wait", seconds = 90, contains = "carry on" },
    { do = "ask", question = "Again?", header = "Scope", options = ["Yes", "No"] },
    { do = "say", text = "not reached" },
    { do = "crash", code = 9 },
]
"#;

const MISMATCH_SCRIPT: &str = r#"
[[session]]
steps = [
    { do = "hook", event = "session-start" },
    { do = "write", path = "../frozen/notes.txt", content = "no\n", blocked = true },
    { do = "run", argv = ["git", "status"], fails = true },
    { do = "say", text = "not reached" },
]
"#;

const LIVE_SCRIPT: &str = r#"
[[session]]
steps = [
    { do = "hook", event = "session-start" },
    { do = "mcp", tool = "recap", arguments = { text = "nothing secret" } },
    { do = "exit" },
]
"#;

fn executable(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

fn slashed(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

/// `headwork` run from `dir` over `home`, outside any session.
fn command(home: Option<&Path>, dir: &Path, path: &OsStr, args: &[&str]) -> Command {
    let mut command = Command::new(HEADWORK);
    command
        .args(args)
        .current_dir(dir)
        .env_remove(ENV_SESSION)
        .env_remove(ENV_ROLE)
        .env_remove(ENV_EVAL_TOKEN)
        .env("PATH", path);
    if let Some(home) = home {
        command.env("HEADWORK_HOME", home);
    }
    command
}

/// Runs `command` to a successful end.
fn succeeded(mut command: Command) -> Output {
    let output = command.output_logged().unwrap();
    assert!(
        output.status.success(),
        "{:?}: {}",
        command.get_args(),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

/// What the panes of the home showed.
fn screens(home: &Path) -> String {
    std::fs::read_dir(home.join("host/process/logs"))
        .into_iter()
        .flatten()
        .filter_map(|log| std::fs::read_to_string(log.ok()?.path()).ok())
        .collect()
}

/// A task spawned over a new eval home.
struct Spawned {
    checkout: common::TestDir,
    home: PathBuf,
    store: Store,
    id: TaskId,
    path: OsString,
    output: Output,
}

/// A task spawned over a new eval home whose sessions play `script`; the home goes with the returned folder. With `token`
/// the home is a live one and the spawn holds the token.
fn spawned(script: &str, token: Option<&str>) -> Spawned {
    let checkout = common::tempdir();
    common::new_repo(checkout.path());
    let decoy = checkout.path().join("decoy");
    std::fs::create_dir(&decoy).unwrap();
    std::fs::copy(HEADWORK, decoy.join(executable("claude"))).unwrap();
    let old = std::env::var_os("PATH").unwrap();
    let path =
        std::env::join_paths(std::iter::once(decoy).chain(std::env::split_paths(&old))).unwrap();

    succeeded(command(
        None,
        checkout.path(),
        &path,
        &["eval", "init", "fake"],
    ));
    let home = checkout.path().join("target/headwork-eval/fake");
    let main = home.join("projects/app");
    let gh = home.join("bin").join(executable("gh"));
    let ci = ["git", "--version"].map(str::to_owned);
    let repo = Forge::of_home(&home).create("app", &ci, &gh).unwrap();
    common::git(
        &home.join("projects"),
        &["clone", "--quiet", &slashed(&repo.origin()), "app"],
    );
    common::git(&main, &["checkout", "--quiet", "-B", "master"]);
    common::git(&main, &["commit", "--quiet", "--allow-empty", "-m", "seed"]);
    common::git(&main, &["push", "--quiet", "origin", "master"]);
    std::fs::write(
        home.join("config.toml"),
        format!(
            "[machine]\nhost = \"process\"\n\n[project.app]\nmain = \"{}\"\nread_only_paths = [\"{}\"]\n",
            slashed(&main),
            slashed(&home.join("projects/frozen"))
        ),
    )
    .unwrap();
    std::fs::copy(
        std::env::current_exe().unwrap(),
        home.join("bin").join(executable("claude")),
    )
    .unwrap();
    std::fs::create_dir(home.join("scripts")).unwrap();
    std::fs::write(home.join("scripts/default.toml"), script).unwrap();
    let brief = home.join("brief.md");
    std::fs::write(&brief, "# Task\n\nDo it.\n").unwrap();

    let brief = brief.display().to_string();
    let mut spawn = command(
        Some(&home),
        &home,
        &path,
        &["spawn", "app", "thing", &brief],
    );
    if let Some(token) = token {
        std::fs::write(home.join(LIVE_MARKER), "").unwrap();
        spawn.env(ENV_EVAL_TOKEN, token);
    }
    let output = succeeded(spawn);

    let store = Store::open(&home.join("state.db")).unwrap();
    let id = store.find_task("app-thing").unwrap().unwrap().id;
    Spawned {
        checkout,
        home,
        store,
        id,
        path,
        output,
    }
}

fn wait_for(home: &Path, what: &str, met: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(120);
    while !met() {
        assert!(
            Instant::now() < deadline,
            "no {what}; the panes showed:\n{}",
            screens(home)
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn events(store: &Store, task: TaskId) -> Vec<(String, String)> {
    let filter = EventFilter {
        task: Some(task),
        limit: 500,
    };
    store
        .events(filter)
        .unwrap()
        .into_iter()
        .map(|event| (event.kind, event.data.to_string()))
        .collect()
}

fn count(store: &Store, task: TaskId, kind: &str, holding: &str) -> usize {
    events(store, task)
        .iter()
        .filter(|(own, data)| own == kind && data.contains(holding))
        .count()
}

/// The session's `SessionEnd` hook reached headwork and ended it, and its one ask holds exactly the answer `Yes`.
fn assert_ended_after_a_yes(store: &Store, task: TaskId) {
    assert_eq!(
        count(store, task, "session-end", "prompt_input_exit"),
        1,
        "{:?}",
        events(store, task)
    );
    let session = store.session_of(task).unwrap().unwrap();
    assert_eq!(session.state, SessionState::Ended, "the session");
    let answers: Vec<String> = events(store, task)
        .iter()
        .filter(|(kind, _)| kind == "ask-answered")
        .map(|(_, data)| {
            let data: serde_json::Value = serde_json::from_str(data).unwrap();
            data["answer"].as_str().unwrap().to_owned()
        })
        .collect();
    assert_eq!(answers, [r#"{"Go on?":"Yes"}"#], "the answers");
}

fn a_mismatched_step_ends_with_70() {
    let Spawned {
        checkout: _checkout,
        home,
        store,
        id,
        ..
    } = spawned(MISMATCH_SCRIPT, None);
    let exit_code = || store.session_of(id).unwrap().unwrap().exit_code;
    wait_for(&home, "exit code", || exit_code().is_some());
    assert_eq!(exit_code(), Some(70), "{}", screens(&home));
    let screens = screens(&home);
    assert!(screens.contains("fake claude: step 3"), "{screens}");
    assert!(screens.contains("worker-read-only"), "{screens}");
    assert!(!screens.contains("not reached"), "{screens}");
    assert!(
        !home.join("projects/frozen/notes.txt").exists(),
        "the refused write"
    );
}

fn a_scripted_task_closes() {
    let Spawned {
        checkout,
        home,
        store,
        id,
        ..
    } = spawned(SCRIPT, None);
    let checkout = checkout.path();
    wait_for(&home, "closed task", || {
        store.task(id).unwrap().state == TaskState::Closed
    });
    for kind in ["rules-injected", "ask-opened", "ask-answered"] {
        assert_ne!(
            count(&store, id, kind, ""),
            0,
            "{kind}: {:?}",
            events(&store, id)
        );
    }
    assert_ended_after_a_yes(&store, id);
    let used = all_models(&store.usage_task_tokens().unwrap().own(id));
    assert!(
        used.output > 0,
        "the transcript was counted: {used:?} {:?}\n{}",
        events(&store, id),
        screens(&home)
    );
    let refused = Path::new(env!("CARGO_TARGET_TMPDIR")).join("refused-kills.log");
    let refused = std::fs::read_to_string(refused).unwrap_or_default();
    let folder = checkout.file_name().unwrap().to_string_lossy();
    assert!(
        !refused.contains(folder.as_ref()),
        "the close left the session to end by itself: {refused}"
    );
    assert!(
        !screens(&home).contains("fake claude:"),
        "{}",
        screens(&home)
    );
}

fn typed_lines_drive_a_session() {
    let Spawned {
        checkout: _checkout,
        home,
        store,
        id,
        ..
    } = spawned(TYPED_SCRIPT, None);
    let host = ProcessHost::new(home.join("host/process"), Box::new(|_| Ok(())));
    let surface = host.panes().unwrap().into_iter().next().unwrap().surface;
    let type_line = |text: &str| {
        host.send_text(&surface, text).unwrap();
        host.send_key(&surface, Key::Enter).unwrap();
    };
    let asked = |times| count(&store, id, "ask-opened", "") == times;
    wait_for(&home, "first ask", || asked(1));
    type_line("Yes");
    wait_for(&home, "answer", || {
        count(&store, id, "ask-answered", "Yes") == 1
    });
    let state = || prompt_state(&host.read_screen(&surface, 20).unwrap());
    wait_for(&home, "input line", || state() == PromptState::Idle);
    type_line("not yet");
    wait_for(&home, "input line after the other line", || {
        let drawn = screens(&home)
            .lines()
            .filter(|line| line.trim_end() == "❯")
            .count();
        asked(2) || drawn == 2
    });
    assert!(!asked(2), "a line without the words ends no wait");
    type_line("carry on");
    wait_for(&home, "second ask", || asked(2));
    assert_eq!(
        state(),
        PromptState::Draft("carry on".to_owned()),
        "mid-turn the pane takes no line"
    );
    host.send_key(&surface, Key::Escape).unwrap();
    host.send_key(&surface, Key::Ctrl('u')).unwrap();
    type_line("/exit");
    wait_for(&home, "end of the program", || {
        !host.panes().unwrap().iter().any(|pane| pane.running)
    });
    assert_eq!(
        count(&store, id, "ask-answered", "/exit"),
        0,
        "`/exit` is no answer: {:?}",
        events(&store, id)
    );
    assert_ended_after_a_yes(&store, id);
    assert!(
        !screens(&home).contains("not reached"),
        "{}",
        screens(&home)
    );
    assert!(
        !screens(&home).contains("fake claude:"),
        "{}",
        screens(&home)
    );
}
/// Every file under `folder`.
fn files(folder: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .flat_map(|path| {
            if path.is_dir() {
                files(&path)
            } else {
                vec![path]
            }
        })
        .collect()
}

/// Runs `command` with `input` on its stdin, calling `meanwhile` before it waits for the end.
fn piped(mut command: Command, input: &str, meanwhile: impl FnOnce()) -> Output {
    let child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn_logged()
        .unwrap();
    let mut child = common::Running::new(child);
    child.input(input);
    meanwhile();
    let output = child.output();
    assert!(
        output.status.success(),
        "{:?}: {}",
        command.get_args(),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn a_live_token_stays_out_of_output_and_files() {
    let token = format!("made-up-eval-token-{}-never-a-login", std::process::id());
    let Spawned {
        checkout: _checkout,
        home,
        mut store,
        id,
        path,
        output,
    } = spawned(LIVE_SCRIPT, Some(&token));
    wait_for(&home, "refusal of the pane without the token", || {
        count(&store, id, "launch-error", "") == 1
    });
    let session = store.session_of(id).unwrap().unwrap();
    let with_token = |args: &[&str]| {
        let mut command = command(Some(&home), &home, &path, args);
        command.env(ENV_EVAL_TOKEN, &token);
        command
    };
    let in_session = |args: &[&str]| {
        let mut command = with_token(args);
        command
            .env(ENV_SESSION, &session.id)
            .env(ENV_CLAUDE_TOKEN, &token);
        command
    };
    let mut outputs = vec![output];

    let ask = NewAsk {
        task_id: Some(id),
        session_id: Some(session.id.clone()),
        kind: AskKind::Question,
        question: "Which unit?".to_owned(),
        options: vec!["seconds".to_owned(), "minutes".to_owned()],
        header: Some("Unit".to_owned()),
    };
    let ask = store.open_ask(&ask, Actor::Hook).unwrap().0;
    let call = serde_json::json!({
        "tool_name": "AskUserQuestion",
        "tool_input": { "questions": [{ "question": "Which unit?" }] },
    });
    let answers = home.join("answers");
    let asked = answers.join(format!("{}.asked.json", file_name_of(&session.rc_name)));
    let dialog = piped(
        in_session(&["eval", "answer-dialog"]),
        &call.to_string(),
        || {
            wait_for(&home, "questions of the dialog", || asked.is_file());
            let handed = serde_json::json!({ "ask": ask, "answers": { "Which unit?": "minutes" } });
            std::fs::write(
                answers.join(file_name_of(&session.rc_name)),
                handed.to_string(),
            )
            .unwrap();
        },
    );
    assert!(
        String::from_utf8_lossy(&dialog.stdout).contains("minutes"),
        "answered"
    );
    outputs.push(dialog);
    let start = serde_json::json!({ "session_id": session.id, "source": "startup" });
    outputs.push(piped(
        in_session(&["hook", "session-start"]),
        &start.to_string(),
        || {},
    ));
    outputs.push(succeeded(with_token(&[
        "backlog",
        "add",
        "app",
        "Something for later",
    ])));
    let task = id.0.to_string();
    let mut launch = with_token(&["launch", "--task", &task, "--session", &session.id]);
    let launched = launch.output_logged().unwrap();
    assert!(
        launched.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&launched.stdout),
        String::from_utf8_lossy(&launched.stderr)
    );
    assert_ne!(
        count(&store, id, "recap", ""),
        0,
        "{:?}",
        events(&store, id)
    );
    outputs.push(launched);

    assert_nowhere(&token, outputs, &home);
}

/// Fails when `token` is in what a command printed or in a file of `home`, the store and its log among them.
fn assert_nowhere(token: &str, outputs: Vec<Output>, home: &Path) {
    let holds = |bytes: &[u8]| {
        bytes
            .windows(token.len())
            .any(|window| window == token.as_bytes())
    };
    for output in outputs {
        for printed in [output.stdout, output.stderr] {
            assert!(!holds(&printed), "{}", String::from_utf8_lossy(&printed));
        }
    }
    let files = files(home);
    for name in ["state.db", "state.db-wal"] {
        assert!(files.contains(&home.join(name)), "{name} is read");
    }
    for file in files {
        let bytes = std::fs::read(&file).unwrap();
        assert!(!holds(&bytes), "the token is in {}", file.display());
    }
}

fn main() -> ExitCode {
    let mut args = std::env::args();
    let program = args.next().unwrap_or_default();
    if Path::new(&program)
        .file_stem()
        .is_some_and(|stem| stem == "claude")
    {
        return headwork_eval::main(args);
    }
    let args: Vec<String> = args.collect();
    let has = |flag: &str| args.iter().any(|arg| arg == flag);
    let tests: [(&str, fn()); 4] = [
        (CLOSES, a_scripted_task_closes),
        (TYPED, typed_lines_drive_a_session),
        (MISMATCH, a_mismatched_step_ends_with_70),
        (TOKEN, a_live_token_stays_out_of_output_and_files),
    ];
    if has("--list") {
        if !has("--ignored") {
            let mut out = std::io::stdout().lock();
            for (name, _) in tests {
                writeln!(out, "{name}: test").unwrap();
            }
        }
        return ExitCode::SUCCESS;
    }
    let exact = has("--exact");
    let filters: Vec<&String> = args.iter().filter(|arg| !arg.starts_with('-')).collect();
    let wanted = |name: &str| {
        filters.is_empty()
            || filters.iter().any(|filter| {
                if exact {
                    *filter == name
                } else {
                    name.contains(filter.as_str())
                }
            })
    };
    for (name, test) in tests {
        if wanted(name) {
            test();
        }
    }
    ExitCode::SUCCESS
}
