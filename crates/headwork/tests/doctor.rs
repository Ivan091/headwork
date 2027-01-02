//! `doctor` and `shadow-report` against a temporary home, fake probes and fake disks.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::unnecessary_wraps,
    reason = "tests fail loudly on an unexpected error, and the host factory has a fixed signature"
)]

mod common;

use headwork_adapters::spawn::Logged;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use headwork::home::Home;
use headwork::ops::doctor::{Doctor, DoctorReport, Probe, Status, doctor};
use headwork::ops::plugin_files;
use headwork::ops::schedule::task_xml;
use headwork::ops::shadow::shadow_report;
use headwork_adapters::disk::FakeDisks;
use headwork_adapters::host::fake::FakeHost;
use headwork_adapters::host::{TerminalHost, UnreachableSession, WorkspaceId};
use headwork_core::config::HooksConfig;
use headwork_core::{Actor, Config, Platform, Role};
use headwork_store::testing::{newest_migration, store_before};
use headwork_store::{EVENT_WOULD_DENY, NewSession, Place};
use serde_json::{Value, json};

const GIB: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Default)]
struct FakeProbe {
    missing: Vec<&'static str>,
    claude: Vec<u32>,
    agent_loaded: bool,
    agent_prints: Option<&'static str>,
    task_xml: Option<String>,
    origin: Option<&'static str>,
    web_status: Option<&'static str>,
    zellij_version: Option<&'static str>,
    zellij_sessions: &'static str,
    zellij_clients: &'static str,
}

impl Probe for FakeProbe {
    fn run(&self, program: &str, args: &[&str]) -> Option<String> {
        if self.missing.contains(&program) {
            return None;
        }
        Some(match (program, args.first().copied()) {
            ("git", Some("-C")) => self.origin?.to_owned(),
            ("zellij", Some("--version")) => self.zellij_version?.to_owned(),
            ("zellij", Some("list-sessions")) => self.zellij_sessions.to_owned(),
            ("zellij", Some("-s")) => self.zellij_clients.to_owned(),
            ("gh", _) => "Logged in to github.com account someone".to_owned(),
            ("id", _) => "501\n".to_owned(),
            ("schtasks", _) => self.task_xml.clone()?,
            ("launchctl", _) if !self.agent_loaded => return None,
            ("launchctl", _) => format!(
                "{} = {{\n\tstate = not running\n\t{}\n}}",
                args[1],
                self.agent_prints
                    .unwrap_or("arguments = {\n\t\ttick\n\t\t--loop\n\t}")
            ),
            ("zellij", Some("web")) => self
                .web_status
                .unwrap_or("Web server is offline, checked: http://127.0.0.1:8082")
                .to_owned(),
            _ => "2.1.325 (Claude Code)".to_owned(),
        })
    }

    fn which(&self, program: &str) -> Option<PathBuf> {
        (!self.missing.contains(&program)).then(|| PathBuf::from("/bin").join(program))
    }

    fn pids_named(&self, _image: &str) -> Option<Vec<u32>> {
        Some(self.claude.clone())
    }
}

fn fake_host(_config: &Config) -> anyhow::Result<Box<dyn TerminalHost>> {
    Ok(Box::new(FakeHost::new()))
}

