//! A spawn over a test scratch home with `[machine] host = "process"`: the pane really runs `headwork launch`.
//!
//! `claude` is a copy of `headwork` put first on `PATH`, which refuses the flags of a session and exits, so no test can
//! start a real Claude.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::path::Path;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use headwork::home::Home;
use headwork::ops::host_for;
use headwork_adapters::host::process::ProcessHost;
use headwork_adapters::host::{Target, TerminalHost as _};
use headwork_adapters::proc;
use headwork_adapters::spawn::Logged;

const HEADWORK: &str = env!("CARGO_BIN_EXE_headwork");

fn headwork(home: &Path, path: &std::ffi::OsStr, args: &[&str]) -> Output {
    Command::new(HEADWORK)
        .args(args)
        .env_remove("HEADWORK_SESSION")
        .env_remove("HEADWORK_ROLE")
        .env("PATH", path)
        .env("HEADWORK_HOME", home)
        .env("HEADWORK_CLAUDE_JSON", home.join(".claude.json"))
        .env("HEADWORK_CLAUDE_DIR", home.join(".claude"))
        .output_logged()
        .unwrap()
}

fn slashed(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

#[test]
fn a_spawned_task_runs_launch_and_the_program_exits() {
    let dir = common::tempdir();
    let home = dir.path().join("home");
    let main = dir.path().join("main");
    common::new_repo_with_origin(&main, &dir.path().join("origin.git"));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        home.join("config.toml"),
        format!(
            "[machine]\nhost = \"process\"\n\n[project.app]\nmain = \"{}\"\n",
            slashed(&main)
        ),
    )
    .unwrap();
    let brief = home.join("brief.md");
    std::fs::write(&brief, "# Task\n\nDo it.\n").unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let claude = bin.join(format!("claude{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(HEADWORK, claude).unwrap();
    let old = std::env::var_os("PATH").unwrap();
    let path =
        std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&old))).unwrap();

    let spawned = headwork(
        &home,
        &path,
        &["spawn", "app", "thing", &brief.display().to_string()],
    );
    assert!(
        spawned.status.success(),
        "{}",
        String::from_utf8_lossy(&spawned.stderr)
    );

    let host = ProcessHost::new(home.join("host/process"), Box::new(|_| Ok(())));
    let deadline = Instant::now() + Duration::from_secs(120);
    let pane = loop {
        let pane = host.panes().unwrap().into_iter().next().unwrap();
        if !pane.running {
            break pane;
        }
        assert!(Instant::now() < deadline, "`headwork launch` still runs");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(pane.command.contains(" launch --task "), "{}", pane.command);
    let screen = host.read_screen(&pane.surface, 200).unwrap().text;
    assert!(
        screen.contains("--session-id"),
        "the program `launch` started answered in the pane: {screen}"
    );

    let store = headwork_store::Store::open(&home.join("state.db")).unwrap();
    let task = store.find_task("app-thing").unwrap().unwrap();
    let session = store.session_of(task.id).unwrap().unwrap();
    assert_eq!(session.launcher_pid, pane.pid, "the pane ran the launcher");
    assert!(
        session.claude_pid.is_some(),
        "the launcher started a program"
    );
}

#[test]
fn an_eval_home_does_not_end_a_process_its_store_never_recorded() {
    let dir = common::tempdir();
    let root = dir.path().join("target/headwork-eval/demo");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("config.toml"), "[machine]\nhost = \"process\"\n").unwrap();
    let home = Home::at(Some(root.clone())).unwrap();
    drop(headwork_store::Store::open(&root.join("state.db")).unwrap());
    let host = host_for(&home, &home.load_config().unwrap()).unwrap();
    let (workspace, _) = host.ensure_workspace("app", &root).unwrap();
    let sleeper: Vec<String> = if cfg!(windows) {
        ["ping", "-n", "120", "127.0.0.1"].map(str::to_owned).into()
    } else {
        ["sleep", "120"].map(str::to_owned).into()
    };
    let pane = host
        .spawn(&workspace, &root, "app/thing", &sleeper, &Target::Tab)
        .unwrap();
    let error = host.kill_agent(&pane.agent).unwrap_err().to_string();
    let pid = pane.pid.unwrap();
    let alive = proc::is_alive(pid).unwrap();
    proc::kill_tree(pid).unwrap();
    assert!(error.contains("did not record it"), "{error}");
    assert!(alive, "the program was left alone");
}

#[test]
fn a_sandbox_home_may_not_name_the_process_host() {
    let dir = common::tempdir();
    let home = dir.path().join("target/headwork-dev/demo");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("config.toml"), "[machine]\nhost = \"process\"\n").unwrap();
    let path = std::env::var_os("PATH").unwrap();
    let output = headwork(&home, &path, &["board"]);
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "refused");
    assert!(error.contains("test double"), "{error}");
}
