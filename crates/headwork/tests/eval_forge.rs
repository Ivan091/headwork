//! The local git host of an eval home: a branch pushed to its forge, a pull request opened, checked and merged through
//! the home's `gh`, and read back by headwork.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use headwork::home::Home;
use headwork::ops::git_host;
use headwork::ops::hook::GitProbe as _;
use headwork::ops::prs::PrLookup;
use headwork::ops::sandbox::EvalGit;
use headwork_adapters::forge::{Forge, Repo};
use headwork_adapters::git::{CheckBucket, GitHost, MergeAnswer, PrInfo};
use headwork_adapters::runtime::{ENV_ROLE, ENV_SESSION};
use headwork_adapters::spawn::Logged;
use headwork_core::ChecksState;
use headwork_core::lifecycle::PrEnd;

fn slashed(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

fn output(dir: &Path, program: &Path, args: &[&str]) -> Output {
    Command::new(program)
        .current_dir(dir)
        .args(args)
        .env_remove(ENV_SESSION)
        .env_remove(ENV_ROLE)
        .output_logged()
        .unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn succeeded(dir: &Path, program: &Path, args: &[&str]) -> String {
    let ran = output(dir, program, args);
    assert!(
        ran.status.success(),
        "{} {args:?}: {}",
        program.display(),
        stderr(&ran)
    );
    String::from_utf8_lossy(&ran.stdout).trim().to_owned()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let mut all = vec![
        "-c",
        "user.name=worker",
        "-c",
        "user.email=worker@eval.invalid",
        "-c",
        "commit.gpgsign=false",
    ];
    all.extend(args);
    succeeded(dir, Path::new("git"), &all)
}

/// An eval home with one forge repository, `app`, and a checkout of it under `projects`.
struct World {
    home: Home,
    repo: Repo,
    clone: PathBuf,
    gh: PathBuf,
    gate: PathBuf,
    checkout: common::TestDir,
}

impl World {
    /// The repository's CI notes that it started in `gate`, waits for `gate/go` and passes when the commit holds `ok`.
    fn new() -> Self {
        let checkout = common::tempdir();
        common::new_repo(checkout.path());
        succeeded(
            checkout.path(),
            Path::new(env!("CARGO_BIN_EXE_headwork")),
            &["eval", "init", "forge"],
        );
        let home = Home::at(Some(checkout.path().join("target/headwork-eval/forge"))).unwrap();
        let gate = checkout.path().join("gate");
        std::fs::create_dir(&gate).unwrap();
        let script = format!(
            "alias.ci=!touch '{gate}/started'; n=0; while [ ! -f '{gate}/go' ] && [ $n -lt 600 ]; do sleep 0.1; \
             n=$((n+1)); done; test -f ok",
            gate = slashed(&gate)
        );
        let ci = ["git", "-c", &script, "ci"].map(str::to_owned);
        let gh = home
            .root()
            .join("bin")
            .join(format!("gh{}", std::env::consts::EXE_SUFFIX));
        let repo = Forge::of_home(home.root()).create("app", &ci, &gh).unwrap();
        let projects = home.root().join("projects");
        let clone = projects.join("app");
        git(
            &projects,
            &["clone", "--quiet", &slashed(&repo.origin()), "app"],
        );
        std::fs::write(clone.join("readme"), "app\n").unwrap();
        git(&clone, &["checkout", "--quiet", "-B", "master"]);
        git(&clone, &["add", "."]);
        git(&clone, &["commit", "--quiet", "-m", "seed"]);
        git(&clone, &["push", "--quiet", "origin", "master"]);
        Self {
            home,
            repo,
            clone,
            gh,
            gate,
            checkout,
        }
    }

    fn commit(&self, branch: &str, file: &str) {
        git(&self.clone, &["checkout", "--quiet", "-B", branch]);
        std::fs::write(self.clone.join(file), "x\n").unwrap();
        git(&self.clone, &["add", "."]);
        git(&self.clone, &["commit", "--quiet", "-m", file]);
    }

    fn push(&self, branch: &str) {
        git(&self.clone, &["push", "--quiet", "origin", branch]);
    }

    fn gh(&self, args: &[&str]) -> String {
        succeeded(&self.clone, &self.gh, args)
    }

    fn gh_refuses(&self, args: &[&str], needle: &str) {
        let ran = output(&self.clone, &self.gh, args);
        assert!(!ran.status.success(), "gh {args:?} fails");
        assert!(
            stderr(&ran).contains(needle),
            "gh {args:?}: {}",
            stderr(&ran)
        );
    }

    fn host(&self) -> Box<dyn GitHost> {
        git_host(&self.home)
    }

    fn seen(&self, branch: &str) -> PrInfo {
        self.host()
            .pr_for_branch(&self.clone, branch)
            .unwrap()
            .unwrap()
    }
}

fn wait_for(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !path.exists() {
        assert!(Instant::now() < deadline, "{} appears", path.display());
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_pull_request_opens_is_checked_and_merges_on_the_local_forge() {
    let world = World::new();
    world.commit("feature", "ok");
    let url = std::thread::scope(|scope| {
        let push = scope.spawn(|| world.push("feature"));
        wait_for(&world.gate.join("started"));
        let url = world.gh(&["pr", "create", "--title", "Add ok", "--body", "backlog #7"]);
        let pending = world.seen("feature");
        assert_eq!(pending.url, url, "the one the shim opened");
        assert_eq!(pending.state, headwork_adapters::git::PrState::Open);
        assert_eq!(pending.facts.checks, ChecksState::Pending, "CI still runs");
        world.gh_refuses(&["pr", "merge", "--merge"], "still pending");
        let checks = output(
            &world.clone,
            &world.gh,
            &["pr", "checks", "--json", "bucket"],
        );
        assert_eq!(checks.status.code(), Some(8), "gh says pending");
        std::fs::write(world.gate.join("go"), "").unwrap();
        push.join().unwrap();
        url
    });

    let green = world.seen("feature");
    assert_eq!(green.facts.checks, ChecksState::Passing, "CI passed");
    assert_eq!(green.repo, "eval/app");
    let host = world.host();
    let checks = host.pr_checks_by_url(&url).unwrap();
    assert_eq!(checks[0].bucket, CheckBucket::Pass);
    assert!(host.pr_text_by_url(&url).unwrap().contains("backlog #7"));
    assert!(host.has_workflows(&url).unwrap(), "the repository has CI");

    let waited = Command::new(env!("CARGO_BIN_EXE_headwork"))
        .current_dir(&world.clone)
        .args([
            "wait",
            "--checks",
            &url,
            "--poll-ms",
            "20",
            "--timeout",
            "30s",
        ])
        .env_remove(ENV_SESSION)
        .env_remove(ENV_ROLE)
        .env("HEADWORK_HOME", world.home.root())
        .output_logged()
        .unwrap();
    assert!(waited.status.success(), "wait: {}", stderr(&waited));

    assert_eq!(
        world.gh(&["pr", "view", &url, "--json", "number,state", "-q", ".state"]),
        "OPEN"
    );
    world.gh(&["pr", "merge", &url, "--merge", "--delete-branch"]);

    let merged = PrLookup {
        seen: vec![world.host().pr_by_url(&url).unwrap().unwrap()],
    };
    assert_eq!(merged.end(), PrEnd::Merged);
    let commit = host.pr_merge_commit(&url).unwrap().unwrap();
    let origin = world.repo.origin();
    assert_eq!(git(&origin, &["rev-parse", "master"]), commit, "on master");
    assert_eq!(
        git(&origin, &["rev-list", "--parents", "-n1", "master"])
            .split(' ')
            .count(),
        3,
        "a merge commit"
    );
    assert_eq!(git(&origin, &["branch", "--list", "feature"]), "", "gone");
    assert!(world.checkout.path().exists());
}

#[test]
fn ci_fails_once_on_cue_and_a_comment_reaches_headwork() {
    let world = World::new();
    std::fs::write(world.gate.join("go"), "").unwrap();
    world.repo.fail_next_ci().unwrap();
    world.commit("feature", "ok");
    world.push("feature");
    let url = world.gh(&["pr", "create", "--fill"]);
    assert_eq!(world.seen("feature").facts.checks, ChecksState::Failing);
    world.gh_refuses(&["pr", "merge", "--merge"], "a required check failed");
    let host = world.host();
    let head = world.seen("feature").facts.head_sha.unwrap();
    assert!(
        matches!(host.merge_pr(&url, &head), Ok(MergeAnswer::Refused(_))),
        "headwork's own merge is refused too"
    );

    world.commit("feature", "again");
    world.push("feature");
    assert_eq!(world.seen("feature").facts.checks, ChecksState::Passing);

    world.gh(&["pr", "comment", "--body", "agent: rename it"]);
    let comments = host.pr_comments(&url).unwrap();
    assert_eq!(comments[0].body, "agent: rename it");
    assert_eq!(comments[0].author, host.current_user().unwrap());
    assert_eq!(
        world.gh(&[
            "pr",
            "list",
            "--json",
            "number,headRefName",
            "--jq",
            ".[].headRefName"
        ]),
        "feature"
    );

    world.gh(&["pr", "merge", "--rebase"]);
    assert_eq!(
        git(&world.repo.origin(), &["rev-parse", "master"]),
        world.seen("feature").facts.head_sha.unwrap(),
        "fast-forwarded"
    );
}

#[test]
fn the_gh_of_an_eval_home_refuses_what_it_does_not_know_and_notes_it() {
    let world = World::new();
    world.gh_refuses(&["auth", "status"], "unsupported command line");
    world.gh_refuses(&["pr", "close", "1"], "unrecognized subcommand");
    world.gh_refuses(&["pr", "view", "--web"], "unsupported");
    world.gh_refuses(&["pr", "view"], "no pull requests found");
    world.gh_refuses(&["pr", "list", "--json", "assignees"], "unknown JSON field");
    world.gh_refuses(
        &["pr", "checks", "--json", "startedAt"],
        "unknown JSON field",
    );
    std::fs::write(world.gate.join("go"), "").unwrap();
    world.commit("feature", "ok");
    world.push("feature");
    world.gh(&["pr", "create", "-t", "t", "-b", "b"]);
    world.gh_refuses(&["pr", "view", "--json", "labels"], "unknown JSON field");
    world.gh_refuses(
        &["pr", "view", "--json", "url", "-q", ".url|length"],
        "--jq",
    );
    world.gh_refuses(&["pr", "view", "--json", "number", "-q", ".[]"], "--jq");
    world.gh_refuses(&["pr", "view", "--json", "number", "-q", ".."], "--jq");
    let outside = output(world.home.root(), &world.gh, &["repo", "view"]);
    assert!(!outside.status.success(), "no repo command");
    let log = world.home.root().join("forge/app/refused.log");
    let noted = std::fs::read_to_string(log).unwrap();
    for line in [
        "gh auth status",
        "gh pr close 1",
        "--json labels",
        ".url|length",
        "pr list --json assignees",
        "pr checks --json startedAt",
        "number -q .[]",
        "number -q ..",
    ] {
        assert!(noted.contains(line), "{line} in {noted}");
    }
    let elsewhere = std::fs::read_to_string(world.home.root().join("forge/refused.log")).unwrap();
    assert!(elsewhere.contains("gh repo view"), "{elsewhere}");
    assert!(
        world
            .host()
            .pr_by_url("https://github.com/o/r/pull/1")
            .is_err(),
        "no other host is asked"
    );
}

#[test]
fn a_failing_command_fails_the_check_and_its_log_is_shown() {
    let world = World::new();
    std::fs::write(world.gate.join("go"), "").unwrap();
    world.commit("feature", "other");
    world.push("feature");
    let url = world.gh(&["pr", "create", "--fill"]);
    assert_eq!(world.seen("feature").facts.checks, ChecksState::Failing);
    let link = world.gh(&[
        "pr",
        "view",
        &url,
        "--json",
        "headRefOid",
        "-q",
        ".headRefOid",
    ]);
    let listed = output(&world.clone, &world.gh, &["pr", "checks", "--json", "link"]);
    assert_eq!(listed.status.code(), Some(1), "gh says failed");
    assert!(String::from_utf8_lossy(&listed.stdout).contains(&format!("actions/runs/{link}")));
    world.gh(&["run", "view", &link, "--log-failed"]);
    world.gh_refuses(&["run", "view", "../ci", "--log"], "no run id");

    let interrupted = format!(
        r#"[{{"name":"ci","bucket":"pending","runner":{}}}]"#,
        u32::MAX - 1
    );
    let checks = world.home.root().join("forge/app/checks");
    std::fs::write(checks.join(format!("{link}.json")), interrupted).unwrap();
    assert_eq!(
        world.seen("feature").facts.checks,
        ChecksState::Failing,
        "a runner that is gone leaves no check pending"
    );
    std::fs::remove_file(checks.join(format!("{link}.json"))).unwrap();
    assert_eq!(world.seen("feature").facts.checks, ChecksState::Pending);
    world.gh_refuses(&["pr", "merge", "--merge"], "still pending");
}

#[test]
fn conflicts_drafts_a_moved_head_and_a_moved_base_are_refused() {
    let world = World::new();
    std::fs::write(world.gate.join("go"), "").unwrap();
    for branch in ["first", "second"] {
        git(&world.clone, &["checkout", "--quiet", "master"]);
        git(&world.clone, &["checkout", "--quiet", "-b", branch]);
        std::fs::write(world.clone.join("ok"), format!("{branch}\n")).unwrap();
        git(&world.clone, &["add", "."]);
        git(&world.clone, &["commit", "--quiet", "-m", branch]);
        world.push(branch);
    }
    let first = world.gh(&["pr", "create", "-H", "first", "-t", "first"]);
    let second = world.gh(&["pr", "create", "-H", "second", "-t", "second", "--draft"]);
    world.gh_refuses(&["pr", "merge", &second, "--merge"], "still a draft");
    world.gh_refuses(
        &[
            "pr",
            "merge",
            &first,
            "--merge",
            "--match-head-commit",
            "0000",
        ],
        "Head branch was modified",
    );

    let probe = EvalGit::of_home(world.home.root());
    assert_eq!(probe.pr_merged(&first), Ok(false));
    let head = world.seen("first").facts.head_sha.unwrap();
    let host = world.host();
    assert_eq!(host.merge_pr(&first, &head).unwrap(), MergeAnswer::Merged);
    assert_eq!(probe.pr_merged(&first), Ok(true));

    std::thread::sleep(Duration::from_millis(1100));
    git(
        &world.clone,
        &["commit", "--quiet", "--allow-empty", "-m", "more"],
    );
    let repo_url = headwork_adapters::git::repo_url_of(&second).unwrap();
    let stamp = |number: i64| {
        host.pr_activity(&repo_url, None)
            .unwrap()
            .into_iter()
            .find(|activity| activity.number == number)
            .unwrap()
    };
    let before = stamp(2).updated_at;
    world.push("second");
    let pushed = stamp(2).updated_at;
    assert!(pushed > before, "a push moves it: {before} {pushed}");
    assert_eq!(stamp(1).state, "merged");
    std::thread::sleep(Duration::from_millis(1100));
    world.gh(&["pr", "comment", &second, "--body", "agent: go on"]);
    assert!(stamp(2).updated_at > pushed, "a comment moves it");
    let read = host.pr_comments_many(&repo_url, &[2]).unwrap();
    assert_eq!(read[0].comments.as_ref().unwrap()[0].body, "agent: go on");

    let view = [
        "pr",
        "view",
        &second,
        "--json",
        "mergeable",
        "-q",
        ".mergeable",
    ];
    assert_eq!(world.gh(&view), "CONFLICTING");
    world.gh_refuses(&["pr", "ready"], "unrecognized subcommand");
    let origin = world.repo.origin();
    let ready = world.home.root().join("forge/app/pulls/2/pr.json");
    let record = std::fs::read_to_string(&ready).unwrap();
    std::fs::write(
        &ready,
        record.replace("\"draft\": true", "\"draft\": false"),
    )
    .unwrap();
    let master = git(&origin, &["rev-parse", "master"]);
    world.gh_refuses(&["pr", "merge", &second, "--merge"], "cleanly created");
    world.gh_refuses(&["pr", "merge", &second, "--rebase"], "fast-forwarded");
    assert_eq!(git(&origin, &["rev-parse", "master"]), master, "untouched");
}

#[test]
fn a_gh_outside_an_eval_home_does_nothing() {
    let world = World::new();
    let dir = common::tempdir();
    let copy = dir.path().join(world.gh.file_name().unwrap());
    std::fs::copy(&world.gh, &copy).unwrap();
    let ran = output(&world.clone, &copy, &["pr", "list"]);
    assert!(!ran.status.success(), "refused");
    assert!(
        stderr(&ran).contains("not the gh of an eval home"),
        "{}",
        stderr(&ran)
    );
}

#[test]
fn only_a_conflicting_merge_and_a_resolved_conflict_are_recorded() {
    let world = World::new();
    std::fs::write(world.gate.join("go"), "").unwrap();
    let conflicts = || world.repo.conflicts().unwrap();
    let none: [&str; 0] = [];
    world.commit("feature", "ok");
    world.push("feature");
    assert_eq!(conflicts(), none, "a first push");
    world.commit("feature", "again");
    world.push("feature");
    assert_eq!(conflicts(), none, "an ordinary second push");
    git(
        &world.clone,
        &["commit", "--quiet", "--amend", "-m", "amended"],
    );
    git(
        &world.clone,
        &["push", "--quiet", "--force", "origin", "feature"],
    );
    assert_eq!(conflicts(), none, "an amend with the base unmoved");
    world.gh(&["pr", "create", "-t", "feature", "-b", "b"]);

    git(&world.clone, &["checkout", "--quiet", "master"]);
    world.commit("master", "other");
    world.push("master");
    git(&world.clone, &["checkout", "--quiet", "feature"]);
    world.gh_refuses(&["pr", "merge", "--rebase"], "cannot be fast-forwarded");
    assert_eq!(conflicts(), none, "a refused fast-forward");

    git(
        &world.clone,
        &["checkout", "--quiet", "-b", "clash", "master~1"],
    );
    std::fs::write(world.clone.join("other"), "clash\n").unwrap();
    world.commit("clash", "ok");
    world.push("clash");
    world.gh(&["pr", "create", "-t", "clash", "-b", "b"]);
    world.gh_refuses(&["pr", "merge", "--merge"], "cannot be cleanly created");
    let refused = "merge of #2 refused: conflicting";
    assert_eq!(conflicts(), [refused], "a conflicting merge");

    git(&world.clone, &["checkout", "--quiet", "feature"]);
    git(&world.clone, &["merge", "--quiet", "--no-edit", "master"]);
    world.push("feature");
    assert_eq!(conflicts(), [refused], "a clean merge of a moved base");
    git(
        &world.clone,
        &["checkout", "--quiet", "-b", "clean", "master~1"],
    );
    world.commit("clean", "ok");
    world.push("clean");
    git(&world.clone, &["rebase", "--quiet", "master"]);
    git(
        &world.clone,
        &["push", "--quiet", "--force", "origin", "clean"],
    );
    assert_eq!(conflicts(), [refused], "a clean rebase onto a moved base");

    git(&world.clone, &["checkout", "--quiet", "clash"]);
    git(
        &world.clone,
        &["rebase", "--quiet", "-X", "theirs", "master"],
    );
    git(
        &world.clone,
        &["push", "--quiet", "--force", "origin", "clash"],
    );
    assert_eq!(
        conflicts(),
        [
            refused,
            "branch clash took in a moved master it conflicted with"
        ],
        "a resolved conflict"
    );
}
