//! The claude argv, and worktrees made and removed by git and by a project script.

#![expect(clippy::unwrap_used, reason = "tests fail loudly when git fails")]

use std::path::Path;
use std::process::Command;

use headwork_adapters::branches::EnsuredBranch;
use headwork_adapters::runtime::ClaudeLaunch;
use headwork_adapters::shell::default_shell;
use headwork_adapters::worktree::{WorktreeError, Worktrees, parse_porcelain, same_path};
use headwork_core::config::{TaskVars, WorktreeCommand};
use headwork_core::{Effort, Model, PermissionMode};

#[test]
fn argv_for_a_new_worker() {
    let launch = ClaudeLaunch {
        session_id: "0f8e",
        resume: false,
        name: "me-sim-sand",
        remote_control: true,
        model: Some(Model::Haiku),
        effort: None,
        permission_mode: PermissionMode::Auto,
        agent: None,
        plugin_dir: None,
        prompt: "Read your brief.",
    };
    assert_eq!(
        launch.argv(),
        [
            "claude",
            "--session-id",
            "0f8e",
            "--remote-control",
            "me-sim-sand",
            "-n",
            "me-sim-sand",
            "--model",
            "haiku",
            "--permission-mode",
            "auto",
            "--",
            "Read your brief."
        ],
        "argv"
    );
}

#[test]
fn effort_becomes_the_effort_flag() {
    let launch = ClaudeLaunch {
        session_id: "0f8e",
        resume: false,
        name: "x",
        remote_control: false,
        model: Some(Model::Sonnet),
        effort: Some(Effort::Xhigh),
        permission_mode: PermissionMode::Auto,
        agent: None,
        plugin_dir: None,
        prompt: "p",
    };
    assert!(
        launch
            .argv()
            .windows(2)
            .any(|pair| pair == ["--effort", "xhigh"]),
        "effort flag"
    );
}

#[test]
fn argv_for_a_resumed_orchestrator_without_remote_control() {
    let launch = ClaudeLaunch {
        session_id: "0f8e",
        resume: true,
        name: "orchestrator",
        remote_control: false,
        model: Some(Model::Opus),
        effort: Some(Effort::High),
        permission_mode: PermissionMode::Default,
        agent: Some("orchestrator"),
        plugin_dir: Some("S:/x/plugin"),
        prompt: "Resumed.",
    };
    let argv = launch.argv();
    assert_eq!(argv.get(1).map(String::as_str), Some("--resume"), "resume");
    assert!(
        !argv.iter().any(|a| a == "--remote-control"),
        "no remote control"
    );
    assert!(
        argv.windows(2)
            .any(|pair| pair == ["--agent", "orchestrator"]),
        "agent"
    );
    assert!(
        argv.windows(2)
            .any(|pair| pair == ["--plugin-dir", "S:/x/plugin"]),
        "plugin"
    );
    assert_eq!(
        argv.iter().rev().nth(1).map(String::as_str),
        Some("--"),
        "the prompt stays last"
    );
}

#[test]
fn argv_without_a_model_leaves_it_to_claude() {
    let launch = ClaudeLaunch {
        session_id: "0f8e",
        resume: false,
        name: "orchestrator",
        remote_control: true,
        model: None,
        effort: None,
        permission_mode: PermissionMode::Default,
        agent: Some("orchestrator"),
        plugin_dir: None,
        prompt: "Hi.",
    };
    assert!(
        !launch.argv().iter().any(|a| a == "--model"),
        "{:?}",
        launch.argv()
    );
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
        .status;
    assert!(status.success(), "git {args:?}");
}

fn repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("main");
    std::fs::create_dir(&main).unwrap();
    git(&main, &["init", "-q", "-b", "master"]);
    git(&main, &["commit", "-q", "--allow-empty", "-m", "init"]);
    dir
}

