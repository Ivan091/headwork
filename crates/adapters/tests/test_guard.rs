//! The test guard against the real process table: under `cargo test` or nextest a kill of an ancestor and a
//! destructive host command on a session no test made are refused and logged; a descendant, and an orphan a test
//! started detached, may still be ended.
//!
//! The refusals run in a helper (this binary again, an ignored test that acts only when its variable is set) with its
//! own `HEADWORK_TEST_TMP`, so they land in its own log and never in the suite's `refused-kills.log`. The host
//! programs named are missing files: were the guard to let a command through, it would fail to start and touch nothing.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests fail loudly when a process does not start or a command is let through"
)]

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use headwork_adapters::host::HostError;
use headwork_adapters::host::zellij::{Cli as ZellijCli, Runner as _};
use headwork_adapters::proc::{
    OwnedChild, ProcError, RecordedPid, end_recorded_tree, identify, is_alive, kill_one, kill_tree,
    spawn_detached,
};
use headwork_adapters::test_guard::REFUSED_LOG;

const ROLE: &str = "HEADWORK_GUARD_ROLE";
const PARENT: &str = "HEADWORK_GUARD_PARENT";
const PID_FILE: &str = "HEADWORK_GUARD_PID_FILE";
/// A session no one has, so a guard that let a command through could never close a real session (#909).
const PROBE: &str = "headwork-guard-probe-909";

fn helper(name: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args([
        "--exact",
        name,
        "--ignored",
        "--nocapture",
        "--test-threads=1",
    ]);
    command
}

fn wait_until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < limit {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    done()
}

fn role_is(role: &str) -> bool {
    std::env::var_os(ROLE).is_some_and(|value| value == role)
}

#[test]
#[ignore = "a helper the guard tests start"]
fn helper_sleeper() {
    if role_is("sleeper") {
        std::thread::sleep(Duration::from_secs(120));
    }
}

#[test]
#[ignore = "a helper the guard tests start"]
fn helper_detacher() {
    if role_is("detacher") {
        let mut sleeper = helper("helper_sleeper");
        sleeper.env(ROLE, "sleeper");
        let (pid, _) = spawn_detached(&mut sleeper).expect("detached sleeper");
        std::fs::write(
            std::env::var_os(PID_FILE).expect("pid file"),
            pid.to_string(),
        )
        .unwrap();
    }
}

fn refused(result: Result<String, HostError>, what: &str) {
    match result {
        Err(HostError::Failed { message, .. }) => {
            assert!(message.contains("refused under test"), "{what}: {message}");
        }
        other => panic!("{what} was let through: {other:?}"),
    }
}

#[test]
#[ignore = "a helper the guard tests start"]
fn helper_guarded() {
    if !role_is("guarded") {
        return;
    }
    let missing =
        PathBuf::from(std::env::var_os("HEADWORK_TEST_TMP").expect("own tmp")).join("no-such-host");
    let parent: u32 = std::env::var(PARENT).unwrap().parse().unwrap();
    assert!(
        matches!(kill_tree(parent), Err(ProcError::Refused(_))),
        "the test binary that started this helper is an ancestor"
    );
    let identity = identify(parent).expect("the parent runs");
    assert!(
        matches!(kill_one(parent, &identity), Err(ProcError::Refused(_))),
        "kill_one refuses the ancestor too"
    );
    let record = RecordedPid {
        pid: parent,
        identity: Some(identity),
        recorded_at: None,
    };
    assert!(
        matches!(end_recorded_tree(&record), Err(ProcError::Refused(_))),
        "end_recorded_tree refuses the ancestor too"
    );
    let mut sleeper = helper("helper_sleeper");
    sleeper.env(ROLE, "sleeper");
    let owned = OwnedChild::spawn(&mut sleeper).unwrap();
    assert!(kill_tree(owned.pid()).unwrap(), "an own child may be ended");
    owned.wait().unwrap();

    let zellij = ZellijCli::locate(Some(&missing));
    refused(
        zellij.run(None, &["kill-session", PROBE]),
        "kill-session of the probe session",
    );
    refused(
        zellij.run(None, &["-s", PROBE, "action", "close-tab-by-id", "1"]),
        "close-tab-by-id in the probe session",
    );
    refused(
        zellij.attach(PROBE, Path::new(".")).map(|()| String::new()),
        "attach the probe session",
    );
    assert!(
        matches!(
            zellij.run(None, &["kill-session", "hw-test-guard"]),
            Err(HostError::Run { .. })
        ),
        "a test session is let through (and the missing program fails to start)"
    );
}

