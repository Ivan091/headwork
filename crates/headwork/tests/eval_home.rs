//! Eval homes: `headwork eval init` in a temporary checkout, what the home it makes refuses, and the kill guard over it.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::io::{BufRead as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use headwork::home::Home;
use headwork::ops::eval::{Patience, answer_dialog};
use headwork::ops::launch::{StartMode, claude_command_with};
use headwork::ops::plugin_files;
use headwork::ops::session_procs;
use headwork_adapters::proc::{self, ProcessIdentity, RecordedPid};
use headwork_adapters::runtime::{ENV_ROLE, ENV_SESSION};
use headwork_adapters::spawn::Logged;
use headwork_core::backlog::TaskHolds;
use headwork_core::{
    Actor, AskKind, CloseMode, MergeMode, PermissionMode, ProjectName, Role, Slug, TaskRequest,
    TaskShape,
};
use headwork_store::{Launched, NewAsk, NewSession, NewTask, Store, TaskId};

/// A temporary git checkout to make eval homes in.
struct Checkout {
    dir: common::TestDir,
}

impl Checkout {
    fn new() -> Self {
        let dir = common::tempdir();
        common::new_repo(dir.path());
        Self { dir }
    }

    fn run(&self, home: Option<&Path>, args: &[&str]) -> Output {
        self.command(home, args).output_logged().unwrap()
    }

    fn command(&self, home: Option<&Path>, args: &[&str]) -> Command {
        let unused = self.dir.path().join("unused-home");
        let mut command = Command::new(env!("CARGO_BIN_EXE_headwork"));
        command
            .current_dir(self.dir.path())
            .args(args)
            .env_remove(ENV_SESSION)
            .env_remove(ENV_ROLE)
            .env("HEADWORK_HOME", home.unwrap_or(&unused));
        command
    }

    fn init(&self, name: &str) -> PathBuf {
        let output = self.run(None, &["eval", "init", name, "--json"]);
        assert!(output.status.success(), "eval init: {}", stderr(&output));
        let made: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(made["session"], format!("hw-eval-{name}"), "its session");
        PathBuf::from(made["home"].as_str().unwrap())
    }