struct Install {
    home: Home,
    claude: PathBuf,
    disks: FakeDisks,
    /// Declared last so it drops last: the folder cannot be removed while the fields above still hold files open.
    dir: common::TestDir,
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn hooks_json(events: &[(&str, &str)]) -> String {
    let mut commands: BTreeMap<&str, Vec<Value>> = BTreeMap::new();
    for (claude, word) in events {
        commands.entry(claude).or_default().push(
            json!({ "type": "command", "command": format!("\"${{HEADWORK_EXE:-true}}\" hook {word}") }),
        );
    }
    let hooks: serde_json::Map<String, Value> = commands
        .into_iter()
        .map(|(claude, commands)| (claude.to_owned(), json!([{ "hooks": commands }])))
        .collect();
    json!({ "hooks": hooks }).to_string()
}

const ALL_EVENTS: &[(&str, &str)] = &[
    ("SessionStart", "session-start"),
    ("SessionStart", "session-rules"),
    ("SessionStart", "session-context"),
    ("UserPromptSubmit", "user-prompt-submit"),
    ("PreToolUse", "pre-tool-use"),
    ("PostToolUse", "post-tool-use"),
    ("Stop", "stop"),
    ("SessionEnd", "session-end"),
];

fn install() -> Install {
    let dir = common::tempdir();
    let root = dir.path().join("headwork-home");
    let home = Home::at(Some(root.clone()))
        .unwrap()
        .with_claude_json(dir.path().join(".claude.json"))
        .with_claude_dir(dir.path().join(".claude"));
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    write(
        &root.join("config.toml"),
        &std::fs::read_to_string(fixture)
            .unwrap()
            .replace("\nmain = ", "\nenabled = false\nmain = "),
    );
    drop(home.open_store().unwrap());
    let claude = dir.path().join("claude");
    std::fs::create_dir_all(&claude).unwrap();
    plugin_files::write(&home, &std::env::current_exe().unwrap()).unwrap();
    let disks = FakeDisks::new();
    disks.set(dir.path(), 100 * GIB);
    Install {
        home,
        claude,
        disks,
        dir,
    }
}

fn run(install: &Install, probe: &FakeProbe) -> DoctorReport {
    run_on(install, probe, Platform::Windows)
}

fn run_on(install: &Install, probe: &FakeProbe, platform: Platform) -> DoctorReport {
    let exe = std::env::current_exe().unwrap();
    doctor(&Doctor {
        home: &install.home,
        exe: &exe,
        claude_dir: &install.claude,
        probe,
        disks: &install.disks,
        host: fake_host,
        platform,
        smoke: false,
    })
}

fn status(report: &DoctorReport, id: &str) -> Status {
    report
        .checks
        .iter()
        .find(|check| check.id == id)
        .unwrap_or_else(|| panic!("no check `{id}` in {:?}", report.checks))
        .status
}

#[test]
fn a_complete_install_is_healthy() {
    let install = install();
    let exe = std::env::current_exe().unwrap();
    let report = doctor(&Doctor {
        home: &install.home,
        exe: &exe,
        claude_dir: &install.claude,
        probe: &FakeProbe::default(),
        disks: &install.disks,
        host: fake_host,
        platform: Platform::Windows,
        smoke: false,
    });
    assert!(report.healthy(), "{:?}", report.checks);
    assert!(
        report
            .checks
            .iter()
            .all(|check| check.id != "plugin-machine-wide"),
        "{:?}",
        report.checks
    );
    assert_eq!(status(&report, "hooks"), Status::Ok, "hooks");
    assert_eq!(status(&report, "enforce"), Status::Ok, "enforce");
}

#[test]
fn a_machine_wide_plugin_warns_and_names_the_migration_note() {
    let install = install();
    let settings = json!({ "enabledPlugins": { "headwork@headwork": true } });
    write(&install.claude.join("settings.json"), &settings.to_string());
    let report = run(&install, &FakeProbe::default());
    assert!(report.healthy(), "a warning only: {:?}", report.checks);
    assert_eq!(status(&report, "plugin-machine-wide"), Status::Warn);
    assert!(
        fix(&report, "plugin-machine-wide").contains("plugin-per-session"),
        "{:?}",
        report.checks
    );
}

#[test]
fn a_user_config_that_still_holds_what_the_plugin_ships_warns() {
    let install = install();
    let report = run(&install, &FakeProbe::default());
    assert!(
        report
            .checks
            .iter()
            .all(|check| check.id != "claude-config-overlap"),
        "{:?}",
        report.checks
    );
    let settings = json!({ "permissions": { "allow": ["Bash(headwork clean*)"] } });
    write(&install.claude.join("settings.json"), &settings.to_string());
    write(&install.claude.join("skills/todo/SKILL.md"), "x");
    write(&install.claude.join("docs/headwork-guard-rules.md"), "x");
    let report = run(&install, &FakeProbe::default());
    assert!(report.healthy(), "a warning only: {:?}", report.checks);
    assert_eq!(status(&report, "claude-config-overlap"), Status::Warn);
    let detail = &report
        .checks
        .iter()
        .find(|check| check.id == "claude-config-overlap")
        .unwrap()
        .detail;
    assert!(
        detail.contains("skills/todo")
            && detail.contains("clean*")
            && detail.contains("guard-rules"),
        "{detail}"
    );
    assert!(fix(&report, "claude-config-overlap").contains("migration note"));
}

#[test]
fn an_unwritten_plugin_folder_warns_until_a_session_starts() {
    let install = install();
    std::fs::remove_dir_all(install.home.root().join("plugin")).unwrap();
    let report = run(&install, &FakeProbe::default());
    assert_eq!(status(&report, "hooks"), Status::Warn);
}

#[test]
fn a_hooks_file_that_lacks_an_event_fails() {
    let install = install();
    write(
        &install.home.root().join("plugin/hooks/hooks.json"),
        &hooks_json(&ALL_EVENTS[..7]),
    );
    let report = run(&install, &FakeProbe::default());
    let check = report.checks.iter().find(|c| c.id == "hooks").unwrap();
    assert_eq!(check.status, Status::Fail, "hooks");
    assert!(check.detail.contains("SessionEnd"), "{}", check.detail);
}

#[test]
fn gh_and_claude_missing_fail_and_a_missing_path_entry_warns() {
    let install = install();
    let probe = FakeProbe {
        missing: vec!["gh", "claude", "headwork"],
        claude: Vec::new(),
        ..FakeProbe::default()
    };
    let report = run(&install, &probe);
    assert_eq!(status(&report, "gh"), Status::Fail, "gh");
    assert_eq!(status(&report, "claude"), Status::Fail, "claude");
    assert_eq!(status(&report, "path"), Status::Warn, "path");
    assert!(!report.healthy(), "problems make the report unhealthy");
}

#[test]
fn little_free_disk_warns_and_almost_none_fails() {
    let install = install();
    install.disks.set(install.dir.path(), 10 * GIB);
    assert_eq!(
        status(&run(&install, &FakeProbe::default()), "disk"),
        Status::Warn,
        "below the warn line"
    );
    install.disks.set(install.dir.path(), GIB);
    assert_eq!(
        status(&run(&install, &FakeProbe::default()), "disk"),
        Status::Fail,
        "below the stop line"
    );
}

#[test]
fn a_wsl_shell_fails_and_the_default_does_not() {
    let install = install();
    let report = run(&install, &FakeProbe::default());
    assert_ne!(status(&report, "shell"), Status::Fail, "the default shell");
    let config = install.home.root().join("config.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    let wsl = text.replacen(
        "[machine]\n",
        "[machine]\nshell = \"C:/Windows/System32/bash.exe\"\n",
        1,
    );
    assert_ne!(wsl, text, "the fixture has a [machine] table");
    write(&config, &wsl);
    let report = run(&install, &FakeProbe::default());
    assert_eq!(status(&report, "shell"), Status::Fail, "WSL's bash");
}

#[test]
fn a_missing_tick_warns() {
    let install = install();
    let report = run(&install, &FakeProbe::default());
    assert_eq!(status(&report, "tick"), Status::Warn, "no tick");
    install.home.open_store().unwrap().record_tick().unwrap();
    let report = run(&install, &FakeProbe::default());
    assert_eq!(status(&report, "tick"), Status::Ok, "a tick just ran");
}

fn detail(report: &DoctorReport, id: &str) -> String {
    report
        .checks
        .iter()
        .find(|check| check.id == id)
        .unwrap_or_else(|| panic!("no check `{id}` in {:?}", report.checks))
        .detail
        .clone()
}

#[test]
fn macos_reports_the_tick_agent_and_the_last_tick() {
    let install = install();
    let windows = run(&install, &FakeProbe::default());
    assert!(
        windows.checks.iter().all(|check| check.id != "tick-agent"),
        "no launch agent on Windows"
    );
    let unloaded = run_on(&install, &FakeProbe::default(), Platform::MacOs);
    assert_eq!(status(&unloaded, "tick-agent"), Status::Warn, "not loaded");
    let text = detail(&unloaded, "tick-agent");
    assert!(
        text.contains("gui/501/com.headwork.tick is not loaded"),
        "{text}"
    );
    assert!(text.contains("no tick has run"), "{text}");
    install.home.open_store().unwrap().record_tick().unwrap();
    let loaded = FakeProbe {
        agent_loaded: true,
        ..FakeProbe::default()
    };
    let report = run_on(&install, &loaded, Platform::MacOs);
    assert_eq!(status(&report, "tick-agent"), Status::Ok, "loaded");
    let text = detail(&report, "tick-agent");
    assert!(
        text.contains("is loaded and runs `tick --loop`; the last tick ran 0 min ago"),
        "{text}"
    );
    let report = run_on(&install, &FakeProbe::default(), Platform::MacOs);
    assert_eq!(status(&report, "tick-agent"), Status::Warn, "not loaded");
}

#[test]
fn windows_reports_whether_the_tick_task_runs_the_loop_through_the_launcher() {
    let install = install();
    let mac = run_on(&install, &FakeProbe::default(), Platform::MacOs);
    assert!(
        mac.checks.iter().all(|check| check.id != "tick-task"),
        "no scheduled task on macOS"
    );
    let absent = run(&install, &FakeProbe::default());
    assert_eq!(status(&absent, "tick-task"), Status::Warn, "no task");
    assert!(
        detail(&absent, "tick-task").contains("is not there"),
        "absent"
    );
    let launcher = Path::new("C:/Users/me/.local/bin/headworkw.exe");
    let current = task_xml(launcher, "PC\\me");
    let probe = |xml: String| FakeProbe {
        task_xml: Some(xml),
        ..FakeProbe::default()
    };
    let report = run(&install, &probe(current.clone()));
    assert_eq!(
        status(&report, "tick-task"),
        Status::Ok,
        "the generated task"
    );
    assert!(
        detail(&report, "tick-task").contains("`tick --loop`"),
        "{}",
        detail(&report, "tick-task")
    );
    let old_single_run = "<Exec><Command>C:/Users/me/.local/bin/HeadworkW.exe</Command><Arguments>tick</Arguments></Exec>";
    let report = run(&install, &probe(old_single_run.to_owned()));
    assert_eq!(status(&report, "tick-task"), Status::Warn, "old single run");
    let text = detail(&report, "tick-task");
    assert!(
        text.contains("outdated") && text.contains("single tick"),
        "{text}"
    );
    let console = current.replace("headworkw.exe", "headwork.exe");
    let text = detail(&run(&install, &probe(console)), "tick-task");
    assert!(text.contains("console window"), "{text}");
    for (from, to, words) in [
        ("PT0S", "P3D", "time limit of p3d"),
        (
            "<StopIfGoingOnBatteries>false",
            "<StopIfGoingOnBatteries>true",
            "stops on battery",
        ),
        (
            "<DisallowStartIfOnBatteries>false",
            "<DisallowStartIfOnBatteries>true",
            "does not start on battery",
        ),
    ] {
        let report = run(&install, &probe(current.replace(from, to)));
        assert_eq!(status(&report, "tick-task"), Status::Warn, "{words}");
        let text = detail(&report, "tick-task");
        assert!(text.contains(words), "{words}: {text}");
        assert!(text.contains("outdated"), "{text}");
    }
}

#[test]
fn macos_flags_an_agent_that_still_runs_single_ticks() {
    let install = install();
    let old = FakeProbe {
        agent_loaded: true,
        agent_prints: Some("run interval = 300 seconds\n\targuments = {\n\t\ttick\n\t}"),
        ..FakeProbe::default()
    };
    let report = run_on(&install, &old, Platform::MacOs);
    assert_eq!(status(&report, "tick-agent"), Status::Warn, "old agent");
    assert!(
        detail(&report, "tick-agent").contains("single run"),
        "{}",
        detail(&report, "tick-agent")
    );
}

#[test]
fn the_tick_loop_check_says_whether_a_loop_holds_the_life_lock() {
    let install = install();
    install.home.open_store().unwrap().record_tick().unwrap();
    let free = run(&install, &FakeProbe::default());
    assert_eq!(status(&free, "tick-loop"), Status::Warn, "no loop");
    assert!(
        detail(&free, "tick-loop").contains("no loop holds tick-loop.lock"),
        "{}",
        detail(&free, "tick-loop")
    );
    let held = headwork::ops::tick_loop::acquire(install.home.root())
        .unwrap()
        .unwrap();
    let report = run(&install, &FakeProbe::default());
    let text = detail(&report, "tick-loop");
    assert!(
        text.contains("a loop holds tick-loop.lock; the last tick ran 0 min ago"),
        "{text}"
    );
    drop(held);
}

#[test]
fn claude_processes_are_counted_and_the_unrecorded_ones_listed() {
    let install = install();
    let mut store = install.home.open_store().unwrap();
    store
        .record_session(
            &NewSession {
                id: "root-1".to_owned(),
                task_id: None,
                role: Role::Worker,
                rc_name: "root".to_owned(),
                host: "zellij".to_owned(),
                host_workspace: None,
                host_surface: None,
            },
            Actor::User,
        )
        .unwrap();
    store.session_launched("root-1", 10, 11, "job").unwrap();
    drop(store);
    let probe = FakeProbe {
        missing: Vec::new(),
        claude: vec![11, 99],
        ..FakeProbe::default()
    };
    let report = run(&install, &probe);
    let processes = report.checks.iter().find(|c| c.id == "processes").unwrap();
    assert!(
        processes.detail.contains("2 ") && processes.detail.contains(": 99"),
        "{}",
        processes.detail
    );
}

#[test]
fn the_shadow_report_groups_would_denies_by_rule() {
    let install = install();
    let store = install.home.open_store().unwrap();
    for (rule, input) in [
        ("no_main_commit", "git commit -m a"),
        ("no_main_commit", "git commit -m b"),
        ("long_jobs", "cargo run --release -p render"),
    ] {
        store
            .append_event(
                Actor::Hook,
                None,
                Some("s1"),
                EVENT_WOULD_DENY,
                &json!({ "hook": "PreToolUse", "tool": "Bash", "rule": rule, "reason": "r", "input": input }),
            )
            .unwrap();
    }
    let report = shadow_report(&store, &HooksConfig::default(), None).unwrap();
    assert_eq!(report.would_deny, 3, "total");
    assert_eq!(
        report.rules[0].rule, "no_main_commit",
        "most frequent first"
    );
    assert_eq!(report.rules[0].count, 2, "count");
    assert_eq!(
        report.rules[0].samples[0].input, "git commit -m b",
        "newest sample first"
    );
    assert_eq!(report.rules[1].rule, "long_jobs", "second rule");
    assert_eq!(report.sessions, 1, "sessions");
}

const REMOVED_RULES: &[&str] = &[
    "worker-long-job",
    "explore-questions-unasked",
    "review-unstarted",
    "stop-wait-unwatched",
    "merge-auto-deletes",
    "ask-recommended-first",
    "orchestrator-git",
    "epic-merge-hold",
    "worker-dash-write",
];

#[test]
fn the_shadow_report_marks_removed_rules_and_lists_them_last() {
    let install = install();
    let store = install.home.open_store().unwrap();
    for rule in REMOVED_RULES
        .iter()
        .chain(&["worker-git-outside", "stop-wait-unwatched"])
    {
        store
            .append_event(
                Actor::Hook,
                None,
                Some("s1"),
                EVENT_WOULD_DENY,
                &json!({ "hook": "PreToolUse", "tool": "Bash", "rule": rule, "reason": "r", "input": "x" }),
            )
            .unwrap();
    }
    let report = shadow_report(&store, &HooksConfig::default(), None).unwrap();
    assert_eq!(
        report.rules[0].rule, "worker-git-outside",
        "live rule first"
    );
    assert!(!report.rules[0].removed, "live");
    assert_eq!(
        report.rules[1].rule, "stop-wait-unwatched",
        "removed rules after it, most frequent first"
    );
    assert_eq!(report.rules.len(), REMOVED_RULES.len() + 1, "every rule");
    assert!(
        report.rules[1..].iter().all(|hits| hits.removed),
        "{:?}",
        report.rules
    );
}

#[test]
fn retired_keys_are_flagged_under_config_keys() {
    let install = install();
    let clean = run(&install, &FakeProbe::default());
    assert_eq!(status(&clean, "config-keys"), Status::Ok, "no retired keys");
    let path = install.home.config_path();
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        text.replacen(
            "[project.me-sim]",
            "[project.me-sim]
max_workers = 2",
            1,
        ),
    )
    .unwrap();
    let report = run(&install, &FakeProbe::default());
    assert_eq!(
        status(&report, "config-keys"),
        Status::Warn,
        "max_workers set"
    );
    let found = detail(&report, "config-keys");
    assert!(
        found.contains("project.me-sim.max_workers (retired "),
        "{found}"
    );
}

