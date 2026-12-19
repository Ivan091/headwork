//! `headwork tick --loop` over a sandbox home: runs recorded in the log, the life lock, and the restart code.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use headwork_adapters::runtime::{ENV_ROLE, ENV_SESSION};
use headwork_core::tick_loop::RESTART_EXIT;

mod common;

const HOME_VAR: &str = "HEADWORK_HOME";

struct Checkout {
    dir: common::TestDir,
}

impl Checkout {
    fn new() -> Self {
        let dir = common::tempdir();
        let ran = Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(ran.status.success(), "git init");
        Self { dir }
    }

    fn command(&self, program: &Path, home: &Path, args: &[&str]) -> Command {
        let mut command = Command::new(program);
        command
            .current_dir(self.dir.path())
            .args(args)
            .env_remove(ENV_SESSION)
            .env_remove(ENV_ROLE)
            .env(HOME_VAR, home)
            .env(
                "HEADWORK_CLAUDE_JSON",
                self.dir.path().join("outside.claude.json"),
            )
            .env(
                "HEADWORK_CLAUDE_DIR",
                self.dir.path().join("outside-claude"),
            );
        command
    }

    fn run(&self, home: &Path, args: &[&str]) -> Output {
        self.command(Path::new(env!("CARGO_BIN_EXE_headwork")), home, args)
            .output()
            .unwrap()
    }

    fn init(&self) -> PathBuf {
        let output = self.run(
            &self.dir.path().join("unused-home"),
            &["dev", "init", "demo", "--json"],
        );
        assert!(
            output.status.success(),
            "dev init: {}",
            text(&output.stderr)
        );
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        PathBuf::from(value["home"].as_str().unwrap())
    }

    fn events(&self, home: &Path, kind: &str) -> usize {
        let output = self.run(home, &["log", "--limit", "500", "--json"]);
        assert!(output.status.success(), "log: {}", text(&output.stderr));
        let events: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        events
            .as_array()
            .unwrap()
            .iter()
            .filter(|event| event["type"] == kind)
            .count()
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn a_loop_of_two_runs_records_each_run_in_the_log() {
    let checkout = Checkout::new();
    let home = checkout.init();
    let output = checkout.run(&home, &["tick", "--loop", "--runs", "2", "--every-s", "0"]);
    assert!(output.status.success(), "loop: {}", text(&output.stderr));
    assert_eq!(checkout.events(&home, "tick-loop-run"), 2, "two runs");
}

#[test]
fn a_second_loop_leaves_at_once_while_the_first_holds_the_life_lock() {
    let checkout = Checkout::new();
    let home = checkout.init();
    let held = headwork::ops::tick_loop::acquire(&home).unwrap();
    assert!(held.is_some(), "the test takes the lock");
    let output = checkout.run(&home, &["tick", "--loop", "--runs", "1", "--every-s", "0"]);
    assert!(output.status.success(), "second: {}", text(&output.stderr));
    assert!(
        text(&output.stdout).contains("a tick loop is running"),
        "says so: {}",
        text(&output.stdout)
    );
    assert_eq!(checkout.events(&home, "tick-loop-run"), 0, "no run");
}

#[test]
fn a_changed_installed_program_stops_the_loop_with_the_restart_code() {
    let checkout = Checkout::new();
    let home = checkout.init();
    let bin = checkout.dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let suffix = std::env::consts::EXE_SUFFIX;
    let installed = bin.join(format!("headwork{suffix}"));
    let running = bin.join(format!("headwork.old-1{suffix}"));
    std::fs::copy(env!("CARGO_BIN_EXE_headwork"), &installed).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_headwork"), &running).unwrap();
    let mut child = checkout
        .command(&running, &home, &["tick", "--loop", "--every-s", "1"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let first = lines.next().unwrap().unwrap();
    assert!(first.contains("tick loop started"), "started: {first}");
    let mut grown = std::fs::read(&installed).unwrap();
    grown.extend_from_slice(b"newer build");
    std::fs::write(&installed, grown).unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "the loop did not stop");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(status.code(), Some(i32::from(RESTART_EXIT)), "restart code");
    assert_eq!(checkout.events(&home, "tick-loop-restart"), 1, "recorded");
}

#[test]
fn a_nudge_makes_the_loop_run_a_fast_pass_within_a_slice() {
    let checkout = Checkout::new();
    let home = checkout.init();
    let mut child = checkout
        .command(
            Path::new(env!("CARGO_BIN_EXE_headwork")),
            &home,
            &["tick", "--loop", "--every-s", "3600"],
        )
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let (lines, heard) = std::sync::mpsc::channel();
    let stdout = child.stdout.take().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if lines.send(line).is_err() {
                break;
            }
        }
    });
    let wait_for = |word: &str| {
        let deadline = Instant::now() + Duration::from_secs(40);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match heard.recv_timeout(left) {
                Ok(line) if line.contains(word) => return Some(line),
                Ok(_) => {}
                Err(_) => return None,
            }
        }
    };
    let full = wait_for("tick-pass: full");
    assert!(full.is_some(), "the first pass is a full one");
    let full = full.unwrap();
    assert!(full.contains("; slowest "), "slowest stages: {full}");
    assert!(
        full.contains("; github pull_requests ") && full.contains(", pr_comments "),
        "the github stages always end a full pass line: {full}"
    );
    let time = full.split(' ').next().unwrap();
    assert_eq!(time.len(), 8, "led by a local time: {full}");
    assert_eq!(time.matches(':').count(), 2, "led by a local time: {full}");
    let nudged = checkout.run(&home, &["tick", "--nudge"]);
    assert!(nudged.status.success(), "nudge: {}", text(&nudged.stderr));
    let reacted = wait_for("tick-pass: fast").is_some();
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(reacted, "the nudge ran a fast pass");
    assert_eq!(checkout.events(&home, "tick-loop-run"), 1, "one full run");
}