    fn refused(&self, home: &Path, args: &[&str], needle: &str) {
        let output = self.run(Some(home), args);
        assert!(!output.status.success(), "headwork {args:?} is refused");
        assert!(
            stderr(&output).contains(needle),
            "headwork {args:?} says `{needle}`: {}",
            stderr(&output)
        );
    }
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn slashed(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

/// A project `app` in the home with a repository of its own and a bare origin beside it, and the config that names it.
fn with_project(home: &Path, extra: &str) -> PathBuf {
    let main = home.join("projects/app");
    let origin = home.join("origins/app.git");
    common::new_repo_with_origin(&main, &origin);
    configure(home, &main, extra);
    main
}

fn configure(home: &Path, main: &Path, extra: &str) {
    std::fs::write(
        home.join("config.toml"),
        format!(
            "[machine]\n\n[project.app]\nmain = \"{}\"\n{extra}",
            slashed(main)
        ),
    )
    .unwrap();
}

/// Records a task of the project `app`, as a spawn would.
fn add_task(home: &Home, store: &mut Store) -> TaskId {
    let config = home.load_config().unwrap();
    store.sync_projects(&config).unwrap();
    store
        .create_task(
            &config,
            &NewTask {
                loop_spec: None,
                request: TaskRequest {
                    project: ProjectName::new("app").unwrap(),
                    slug: Slug::new("thing").unwrap(),
                    kind: "task".to_owned(),
                    model: None,
                    effort: None,
                    in_main: false,
                    keep: false,
                    close: CloseMode::Silent,
                    review: None,
                    decision: None,
                    merge: MergeMode::Auto,
                },
                brief_path: home.root().join("brief.md").display().to_string(),
                depends_on: None,
                permission_mode: PermissionMode::Auto,
                shape: TaskShape::Plain,
                holds: TaskHolds::default(),
            },
            Actor::User,
        )
        .unwrap()
        .id
}

/// Records the session `s-1` of `role`, a worker's with a task of its own, launched by `process` when given.
fn add_session(home: &Home, store: &mut Store, role: Role, process: Option<&Sleeper>) {
    let task_id = (role == Role::Worker).then(|| add_task(home, store));
    let session = NewSession {
        id: "s-1".to_owned(),
        task_id,
        role,
        rc_name: "thing".to_owned(),
        host: "zellij".to_owned(),
        host_workspace: None,
        host_surface: None,
    };
    store.record_session(&session, Actor::User).unwrap();
    if let Some(process) = process {
        let record = process.record();
        let launcher = Launched {
            pid: record.pid,
            identity: record.identity.as_ref(),
        };
        store.session_launcher_recorded("s-1", launcher).unwrap();
    }
}

#[test]
fn eval_init_makes_a_bare_home_and_keeps_one_that_holds_something() {
    let checkout = Checkout::new();
    let home = checkout.init("demo");
    assert!(
        slashed(&home).ends_with("target/headwork-eval/demo"),
        "under the checkout's target: {}",
        home.display()
    );
    assert!(home.join("state.db").is_file(), "the store is made");
    assert_eq!(
        std::fs::read_to_string(home.join("config.toml")).unwrap(),
        "[machine]\n",
        "a minimal config"
    );
    let board = checkout.run(Some(&home), &["board"]);
    assert!(board.status.success(), "{}", stderr(&board));
    std::fs::write(home.join("kept"), "x").unwrap();
    let again = checkout.run(None, &["eval", "init", "demo"]);
    assert!(!again.status.success(), "kept without --force");
    assert!(stderr(&again).contains("--force"), "{}", stderr(&again));
    let forced = checkout.run(None, &["eval", "init", "demo", "--force"]);
    assert!(forced.status.success(), "{}", stderr(&forced));
    assert!(!home.join("kept").exists(), "replaced");
    let bad = checkout.run(None, &["eval", "init", "Not_Kebab"]);
    assert!(!bad.status.success(), "a name that is not kebab-case");
}

#[test]
fn a_project_inside_the_home_runs_and_one_that_leads_outside_is_refused_at_load() {
    let checkout = Checkout::new();
    let home = checkout.init("demo");
    let main = with_project(&home, "");
    let inside = checkout.run(Some(&home), &["board"]);
    assert!(inside.status.success(), "{}", stderr(&inside));
    let tick = checkout.run(Some(&home), &["tick"]);
    assert!(tick.status.success(), "{}", stderr(&tick));

    let outside = checkout.dir.path().join("real");
    common::new_repo(&outside);
    let needle = "outside the eval home";
    configure(&home, &outside, "");
    for args in [["board"].as_slice(), &["tick"], &["backlog", "start", "1"]] {
        checkout.refused(&home, args, needle);
    }

    let writable = format!(
        "extra_writable = [{{ path = \"{}\" }}]\n",
        slashed(&outside)
    );
    let worktrees = format!("worktree_path = \"{}/{{slug}}\"\n", slashed(&outside));
    let linked = home.join("projects/linked");
    common::git(
        &outside,
        &["worktree", "add", "-q", "--detach", &slashed(&linked)],
    );
    configure(&home, &linked, "");
    checkout.refused(&home, &["board"], "no repository of its own");

    let done_check = "[project.app.done_check]\nkinds = [\"code\"]\ncommand = [\"true\"]\n";
    let cases = [
        (done_check, "done_check"),
        ("worktree_remove = \"rm -r ../../{slug}\"\n", "worktrees"),
        (worktrees.as_str(), needle),
        (writable.as_str(), needle),
        (
            "worktree_new = \"git worktree add ../../../{slug}\"\n",
            "worktrees",
        ),
    ];
    for (extra, needle) in cases {
        configure(&home, &main, extra);
        checkout.refused(&home, &["board"], needle);
    }

    configure(&home, &main, "");
    for url in [
        "git@github.com:me/real.git".to_owned(),
        "https://github.com/me/real.git".to_owned(),
        slashed(&outside),
    ] {
        common::git(&main, &["remote", "set-url", "origin", &url]);
        checkout.refused(&home, &["board"], needle);
    }

    let origin = slashed(&home.join("origins/app.git"));
    common::git(&main, &["remote", "set-url", "origin", &origin]);
    let restored = checkout.run(Some(&home), &["board"]);
    assert!(restored.status.success(), "{}", stderr(&restored));
    let origins = slashed(&home.join("origins"));
    for key in [
        "remote.origin.pushurl".to_owned(),
        "remote.second.url".to_owned(),
    ] {
        common::git(&main, &["config", &key, "https://github.com/me/real.git"]);
        checkout.refused(&home, &["board"], needle);
        common::git(&main, &["config", "--unset", &key]);
    }
    for rule in ["insteadOf", "pushInsteadOf"] {
        let key = format!("url.https://github.com/me.{rule}");
        common::git(&main, &["config", &key, &origins]);
        checkout.refused(&home, &["board"], needle);
        common::git(&main, &["config", "--unset", &key]);
    }

    let bare = home.join("projects/no-repository");
    std::fs::create_dir(&bare).unwrap();
    configure(&home, &bare, "");
    checkout.refused(&home, &["board"], "no repository of its own");
}

#[test]
fn a_recorded_worktree_outside_the_home_is_refused() {
    let checkout = Checkout::new();
    let root = checkout.init("demo");
    with_project(&root, "");
    let home = Home::at(Some(root.clone())).unwrap();
    let mut store = home.open_store().unwrap();
    let task = add_task(&home, &mut store);
    let record = |store: &mut Store, folder: &Path| {
        store
            .record_worktree(task, &slashed(folder), "thing", Actor::User)
            .unwrap();
    };
    record(&mut store, &root.join("projects/app-thing"));
    drop(store);
    let mut store = home.open_store().unwrap();
    record(&mut store, &checkout.dir.path().join("elsewhere"));
    drop(store);
    checkout.refused(&root, &["board"], "outside the home");
    checkout.refused(&root, &["board"], "headwork eval init demo --force");
}

#[test]
fn commands_beyond_the_lifecycle_and_paths_outside_are_refused() {
    let checkout = Checkout::new();
    let home = checkout.init("demo");
    for args in [
        ["install"].as_slice(),
        &["update"],
        &["migrate", "list"],
        &["gate", "status"],
        &["tick", "--install"],
    ] {
        checkout.refused(&home, args, "not part of the lifecycle");
    }
    let brief = checkout.dir.path().join("brief.md");
    std::fs::write(&brief, "Goal: x\n").unwrap();
    checkout.refused(
        &home,
        &["spawn", "app", "x", &slashed(&brief)],
        "outside the eval home",
    );
    let other = checkout.dir.path().join("other-home");
    checkout.refused(
        &home,
        &[
            "exited",
            "--session",
            "s",
            "--launcher-pid",
            "1",
            "--home",
            &slashed(&other),
        ],
        "leads out of the eval home",
    );
    let twin = Checkout::new();
    let theirs = twin.init("demo");
    let launch = twin.run(
        Some(&home),
        &[
            "launch",
            "--task",
            "1",
            "--session",
            "s",
            "--home",
            &slashed(&theirs),
        ],
    );
    assert!(
        !stderr(&launch).contains("leads out"),
        "a pane of the session two checkouts share runs over its own home: {}",
        stderr(&launch)
    );
    assert!(!other.exists(), "the other home was not touched");
}

#[cfg(unix)]
#[test]
fn a_link_that_leads_outside_is_refused_and_one_that_stays_inside_is_not() {
    let checkout = Checkout::new();
    let other = common::tempdir();
    let real = other.path().join("state.db");
    std::fs::write(&real, "the user's store").unwrap();

    let evil = checkout.init("real").with_file_name("evil");
    std::os::unix::fs::symlink(other.path(), &evil).unwrap();
    checkout.refused(&evil, &["board"], "which is not one");

    let inner = checkout.init("inner");
    std::os::unix::fs::symlink(&real, inner.join("projects/link")).unwrap();
    checkout.refused(&inner, &["board"], "symbolic link");

    let hard = checkout.init("hard");
    std::fs::hard_link(&real, hard.join("projects/linked")).unwrap();
    checkout.refused(&hard, &["board"], "hard link");

    let own = checkout.init("own");
    std::fs::write(own.join("projects/built"), "x").unwrap();
    std::fs::hard_link(own.join("projects/built"), own.join("projects/again")).unwrap();
    let ran = checkout.run(Some(&own), &["board"]);
    assert!(ran.status.success(), "as cargo links: {}", stderr(&ran));
}

/// A process that sleeps until it is ended.
struct Sleeper {
    child: Child,
    started: Option<ProcessIdentity>,
}

impl Sleeper {
    fn start() -> Self {
        let mut command = if cfg!(windows) {
            let mut ping = Command::new("ping");
            ping.args(["-n", "120", "127.0.0.1"]);
            ping
        } else {
            let mut sleep = Command::new("sleep");
            sleep.arg("120");
            sleep
        };
        let child = command.stdout(Stdio::null()).spawn().unwrap();
        let started = proc::identify(child.id());
        Self { child, started }
    }

    /// The process as it was when it started, whatever runs under its pid now.
    fn record(&self) -> RecordedPid {
        RecordedPid {
            pid: self.child.id(),
            identity: self.started.clone(),
            recorded_at: None,
        }
    }
}

impl Drop for Sleeper {
    fn drop(&mut self) {
        drop(self.child.kill());
        drop(self.child.wait());
    }
}

#[test]
fn only_a_process_the_home_recorded_is_ended() {
    let checkout = Checkout::new();
    let root = checkout.init("demo");
    with_project(&root, "");
    let home = Home::at(Some(root)).unwrap();
    let recorded = Sleeper::start();
    let stranger = Sleeper::start();
    let mut store = home.open_store().unwrap();
    add_session(&home, &mut store, Role::Worker, Some(&recorded));
    drop(store);

    let refused = session_procs::end(&home, &[stranger.record()]).unwrap_err();
    assert!(
        refused.to_string().contains("did not record it"),
        "{refused:#}"
    );
    assert!(
        session_procs::runs(&home, &stranger.record()),
        "the stranger still runs"
    );

    let ended = session_procs::end(&home, &[recorded.record()]).unwrap();
    assert!(ended.any, "the recorded one is ended");
}

#[test]
fn a_forced_init_ends_what_the_old_home_recorded_and_replaces_one_it_cannot_open() {
    let checkout = Checkout::new();
    let root = checkout.init("demo");
    let main = with_project(&root, "");
    let home = Home::at(Some(root.clone())).unwrap();
    let recorded = Sleeper::start();
    let stranger = Sleeper::start();
    let mut store = home.open_store().unwrap();
    add_session(&home, &mut store, Role::Worker, Some(&recorded));
    drop(store);
    common::git(
        &main,
        &["remote", "add", "up", "https://github.com/me/x.git"],
    );
    checkout.refused(&root, &["close", "app-thing"], "--force");

    let store = rusqlite::Connection::open(root.join("state.db")).unwrap();
    store
        .pragma_update(None, "user_version", 1_000_000)
        .unwrap();
    drop(store);
    let forced = checkout.run(None, &["eval", "init", "demo", "--force"]);
    assert!(forced.status.success(), "{}", stderr(&forced));
    assert!(
        !session_procs::runs(&home, &recorded.record()),
        "what the home recorded is ended"
    );
    assert!(
        session_procs::runs(&home, &stranger.record()),
        "nothing else is"
    );
    assert!(!main.exists(), "the projects are gone");

    std::fs::write(root.join("state.db"), "no store at all").unwrap();
    let broken = checkout.run(None, &["eval", "init", "demo", "--force"]);
    assert!(broken.status.success(), "{}", stderr(&broken));
    assert!(
        String::from_utf8_lossy(&broken.stdout).contains("could not be read"),
        "it says what it could not know"
    );
}

/// Runs `hook <event>` of the session `s-1` for a Bash `command` in `cwd` and returns its exit code.
fn bash_hook(checkout: &Checkout, home: &Path, event: &str, cwd: &Path, command: &str) -> i32 {
    let input = serde_json::json!({
        "session_id": "s-1",
        "cwd": slashed(cwd),
        "tool_name": "Bash",
        "tool_input": { "command": command },
        "tool_response": {},
    });
    let mut child = checkout
        .command(Some(home), &["hook", event])
        .env(ENV_SESSION, "s-1")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    writeln!(child.stdin.take().unwrap(), "{input}").unwrap();
    child.wait().unwrap().code().unwrap()
}

/// Makes `link` lead to the folder `to`: a symbolic link, on Windows a junction, which needs no right to make.
fn link_folder(to: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, link).unwrap();
    #[cfg(windows)]
    {
        let made = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .args([link, to].map(|path| path.display().to_string().replace('/', "\\")))
            .output_logged()
            .unwrap();
        assert!(made.status.success(), "mklink: {}", stderr(&made));
    }
}

#[test]
fn a_hook_that_cannot_judge_a_call_over_an_eval_home_refuses_it() {
    let checkout = Checkout::new();
    let root = checkout.init("demo");
    let main = with_project(&root, "");
    let home = Home::at(Some(root.clone())).unwrap();
    let mut store = home.open_store().unwrap();
    add_session(&home, &mut store, Role::Worker, None);
    drop(store);
    let hook = |home: &Path, event: &str| bash_hook(&checkout, home, event, &main, "ls");
    assert_eq!(hook(&root, "pre-tool-use"), 0, "a plain call runs");
    common::git(
        &main,
        &["remote", "add", "up", "https://github.com/me/x.git"],
    );
    assert_eq!(hook(&root, "pre-tool-use"), 2, "blocked, not let through");
    assert_eq!(hook(&root, "stop"), 1, "only a tool call is blocked");
    common::git(&main, &["remote", "remove", "up"]);
    assert_eq!(hook(&root, "pre-tool-use"), 0, "put right, it runs again");
    link_folder(&root.join("origins"), &main.join("link"));
    checkout.refused(&root, &["board"], "symbolic link");
    assert_eq!(
        hook(&root, "pre-tool-use"),
        2,
        "blocked too when the home itself is refused"
    );
    assert_eq!(hook(&root, "stop"), 1, "again only a tool call");

    let plain = checkout.dir.path().join("plain");
    std::fs::create_dir(&plain).unwrap();
    std::fs::write(plain.join("config.toml"), "not toml").unwrap();
    assert_eq!(
        hook(&plain, "pre-tool-use"),
        1,
        "an ordinary home keeps its way"
    );
}

#[test]
fn a_worktree_a_worker_makes_outside_the_home_is_not_taken_as_its_own() {
    let checkout = Checkout::new();
    let root = checkout.init("demo");
    let main = with_project(&root, "");
    let home = Home::at(Some(root.clone())).unwrap();
    let mut store = home.open_store().unwrap();
    add_session(&home, &mut store, Role::Worker, None);
    drop(store);
    let elsewhere = checkout.dir.path().join("elsewhere");
    let inside = root.join("projects/app-more");
    for folder in [&elsewhere, &inside] {
        let line = format!("git worktree add --detach {}", slashed(folder));
        bash_hook(&checkout, &root, "pre-tool-use", &main, &line);
        common::git(
            &main,
            &["worktree", "add", "-q", "--detach", &slashed(folder)],
        );
        bash_hook(&checkout, &root, "post-tool-use", &main, &line);
    }
    let store = home.open_store().unwrap();
    let recorded: Vec<PathBuf> = store
        .recorded_worktrees()
        .unwrap()
        .into_iter()
        .map(|(_, row, _)| PathBuf::from(row.path))
        .collect();
    assert_eq!(recorded.len(), 1, "one is taken: {recorded:?}");
    assert!(home.contains(&recorded[0]), "the one inside: {recorded:?}");
    let log = checkout.run(Some(&root), &["log", "--limit", "200"]);
    assert!(
        String::from_utf8_lossy(&log.stdout).contains("worktree-outside-home"),
        "the other is logged"
    );
}

/// A running `mcp --serve` of the session `s-1`.
struct Served {
    child: Child,
    answers: std::io::BufReader<std::process::ChildStdout>,
}

impl Served {
    fn start(checkout: &Checkout, home: &Path) -> Self {
        let mut child = checkout
            .command(Some(home), &["mcp", "--serve"])
            .env(ENV_SESSION, "s-1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let answers = std::io::BufReader::new(child.stdout.take().unwrap());
        Self { child, answers }
    }

    fn call(&mut self, tool: &str, arguments: &serde_json::Value) -> String {
        let request = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": tool, "arguments": arguments },
        });
        writeln!(self.child.stdin.as_mut().unwrap(), "{request}").unwrap();
        let mut answer = String::new();
        self.answers.read_line(&mut answer).unwrap();
        answer
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        drop(self.child.wait());
    }
}