#[test]
fn loading_a_config_with_retired_keys_logs_one_event_per_key_per_config_hash() {
    let install = install();
    let path = install.home.config_path();
    let text = std::fs::read_to_string(&path).unwrap();
    let retired = text.replacen(
        "[project.me-sim]",
        "[project.me-sim]
max_workers = 2
remote_control = true",
        1,
    );
    std::fs::write(&path, &retired).unwrap();
    let count = |install: &Install| {
        install
            .home
            .open_store()
            .unwrap()
            .events(headwork_store::EventFilter {
                task: None,
                limit: 100,
            })
            .unwrap()
            .iter()
            .filter(|event| event.kind == "config-retired-key")
            .count()
    };
    install.home.load_config().unwrap();
    install.home.load_config().unwrap();
    assert_eq!(count(&install), 2, "two keys, once each");
    std::fs::write(&path, retired.replace("max_workers = 2", "max_workers = 3")).unwrap();
    install.home.load_config().unwrap();
    assert_eq!(count(&install), 4, "a new config hash reports again");
}

#[test]
fn doctor_trusts_every_project_main_checkout_and_reports_it() {
    let install = install();
    let file = install.home.claude_json().to_path_buf();
    write(
        &file,
        r#"{"projects":{"S:/Code/me-sim/me-sim":{"hasTrustDialogAccepted":true}}}"#,
    );
    let report = run(&install, &FakeProbe::default());
    let check = report.checks.iter().find(|c| c.id == "trust").unwrap();
    assert_eq!(check.status, Status::Ok, "{check:?}");
    assert!(
        check.detail.contains("S:/Code/me-studio/me-studio"),
        "{check:?}"
    );
    assert!(
        !check.detail.contains("trusted now: S:/Code/me-sim/me-sim"),
        "{check:?}"
    );
    let state: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    let projects = state["projects"].as_object().unwrap();
    assert_eq!(
        projects.len(),
        3,
        "one key per project: {:?}",
        projects.keys()
    );
    assert!(
        projects
            .values()
            .all(|p| p["hasTrustDialogAccepted"] == true),
        "all trusted"
    );
    let again = run(&install, &FakeProbe::default());
    let check = again.checks.iter().find(|c| c.id == "trust").unwrap();
    assert!(
        check
            .detail
            .starts_with("all 3 project folders are trusted"),
        "{check:?}"
    );
}

#[test]
fn a_broken_claude_state_file_warns_without_its_contents() {
    let install = install();
    write(
        install.home.claude_json(),
        r#"{"oauthAccount":"secret" broken"#,
    );
    let report = run(&install, &FakeProbe::default());
    let check = report.checks.iter().find(|c| c.id == "trust").unwrap();
    assert_eq!(check.status, Status::Warn, "{check:?}");
    assert!(!format!("{check:?}").contains("secret"), "{check:?}");
}

