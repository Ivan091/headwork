//! `Worktrees::sync_branch_with_default` against real repositories: a local bare origin, a main checkout and a second
//! clone that moves `origin`.

#![expect(clippy::unwrap_used, reason = "tests fail loudly when git fails")]

mod common;

use headwork_adapters::spawn::Logged;
use std::path::{Path, PathBuf};
use std::process::Command;

use headwork_adapters::branches::SyncedBranch;
use headwork_adapters::shell::default_shell;
use headwork_adapters::worktree::Worktrees;

struct Rig {
    dir: tempfile::TempDir,
}

impl Rig {
    fn main(&self) -> PathBuf {
        self.dir.path().join("main")
    }

    fn origin(&self) -> PathBuf {
        self.dir.path().join("origin.git")
    }

    fn other(&self) -> PathBuf {
        self.dir.path().join("other")
    }

    fn scratch(&self) -> PathBuf {
        self.dir.path().join("main-epic-sync-1")
    }

    fn sync(&self) -> Result<SyncedBranch, headwork_adapters::worktree::WorktreeError> {
        Worktrees::new(default_shell(), self.main()).sync_branch_with_default(
            "epic",
            "master",
            &self.scratch(),
        )
    }

    fn rev(&self, reference: &str) -> String {
        out(&self.origin(), &["rev-parse", reference])
    }

    fn contains(&self, ancestor: &str, descendant: &str) -> bool {
        Command::new("git")
            .args(["merge-base", "--is-ancestor", ancestor, descendant])
            .current_dir(self.origin())
            .status()
            .unwrap()
            .success()
    }

    fn no_scratch_left(&self) {
        assert!(!self.scratch().exists(), "the scratch folder is gone");
        let listed = out(&self.main(), &["worktree", "list", "--porcelain"]);
        assert_eq!(listed.matches("worktree ").count(), 1, "{listed}");
    }

