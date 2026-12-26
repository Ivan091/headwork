//! The fake claude over an eval home with the process host: a spawned task runs its script and closes through the checked
//! path. This test program is the fake too, when it is started under the name `claude`.
//!
//! It has no harness, so it answers the two calls `cargo test` and nextest make of one by itself.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::{Duration, Instant};

use headwork_adapters::forge::Forge;
use headwork_adapters::host::process::ProcessHost;
use headwork_adapters::host::{Key, TerminalHost as _};
use headwork_adapters::runtime::{ENV_ROLE, ENV_SESSION};
use headwork_adapters::spawn::Logged;
use headwork_core::watch::{PromptState, prompt_state};
use headwork_core::{SessionState, TaskState};
use headwork_store::{EventFilter, Store, TaskId, all_models};

const HEADWORK: &str = env!("CARGO_BIN_EXE_headwork");

const CLOSES: &str = "a_scripted_task_reports_is_done_exits_and_closes";
const TYPED: &str = "typed_lines_answer_prompt_and_end_a_session";
const MISMATCH: &str = "a_step_that_goes_another_way_ends_the_program_with_70";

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

fn executable(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

fn slashed(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

fn headwork(home: Option<&Path>, dir: &Path, path: &std::ffi::OsStr, args: &[&str]) {
    let mut command = Command::new(HEADWORK);
    command
        .args(args)
        .current_dir(dir)
        .env_remove(ENV_SESSION)
        .env_remove(ENV_ROLE)
        .env("PATH", path);
    if let Some(home) = home {
        command.env("HEADWORK_HOME", home);
    }
    let output = command.output_logged().unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// What the panes of the home showed.
fn screens(home: &Path) -> String {
    std::fs::read_dir(home.join("host/process/logs"))
        .into_iter()
        .flatten()
        .filter_map(|log| std::fs::read_to_string(log.ok()?.path()).ok())
        .collect()
}

/// A task spawned over a new eval home whose sessions play `script`; the home goes with the returned folder.
fn spawned(script: &str) -> (common::TestDir, PathBuf, Store, TaskId) {
    let checkout = common::tempdir();
    common::new_repo(checkout.path());
    let decoy = checkout.path().join("decoy");
    std::fs::create_dir(&decoy).unwrap();
    std::fs::copy(HEADWORK, decoy.join(executable("claude"))).unwrap();
    let old = std::env::var_os("PATH").unwrap();
    let path =
        std::env::join_paths(std::iter::once(decoy).chain(std::env::split_paths(&old))).unwrap();

    headwork(None, checkout.path(), &path, &["eval", "init", "fake"]);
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

    headwork(
        Some(&home),
        &home,
        &path,
        &["spawn", "app", "thing", &brief.display().to_string()],
    );

    let store = Store::open(&home.join("state.db")).unwrap();
    let id = store.find_task("app-thing").unwrap().unwrap().id;
    (checkout, home, store, id)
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
    let (_checkout, home, store, id) = spawned(MISMATCH_SCRIPT);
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
    let (checkout, home, store, id) = spawned(SCRIPT);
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
    let (_checkout, home, store, id) = spawned(TYPED_SCRIPT);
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
    let tests: [(&str, fn()); 3] = [
        (CLOSES, a_scripted_task_closes),
        (TYPED, typed_lines_drive_a_session),
        (MISMATCH, a_mismatched_step_ends_with_70),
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