fn log_would_deny(store: &headwork_store::Store, rule: &str) {
    store
        .append_event(
            Actor::Hook,
            None,
            Some("s1"),
            EVENT_WOULD_DENY,
            &json!({ "hook": "Stop", "tool": "", "rule": rule, "reason": "r", "input": "x" }),
        )
        .unwrap();
}

#[test]
fn the_shadow_report_reads_only_the_window_since() {
    let install = install();
    let store = install.home.open_store().unwrap();
    log_would_deny(&store, "stop-unfinished");
    let hooks = HooksConfig::default();
    let all = shadow_report(&store, &hooks, None).unwrap();
    assert_eq!((all.would_deny, all.since), (1, None), "no window");
    let past = shadow_report(&store, &hooks, Some("2020-01-01")).unwrap();
    assert_eq!(past.would_deny, 1, "a plain date");
    assert_eq!(
        past.since.as_deref(),
        Some("2020-01-01T00:00:00.000Z"),
        "normalized"
    );
    let offset = shadow_report(&store, &hooks, Some("2020-01-01T02:00:00+02:00")).unwrap();
    assert_eq!(
        offset.since.as_deref(),
        Some("2020-01-01T00:00:00.000Z"),
        "RFC 3339 offset"
    );
    let recent = shadow_report(&store, &hooks, Some("24h")).unwrap();
    assert_eq!(recent.would_deny, 1, "a relative span");
    let future = shadow_report(&store, &hooks, Some("2999-01-01")).unwrap();
    assert_eq!(
        (future.events, future.would_deny),
        (0, 0),
        "nothing before the window"
    );
    assert!(
        shadow_report(&store, &hooks, Some("lately")).is_err(),
        "not a time"
    );
}

#[test]
fn the_shadow_report_marks_the_rules_that_enforce() {
    let install = install();
    let store = install.home.open_store().unwrap();
    log_would_deny(&store, "stop-unfinished");
    log_would_deny(&store, "worker-backlog-cli");
    let hooks = Config::parse_tuned(
        "[machine]\n[hooks]\nenforce_rules = [\"worker-backlog-cli\"]\n",
        "t",
    )
    .unwrap()
    .hooks;
    let report = shadow_report(&store, &hooks, None).unwrap();
    let enforced: Vec<(&str, bool)> = report
        .rules
        .iter()
        .map(|rule| (rule.rule.as_str(), rule.enforced))
        .collect();
    assert_eq!(
        enforced,
        [("stop-unfinished", true), ("worker-backlog-cli", true)],
        "the mode in code enforces"
    );
    assert!(
        report.enforce_rules.contains(&"stop-unfinished".to_owned()),
        "by mode"
    );
    assert!(
        report
            .enforce_rules
            .contains(&"worker-backlog-cli".to_owned()),
        "by mode"
    );
    assert!(
        report
            .deadlines
            .iter()
            .all(|deadline| deadline.kind != "rule"),
        "no rule is log-only"
    );
    for rule in [
        "worker-edit-outside",
        "worker-default-branch",
        "reset-soft-moving",
        "merge-ask-unanswered",
        "merge-auto-comment",
        "worker-fable",
        "worker-force-push",
        "worker-git-outside",
        "explore-write",
        "reviewer-write",
    ] {
        assert!(
            report.enforce_rules.contains(&rule.to_owned()),
            "{rule} enforces"
        );
        assert!(
            !report
                .deadlines
                .iter()
                .any(|deadline| deadline.name == rule),
            "{rule} is not listed as log-only"
        );
    }
}

#[test]
fn doctor_reports_the_rules_that_enforce_by_mode() {
    let install = install();
    let report = run(&install, &FakeProbe::default());
    let check = report.checks.iter().find(|c| c.id == "enforce").unwrap();
    assert_eq!(check.status, Status::Ok, "{check:?}");
    assert!(check.detail.contains("by their mode in code"), "{check:?}");
}

#[test]
fn an_unknown_leads_key_fails_the_config_check() {
    let install = install();
    let path = install.home.config_path();
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        format!("{text}\n[leads]\nenabled = true\nmax_part = 3\n"),
    )
    .unwrap();
    let report = run(&install, &FakeProbe::default());
    assert_eq!(status(&report, "config"), Status::Fail, "unknown key");
    assert!(
        detail(&report, "config").contains("max_part"),
        "names the key"
    );
    std::fs::write(&path, format!("{text}\n[leads]\nenabled = true\n")).unwrap();
    let report = run(&install, &FakeProbe::default());
    assert_eq!(status(&report, "config"), Status::Ok, "known keys");
}

#[test]
fn a_tick_holding_the_lock_for_too_long_is_a_warning() {
    use headwork::ops::tick_lock::{self, Acquired};
    let install = install();
    let now = tick_lock::now_s();
    let Acquired::Held(_lock) = tick_lock::acquire(install.home.root(), now - 3600).unwrap() else {
        panic!("the lock was free");
    };
    let report = run(&install, &FakeProbe::default());
    assert_eq!(
        status(&report, "tick-hung"),
        Status::Warn,
        "held for an hour"
    );
    assert!(detail(&report, "tick-hung").contains("held tick.lock"));
}

#[test]
fn a_free_lock_or_a_fresh_one_is_fine() {
    use headwork::ops::tick_lock::{self, Acquired};
    let install = install();
    let report = run(&install, &FakeProbe::default());
    assert_eq!(status(&report, "tick-hung"), Status::Ok, "no tick");
    let Acquired::Held(_lock) =
        tick_lock::acquire(install.home.root(), tick_lock::now_s()).unwrap()
    else {
        panic!("the lock was free");
    };
    let report = run(&install, &FakeProbe::default());
    assert_eq!(
        status(&report, "tick-hung"),
        Status::Ok,
        "a tick that just began"
    );
}