#[test]
fn refusals_are_errors_and_each_is_logged() {
    let dir = common::tempdir();
    let status = helper("helper_guarded")
        .env(ROLE, "guarded")
        .env(PARENT, std::process::id().to_string())
        .env("HEADWORK_TEST_TMP", dir.path())
        .env("HEADWORK_HOST_CLOSE_LOG", dir.path().join("closes.log"))
        .status()
        .unwrap();
    assert!(status.success(), "the guarded helper passed");
    let closes = std::fs::read_to_string(dir.path().join("closes.log")).unwrap();
    let starts: Vec<Vec<&str>> = closes
        .lines()
        .map(|line| line.split('\t').collect::<Vec<_>>())
        .filter(|fields| fields.get(1) == Some(&"close"))
        .collect();
    let field = |fields: &[&str], name: &str| {
        fields
            .iter()
            .find_map(|field| field.strip_prefix(name))
            .map(str::to_owned)
    };
    let commands: Vec<&str> = starts.iter().map(|fields| fields[3]).collect();
    assert_eq!(
        commands,
        [
            "kill-session headwork-guard-probe-909",
            "-s headwork-guard-probe-909 action close-tab-by-id 1",
            "kill-session hw-test-guard"
        ],
        "every closing command is logged, attach is not: {closes}"
    );
    for fields in &starts {
        assert_eq!(
            field(fields, "under_test=").as_deref(),
            Some("yes"),
            "{fields:?}"
        );
        assert!(
            field(fields, "caller=").is_some_and(|caller| caller.contains("test_guard.rs")),
            "{fields:?}"
        );
    }
    let refused: Vec<bool> = starts
        .iter()
        .map(|fields| field(fields, "refused=").is_some_and(|why| why != "no"))
        .collect();
    assert_eq!(
        refused,
        [true, true, false],
        "the let-through session is not refused"
    );
    let outcomes = closes
        .lines()
        .filter(|line| line.contains("\toutcome\t"))
        .count();
    assert_eq!(outcomes, starts.len(), "each start has its outcome line");
    assert!(
        !dir.path().join("host-closes.log").exists(),
        "the override wins over the test redirect"
    );
    let log = std::fs::read_to_string(dir.path().join(REFUSED_LOG)).unwrap();
    let lines: Vec<&str> = log.lines().collect();
    let expected = [
        format!("refused=process {}", std::process::id()),
        format!("refused=process {}", std::process::id()),
        format!("refused=process {}", std::process::id()),
        "refused=zellij kill-session headwork-guard-probe-909".to_owned(),
        "refused=zellij -s headwork-guard-probe-909 action close-tab-by-id 1".to_owned(),
        "refused=zellij attach -b headwork-guard-probe-909".to_owned(),
    ];
    assert_eq!(lines.len(), expected.len(), "one line per refusal: {log}");
    for (line, wanted) in lines.iter().zip(&expected) {
        assert!(line.contains(wanted.as_str()), "{wanted} in {line}");
        assert!(
            line.contains("thread=helper_guarded"),
            "the test is named: {line}"
        );
        assert!(line.contains("caller="), "the caller is named: {line}");
    }
    assert!(
        !log.contains("hw-test-guard"),
        "a test session is not refused"
    );
}

#[test]
#[ignore = "a helper the guard tests start"]
fn helper_spares() {
    if !role_is("spares") {
        return;
    }
    let root = PathBuf::from(std::env::var_os("HEADWORK_TEST_TMP").expect("own tmp"));
    let server_exe = root.join(format!("zellij{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(std::env::current_exe().unwrap(), &server_exe).unwrap();
    let mut server = Command::new(&server_exe)
        .args(["--exact", "helper_sleeper", "--ignored", "--", "--server"])
        .env(ROLE, "sleeper")
        .spawn()
        .unwrap();
    let pid = server.id();
    assert!(
        wait_until(Duration::from_secs(10), || identify(pid).is_some()),
        "the fake server runs"
    );
    let identity = identify(pid).unwrap();
    let tree = kill_tree(pid);
    let one = kill_one(pid, &identity);
    let alive = is_alive(pid).unwrap();
    server.kill().unwrap();
    server.wait().unwrap();
    assert!(
        matches!(tree, Err(ProcError::ZellijServer { .. })),
        "kill_tree: {tree:?}"
    );
    assert!(
        matches!(one, Err(ProcError::ZellijServer { .. })),
        "kill_one: {one:?}"
    );
    assert!(alive, "the server outlived both kills");
    std::fs::write(
        std::env::var_os(PID_FILE).expect("pid file"),
        pid.to_string(),
    )
    .unwrap();
}

#[test]
fn a_zellij_server_is_never_ended_by_a_process_kill() {
    let dir = common::tempdir();
    let pid_file = dir.path().join("server.pid");
    let status = helper("helper_spares")
        .env(ROLE, "spares")
        .env(PID_FILE, &pid_file)
        .env("HEADWORK_TEST_TMP", dir.path())
        .env("HEADWORK_HOST_CLOSE_LOG", dir.path().join("closes.log"))
        .status()
        .unwrap();
    assert!(status.success(), "the sparing helper passed");
    let server = std::fs::read_to_string(&pid_file).unwrap();
    let closes = std::fs::read_to_string(dir.path().join("closes.log")).unwrap();
    let spares: Vec<&str> = closes
        .lines()
        .filter(|line| line.contains("\tspare\t"))
        .collect();
    assert_eq!(spares.len(), 2, "one line per spared kill: {closes}");
    for line in spares {
        assert!(line.contains(&format!("server={server}")), "{line}");
        assert!(line.contains(&format!("root={server}")), "{line}");
        assert!(
            line.contains("caller=") && line.contains("test_guard.rs"),
            "{line}"
        );
    }
    assert!(
        !dir.path().join(REFUSED_LOG).exists(),
        "sparing is not a guard refusal"
    );
}

#[test]
fn an_orphan_a_test_started_detached_may_still_be_ended() {
    let dir = common::tempdir();
    let pid_file = dir.path().join("orphan.pid");
    let status = helper("helper_detacher")
        .env(ROLE, "detacher")
        .env(PID_FILE, &pid_file)
        .status()
        .unwrap();
    assert!(status.success(), "the detacher ran and ended");
    let orphan: u32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(
        wait_until(Duration::from_secs(5), || is_alive(orphan).unwrap()),
        "the orphan runs"
    );
    assert!(
        kill_tree(orphan).unwrap(),
        "the orphan is ended though its parent is gone"
    );
    assert!(
        wait_until(Duration::from_secs(5), || !is_alive(orphan).unwrap()),
        "gone"
    );
}