#[test]
fn the_tools_of_a_worker_stay_with_the_lifecycle_and_inside_the_home() {
    let checkout = Checkout::new();
    let root = checkout.init("demo");
    let main = with_project(&root, "");
    let home = Home::at(Some(root.clone())).unwrap();
    let mut store = home.open_store().unwrap();
    add_session(&home, &mut store, Role::Worker, None);
    drop(store);
    let added = checkout.run(Some(&root), &["backlog", "add", "app", "a thing"]);
    assert!(added.status.success(), "{}", stderr(&added));
    let secret = checkout.dir.path().join("secret.png");
    std::fs::write(&secret, "x").unwrap();
    let mut served = Served::start(&checkout, &root);
    let none = serde_json::json!({});
    let job = serde_json::json!({ "label": "x", "argv": ["echo"] });
    for (tool, arguments) in [
        ("job_start", &job),
        ("item_unblock", &none),
        ("migrate_list", &none),
    ] {
        let answer = served.call(tool, arguments);
        assert!(
            answer.contains("not part of the lifecycle"),
            "{tool}: {answer}"
        );
    }
    let output = serde_json::json!({
        "id": 1, "kind": "preview", "title": "t", "path": slashed(&secret),
    });
    let tab = serde_json::json!({ "argv": ["echo"], "cwd": slashed(checkout.dir.path()) });
    let release = served.call("release", &none);
    assert!(release.contains("eval home"), "release: {release}");
    let helper = served.call("helper_tab", &tab);
    assert!(
        helper.contains("lies outside the eval home"),
        "helper_tab: {helper}"
    );
    assert!(!served.call("board", &none).contains("error"), "board runs");

    common::git(
        &main,
        &["remote", "add", "up", "https://github.com/me/x.git"],
    );
    let refused = served.call("board", &none);
    assert!(
        refused.contains("outside the eval home"),
        "a config refused while the server runs refuses its calls: {refused}"
    );
    common::git(&main, &["remote", "remove", "up"]);
    assert!(
        !served
            .call("board", &none)
            .contains("outside the eval home"),
        "and it goes on once that is put right"
    );
    drop(served);

    let store = rusqlite::Connection::open(root.join("state.db")).unwrap();
    store
        .execute("UPDATE sessions SET role = 'console', task_id = NULL", [])
        .unwrap();
    drop(store);
    let mut console = Served::start(&checkout, &root);
    for tool in [
        "update",
        "desk_restart",
        "control_restart",
        "backlog_unblock",
        "clean",
        "release",
    ] {
        let answer = console.call(tool, &serde_json::json!({ "id": 1 }));
        assert!(
            answer.contains("not part of the lifecycle"),
            "{tool}: {answer}"
        );
    }
    let answer = console.call("item_output_add", &output);
    assert!(
        answer.contains("lies outside the eval home"),
        "item_output_add: {answer}"
    );
}