fn install_with_note() -> Install {
    let install = install();
    let root = install.dir.path();
    let origin = root.join("origin");
    std::fs::create_dir_all(origin.join("migrations")).unwrap();
    let git = |dir: &Path, args: &[&str]| {
        let done = std::process::Command::new("git")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(dir)
            .output_logged()
            .unwrap();
        assert!(done.status.success(), "git {args:?}: {done:?}");
    };
    git(&origin, &["init", "-q", "-b", "main"]);
    std::fs::write(
        origin.join("migrations/n.toml"),
        "id = \"n\"\ntitle = \"Note\"\ncheck = \"false\"\n\n[[step]]\nkind = \"agent\"\nrun = \"true\"\n",
    )
    .unwrap();
    git(&origin, &["add", "."]);
    git(&origin, &["commit", "-q", "-m", "note"]);
    let clone = root.join("clone");
    git(
        root,
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    redirect_checkouts(&install, Some(&clone));
    install
}

fn redirect_checkouts(install: &Install, me_sim: Option<&Path>) {
    let nowhere = |name: &str| {
        install
            .dir
            .path()
            .join("no-checkout")
            .join(name)
            .display()
            .to_string()
            .replace('\\', "/")
    };
    let me_sim = me_sim.map_or_else(
        || nowhere("me-sim"),
        |path| path.display().to_string().replace('\\', "/"),
    );
    let path = install.home.config_path();
    let text = std::fs::read_to_string(&path)
        .unwrap()
        .replace(
            "main = \"S:/Code/me-sim/me-sim\"",
            &format!("main = \"{me_sim}\""),
        )
        .replace(
            "main = \"S:/Code/me-studio/me-studio\"",
            &format!("main = \"{}\"", nowhere("me-studio")),
        );
    std::fs::write(path, text).unwrap();
}

#[test]
fn doctor_warns_after_a_start_that_got_its_rules_as_a_file() {
    let install = install();
    let report = run(&install, &FakeProbe::default());
    assert_eq!(status(&report, "rules-size"), Status::Ok, "no file yet");
    let store = install.home.open_store().unwrap();
    store
        .append_event(
            Actor::Hook,
            None,
            Some("a-session"),
            "rules-injected",
            &serde_json::json!({ "how": "file", "start": true }),
        )
        .unwrap();
    let report = run(&install, &FakeProbe::default());
    assert_eq!(status(&report, "rules-size"), Status::Warn, "a file start");
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert_eq!(store.rules_file_starts(7).unwrap(), 1, "inside the window");
    assert_eq!(store.rules_file_starts(0).unwrap(), 0, "older than it");
}

#[test]
fn doctor_warns_while_a_migration_note_waits_and_is_quiet_once_it_is_applied() {
    let install = install_with_note();
    let report = run(&install, &FakeProbe::default());
    assert_eq!(
        status(&report, "migrations-pending"),
        Status::Warn,
        "pending"
    );
    let check = report
        .checks
        .iter()
        .find(|c| c.id == "migrations-pending")
        .unwrap();
    assert!(check.detail.contains("me-sim/n"), "{}", check.detail);

    let mut store = install.home.open_store().unwrap();
    store
        .settle_migration(
            "me-sim",
            "n",
            headwork_core::migrate::Settled::Applied,
            "",
            "done",
            Actor::User,
        )
        .unwrap();
    let report = run(&install, &FakeProbe::default());
    assert_eq!(status(&report, "migrations-pending"), Status::Ok, "settled");
}

#[test]
fn doctor_finds_no_pending_note_without_a_repository_that_has_an_origin() {
    let install = install();
    redirect_checkouts(&install, None);
    let report = run(&install, &FakeProbe::default());
    assert_eq!(
        status(&report, "migrations-pending"),
        Status::Ok,
        "no notes"
    );
}

#[test]
fn a_broken_flow_override_fails() {
    let install = install();
    let report = run(&install, &FakeProbe::default());
    assert_eq!(
        status(&report, "flows"),
        Status::Ok,
        "{}",
        detail(&report, "flows")
    );
    assert!(
        detail(&report, "flows").contains("code"),
        "{}",
        detail(&report, "flows")
    );
    assert!(
        detail(&report, "flows").contains("plan"),
        "{}",
        detail(&report, "flows")
    );
    let flows = install.home.root().join("flows");
    std::fs::create_dir_all(&flows).unwrap();
    std::fs::write(flows.join("code.toml"), "name = \"code\"\n").unwrap();
    let report = run(&install, &FakeProbe::default());
    assert_eq!(status(&report, "flows"), Status::Fail, "a broken flow");
    assert!(
        detail(&report, "flows").starts_with("broken flows: code (")
            && detail(&report, "flows").ends_with(')'),
        "{}",
        detail(&report, "flows")
    );
}

#[test]
fn an_unreadable_flows_folder_is_a_problem_not_a_pass() {
    let install = install();
    std::fs::write(install.home.root().join("flows"), "not a folder").unwrap();
    let report = run(&install, &FakeProbe::default());
    assert_eq!(
        status(&report, "flows"),
        Status::Fail,
        "an unreadable folder"
    );
    assert!(
        detail(&report, "flows").contains("broken flows: flows/ (reading "),
        "{}",
        detail(&report, "flows")
    );
}

#[test]
fn a_stale_daily_store_copy_is_a_warning_and_a_fresh_one_is_fine() {
    use headwork::ops::store_backup::{dir, now_ms};
    let install = install();
    let report = run(&install, &FakeProbe::default());
    assert_eq!(status(&report, "store-backup"), Status::Ok, "none yet");
    let backups = dir(install.home.root());
    std::fs::create_dir_all(&backups).unwrap();
    let three_days_ms = 3 * 24 * 3600 * 1000;
    std::fs::write(
        backups.join(format!("daily-{}.db", now_ms() - three_days_ms)),
        "",
    )
    .unwrap();
    let report = run(&install, &FakeProbe::default());
    assert_eq!(
        status(&report, "store-backup"),
        Status::Warn,
        "three days old"
    );
    std::fs::write(backups.join(format!("daily-{}.db", now_ms())), "").unwrap();
    let report = run(&install, &FakeProbe::default());
    assert_eq!(status(&report, "store-backup"), Status::Ok, "fresh");
}

#[test]
fn doctor_checks_the_notifier() {
    let install = install();
    let report = run(&install, &FakeProbe::default());
    assert_eq!(
        status(&report, "notifier"),
        Status::Ok,
        "the fake host answers"
    );
}

fn silent_host(_config: &Config) -> anyhow::Result<Box<dyn TerminalHost>> {
    anyhow::bail!("no host")
}

#[test]
fn a_host_that_does_not_answer_fails_the_notifier() {
    let install = install();
    let exe = std::env::current_exe().unwrap();
    let report = doctor(&Doctor {
        home: &install.home,
        exe: &exe,
        claude_dir: &install.claude,
        probe: &FakeProbe::default(),
        disks: &install.disks,
        host: silent_host,
        platform: Platform::Windows,
        smoke: false,
    });
    assert_eq!(status(&report, "notifier"), Status::Fail);
}

#[test]
fn the_tick_loop_check_warns_without_a_loop_or_with_an_unusable_lock() {
    let install = install();
    install.home.open_store().unwrap().record_tick().unwrap();
    let free = run(&install, &FakeProbe::default());
    assert_eq!(status(&free, "tick-loop"), Status::Warn, "no loop");
    assert!(
        detail(&free, "tick-loop").contains("no loop holds tick-loop.lock"),
        "{}",
        detail(&free, "tick-loop")
    );
    std::fs::remove_file(install.home.root().join("tick-loop.lock")).unwrap();
    std::fs::create_dir(install.home.root().join("tick-loop.lock")).unwrap();
    let broken = run(&install, &FakeProbe::default());
    assert_eq!(
        status(&broken, "tick-loop"),
        Status::Warn,
        "lock cannot be opened"
    );
}

#[test]
fn a_live_console_is_reported_as_an_ok_check_and_its_absence_too() {
    let install = install();
    let none = run(&install, &FakeProbe::default());
    let check = none.checks.iter().find(|c| c.id == "console").unwrap();
    assert_eq!(check.status, Status::Ok, "{}", check.detail);
    assert!(check.detail.contains("no console runs"), "{}", check.detail);
    let mut store = install.home.open_store().unwrap();
    store
        .record_session(
            &NewSession {
                id: "console-1".to_owned(),
                task_id: None,
                role: Role::Console,
                rc_name: "console".to_owned(),
                host: "zellij".to_owned(),
                host_workspace: None,
                host_surface: None,
            },
            Actor::User,
        )
        .unwrap();
    store
        .session_launched(
            "console-1",
            std::process::id(),
            std::process::id(),
            "process-group",
        )
        .unwrap();
    drop(store);
    let report = run(&install, &FakeProbe::default());
    let check = report.checks.iter().find(|c| c.id == "console").unwrap();
    assert_eq!(check.status, Status::Ok, "{}", check.detail);
    assert!(check.detail.contains("console-1"), "{}", check.detail);
}

#[test]
fn a_live_desk_is_reported_as_an_ok_check_and_its_absence_too() {
    let install = install();
    let none = run(&install, &FakeProbe::default());
    let check = none.checks.iter().find(|c| c.id == "desk").unwrap();
    assert_eq!(check.status, Status::Ok, "{}", check.detail);
    assert!(check.detail.contains("no desk runs"), "{}", check.detail);
    let mut store = install.home.open_store().unwrap();
    store
        .record_session(
            &NewSession {
                id: "desk-1".to_owned(),
                task_id: None,
                role: Role::Desk,
                rc_name: "desk".to_owned(),
                host: "zellij".to_owned(),
                host_workspace: None,
                host_surface: None,
            },
            Actor::User,
        )
        .unwrap();
    store
        .session_launched(
            "desk-1",
            std::process::id(),
            std::process::id(),
            "process-group",
        )
        .unwrap();
    drop(store);
    let report = run(&install, &FakeProbe::default());
    let check = report.checks.iter().find(|c| c.id == "desk").unwrap();
    assert_eq!(check.status, Status::Ok, "{}", check.detail);
    assert!(check.detail.contains("desk-1"), "{}", check.detail);
}

#[test]
fn a_store_behind_this_build_is_reported_and_never_migrated() {
    let install = install();
    let behind = replace_with_old_store(&install, true);
    let report = run(&install, &FakeProbe::default());
    assert_eq!(status(&report, "store"), Status::Fail);
    let text = detail(&report, "store");
    assert!(text.contains("does not migrate"), "{text}");
    assert_eq!(
        user_version(&install),
        behind,
        "doctor left the schema alone"
    );
    assert!(
        !install.home.root().join("backups").exists(),
        "and took no backup"
    );
}

fn run_over(home: &Home, install: &Install, smoke: bool) -> DoctorReport {
    let exe = std::env::current_exe().unwrap();
    doctor(&Doctor {
        home,
        exe: &exe,
        claude_dir: &install.claude,
        probe: &FakeProbe::default(),
        disks: &install.disks,
        host: fake_host,
        platform: Platform::Windows,
        smoke,
    })
}

fn user_version(install: &Install) -> i64 {
    let conn = rusqlite::Connection::open(install.home.root().join("state.db")).unwrap();
    conn.pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap()
}

/// Puts a store one migration behind this build in place, one that cannot be migrated unless `migrates`.
fn replace_with_old_store(install: &Install, migrates: bool) -> i64 {
    let root = install.home.root();
    for name in ["state.db", "state.db-wal", "state.db-shm"] {
        drop(std::fs::remove_file(root.join(name)));
    }
    let mut conn = rusqlite::Connection::open(root.join("state.db")).unwrap();
    let version = store_before(&mut conn, newest_migration());
    if !migrates {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (name TEXT PRIMARY KEY NOT NULL, applied_at TEXT);
             CREATE TRIGGER refuse BEFORE INSERT ON schema_migrations BEGIN SELECT RAISE(ABORT, 'refused'); END;",
        )
        .unwrap();
    }
    version
}