    fn advance(&self, branch: &str, file: &str, text: &str) {
        git(&self.other(), &["checkout", "-q", branch]);
        std::fs::write(self.other().join(file), text).unwrap();
        git(&self.other(), &["add", "."]);
        git(&self.other(), &["commit", "-q", "-m", text]);
        git(&self.other(), &["push", "-q", "origin", branch]);
    }
}

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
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
        .output_logged()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn out(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output_logged()
        .unwrap();
    assert!(output.status.success(), "git {args:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn rig() -> Rig {
    let rig = Rig {
        dir: common::tempdir(),
    };
    std::fs::create_dir(rig.origin()).unwrap();
    git(&rig.origin(), &["init", "-q", "--bare", "-b", "master"]);
    std::fs::create_dir(rig.main()).unwrap();
    git(&rig.main(), &["init", "-q", "-b", "master"]);
    git(&rig.main(), &["config", "user.name", "main user"]);
    git(&rig.main(), &["config", "user.email", "main@example.com"]);
    git(
        &rig.main(),
        &["remote", "add", "origin", rig.origin().to_str().unwrap()],
    );
    std::fs::write(rig.main().join("base.txt"), "base").unwrap();
    git(&rig.main(), &["add", "."]);
    git(&rig.main(), &["commit", "-q", "-m", "base"]);
    git(
        &rig.main(),
        &["push", "-q", "origin", "master", "master:epic"],
    );
    git(
        rig.dir.path(),
        &["clone", "-q", rig.origin().to_str().unwrap(), "other"],
    );
    rig
}

#[test]
fn a_default_branch_that_moved_is_merged_with_the_checkouts_identity_and_the_scratch_removed() {
    let rig = rig();
    rig.advance("master", "master.txt", "master moved");
    rig.advance("epic", "epic.txt", "epic moved");
    let before = rig.rev("refs/heads/epic");
    let SyncedBranch::Merged(head) = rig.sync().unwrap() else {
        unreachable!("expected a merge");
    };
    assert_eq!(head, rig.rev("refs/heads/epic"));
    assert_ne!(head, before);
    assert!(rig.contains("refs/heads/master", "refs/heads/epic"));
    assert!(
        rig.contains(&before, "refs/heads/epic"),
        "nothing rewritten"
    );
    assert_eq!(
        out(
            &rig.origin(),
            &["log", "-1", "--format=%an <%ae>", "refs/heads/epic"]
        ),
        "main user <main@example.com>",
        "the merge commit has the checkout's own identity"
    );
    rig.no_scratch_left();
}

#[test]
fn a_branch_that_has_the_default_branch_is_current_and_untouched() {
    let rig = rig();
    rig.advance("epic", "epic.txt", "epic moved");
    let before = rig.rev("refs/heads/epic");
    assert_eq!(rig.sync().unwrap(), SyncedBranch::Current);
    assert_eq!(rig.rev("refs/heads/epic"), before);
    rig.no_scratch_left();
}

#[test]
fn a_conflicting_merge_is_aborted_and_leaves_origin_as_it_was() {
    let rig = rig();
    rig.advance("master", "same.txt", "master side");
    rig.advance("epic", "same.txt", "epic side");
    let before = rig.rev("refs/heads/epic");
    assert_eq!(rig.sync().unwrap(), SyncedBranch::Conflict);
    assert_eq!(rig.rev("refs/heads/epic"), before);
    rig.no_scratch_left();
}

#[test]
fn a_fetch_that_fails_is_an_error() {
    let rig = rig();
    std::fs::remove_dir_all(rig.origin()).unwrap();
    assert!(rig.sync().is_err());
    rig.no_scratch_left();
}

#[test]
fn a_push_the_origin_rejects_is_an_error_and_the_scratch_removed() {
    let rig = rig();
    rig.advance("master", "master.txt", "master moved");
    rig.advance("epic", "epic.txt", "epic moved");
    let hook = rig.origin().join("hooks/pre-receive");
    std::fs::write(&hook, "#!/bin/sh\necho no >&2\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let before = rig.rev("refs/heads/epic");
    assert!(rig.sync().is_err());
    assert_eq!(rig.rev("refs/heads/epic"), before);
    rig.no_scratch_left();
}

#[test]
fn a_merge_that_fails_without_a_conflict_is_an_error_and_the_scratch_removed() {
    let rig = rig();
    rig.advance("master", "master.txt", "master moved");
    rig.advance("epic", "epic.txt", "epic moved");
    git(&rig.main(), &["config", "merge.ff", "only"]);
    let before = rig.rev("refs/heads/epic");
    assert!(rig.sync().is_err());
    assert_eq!(rig.rev("refs/heads/epic"), before);
    rig.no_scratch_left();
}

#[test]
fn a_checkout_without_an_identity_merges_with_the_fallback_identity() {
    let rig = rig();
    git(&rig.main(), &["config", "user.name", ""]);
    git(&rig.main(), &["config", "user.email", ""]);
    rig.advance("master", "master.txt", "master moved");
    rig.advance("epic", "epic.txt", "epic moved");
    assert!(matches!(rig.sync().unwrap(), SyncedBranch::Merged(_)));
    assert_eq!(
        out(
            &rig.origin(),
            &[
                "log",
                "-1",
                "--format=%an <%ae> %cn <%ce>",
                "refs/heads/epic"
            ]
        ),
        "headwork <headwork@headwork.invalid> headwork <headwork@headwork.invalid>"
    );
    rig.no_scratch_left();
}

#[test]
fn a_leftover_scratch_folder_is_replaced() {
    let rig = rig();
    rig.advance("master", "master.txt", "master moved");
    rig.advance("epic", "epic.txt", "epic moved");
    git(&rig.main(), &["fetch", "-q", "origin"]);
    git(
        &rig.main(),
        &[
            "worktree",
            "add",
            "--detach",
            rig.scratch().to_str().unwrap(),
            "origin/epic",
        ],
    );
    assert!(matches!(rig.sync().unwrap(), SyncedBranch::Merged(_)));
    rig.no_scratch_left();
}
