//! Eval homes: `headwork eval init` in a temporary checkout, what the home it makes refuses, and the kill guard over it.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

use headwork::home::Home;
use headwork::ops::session_procs;
use headwork_adapters::proc::{self, RecordedPid};
use headwork_adapters::runtime::{ENV_ROLE, ENV_SESSION};
use headwork_adapters::spawn::Logged;
use headwork_core::backlog::TaskHolds;
use headwork_core::{
    Actor, CloseMode, MergeMode, PermissionMode, ProjectName, Role, Slug, TaskRequest, TaskShape,
};
use headwork_store::{Launched, NewSession, NewTask, Store, TaskId};

/// A temporary git checkout to make eval homes in.
struct Checkout {
    dir: common::TestDir,
}

impl Checkout {
    fn new() -> Self {
        let dir = common::tempdir();
        git(dir.path(), &["init", "-q"]);
        Self { dir }
    }

    fn run(&self, home: Option<&Path>, args: &[&str]) -> Output {
        let unused = self.dir.path().join("unused-home");
        Command::new(env!("CARGO_BIN_EXE_headwork"))
            .current_dir(self.dir.path())
            .args(args)
            .env_remove(ENV_SESSION)
            .env_remove(ENV_ROLE)
            .env("HEADWORK_HOME", home.unwrap_or(&unused))
            .output_logged()
            .unwrap()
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

fn git(dir: &Path, args: &[&str]) {
    let ran = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output_logged()
        .unwrap();
    assert!(ran.status.success(), "git {args:?}: {}", stderr(&ran));
}

fn slashed(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

/// A project `app` in the home with a repository of its own and a bare origin beside it, and the config that names it.
fn with_project(home: &Path, extra: &str) -> PathBuf {
    let main = home.join("projects/app");
    let origin = home.join("origins/app.git");
    for (dir, args) in [
        (&origin, ["init", "-q", "--bare"].as_slice()),
        (&main, ["init", "-q"].as_slice()),
    ] {
        std::fs::create_dir_all(dir).unwrap();
        git(dir, args);
    }
    git(&main, &["remote", "add", "origin", &slashed(&origin)]);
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
    std::fs::create_dir(&outside).unwrap();
    git(&outside, &["init", "-q"]);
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
    let cases = [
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
        git(&main, &["remote", "set-url", "origin", &url]);
        checkout.refused(&home, &["board"], needle);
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
struct Sleeper(Child);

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
        Self(command.stdout(Stdio::null()).spawn().unwrap())
    }

    fn record(&self) -> RecordedPid {
        RecordedPid {
            pid: self.0.id(),
            identity: proc::identify(self.0.id()),
            recorded_at: None,
        }
    }
}

impl Drop for Sleeper {
    fn drop(&mut self) {
        drop(self.0.kill());
        drop(self.0.wait());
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
    let task = add_task(&home, &mut store);
    let session = NewSession {
        id: "s-1".to_owned(),
        task_id: Some(task),
        role: Role::Worker,
        rc_name: "thing".to_owned(),
        host: "zellij".to_owned(),
        host_workspace: None,
        host_surface: None,
    };
    store.record_session(&session, Actor::User).unwrap();
    let record = recorded.record();
    let launcher = Launched {
        pid: record.pid,
        identity: record.identity.as_ref(),
    };
    store.session_launcher_recorded("s-1", launcher).unwrap();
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

    let forced = checkout.run(None, &["eval", "init", "demo", "--force"]);
    assert!(
        !forced.status.success() && stderr(&forced).contains("still runs"),
        "a home with a running process is not replaced: {}",
        stderr(&forced)
    );

    let ended = session_procs::end(&home, std::slice::from_ref(&record)).unwrap();
    assert!(ended.any, "the recorded one is ended");
}