fn default_style(install: &Install) -> Home {
    install
        .home
        .clone()
        .with_whereabouts(
            install.home.root().to_path_buf(),
            install.dir.path().join("installed-headwork"),
            Some(std::env::current_exe().unwrap()),
        )
        .counting_scratch()
}

fn fix(report: &DoctorReport, id: &str) -> String {
    report
        .checks
        .iter()
        .find(|check| check.id == id)
        .unwrap()
        .fix
        .clone()
        .unwrap_or_default()
}

#[test]
fn the_smoke_run_migrates_its_scratch_copy_of_a_store_behind() {
    let install = install();
    replace_with_old_store(&install, true);
    let report = run_over(&install.home, &install, true);
    assert_eq!(status(&report, "store"), Status::Ok, "{report:?}");
    assert_eq!(
        user_version(&install),
        i64::try_from(headwork_store::MIGRATIONS.len()).unwrap()
    );
}

#[test]
fn the_smoke_run_over_a_home_a_build_may_not_migrate_leaves_the_store_behind() {
    let install = install();
    let behind = replace_with_old_store(&install, true);
    let home = default_style(&install);
    let report = run_over(&home, &install, true);
    assert_eq!(status(&report, "store"), Status::Fail);
    assert_eq!(user_version(&install), behind, "nothing was migrated");
    let text = fix(&report, "store");
    assert!(
        text.contains("installed-headwork"),
        "names the installed program: {text}"
    );
}

#[test]
fn a_failed_migration_in_the_smoke_run_is_the_reason_the_check_gives() {
    let install = install();
    replace_with_old_store(&install, false);
    let report = run_over(&install.home, &install, true);
    assert_eq!(status(&report, "store"), Status::Fail);
    let text = detail(&report, "store");
    assert!(
        text.contains("migrating it failed") && text.contains("refused"),
        "{text}"
    );
}

#[test]
fn a_store_ahead_of_this_build_points_to_a_newer_headwork() {
    let install = install();
    let conn = rusqlite::Connection::open(install.home.root().join("state.db")).unwrap();
    conn.pragma_update(None, "user_version", 9999).unwrap();
    drop(conn);
    let report = run(&install, &FakeProbe::default());
    assert_eq!(status(&report, "store"), Status::Fail);
    assert!(
        detail(&report, "store").contains("newer"),
        "{}",
        detail(&report, "store")
    );
    let text = fix(&report, "store");
    assert!(
        text.contains("ahead of this build") && !text.contains("headwork restore"),
        "{text}"
    );
}

#[test]
fn a_file_that_is_not_a_store_is_not_called_ahead() {
    let install = install();
    let root = install.home.root();
    for name in ["state.db-wal", "state.db-shm"] {
        drop(std::fs::remove_file(root.join(name)));
    }
    std::fs::write(
        root.join("state.db"),
        "this is not a database, just text, long enough to be read as a header",
    )
    .unwrap();
    let report = run(&install, &FakeProbe::default());
    assert_eq!(status(&report, "store"), Status::Fail);
    let text = fix(&report, "store");
    assert!(text.contains("restore state.db"), "{text}");
    assert!(!text.contains("headwork update"), "{text}");
}

fn set_config(install: &Install, text: &str) {
    write(
        &install.home.root().join("config.toml"),
        &format!("[machine]\n{text}"),
    );
}

fn checkout(install: &Install, name: &str) -> String {
    let main = install.dir.path().join(name);
    std::fs::create_dir_all(main.join(".git")).unwrap();
    main.display().to_string().replace('\\', "/")
}

fn braces(text: &str) -> String {
    text.replace('<', "{").replace('>', "}")
}

fn project_text(main: &str, extra: &str) -> String {
    format!("[project.p]\nmain = \"{main}\"\n{extra}\n")
}

fn probe_with_origin(origin: &'static str) -> FakeProbe {
    FakeProbe {
        origin: Some(origin),
        ..FakeProbe::default()
    }
}

#[test]
fn a_clean_config_reports_every_config_refusal_check_ok() {
    let install = install();
    let main = checkout(&install, "main");
    write(&Path::new(&main).join("scripts/ship.sh"), "");
    set_config(
        &install,
        &project_text(
            &main,
            "deliver = \"bash scripts/ship.sh\"\nallowed_repos = [\"me/p\"]",
        ),
    );
    let report = run(&install, &probe_with_origin("git@github.com:me/p.git"));
    for id in [
        "models-allowed",
        "kinds-known",
        "user-only-scope",
        "project-main",
        "project-scripts",
        "allowed-repos",
        "writable-paths",
        "review-flows-named",
        "gates-dir",
    ] {
        let check = report.checks.iter().find(|c| c.id == id).unwrap();
        let ok = check.status == Status::Ok || id == "writable-paths";
        assert!(ok, "{check:?}");
    }
}

#[test]
fn a_main_that_is_not_a_repository_or_has_no_worktree_folder_fails() {
    let install = install();
    let main = checkout(&install, "main");
    set_config(&install, &project_text(&main, ""));
    assert_eq!(
        status(&run(&install, &FakeProbe::default()), "project-main"),
        Status::Ok
    );
    let bare = install.dir.path().join("bare");
    std::fs::create_dir_all(&bare).unwrap();
    set_config(
        &install,
        &project_text(&bare.display().to_string().replace('\\', "/"), ""),
    );
    let report = run(&install, &FakeProbe::default());
    assert_eq!(status(&report, "project-main"), Status::Fail, "no .git");
    assert!(detail(&report, "project-main").contains("not a git repository"));
    set_config(
        &install,
        &project_text(
            &main,
            &braces("worktree_path = \"<main>/nowhere/deeper/<slug>\""),
        ),
    );
    let report = run(&install, &FakeProbe::default());
    assert_eq!(status(&report, "project-main"), Status::Fail, "no folder");
    assert!(detail(&report, "project-main").contains("worktree_path"));
    set_config(
        &install,
        &project_text(
            &bare.display().to_string().replace('\\', "/"),
            "enabled = false",
        ),
    );
    assert_eq!(
        status(&run(&install, &FakeProbe::default()), "project-main"),
        Status::Ok,
        "a disabled project is policy"
    );
}