#[test]
fn a_tick_and_a_rule_over_an_eval_home_leave_the_machine_and_github_alone() {
    let checkout = Checkout::new();
    let root = checkout.init("demo");
    with_project(&root, "");
    let spawned = checkout.dir.path().join("spawned.log");
    let stages = |home: &Path| -> Vec<String> {
        let ran = checkout
            .command(Some(home), &["tick", "--json"])
            .env("HEADWORK_SPAWN_LOG", &spawned)
            .output_logged()
            .unwrap();
        assert!(ran.status.success(), "{}", stderr(&ran));
        let report: serde_json::Value = serde_json::from_slice(&ran.stdout).unwrap();
        report["stages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|stage| stage["stage"].as_str().unwrap().to_owned())
            .collect()
    };
    let eval = stages(&root);
    let rule = checkout
        .command(
            Some(&root),
            &["rule", "test", "gh pr merge 1 --merge", "--cwd"],
        )
        .arg(root.join("projects/app"))
        .env("HEADWORK_SPAWN_LOG", &spawned)
        .output_logged()
        .unwrap();
    assert!(rule.status.code().is_some(), "it decided");
    let log = std::fs::read_to_string(&spawned).unwrap();
    assert!(
        log.lines().any(|line| line.starts_with("git")),
        "the log is kept: {log}"
    );
    assert!(
        !log.lines().any(|line| line.starts_with("gh")),
        "GitHub was not asked: {log}"
    );
    let every = headwork_core::tick_cadence::STAGES
        .iter()
        .map(|(name, _)| *name);
    let (left_out, expected): (Vec<&str>, Vec<&str>) =
        every.partition(|name| headwork::ops::tick::MACHINE_STAGES.contains(name));
    assert_eq!(
        left_out.len(),
        headwork::ops::tick::MACHINE_STAGES.len(),
        "each names a stage"
    );
    assert_eq!(eval, expected, "a full pass but for the machine's stages");
}

/// What Claude Code hands the hook of an `AskUserQuestion` call with `questions`.
fn asked(questions: &[&str]) -> serde_json::Value {
    let questions: Vec<serde_json::Value> = questions
        .iter()
        .map(|question| {
            serde_json::json!({
                "question": question,
                "header": "Unit",
                "options": [{ "label": "seconds" }, { "label": "minutes" }],
                "multiSelect": false,
            })
        })
        .collect();
    serde_json::json!({ "tool_name": "AskUserQuestion", "tool_input": { "questions": questions } })
}

/// A live eval home with the running session `s-1`, named `thing`.
fn live_home(checkout: &Checkout) -> (Home, Store) {
    let root = checkout.init("live");
    with_project(&root, "");
    std::fs::write(root.join("live"), "").unwrap();
    let home = Home::at(Some(root)).unwrap();
    let mut store = home.open_store().unwrap();
    add_session(&home, &mut store, Role::Worker, None);
    (home, store)
}

/// Opens the ask of the session's own dialog, as headwork's hook does.
fn open_ask(store: &mut Store, question: &str) -> i64 {
    let ask = NewAsk {
        task_id: None,
        session_id: Some("s-1".to_owned()),
        kind: AskKind::Question,
        question: question.to_owned(),
        options: vec!["seconds".to_owned(), "minutes".to_owned()],
        header: Some("Unit".to_owned()),
    };
    store.open_ask(&ask, Actor::Hook).unwrap().0
}

const SHORT: Patience = Patience {
    ask: Duration::from_millis(300),
    answer: Duration::from_millis(600),
};

/// The runner's part of one dialog: waits for the questions the hook of the session `thing` writes, checks them and writes
/// `answers`.
fn answer_as_the_runner(
    home: &Path,
    ask: i64,
    input: &serde_json::Value,
    answers: &serde_json::Value,
) {
    let folder = home.join("answers");
    let question_file = folder.join("thing.asked.json");
    let deadline = Instant::now() + PLAYED.ask;
    let asked: serde_json::Value = loop {
        if let Some(asked) = std::fs::read_to_string(&question_file)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
        {
            break asked;
        }
        assert!(Instant::now() < deadline, "no {}", question_file.display());
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(asked["ask"], ask, "{asked}");
    assert_eq!(asked["input"], input["tool_input"], "{asked}");
    let handed = serde_json::json!({ "ask": ask, "answers": answers });
    std::fs::write(folder.join("thing"), handed.to_string()).unwrap();
}

/// Checks what the hook printed for the call `input` answered with `answers`.
fn assert_allowed(
    said: &serde_json::Value,
    input: &serde_json::Value,
    answers: &serde_json::Value,
) {
    let said = &said["hookSpecificOutput"];
    assert_eq!(said["hookEventName"], "PreToolUse", "{said}");
    assert_eq!(said["permissionDecision"], "allow", "{said}");
    let updated = &said["updatedInput"];
    assert_eq!(
        updated["questions"], input["tool_input"]["questions"],
        "the call as it was: {said}"
    );
    assert_eq!(&updated["answers"], answers, "{said}");
}

/// The answer `minutes` to each of `questions`.
fn minutes(questions: &[&str]) -> serde_json::Value {
    let answers: serde_json::Map<String, serde_json::Value> = questions
        .iter()
        .map(|question| ((*question).to_owned(), "minutes".into()))
        .collect();
    answers.into()
}

const PLAYED: Patience = Patience {
    ask: Duration::from_secs(20),
    answer: Duration::from_secs(20),
};

#[test]
fn the_dialog_hook_allows_the_call_with_the_answer_of_every_question() {
    let checkout = Checkout::new();
    let (home, mut store) = live_home(&checkout);
    for questions in [
        vec!["Which unit?"],
        vec!["Which unit?", "Which file?", "Which day?"],
    ] {
        let ask = open_ask(&mut store, questions[0]);
        let answers = minutes(&questions);
        let input = asked(&questions);
        let said = std::thread::scope(|scope| {
            let hook = scope.spawn(|| answer_dialog(&home, "s-1", &input, PLAYED));
            answer_as_the_runner(home.root(), ask, &input, &answers);
            hook.join().unwrap().unwrap().unwrap()
        });
        assert_allowed(&said, &input, &answers);
        assert_eq!(
            std::fs::read_dir(home.root().join("answers"))
                .unwrap()
                .count(),
            0,
            "nothing is left for the next ask"
        );
    }
}

/// The arguments the dialog hook of the plugin written for `home` passes to headwork.
fn dialog_hook_arguments(home: &Home) -> Vec<String> {
    let plugin = plugin_files::write(home, Path::new("S:/bin/headwork.exe")).unwrap();
    let hooks = std::fs::read_to_string(plugin.join("hooks/hooks.json")).unwrap();
    let hooks: serde_json::Value = serde_json::from_str(&hooks).unwrap();
    let command = hooks["hooks"]["PreToolUse"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["matcher"] == "AskUserQuestion")
        .and_then(|entry| entry["hooks"][0]["command"].as_str())
        .unwrap();
    let (_, arguments) = command.rsplit_once('"').unwrap();
    arguments.split_whitespace().map(str::to_owned).collect()
}

#[test]
fn the_dialog_hook_command_prints_the_answer() {
    let checkout = Checkout::new();
    let (home, mut store) = live_home(&checkout);
    let ask = open_ask(&mut store, "Which unit?");
    let input = asked(&["Which unit?"]);
    let answers = minutes(&["Which unit?"]);
    let arguments = dialog_hook_arguments(&home);
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let hook = checkout
        .command(Some(home.root()), &arguments)
        .env(ENV_SESSION, "s-1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn_logged()
        .unwrap();
    let mut hook = common::Running::new(hook);
    hook.input(&input.to_string());
    answer_as_the_runner(home.root(), ask, &input, &answers);
    let output = hook.output();
    assert!(output.status.success(), "{}", stderr(&output));
    let said = serde_json::from_slice(&output.stdout).unwrap();
    assert_allowed(&said, &input, &answers);
}

#[test]
fn the_dialog_hook_leaves_a_refused_an_unanswered_and_an_ordinary_call_alone() {
    let checkout = Checkout::new();
    let (home, mut store) = live_home(&checkout);
    let input = asked(&["Which unit?"]);
    let silent = |home: &Home| answer_dialog(home, "s-1", &input, SHORT).unwrap();
    assert_eq!(silent(&home), None, "headwork refused the call");
    let ask = open_ask(&mut store, "Another question?");
    assert_eq!(silent(&home), None, "the ask of another call");
    let own = open_ask(&mut store, "Which unit?");
    assert_eq!(silent(&home), None, "no answer came");
    let folder = home.root().join("answers");
    let stale = serde_json::json!({ "ask": ask, "answers": { "Which unit?": "seconds" } });
    std::fs::write(folder.join("thing"), stale.to_string()).unwrap();
    assert_eq!(silent(&home), None, "the answer of ask {ask}, not of {own}");
    assert!(!folder.join("thing").exists(), "a stale answer is dropped");
    std::fs::remove_file(home.root().join("live")).unwrap();
    assert!(
        answer_dialog(&home, "s-1", &input, SHORT).is_err(),
        "a home that is not live answers no dialog"
    );
}

#[test]
fn a_session_of_an_eval_home_starts_without_remote_control() {
    let checkout = Checkout::new();
    let root = checkout.init("case");
    with_project(&root, "");
    let home = Home::at(Some(root)).unwrap();
    let mut store = home.open_store().unwrap();
    add_session(&home, &mut store, Role::Worker, None);
    let (row, task) = store.session("s-1").unwrap().unwrap();
    let task = store.task(task.unwrap()).unwrap();
    let config = home.load_config().unwrap();
    let command = claude_command_with(
        &home,
        &config,
        &task,
        &row,
        (home.root(), Path::new("S:/bin/headwork.exe")),
        (StartMode::New, &[]),
    )
    .unwrap();
    let args: Vec<_> = command.get_args().collect();
    assert!(
        !args.iter().any(|arg| *arg == "--remote-control"),
        "{args:?}"
    );
    assert!(args.iter().any(|arg| *arg == "-n"), "still named: {args:?}");
}

#[test]
fn the_live_tier_without_a_token_or_for_a_case_with_a_fault_starts_nothing() {
    let checkout = Checkout::new();
    let user = checkout.dir.path().join("user");
    std::fs::create_dir_all(user.join(".headwork")).unwrap();
    let case = checkout.dir.path().join("evals/cases/a");
    std::fs::create_dir_all(case.join("hidden")).unwrap();
    std::fs::write(case.join("ticket.md"), "# A\n").unwrap();
    let run = || {
        checkout
            .command(None, &["eval", "run", "--tier", "live"])
            .env("USERPROFILE", &user)
            .env("HOME", &user)
            .output_logged()
            .unwrap()
    };
    std::fs::write(case.join("case.toml"), "check = [\"git\"]\n").unwrap();
    let fault = run();
    assert!(!fault.status.success(), "refused");
    assert!(stderr(&fault).contains("[live]"), "{}", stderr(&fault));
    std::fs::write(
        case.join("case.toml"),
        "check = [\"git\"]\n[live]\ntimeout_s = 5\n",
    )
    .unwrap();
    let missing = run();
    assert!(!missing.status.success(), "refused");
    assert!(
        stderr(&missing).contains("claude setup-token"),
        "{}",
        stderr(&missing)
    );
    let secret = "sk-ant-oat01-secret";
    std::fs::write(
        user.join(".headwork/claude-eval-token"),
        format!("{secret} {secret}\n"),
    )
    .unwrap();
    let malformed = run();
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&malformed.stdout),
        stderr(&malformed)
    );
    assert!(!malformed.status.success(), "refused");
    assert!(!said.contains(secret), "the token is never shown: {said}");
    assert!(
        !checkout.dir.path().join("target/headwork-eval").exists(),
        "no home was made"
    );
}