#[test]
fn builtin_worktrees_are_made_listed_and_removed() {
    let dir = repo();
    let main = dir.path().join("main");
    let worktree = dir.path().join("main-sand");
    let (main_text, worktree_text) = (main.display().to_string(), worktree.display().to_string());
    let vars = TaskVars {
        slug: "sand",
        branch: "sand",
        main: &main_text,
        worktree: &worktree_text,
        base: None,
    };
    let worktrees = Worktrees::new("bash", &main);
    worktrees.create(&WorktreeCommand::Builtin, &vars).unwrap();
    assert!(worktree.is_dir(), "made");
    let listed = worktrees.list().unwrap();
    assert!(
        listed
            .iter()
            .any(|(path, branch)| same_path(path, &worktree) && branch.as_deref() == Some("sand")),
        "listed: {listed:?}"
    );
    worktrees.remove(&WorktreeCommand::Builtin, &vars).unwrap();
    assert!(!worktree.exists(), "removed");
}

#[test]
fn a_failing_script_is_reported() {
    let dir = repo();
    let main = dir.path().join("main");
    let vars = TaskVars {
        slug: "sand",
        branch: "sand",
        main: "",
        worktree: "",
        base: None,
    };
    let error = Worktrees::new("bash", &main)
        .create(
            &WorktreeCommand::Command("echo no {slug} >&2; exit 3".to_owned()),
            &vars,
        )
        .unwrap_err();
    assert!(error.to_string().contains("no sand"), "{error}");
}

const fn script_vars() -> TaskVars<'static> {
    TaskVars {
        slug: "sand",
        branch: "sand",
        main: "",
        worktree: "",
        base: None,
    }
}

#[test]
fn a_script_waiting_on_input_reads_nothing_and_fails_at_once() {
    let dir = repo();
    let started = std::time::Instant::now();
    let error = Worktrees::new(default_shell(), dir.path().join("main"))
        .create(
            &WorktreeCommand::Command(
                "read -r answer || { echo no input >&2; exit 4; }".to_owned(),
            ),
            &script_vars(),
        )
        .unwrap_err();
    assert!(error.to_string().contains("no input"), "{error}");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(30),
        "no wait"
    );
}

#[test]
fn a_script_that_hangs_is_ended_at_its_timeout() {
    let dir = repo();
    let started = std::time::Instant::now();
    let error = Worktrees::new(default_shell(), dir.path().join("main"))
        .with_timeout(std::time::Duration::from_secs(1))
        .create(
            &WorktreeCommand::Command("echo asking >&2; sleep 60".to_owned()),
            &script_vars(),
        )
        .unwrap_err();
    assert!(
        matches!(error, WorktreeError::TimedOut { seconds: 1, .. }),
        "{error}"
    );
    assert!(error.to_string().contains("asking"), "{error}");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(30),
        "ended"
    );
}

#[test]
fn porcelain_and_paths() {
    let text = "worktree S:/Code/x\nHEAD abc\nbranch refs/heads/master\n\nworktree S:/Code/x-sand\nHEAD def\ndetached\n";
    let parsed = parse_porcelain(text);
    assert_eq!(parsed.len(), 2, "two");
    assert_eq!(
        parsed.first().unwrap().1.as_deref(),
        Some("master"),
        "branch"
    );
    assert_eq!(parsed.get(1).unwrap().1, None, "detached");
    assert!(
        same_path(Path::new("S:\\Code\\X\\"), Path::new("s:/code/x")),
        "same path"
    );
}

fn repo_with_origin() -> tempfile::TempDir {
    let dir = repo();
    let main = dir.path().join("main");
    let origin = dir.path().join("origin.git");
    std::fs::create_dir(&origin).unwrap();
    git(&origin, &["init", "-q", "--bare", "-b", "master"]);
    git(
        &main,
        &["remote", "add", "origin", &origin.display().to_string()],
    );
    git(&main, &["push", "-q", "origin", "master"]);
    git(&main, &["fetch", "-q", "origin"]);
    dir
}