#[test]
fn a_missing_delivery_script_fails_and_an_undecidable_one_warns() {
    let install = install();
    let main = checkout(&install, "main");
    write(&Path::new(&main).join("scripts/ship.sh"), "");
    set_config(
        &install,
        &project_text(&main, "deliver = \"bash scripts/ship.sh\""),
    );
    let report = run(&install, &FakeProbe::default());
    assert_eq!(
        status(&report, "project-scripts"),
        Status::Ok,
        "interpreter skipped"
    );
    set_config(
        &install,
        &project_text(&main, "deliver = \"scripts/gone.sh\""),
    );
    let report = run(&install, &FakeProbe::default());
    assert_eq!(status(&report, "project-scripts"), Status::Fail, "deliver");
    assert!(detail(&report, "project-scripts").contains("deliver"));
    set_config(
        &install,
        &project_text(
            &main,
            &braces("worktree_new = \"scripts/wt.sh new <slug>\""),
        ),
    );
    assert_eq!(
        status(&run(&install, &FakeProbe::default()), "project-scripts"),
        Status::Fail,
        "worktree_new"
    );
    set_config(
        &install,
        &project_text(&main, "deliver = \"$SHIP_SCRIPT now\""),
    );
    assert_eq!(
        status(&run(&install, &FakeProbe::default()), "project-scripts"),
        Status::Warn,
        "cannot tell"
    );
}

#[test]
fn an_allowed_repos_list_without_the_origin_fails() {
    let install = install();
    let main = checkout(&install, "main");
    set_config(&install, &project_text(&main, "allowed_repos = [\"me/p\"]"));
    let report = run(&install, &probe_with_origin("git@github.com:ME/P.git"));
    assert_eq!(
        status(&report, "allowed-repos"),
        Status::Ok,
        "case is not a difference"
    );
    let report = run(&install, &probe_with_origin("git@github.com:me/other.git"));
    assert_eq!(
        status(&report, "allowed-repos"),
        Status::Fail,
        "other origin"
    );
    assert!(detail(&report, "allowed-repos").contains("me/other"));
    let report = run(&install, &FakeProbe::default());
    assert_eq!(
        status(&report, "allowed-repos"),
        Status::Warn,
        "an origin that cannot be read"
    );
    set_config(&install, &project_text(&main, ""));
    assert_eq!(
        status(
            &run(&install, &probe_with_origin("git@github.com:x/y.git")),
            "allowed-repos"
        ),
        Status::Ok,
        "an empty list allows every repository"
    );
}

#[test]
fn writable_paths_warn_when_missing_and_a_read_only_main_fails() {
    let install = install();
    let main = checkout(&install, "main");
    let notes = install.dir.path().join("notes");
    std::fs::create_dir_all(&notes).unwrap();
    let notes = notes.display().to_string().replace('\\', "/");
    set_config(
        &install,
        &format!(
            "[hooks]\nwritable = [\"{notes}\"]\nbrief_writable = [\"{notes}\"]\n{}",
            project_text(
                &main,
                &format!(
                    "read_only_paths = [\"{notes}\"]\nextra_writable = [{{ path = \"{notes}\", kinds = [\"code\"] }}]"
                )
            )
        ),
    );
    assert_eq!(
        status(&run(&install, &FakeProbe::default()), "writable-paths"),
        Status::Ok
    );
    set_config(
        &install,
        &format!(
            "[hooks]\nwritable = [\"{notes}/missing\"]\n{}",
            project_text(&main, "")
        ),
    );
    let report = run(&install, &FakeProbe::default());
    assert_eq!(status(&report, "writable-paths"), Status::Warn, "missing");
    assert!(detail(&report, "writable-paths").contains("hooks.writable"));
    let parent = install.dir.path().display().to_string().replace('\\', "/");
    set_config(
        &install,
        &format!(
            "[hooks]\nwritable = [\"{notes}\"]\n{}",
            project_text(&main, &format!("read_only_paths = [\"{parent}\"]"))
        ),
    );
    let report = run(&install, &FakeProbe::default());
    assert_eq!(
        status(&report, "writable-paths"),
        Status::Fail,
        "covers main"
    );
    assert!(detail(&report, "writable-paths").contains("read_only_paths"));
}

#[test]
fn the_config_lint_checks_report_what_the_core_finds() {
    let install = install();
    let main = checkout(&install, "main");
    set_config(
        &install,
        &format!(
            "[dispatch]\nstart_now_kinds = []\n{}",
            project_text(&main, "user_only = [\"git\"]")
        ),
    );
    let report = run(&install, &FakeProbe::default());
    assert_eq!(status(&report, "kinds-known"), Status::Warn);
    assert!(detail(&report, "kinds-known").contains("start_now_kinds"));
    assert_eq!(status(&report, "user-only-scope"), Status::Warn);
    assert_eq!(status(&report, "models-allowed"), Status::Ok);
}

#[test]
fn a_scratch_home_with_no_projects_has_no_config_refusal_failure() {
    let install = install();
    set_config(&install, "");
    let report = run(&install, &FakeProbe::default());
    for id in [
        "project-main",
        "project-scripts",
        "allowed-repos",
        "writable-paths",
    ] {
        assert_ne!(status(&report, id), Status::Fail, "{id}");
    }
}

#[test]
fn the_zellij_web_check_is_a_note_when_down() {
    let report = run(&install(), &FakeProbe::default());
    assert_eq!(
        status(&report, "zellij-web"),
        Status::Ok,
        "a server that is down is only a note"
    );
    assert!(
        detail(&report, "zellij-web").contains("not running"),
        "says so"
    );
}

#[test]
fn the_zellij_web_check_warns_when_the_server_listens_beyond_localhost() {
    let probe = FakeProbe {
        web_status: Some("Web server online with version: 0.46.1. Checked: http://0.0.0.0:8082"),
        ..FakeProbe::default()
    };
    assert_eq!(
        status(&run(&install(), &probe), "zellij-web"),
        Status::Warn,
        "0.0.0.0 is not local"
    );
    let local = FakeProbe {
        web_status: Some("Web server online with version: 0.46.1. Checked: http://127.0.0.1:8082"),
        ..FakeProbe::default()
    };
    assert_eq!(
        status(&run(&install(), &local), "zellij-web"),
        Status::Ok,
        "localhost is fine"
    );
}

fn zellij_probe() -> FakeProbe {
    FakeProbe {
        zellij_version: Some("zellij 0.46.1\n"),
        ..FakeProbe::default()
    }
}

fn project_name(install: &Install) -> String {
    install
        .home
        .load_config()
        .unwrap()
        .projects
        .keys()
        .next()
        .unwrap()
        .as_str()
        .to_owned()
}

#[test]
fn the_zellij_checks_run() {
    let install = install();
    let report = run(&install, &zellij_probe());
    assert_eq!(status(&report, "zellij-version"), Status::Ok, "version");
}

#[test]
fn an_old_or_missing_zellij_warns() {
    let install = install();
    for (version, expected) in [
        (Some("zellij 0.46.1"), Status::Ok),
        (Some("zellij 0.47.0"), Status::Ok),
        (Some("zellij 0.46.0"), Status::Warn),
        (Some("zellij 0.45.9"), Status::Warn),
        (Some("zellij"), Status::Warn),
        (None, Status::Warn),
    ] {
        let probe = FakeProbe {
            zellij_version: version,
            ..FakeProbe::default()
        };
        let report = run(&install, &probe);
        assert_eq!(status(&report, "zellij-version"), expected, "{version:?}");
    }
}

#[test]
fn exited_sessions_with_a_workspace_name_are_listed() {
    let install = install();
    let project = project_name(&install);
    let report = run(&install, &zellij_probe());
    assert_eq!(status(&report, "zellij-exited"), Status::Ok, "none");
    let unrelated = FakeProbe {
        zellij_sessions: "scratch [Created 1h ago] (EXITED - attach to resurrect)\n",
        ..zellij_probe()
    };
    assert_eq!(
        status(&run(&install, &unrelated), "zellij-exited"),
        Status::Ok,
        "not ours"
    );
    let ours: &'static str = Box::leak(
        format!("{project} [Created 1h ago] (EXITED - attach to resurrect)\n").into_boxed_str(),
    );
    let probe = FakeProbe {
        zellij_sessions: ours,
        ..zellij_probe()
    };
    let report = run(&install, &probe);
    assert_eq!(status(&report, "zellij-exited"), Status::Warn);
    assert!(detail(&report, "zellij-exited").contains(&project));
}

