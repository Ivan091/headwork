//! Helpers the integration tests share: temporary folders under `target/tmp`, and git repositories copied from a
//! template that is built once instead of by a dozen git processes per test.
//!
//! Every test binary includes this module with `mod common;` and uses a subset of it.

#![expect(
    dead_code,
    clippy::unwrap_used,
    reason = "each test binary uses a subset of the shared helpers, and a failed fixture should fail the test loudly"
)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use headwork_adapters::spawn::Logged;

const TEMPLATE_VERSION: &str = "v1";

/// A temporary folder inside the target folder whose removal is retried: a killed child process or a scanner can hold the
/// folder for a moment after the test body ended, and `tempfile::TempDir` ignores that failure and leaves the folder behind.
#[derive(Debug)]
pub(crate) struct TestDir {
    dir: Option<tempfile::TempDir>,
}

impl std::ops::Deref for TestDir {
    type Target = tempfile::TempDir;

    fn deref(&self) -> &tempfile::TempDir {
        self.dir.as_ref().unwrap()
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let Some(dir) = self.dir.take() else { return };
        let path = dir.keep();
        for _ in 0..50 {
            if std::fs::remove_dir_all(&path).is_ok() || !path.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// A temporary folder inside the target folder, so tests leave nothing in the system temporary folder.
pub(crate) fn tempdir() -> TestDir {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(root).unwrap();
    TestDir {
        dir: Some(tempfile::Builder::new().tempdir_in(root).unwrap()),
    }
}

/// Returns once the system no longer lists a process under `pid`, which on Windows can be a moment after its end was
/// signalled; fails the test when it stays listed.
pub(crate) fn wait_gone(pid: u32) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while headwork_adapters::proc::identify(pid).is_some() {
        assert!(Instant::now() < deadline, "process {pid} is still listed");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Waits for `child` to exit, closes its handle and returns its pid once the system no longer lists it.
pub(crate) fn reap(mut child: Child) -> u32 {
    let pid = child.id();
    child.wait().unwrap();
    drop(child);
    wait_gone(pid);
    pid
}

/// Kills `child` and [`reap`]s it.
pub(crate) fn end(mut child: Child) {
    child.kill().unwrap();
    reap(child);
}

/// Runs `git` with `args` in `dir` under a fixed identity and returns its trimmed standard output; fails the test when git does.
pub(crate) fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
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
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn forward(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn template(kind: &str, build: fn(&Path, &Path)) -> PathBuf {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let ready = root.join(format!("repo-template-{kind}-{TEMPLATE_VERSION}"));
    if ready.exists() {
        return ready;
    }
    std::fs::create_dir_all(root).unwrap();
    let building = root.join(format!(
        "repo-template-{kind}-{TEMPLATE_VERSION}.{}",
        std::process::id()
    ));
    drop(std::fs::remove_dir_all(&building));
    std::fs::create_dir_all(&building).unwrap();
    build(&building, &ready);
    if std::fs::rename(&building, &ready).is_err() {
        drop(std::fs::remove_dir_all(&building));
    }
    ready
}

fn init_main(main: &Path) {
    std::fs::create_dir_all(main).unwrap();
    git(main, &["init", "-q", "--template=", "-b", "master"]);
    git(main, &["config", "user.name", "t"]);
    git(main, &["config", "user.email", "t@t"]);
    git(main, &["commit", "-q", "--allow-empty", "-m", "init"]);
}

fn build_plain(into: &Path, _ready: &Path) {
    init_main(&into.join("main"));
}

fn build_tracked(into: &Path, _ready: &Path) {
    let main = into.join("main");
    init_main(&main);
    std::fs::write(main.join("tracked.txt"), "one\n").unwrap();
    git(&main, &["add", "."]);
    git(&main, &["commit", "-q", "-m", "tracked"]);
}

fn build_with_origin(into: &Path, ready: &Path) {
    let main = into.join("main");
    init_main(&main);
    let origin = into.join("origin.git");
    std::fs::create_dir_all(&origin).unwrap();
    git(
        &origin,
        &["init", "-q", "--template=", "--bare", "-b", "master"],
    );
    git(&main, &["remote", "add", "origin", &forward(&origin)]);
    git(&main, &["push", "-q", "origin", "master"]);
    git(&main, &["fetch", "-q", "origin"]);
    git(
        &main,
        &[
            "remote",
            "set-url",
            "origin",
            &forward(&ready.join("origin.git")),
        ],
    );
}

/// Makes `main` a repository on `master` with one empty commit, by copying a template.
pub(crate) fn new_repo(main: &Path) {
    static PLAIN: OnceLock<PathBuf> = OnceLock::new();
    let template = PLAIN.get_or_init(|| template("plain", build_plain));
    copy_tree(&template.join("main"), main);
}

/// As [`new_repo`], plus a second commit that adds `tracked.txt` holding `one`.
pub(crate) fn new_repo_with_tracked_file(main: &Path) {
    static TRACKED: OnceLock<PathBuf> = OnceLock::new();
    let template = TRACKED.get_or_init(|| template("tracked", build_tracked));
    copy_tree(&template.join("main"), main);
}

/// As [`new_repo`], plus a bare repository at `origin` that has the first commit pushed and fetched. The copy's
/// `origin` URL points at `origin`, so no two tests share one.
pub(crate) fn new_repo_with_origin(main: &Path, origin: &Path) {
    static WITH_ORIGIN: OnceLock<PathBuf> = OnceLock::new();
    let template = WITH_ORIGIN.get_or_init(|| template("origin", build_with_origin));
    copy_tree(&template.join("main"), main);
    copy_tree(&template.join("origin.git"), origin);
    let config = main.join(".git").join("config");
    let text = std::fs::read_to_string(&config).unwrap();
    let was = forward(&template.join("origin.git"));
    assert!(text.contains(&was), "the template config names its origin");
    std::fs::write(&config, text.replace(&was, &forward(origin))).unwrap();
}

/// A running child that is killed when a failing test drops it, so none is left waiting.
pub(crate) struct Running(Option<Child>);

impl Running {
    pub(crate) const fn new(child: Child) -> Self {
        Self(Some(child))
    }

    /// Writes `input` to the child's stdin and closes it.
    pub(crate) fn input(&mut self, input: &str) {
        let mut stdin = self.0.as_mut().unwrap().stdin.take().unwrap();
        std::io::Write::write_all(&mut stdin, input.as_bytes()).unwrap();
    }

    pub(crate) fn output(mut self) -> std::process::Output {
        self.0.take().unwrap().wait_with_output().unwrap()
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            drop(child.kill());
            drop(child.wait());
        }
    }
}