fn head_of(dir: &Path, reference: &str) -> String {
    let output = Command::new("git")
        .args(["rev-parse", reference])
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "{reference}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn a_worktree_with_a_base_starts_its_branch_from_the_fetched_ref() {
    let dir = repo_with_origin();
    let main = dir.path().join("main");
    let other = dir.path().join("other");
    git(
        dir.path(),
        &[
            "clone",
            "-q",
            &dir.path().join("origin.git").display().to_string(),
            "other",
        ],
    );
    git(&other, &["checkout", "-q", "-b", "epic-1-sand"]);
    git(
        &other,
        &["commit", "-q", "--allow-empty", "-m", "on the epic"],
    );
    git(&other, &["push", "-q", "origin", "epic-1-sand"]);
    let worktree = dir.path().join("main-part");
    let (main_text, worktree_text) = (main.display().to_string(), worktree.display().to_string());
    let vars = TaskVars {
        slug: "part",
        branch: "part",
        main: &main_text,
        worktree: &worktree_text,
        base: Some("origin/epic-1-sand"),
    };
    Worktrees::new("bash", &main)
        .create(&WorktreeCommand::Builtin, &vars)
        .unwrap();
    assert_eq!(
        head_of(&worktree, "HEAD"),
        head_of(&other, "HEAD"),
        "started from the epic branch, fetched on the way"
    );
}

#[test]
fn a_template_gets_the_base_and_a_fetch() {
    let dir = repo_with_origin();
    let main = dir.path().join("main");
    let marker = dir.path().join("marker");
    let vars = TaskVars {
        base: Some("origin/epic-2"),
        ..script_vars()
    };
    Worktrees::new(default_shell(), &main)
        .create(
            &WorktreeCommand::Command("echo {base} > ../marker".to_owned()),
            &vars,
        )
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(&marker).unwrap().trim(),
        "origin/epic-2"
    );
}

#[test]
fn a_remote_branch_is_created_from_the_default_branch_once_and_never_forced() {
    let dir = repo_with_origin();
    let main = dir.path().join("main");
    let origin = dir.path().join("origin.git");
    let worktrees = Worktrees::new("bash", &main);
    assert_eq!(worktrees.default_branch().unwrap(), "master");
    assert_eq!(
        worktrees.ensure_remote_branch("epic-3-sand").unwrap(),
        EnsuredBranch::Created
    );
    assert_eq!(
        head_of(&origin, "refs/heads/epic-3-sand"),
        head_of(&origin, "refs/heads/master")
    );
    assert!(worktrees.remote_branch_exists("epic-3-sand").unwrap());
    git(&main, &["commit", "-q", "--allow-empty", "-m", "ahead"]);
    git(&main, &["push", "-q", "origin", "master"]);
    assert_eq!(
        worktrees.ensure_remote_branch("epic-3-sand").unwrap(),
        EnsuredBranch::Existing
    );
    assert_ne!(
        head_of(&origin, "refs/heads/epic-3-sand"),
        head_of(&origin, "refs/heads/master"),
        "an existing branch is left alone"
    );
}

#[test]
fn the_default_branch_falls_back_to_main_and_a_missing_origin_fails() {
    let dir = repo();
    let main = dir.path().join("main");
    let worktrees = Worktrees::new("bash", &main);
    assert!(worktrees.fetch_origin().is_err(), "no origin");
    assert!(worktrees.ensure_remote_branch("epic-4").is_err());
    let origin = dir.path().join("origin.git");
    std::fs::create_dir(&origin).unwrap();
    git(&origin, &["init", "-q", "--bare", "-b", "main"]);
    git(
        &main,
        &["remote", "add", "origin", &origin.display().to_string()],
    );
    git(&main, &["push", "-q", "origin", "master:refs/heads/main"]);
    git(&main, &["fetch", "-q", "origin"]);
    assert_eq!(worktrees.default_branch().unwrap(), "main");
}