#[test]
fn a_missing_client_is_said_and_an_attached_one_is_not() {
    let install = install();
    let project = project_name(&install);
    let live: &'static str = Box::leak(format!("{project} [Created 1h ago]\n").into_boxed_str());
    let none = FakeProbe {
        zellij_sessions: live,
        zellij_clients: "CLIENT_ID ZELLIJ_PANE_ID RUNNING_COMMAND\n",
        ..zellij_probe()
    };
    let report = run(&install, &none);
    assert!(detail(&report, "zellij-client").contains("no client is attached"));
    assert!(detail(&report, "zellij-client").contains("zellij-terminal.exe"));
    let attached = FakeProbe {
        zellij_clients: "CLIENT_ID ZELLIJ_PANE_ID RUNNING_COMMAND\n1 terminal_1 bash\n",
        ..none
    };
    let report = run(&install, &attached);
    assert!(detail(&report, "zellij-client").contains("a client is attached"));
    let idle = run(&install, &zellij_probe());
    assert!(detail(&idle, "zellij-client").contains("no headwork session is running"));
}

#[test]
fn the_notifier_says_zellij_notices_reach_only_an_attached_client() {
    let install = install();
    let report = run(&install, &zellij_probe());
    assert_eq!(status(&report, "notifier"), Status::Ok);
    assert!(
        detail(&report, "notifier").contains("no phone push"),
        "{}",
        detail(&report, "notifier")
    );
}

#[test]
fn the_hook_failures_check_fails_in_the_hour_warns_in_the_day_and_tabulates_builds() {
    let install = install();
    let store = install.home.open_store().unwrap();
    let probe = FakeProbe::default();
    let report = run(&install, &probe);
    assert_eq!(status(&report, "hook-failures"), Status::Ok);
    store
        .append_event(
            Actor::Hook,
            None,
            None,
            "hook-failed",
            &json!({ "kind": "timeout", "version": "2026.12.1" }),
        )
        .unwrap();
    store
        .append_event(
            Actor::Hook,
            None,
            None,
            "hook-slow",
            &json!({ "kind": "slow", "version": "2026.12.1" }),
        )
        .unwrap();
    std::fs::write(install.home.root().join("hook-failures.jsonl"), "{}\n{}\n").unwrap();
    let report = run(&install, &probe);
    assert_eq!(status(&report, "hook-failures"), Status::Fail);
    let text = report
        .checks
        .iter()
        .find(|check| check.id == "hook-failures")
        .unwrap()
        .detail
        .clone();
    assert!(text.contains("2026.12.1: slow 1, timeout 1"), "{text}");
    assert!(text.contains("2 journal lines"), "{text}");
    let db = rusqlite::Connection::open(install.home.store_path()).unwrap();
    db.execute(
        "UPDATE events SET at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-5 hours')",
        [],
    )
    .unwrap();
    assert_eq!(
        status(&run(&install, &probe), "hook-failures"),
        Status::Warn
    );
    db.execute(
        "UPDATE events SET at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-3 days')",
        [],
    )
    .unwrap();
    assert_eq!(status(&run(&install, &probe), "hook-failures"), Status::Ok);
}

#[test]
fn a_desk_pins_the_build_check_until_it_records_its_build() {
    let install = install();
    let mut store = install.home.open_store().unwrap();
    let probe = FakeProbe::default();
    store
        .record_session(
            &NewSession {
                id: "d1".to_owned(),
                task_id: None,
                role: Role::Desk,
                rc_name: "desk".to_owned(),
                host: "zellij".to_owned(),
                host_workspace: None,
                host_surface: None,
            },
            Actor::User,
        )
        .unwrap();
    assert_eq!(status(&run(&install, &probe), "builds"), Status::Warn);
    let exe = install.home.root().join("headwork-installed.exe");
    std::fs::write(&exe, "v1").unwrap();
    store
        .append_event(
            Actor::User,
            None,
            Some("d1"),
            headwork::ops::reload::EVENT_BUILD,
            &headwork::ops::reload::build_event(&exe),
        )
        .unwrap();
    assert_eq!(status(&run(&install, &probe), "builds"), Status::Ok);
}

#[test]
fn the_sidebar_check_asks_for_an_install_when_the_plugin_is_missing() {
    let install = install();
    let config = install.home.root().join("config.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    let report = run(&install, &zellij_probe());
    assert!(
        report
            .checks
            .iter()
            .all(|check| check.id != "zellij-sidebar"),
        "off by default"
    );
    write(&config, &with_sidebar(&text));
    let report = run(&install, &zellij_probe());
    assert_eq!(status(&report, "zellij-sidebar"), Status::Warn);
    assert!(detail(&report, "zellij-sidebar").contains("zj_radar.wasm"));
}

fn with_sidebar(text: &str) -> String {
    text.replacen("[machine]", "[machine]\nzellij_sidebar = true", 1)
}

fn host_with_a_hidden_session(_config: &Config) -> anyhow::Result<Box<dyn TerminalHost>> {
    let host = FakeHost::new();
    host.hide(
        &WorkspaceId("demo".to_owned()),
        UnreachableSession {
            listed: "0123456789ab".to_owned(),
            cached_name: Some("demo".to_owned()),
            shares_name: false,
            command: "zellij delete-session --force 0123456789ab".to_owned(),
        },
    );
    Ok(Box::new(host))
}

#[test]
fn a_hidden_zellij_session_warns_with_the_command_that_ends_it() {
    let install = install();
    let probe = zellij_probe();
    assert_eq!(
        status(&run(&install, &probe), "zellij-hidden"),
        Status::Ok,
        "nothing hidden"
    );
    let mut store = install.home.open_store().unwrap();
    store
        .record_session(
            &NewSession {
                id: "d1".to_owned(),
                task_id: None,
                role: Role::Desk,
                rc_name: "desk".to_owned(),
                host: "zellij".to_owned(),
                host_workspace: None,
                host_surface: None,
            },
            Actor::User,
        )
        .unwrap();
    store
        .set_session_place(
            "d1",
            &Place {
                workspace: "demo",
                surface: "demo:0",
                pane: None,
                kind: None,
            },
            Actor::User,
        )
        .unwrap();
    let exe = std::env::current_exe().unwrap();
    let report = doctor(&Doctor {
        home: &install.home,
        exe: &exe,
        claude_dir: &install.claude,
        probe: &probe,
        disks: &install.disks,
        host: host_with_a_hidden_session,
        platform: Platform::Windows,
        smoke: false,
    });
    assert_eq!(status(&report, "zellij-hidden"), Status::Warn);
    let said = detail(&report, "zellij-hidden");
    assert!(
        said.contains("`demo`") && said.contains("recorded in it: desk"),
        "{said}"
    );
    assert!(
        fix(&report, "zellij-hidden").contains("zellij delete-session --force 0123456789ab"),
        "{}",
        fix(&report, "zellij-hidden")
    );
}

#[test]
fn a_store_another_build_migrated_points_to_that_build_or_a_copy() {
    let install = install();
    let conn = rusqlite::Connection::open(install.home.root().join("state.db")).unwrap();
    conn.execute(
        "UPDATE schema_migrations SET name = '29990101t0000_of_another_branch' WHERE name = ?1",
        [newest_migration()],
    )
    .unwrap();
    drop(conn);
    let report = run(&install, &FakeProbe::default());
    assert_eq!(status(&report, "store"), Status::Fail);
    let text = detail(&report, "store");
    assert!(text.contains("29990101t0000_of_another_branch"), "{text}");
    let text = fix(&report, "store");
    assert!(
        text.contains("headwork restore") && !text.contains("ahead"),
        "{text}"
    );
}
