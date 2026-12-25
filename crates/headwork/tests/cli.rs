//! The `headwork` binary against a temporary `HEADWORK_HOME`.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::fmt::Write as _;
use std::path::Path;
use std::process::{Command, Output};

fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name);
    std::fs::read_to_string(path).unwrap()
}

fn headwork(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_headwork"))
        .args(args)
        .env_remove("HEADWORK_SESSION")
        .env("HEADWORK_HOME", home)
        .env("HEADWORK_CLAUDE_JSON", home.join(".claude.json"))
        .env("HEADWORK_CLAUDE_DIR", home.join(".claude"))
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).unwrap()
}

fn home_with_fixture() -> common::TestDir {
    let home = common::tempdir();
    std::fs::write(home.path().join("config.toml"), fixture("config.toml")).unwrap();
    home
}

#[test]
fn board_shows_the_configured_projects() {
    let home = home_with_fixture();
    let output = headwork(home.path(), &["board"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(
        text.starts_with("machine normal · 0 live · 0 asks waiting"),
        "{text}"
    );
    for project in ["me-sim", "me-studio", "work-service"] {
        assert!(
            text.contains(&format!("\n{project} (")),
            "{project} missing: {text}"
        );
    }
    assert!(
        home.path().join("state.db").exists(),
        "the store is created"
    );
}

#[test]
fn board_json_is_machine_readable() {
    let home = home_with_fixture();
    let output = headwork(home.path(), &["board", "--json"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let json: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(json["machine"], "normal", "mode");
    assert_eq!(json["projects"].as_array().unwrap().len(), 3, "projects");
}

#[test]
fn graph_json_draws_the_user_on_an_empty_store() {
    let home = home_with_fixture();
    let output = headwork(home.path(), &["graph", "--json"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let json: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    let ids: Vec<&str> = json["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|node| node["id"].as_str())
        .collect();
    assert_eq!(ids, ["user"], "the one fixed node");
    assert!(json["edges"].as_array().unwrap().is_empty(), "no edges");
    let text = stdout(&headwork(home.path(), &["graph", "--at", "1h"]));
    assert!(
        text.starts_with("at ") && text.contains("user you"),
        "{text}"
    );
    let both = headwork(home.path(), &["graph", "--all", "--task", "me-sim-nope"]);
    assert!(
        !both.status.success() && stderr(&both).contains("cannot be used with"),
        "--all and --task exclude"
    );
    let all = headwork(home.path(), &["graph", "--all", "--json"]);
    assert!(all.status.success(), "{}", stderr(&all));
    let bad = headwork(home.path(), &["graph", "--at", "yesterday"]);
    assert!(
        !bad.status.success() && stderr(&bad).contains("cannot read"),
        "a bad time"
    );
    let unknown = headwork(home.path(), &["graph", "--task", "me-sim-nope"]);
    assert!(
        !unknown.status.success() && stderr(&unknown).contains("no task named"),
        "unknown task"
    );
}

#[test]
fn log_leaves_out_item_tool_calls() {
    let home = home_with_fixture();
    assert!(headwork(home.path(), &["log"]).status.success(), "synced");
    headwork::home::Home::at(Some(home.path().to_path_buf()))
        .unwrap()
        .open_store()
        .unwrap()
        .append_event(
            headwork_core::Actor::Hook,
            None,
            None,
            headwork_store::EVENT_ITEM_TOOL_CALL,
            &serde_json::json!({ "tool": "item_show", "ok": true, "chars": 1 }),
        )
        .unwrap();
    let output = headwork(home.path(), &["log", "--limit", "1"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        stdout(&output).contains("projects-synced"),
        "{}",
        stdout(&output)
    );
}

#[test]
fn log_shows_the_project_sync() {
    let home = home_with_fixture();
    let output = headwork(home.path(), &["log"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        stdout(&output).contains("projects-synced"),
        "{}",
        stdout(&output)
    );
    let again = headwork(home.path(), &["log", "--json"]);
    let events: serde_json::Value = serde_json::from_str(&stdout(&again)).unwrap();
    assert_eq!(
        events.as_array().unwrap().len(),
        1,
        "an unchanged config logs no second sync"
    );
}

#[test]
fn log_of_an_unknown_task_fails() {
    let home = home_with_fixture();
    let output = headwork(home.path(), &["log", "me-sim-nothing"]);
    assert!(!output.status.success(), "unknown task must fail");
    assert!(
        stderr(&output).contains("no task named `me-sim-nothing`"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn a_missing_config_runs_on_defaults() {
    let home = common::tempdir();
    for args in [&["board"][..], &["config", "check"]] {
        let output = headwork(home.path(), args);
        assert!(output.status.success(), "{args:?}: {}", stderr(&output));
    }
    let shown = headwork(home.path(), &["config", "show"]);
    assert!(shown.status.success(), "{}", stderr(&shown));
    assert_eq!(stdout(&shown), "", "no file, no text");
    let origin = headwork(home.path(), &["config", "show", "--origin"]);
    assert!(origin.status.success(), "{}", stderr(&origin));
    assert!(
        !stdout(&origin)
            .lines()
            .any(|line| line.contains("\tfile\t")),
        "{}",
        stdout(&origin)
    );
    let doctor = headwork(home.path(), &["doctor", "--json"]);
    assert!(
        stdout(&doctor).contains("no config file, using defaults"),
        "{}",
        stdout(&doctor)
    );
    assert!(
        !home.path().join("config.toml").exists(),
        "no command writes a config"
    );
}

#[test]
fn a_command_that_needs_a_project_says_to_add_one_when_there_is_no_config() {
    let home = common::tempdir();
    let output = headwork(home.path(), &["backlog", "groom"]);
    assert!(!output.status.success(), "no project to groom");
    assert!(
        stderr(&output).contains("no projects: register one with `headwork project add [path]`"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn tick_runs_without_a_config_file() {
    let home = common::tempdir();
    let output = headwork(home.path(), &["tick", "--json"]);
    assert!(output.status.success(), "{}", stderr(&output));
}

#[test]
fn an_empty_config_parses() {
    let home = common::tempdir();
    std::fs::write(home.path().join("config.toml"), "").unwrap();
    let output = headwork(home.path(), &["config", "check"]);
    assert!(output.status.success(), "{}", stderr(&output));
}

#[test]
fn prices_equal_to_the_builtins_are_reported_droppable() {
    let home = common::tempdir();
    let mut text = String::new();
    for (model, input, write5, write1, read, output) in [
        ("claude-fable-5-2", 8.0, 10.0, 16.0, 0.2, 40.0),
        ("claude-haiku-5-5", 0.1, 0.125, 0.2, 0.01, 0.5),
        ("claude-opus-5-5", 4.0, 5.0, 8.0, 0.2, 20.0),
        ("claude-sonnet-5-5", 2.0, 2.5, 4.0, 0.1, 10.0),
    ] {
        writeln!(
            text,
            "[usage.prices.\"{model}\"]\ninput = {input}\ncache_write_5m = {write5}\ncache_write_1h = {write1}\n\
             cache_read = {read}\noutput = {output}\n"
        )
        .unwrap();
    }
    std::fs::write(home.path().join("config.toml"), text).unwrap();
    let output = headwork(home.path(), &["config", "check"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let err = stderr(&output);
    for model in ["fable-5-2", "haiku-5-5", "opus-5-5", "sonnet-5-5"] {
        assert!(
            err.contains(&format!("usage.prices.claude-{model}")),
            "{err}"
        );
    }
}

#[test]
fn a_leftover_overlay_is_ignored_with_one_warning() {
    let home = common::tempdir();
    let project = common::tempdir();
    std::fs::write(
        project.path().join(".headwork.toml"),
        "user_only = [\"scripts/x.sh\"]\n",
    )
    .unwrap();
    let main = project.path().display().to_string().replace('\\', "/");
    let config = format!(
        "[machine]\n\n[project.repo]\nmain = \"{main}\"\nworktree_new = \"builtin\"\n\
         worktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\ndeliver = \"pr\"\nmerge = \"human\"\n"
    );
    std::fs::write(home.path().join("config.toml"), config).unwrap();
    let first = headwork(home.path(), &["board"]);
    assert!(first.status.success(), "{}", stderr(&first));
    assert!(
        stderr(&first).contains("ignored; move its keys to [project.<name>]"),
        "{}",
        stderr(&first)
    );
    let second = headwork(home.path(), &["board"]);
    assert!(
        !stderr(&second).contains("ignored; move its keys"),
        "{}",
        stderr(&second)
    );
}

/// Runs `headwork hook <event>` with `input` on its standard input. An unmanaged hook (no `session`) exits without reading
/// its input, so the write may then meet a broken pipe.
fn hook(home: &Path, session: Option<&str>, event: &str, input: &str) -> Output {
    use std::io::Write as _;
    let mut command = Command::new(env!("CARGO_BIN_EXE_headwork"));
    command
        .args(["hook", event])
        .env("HEADWORK_HOME", home)
        .env("HEADWORK_CLAUDE_JSON", home.join(".claude.json"))
        .env("HEADWORK_CLAUDE_DIR", home.join(".claude"))
        .env_remove("HEADWORK_SESSION")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    if let Some(session) = session {
        command.env("HEADWORK_SESSION", session);
    }
    let mut child = command.spawn().unwrap();
    let written = child.stdin.take().unwrap().write_all(input.as_bytes());
    match written {
        Err(error) if session.is_none() && error.kind() == std::io::ErrorKind::BrokenPipe => {}
        other => other.unwrap(),
    }
    child.wait_with_output().unwrap()
}

#[test]
fn hooks_of_unmanaged_sessions_allow_without_touching_the_store() {
    let home = home_with_fixture();
    let recorded = fixture("hooks/pre-tool-use-edit.json");
    let output = hook(home.path(), None, "pre-tool-use", &recorded);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(output.stdout.is_empty(), "no output");
    assert!(!home.path().join("state.db").exists(), "no store opened");
    let output = hook(
        home.path(),
        Some("not-in-the-store"),
        "pre-tool-use",
        &recorded,
    );
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(output.stdout.is_empty(), "unknown sessions are unmanaged");
}

#[test]
fn a_broken_hook_input_never_blocks() {
    let home = home_with_fixture();
    let output = hook(home.path(), Some("s"), "stop", "{not json");
    assert_eq!(output.status.code(), Some(1), "a non-blocking error");
    assert!(
        stderr(&output).contains("headwork hook Stop"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn rule_test_decides_a_command_without_a_task() {
    let home = home_with_fixture();
    let output = headwork(home.path(), &["rule", "test", "git push origin master"]);
    assert_eq!(output.status.code(), Some(1), "denied");
    assert!(
        stdout(&output).starts_with("deny worker-git-outside (worker, shadow): "),
        "{}",
        stdout(&output)
    );
    let output = headwork(home.path(), &["rule", "test", "git status && gh pr list"]);
    assert!(output.status.success(), "{}", stdout(&output));
    assert_eq!(stdout(&output), "allow (worker)\n", "allowed");
    let output = headwork(
        home.path(),
        &["rule", "test", "scripts/publish-now.sh", "--json"],
    );
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["result"]["rule"], "user-only", "{json}");
    let output = headwork(
        home.path(),
        &["rule", "test", "--edit", "S:/Code/me-sim/me-sim/src/a.rs"],
    );
    assert_eq!(output.status.code(), Some(1), "an edit outside the home");
    assert!(
        stdout(&output).starts_with("deny worker-edit-outside (worker, shadow): "),
        "{}",
        stdout(&output)
    );
}

#[test]
fn tick_runs_on_an_empty_store() {
    let home = common::tempdir();
    let config = fixture("config.toml")
        .replace(
            "[machine]",
            "[machine]\nhost_bin = \"S:/no-such-host/zellij\"",
        )
        .replace("disk_warn_gb = 15", "disk_warn_gb = 2")
        .replace("disk_stop_gb = 5", "disk_stop_gb = 1")
        .replace(
            "roots = [\"~/.claude/projects\", \"{temp}\", \"S:/Code\"]",
            "roots = []",
        );
    std::fs::write(home.path().join("config.toml"), config).unwrap();
    let output = headwork(home.path(), &["tick", "--json"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let json: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert!(
        json.get("enforce").is_none(),
        "the report has no enforce switch"
    );
    assert_eq!(json["host_up"], false, "the host is not there");
    assert!(home.path().join("tick.lock").exists(), "the lock file");
}

#[test]
fn spawn_rejects_an_unknown_effort() {
    let home = home_with_fixture();
    let output = headwork(
        home.path(),
        &["spawn", "me-sim", "x", "brief.md", "--effort", "extreme"],
    );
    assert!(!output.status.success(), "refused");
    assert!(stderr(&output).contains("extreme"), "{}", stderr(&output));
}

#[test]
fn spawn_with_review_and_merge_auto_stores_the_mode_and_logs_it() {
    let home = common::tempdir();
    let config = fixture("config.toml").replace(
        "[machine]",
        "[machine]
host_bin = \"S:/no-such-host/zellij\"",
    );
    std::fs::write(home.path().join("config.toml"), config).unwrap();
    std::fs::write(
        home.path().join("brief.md"),
        "# Task

Do it.
",
    )
    .unwrap();
    let brief = home.path().join("brief.md").display().to_string();
    let unreviewed = headwork(
        home.path(),
        &["spawn", "me-sim", "no-review", &brief, "--merge", "auto"],
    );
    assert!(
        stdout(&unreviewed).contains("me-sim-no-review"),
        "auto needs no planned review: {} {}",
        stdout(&unreviewed),
        stderr(&unreviewed)
    );
    let output = headwork(
        home.path(),
        &[
            "spawn", "me-sim", "merging", &brief, "--review", "2", "--merge", "auto",
        ],
    );
    assert!(
        stdout(&output).contains("me-sim-merging"),
        "the task exists although its pane cannot open here: {}",
        stdout(&output)
    );
    let store = headwork_store::Store::open(&home.path().join("state.db")).unwrap();
    let task = store.find_task("me-sim-merging").unwrap().unwrap();
    assert_eq!(task.merge, headwork_core::MergeMode::Auto);
    let created = store
        .events(headwork_store::EventFilter {
            task: Some(task.id),
            limit: 50,
        })
        .unwrap()
        .into_iter()
        .find(|event| event.kind == "task-created")
        .unwrap();
    assert_eq!(created.data["merge"], "auto", "{}", created.data);
}

#[test]
fn spawn_naming_merge_is_the_users_choice_and_one_without_it_is_not() {
    let home = common::tempdir();
    let config = fixture("config.toml").replace(
        "[machine]",
        "[machine]\nhost_bin = \"S:/no-such-host/zellij\"",
    );
    std::fs::write(home.path().join("config.toml"), config).unwrap();
    std::fs::write(home.path().join("brief.md"), "# Task\n\nDo it.\n").unwrap();
    let brief = home.path().join("brief.md").display().to_string();
    headwork(
        home.path(),
        &["spawn", "me-sim", "named", &brief, "--merge", "ask"],
    );
    headwork(home.path(), &["spawn", "me-sim", "plain", &brief]);
    let store = headwork_store::Store::open(&home.path().join("state.db")).unwrap();
    let named = store.find_task("me-sim-named").unwrap().unwrap();
    let plain = store.find_task("me-sim-plain").unwrap().unwrap();
    assert!(
        store.merge_chosen_by_user(named.id).unwrap(),
        "--merge names the user's choice"
    );
    assert!(
        !store.merge_chosen_by_user(plain.id).unwrap(),
        "the table's default is not"
    );
}

#[test]
fn reap_dry_run_ends_nothing_and_reports_its_plan() {
    let home = home_with_fixture();
    let output = headwork(home.path(), &["reap", "--dry-run", "--json"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let json: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(json["dry_run"], true, "dry run");
    let ended = json["ended"].as_array().unwrap();
    assert!(
        ended.iter().all(|p| p["outcome"]["outcome"] == "would_end"),
        "nothing ended: {json}"
    );
    let text = stdout(&headwork(home.path(), &["reap", "--dry-run"]));
    assert!(
        text.starts_with("nothing to reap") || text.starts_with("would end"),
        "{text}"
    );
}

#[test]
fn update_without_a_configured_repository_fails_and_changes_nothing() {
    let home = home_with_fixture();
    let bin = common::tempdir();
    let installed = bin
        .path()
        .join(format!("headwork{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(env!("CARGO_BIN_EXE_headwork"), &installed).unwrap();
    let dir = bin.path().to_str().unwrap();
    let output = headwork(home.path(), &["update", "--json", "--dir", dir]);
    assert!(!output.status.success(), "{}", stdout(&output));
    let refusal = if headwork_adapters::release::asset_name().is_ok() {
        "is not configured with an allowed_repos entry"
    } else {
        "no headwork release is built for"
    };
    assert!(stderr(&output).contains(refusal), "{}", stderr(&output));
    assert!(
        !home.path().join("updates").exists(),
        "nothing is downloaded"
    );
}

#[test]
fn update_refuses_a_tag_that_is_not_a_release() {
    let home = home_with_fixture();
    let output = headwork(home.path(), &["update", "--to", "latest"]);
    assert_eq!(output.status.code(), Some(2), "a usage error");
    assert!(
        stderr(&output).contains("not a release tag"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn update_reads_a_four_part_release_tag() {
    let home = home_with_fixture();
    let output = headwork(
        home.path(),
        &["update", "--to", "v2027.01.09.1", "--dry-run"],
    );
    assert!(
        !stderr(&output).contains("not a release tag"),
        "{}",
        stderr(&output)
    );
    assert_ne!(
        output.status.code(),
        Some(2),
        "not a usage error: {}",
        stderr(&output)
    );
    let output = headwork(home.path(), &["update", "--to", "v2027.01.09.1.1"]);
    assert_eq!(output.status.code(), Some(2), "five parts are refused");
}

/// An RFC 3339 UTC timestamp one day ago, so fixture rows stay inside the doctor's seven-day window.
fn yesterday() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
        .saturating_sub(86_400);
    let days = i64::try_from(secs / 86_400).unwrap_or(0) + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T10:00:00.000Z")
}

fn assistant_line(id: &str, block: u32, input: u64, output: u64) -> String {
    serde_json::json!({
        "type": "assistant",
        "uuid": format!("u{id}{block}"),
        "timestamp": yesterday(),
        "effort": "high",
        "cwd": "S:/w",
        "message": {
            "id": id,
            "model": "claude-opus-5-5",
            "usage": {
                "input_tokens": input,
                "cache_read_input_tokens": 100,
                "output_tokens": output,
                "cache_creation": {"ephemeral_5m_input_tokens": 0, "ephemeral_1h_input_tokens": 50}
            }
        }
    })
    .to_string()
}

#[test]
fn numbers_prints_every_week_from_the_start_of_the_window() {
    let home = home_with_fixture();
    let output = headwork(
        home.path(),
        &["numbers", "--since", "2026-11-14", "--no-read", "--json"],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let report: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(
        report["since"], "2026-11-09T00:00:00.000Z",
        "snapped to the Monday"
    );
    let weeks = report["weeks"].as_array().unwrap();
    assert_eq!(weeks[0]["week"], "2026-W46", "the first week");
    assert_eq!(weeks[0]["partial"], true, "the window starts inside it");
    assert!(weeks.len() >= 6, "one entry per week up to now");
    assert!(
        report["last_7_days"]["unmanaged_pct"].is_null(),
        "no spend, no share"
    );
    for key in ["tick_full_spawns", "tick_full_ms", "tick_ms_per_hour"] {
        let tick = &weeks[weeks.len() - 1]["tick"];
        assert!(
            tick.get(key).is_some_and(serde_json::Value::is_null),
            "{key} is there and null"
        );
    }
    let wrong = headwork(home.path(), &["numbers", "--since", "someday", "--no-read"]);
    assert!(!wrong.status.success(), "a bad time is refused");
    let added = headwork(
        home.path(),
        &["backlog", "add", "me-sim", "Carry the figures"],
    );
    assert!(added.status.success(), "{}", stderr(&added));
    let record = [
        "numbers",
        "--since",
        "2026-11-14",
        "--no-read",
        "--record",
        "1",
    ];
    for _ in 0..2 {
        let stored = headwork(home.path(), &record);
        assert!(stored.status.success(), "{}", stderr(&stored));
        assert!(
            stdout(&stored).contains("Weekly numbers 20"),
            "{}",
            stdout(&stored)
        );
    }
    let listed = headwork(home.path(), &["backlog", "output", "list", "1", "--json"]);
    let outputs: serde_json::Value = serde_json::from_str(&stdout(&listed)).unwrap();
    let current = outputs["current"].as_array().unwrap();
    assert_eq!(
        current.len(),
        1,
        "the second run replaced the first: {outputs}"
    );
    assert_eq!(current[0]["kind"], "note", "a note");
    assert!(
        current[0]["title"]
            .as_str()
            .unwrap()
            .starts_with("Weekly numbers 20"),
        "titled by week"
    );
    assert!(
        current[0]["meta"]["week"]["week"].is_string(),
        "the week's figures are its meta"
    );
    let nowhere = headwork(home.path(), &["numbers", "--no-read", "--record", "99"]);
    assert!(
        !nowhere.status.success(),
        "an item that does not exist is refused"
    );
}

#[test]
fn usage_reads_transcripts_once_and_groups_them() {
    let home = home_with_fixture();
    let folder = home.path().join(".claude/projects/S--w");
    let subagents = folder.join("0a/subagents");
    std::fs::create_dir_all(&subagents).unwrap();
    let main = [
        assistant_line("m1", 1, 10, 5),
        assistant_line("m1", 2, 10, 5),
        r#"{"type":"user","message":{"role":"user","content":"hi"}}"#.to_owned(),
        assistant_line("m2", 1, 1, 1),
    ];
    std::fs::write(
        folder.join("0a.jsonl"),
        format!("{}\n{{\"type\":\"assis", main.join("\n")),
    )
    .unwrap();
    std::fs::write(
        subagents.join("agent-x1.jsonl"),
        assistant_line("m3", 1, 2, 2) + "\n",
    )
    .unwrap();
    std::fs::write(
        subagents.join("agent-x1.meta.json"),
        r#"{"agentType":"Explore"}"#,
    )
    .unwrap();

    let output = headwork(
        home.path(),
        &["usage", "--by", "agent", "--unmanaged", "--json"],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let json: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(
        json["ingest"]["inserted"], 3,
        "three responses, the half line left: {json}"
    );
    assert_eq!(json["total"]["responses"], 3, "{json}");
    assert_eq!(json["total"]["input"], 13, "{json}");
    assert_eq!(json["total"]["cache_write_1h"], 150, "{json}");
    let keys: Vec<&str> = json["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["key"].as_str().unwrap())
        .collect();
    assert_eq!(keys, ["main", "Explore"], "the session and its subagent");

    let again = headwork(home.path(), &["usage", "--by", "role"]);
    assert!(again.status.success(), "{}", stderr(&again));
    let text = stdout(&again);
    assert!(
        text.starts_with("read 0 of 2 transcripts"),
        "nothing new: {text}"
    );
    assert!(text.contains("\nunmanaged "), "one unmanaged line: {text}");

    let backfill = headwork(home.path(), &["usage", "--backfill", "--gaps"]);
    let text = stdout(&backfill);
    assert!(
        text.contains("4 response lines, 0 new responses"),
        "a backfill counts nothing twice: {text}"
    );
    assert!(text.contains("not counted:"), "gaps listed: {text}");

    let wrong = headwork(home.path(), &["usage", "--by", "colour"]);
    assert!(!wrong.status.success(), "an unknown grouping is refused");
}

#[test]
fn usage_estimates_priced_models_and_lists_the_rest() {
    let home = home_with_fixture();
    let config = fixture("config.toml")
        + "\n[usage.prices.\"claude-opus\"]\ninput = 15.0\ncache_read = 1.5\ncache_write_1h = 30.0\noutput = 75.0\n";
    std::fs::write(home.path().join("config.toml"), config).unwrap();
    let folder = home.path().join(".claude/projects/S--w");
    std::fs::create_dir_all(&folder).unwrap();
    let an_hour_ago: String = rusqlite::Connection::open_in_memory()
        .unwrap()
        .query_row(
            "SELECT strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-1 hour')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let haiku = assistant_line("m2", 1, 1000, 0)
        .replace("claude-opus-5-5", "claude-mystery-1")
        .replace("2026-11-22T10:00:00.000Z", &an_hour_ago);
    let lines = [assistant_line("m1", 1, 1_000_000, 100_000), haiku];
    std::fs::write(folder.join("0a.jsonl"), lines.join("\n") + "\n").unwrap();

    let output = headwork(home.path(), &["usage", "--by", "model", "--json"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let json: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    let dollars: Vec<(&str, &str)> = json["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["key"].as_str().unwrap(),
                row["dollars"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        dollars,
        [("unmanaged", "$22.50+?")],
        "one unmanaged line, part priced: {json}"
    );
    assert_eq!(
        json["unpriced"],
        serde_json::json!(["claude-mystery-1"]),
        "{json}"
    );

    let text = stdout(&headwork(
        home.path(),
        &["usage", "--by", "model", "--unmanaged", "--no-read"],
    ));
    assert!(text.contains("$22.50"), "opus priced: {text}");
    assert!(
        text.contains("no price for: claude-mystery-1"),
        "listed: {text}"
    );

    let doctor = stdout(&headwork(home.path(), &["doctor", "--json"]));
    assert!(
        doctor.contains("claude-mystery-1"),
        "doctor warns about the unpriced model: {doctor}"
    );
}

#[test]
fn usage_by_delegation_splits_main_session_from_subagents() {
    let home = home_with_fixture();
    let prices = "input = 10.0\ncache_read = 0.0\ncache_write_1h = 0.0\noutput = 0.0\n";
    let config = fixture("config.toml")
        + &format!(
            "\n[usage.prices.\"claude-opus\"]\n{prices}\n[usage.prices.\"claude-haiku\"]\n{prices}"
        );
    std::fs::write(home.path().join("config.toml"), config).unwrap();
    let folder = home.path().join(".claude/projects/S--w");
    let subagents = folder.join("0a/subagents");
    std::fs::create_dir_all(&subagents).unwrap();
    let main = [
        assistant_line("m1", 1, 1_000_000, 0),
        assistant_line("m2", 1, 3_000_000, 0),
    ];
    std::fs::write(folder.join("0a.jsonl"), main.join("\n") + "\n").unwrap();
    let opus = assistant_line("s1", 1, 1_000_000, 0);
    let haiku =
        assistant_line("s2", 1, 3_000_000, 0).replace("claude-opus-5-5", "claude-haiku-5-5");
    std::fs::write(
        subagents.join("agent-x1.jsonl"),
        [opus, haiku].join("\n") + "\n",
    )
    .unwrap();

    let output = headwork(home.path(), &["usage", "--by", "delegation", "--json"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let json: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    let lines = json["delegation"].as_array().unwrap();
    assert_eq!(lines.len(), 1, "{json}");
    let line = &lines[0];
    assert_eq!(line["role"], "unmanaged", "{json}");
    assert_eq!(line["main_responses"], 2, "{json}");
    assert_eq!(line["main_dollars"], "$40.00", "{json}");
    assert_eq!(line["sub_responses"], 2, "{json}");
    assert_eq!(line["sub_dollars"], "$40.00", "{json}");
    assert_eq!(line["subagent_cost_pct"], 50, "{json}");
    assert_eq!(line["opus_of_subagent_pct"], 25, "{json}");
    assert_eq!(
        line["median_main_context"], 2_000_150,
        "mean of the two middle contexts: {json}"
    );

    let text = stdout(&headwork(
        home.path(),
        &["usage", "--by", "delegation", "--no-read"],
    ));
    assert!(text.contains("tokens by delegation"), "{text}");
    assert!(text.contains("unmanaged"), "{text}");
    assert!(text.contains("50%") && text.contains("25%"), "{text}");
    assert!(text.contains("2000k"), "{text}");
}

#[test]
fn self_exit_is_a_hidden_closer_that_every_build_accepts() {
    let home = home_with_fixture();
    let help = stdout(&headwork(home.path(), &["--help"]));
    assert!(
        !help
            .lines()
            .any(|line| line.trim_start().starts_with("self-exit")),
        "hidden: {help}"
    );
    let mut finished = Command::new(env!("CARGO_BIN_EXE_headwork"))
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let gone = finished.id().to_string();
    finished.wait().unwrap();
    let output = headwork(
        home.path(),
        &[
            "self-exit",
            "--task",
            "1",
            "--session",
            "nobody",
            "--after",
            &gone,
        ],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        stdout(&output).trim(),
        "session nobody: the session was already gone",
        "an unknown session has nothing to ask"
    );
    let output = headwork(home.path(), &["self-exit", "--task", "1", "--session", "x"]);
    assert!(!output.status.success(), "the closer needs --after");
}

fn missing_command(home: &Path, session: Option<&str>) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_headwork"));
    command
        .arg("mcp-missing")
        .env("HEADWORK_HOME", home)
        .env("HEADWORK_CLAUDE_JSON", home.join(".claude.json"))
        .env("HEADWORK_CLAUDE_DIR", home.join(".claude"))
        .env_remove("HEADWORK_SESSION");
    if let Some(session) = session {
        command.env("HEADWORK_SESSION", session);
    }
    command.output().unwrap()
}

#[test]
fn mcp_missing_needs_a_known_session_and_records_a_failed_probe_on_its_task() {
    use headwork_core::{
        Actor, CloseMode, Config, Model, PermissionMode, ProjectName, Role, Slug, TaskRequest,
        TaskShape,
    };
    use headwork_store::{EventFilter, NewSession, NewTask, Store};

    let home = home_with_fixture();
    let without = missing_command(home.path(), None);
    assert!(!without.status.success(), "no session");
    assert!(
        stderr(&without).contains("HEADWORK_SESSION"),
        "{}",
        stderr(&without)
    );
    let unknown = missing_command(home.path(), Some("nobody"));
    assert!(!unknown.status.success(), "unknown session");
    assert!(stderr(&unknown).contains("nobody"), "{}", stderr(&unknown));

    let config = Config::parse_tuned(&fixture("config.toml"), "test").unwrap();
    let mut store = Store::open(&home.path().join("state.db")).unwrap();
    store.sync_projects(&config).unwrap();
    let task = store
        .create_task(
            &config,
            &NewTask {
                request: TaskRequest {
                    project: ProjectName::new("me-sim").unwrap(),
                    slug: Slug::new("probe").unwrap(),
                    kind: "task".to_owned(),
                    model: Some(Model::Haiku),
                    effort: None,
                    in_main: false,
                    keep: false,
                    close: CloseMode::Confirm,
                    review: None,
                    decision: None,
                    merge: headwork_core::MergeMode::Ask,
                },
                brief_path: home.path().join("brief.md").display().to_string(),
                depends_on: None,
                permission_mode: PermissionMode::Auto,
                shape: TaskShape::Lead,
                holds: headwork_core::backlog::TaskHolds::default(),
            },
            Actor::User,
        )
        .unwrap();
    store
        .record_session(
            &NewSession {
                id: "s-1".to_owned(),
                task_id: Some(task.id),
                role: Role::Worker,
                rc_name: "probe".to_owned(),
                host: "zellij".to_owned(),
                host_workspace: None,
                host_surface: None,
            },
            Actor::User,
        )
        .unwrap();
    drop(store);

    let done = missing_command(home.path(), Some("s-1"));
    assert!(done.status.success(), "{}", stderr(&done));
    let store = Store::open(&home.path().join("state.db")).unwrap();
    let probes: Vec<_> = store
        .events(EventFilter {
            task: Some(task.id),
            limit: 100,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "mcp-probe")
        .collect();
    assert_eq!(probes.len(), 1, "one event");
    assert_eq!(
        probes[0].session_id.as_deref(),
        Some("s-1"),
        "on the session"
    );
    assert_eq!(probes[0].data["ok"], serde_json::json!(false));
    assert_eq!(
        probes[0].data["error"],
        serde_json::json!("reported missing by the session")
    );
}

#[test]
#[expect(clippy::too_many_lines, reason = "one scenario over one store")]
fn report_and_recap_write_work_from_the_cli_for_the_callers_own_task() {
    use headwork_core::{
        Actor, CloseMode, Config, Model, PermissionMode, ProjectName, Role, Slug, TaskRequest,
        TaskShape,
    };
    use headwork_store::{EventFilter, NewSession, NewTask, Store};

    let home = home_with_fixture();
    let config = Config::parse_tuned(&fixture("config.toml"), "test").unwrap();
    let mut store = Store::open(&home.path().join("state.db")).unwrap();
    store.sync_projects(&config).unwrap();
    let task = store
        .create_task(
            &config,
            &NewTask {
                request: TaskRequest {
                    project: ProjectName::new("me-sim").unwrap(),
                    slug: Slug::new("fallback").unwrap(),
                    kind: "task".to_owned(),
                    model: Some(Model::Haiku),
                    effort: None,
                    in_main: false,
                    keep: false,
                    close: CloseMode::Confirm,
                    review: None,
                    decision: None,
                    merge: headwork_core::MergeMode::Ask,
                },
                brief_path: home.path().join("brief.md").display().to_string(),
                depends_on: None,
                permission_mode: PermissionMode::Auto,
                shape: TaskShape::Lead,
                holds: headwork_core::backlog::TaskHolds::default(),
            },
            Actor::User,
        )
        .unwrap();
    store
        .record_session(
            &NewSession {
                id: "s-fb".to_owned(),
                task_id: Some(task.id),
                role: Role::Worker,
                rc_name: "fallback".to_owned(),
                host: "zellij".to_owned(),
                host_workspace: None,
                host_surface: None,
            },
            Actor::User,
        )
        .unwrap();
    drop(store);

    let run_with = |session: Option<&str>, args: &[&str], input: Option<&str>| {
        use std::io::Write as _;
        let mut command = Command::new(env!("CARGO_BIN_EXE_headwork"));
        command
            .args(args)
            .env("HEADWORK_HOME", home.path())
            .env("HEADWORK_CLAUDE_JSON", home.path().join(".claude.json"))
            .env("HEADWORK_CLAUDE_DIR", home.path().join(".claude"))
            .env_remove("HEADWORK_SESSION")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        if let Some(session) = session {
            command.env("HEADWORK_SESSION", session);
        }
        let mut child = command.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin
            .write_all(input.unwrap_or_default().as_bytes())
            .unwrap();
        drop(stdin);
        child.wait_with_output().unwrap()
    };
    let run = |session: Option<&str>, args: &[&str]| run_with(session, args, None);
    let reports = || {
        let store = Store::open(&home.path().join("state.db")).unwrap();
        store
            .events(EventFilter {
                task: Some(task.id),
                limit: 100,
            })
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == "report")
            .collect::<Vec<_>>()
    };
    let latest_recap = || {
        let store = Store::open(&home.path().join("state.db")).unwrap();
        store.latest_recap(task.id).unwrap().map(|recap| recap.body)
    };

    let unmanaged = run(None, &["report", "--status", "progress", "--summary", "x"]);
    assert!(!unmanaged.status.success(), "no session, no report");
    assert!(
        stderr(&unmanaged).contains("not managed by headwork"),
        "{}",
        stderr(&unmanaged)
    );
    let unknown = run(
        Some("nobody"),
        &["report", "--status", "progress", "--summary", "x"],
    );
    assert!(!unknown.status.success(), "an unknown session has no task");
    let bad_status = run(
        Some("s-fb"),
        &["report", "--status", "weird", "--summary", "x"],
    );
    assert!(
        stderr(&bad_status).contains("`status` must be one of"),
        "{}",
        stderr(&bad_status)
    );
    let no_pr = run(
        Some("s-fb"),
        &["report", "--status", "review", "--summary", "x"],
    );
    assert!(stderr(&no_pr).contains("needs `pr`"), "{}", stderr(&no_pr));
    assert!(reports().is_empty(), "no refused report wrote an event");

    let progress = run(
        Some("s-fb"),
        &[
            "report",
            "--status",
            "progress",
            "--summary",
            "--halfway",
            "--link",
            "https://example.com/a",
            "--link",
            "https://example.com/b",
        ],
    );
    assert!(progress.status.success(), "{}", stderr(&progress));
    let events = reports();
    assert_eq!(events.len(), 1, "one report event");
    assert_eq!(
        events[0].session_id.as_deref(),
        Some("s-fb"),
        "on the session"
    );
    assert_eq!(events[0].data["status"], serde_json::json!("progress"));
    assert_eq!(events[0].data["summary"], serde_json::json!("--halfway"));
    assert_eq!(
        events[0].data["links"],
        serde_json::json!(["https://example.com/a", "https://example.com/b"])
    );
    let store = Store::open(&home.path().join("state.db")).unwrap();
    assert_eq!(
        store.task(task.id).unwrap().last_report.as_deref(),
        Some("--halfway"),
        "the task's last report"
    );
    drop(store);

    let pr = "https://github.com/Ivan091/me-sim/pull/5";
    let review = run(
        Some("s-fb"),
        &[
            "report",
            "--status",
            "review",
            "--summary",
            "up",
            "--pr",
            pr,
        ],
    );
    assert!(review.status.success(), "{}", stderr(&review));
    let store = Store::open(&home.path().join("state.db")).unwrap();
    let prs = store.recorded_prs(task.id).unwrap();
    assert_eq!(prs.len(), 1, "the pull request is recorded");
    assert_eq!(prs[0].url, pr, "with its URL");
    drop(store);

    let invalid_pr = run(
        Some("s-fb"),
        &[
            "report",
            "--status",
            "review",
            "--summary",
            "up",
            "--pr",
            "nope",
        ],
    );
    assert!(!invalid_pr.status.success(), "an invalid pull request URL");

    let neither = run(Some("s-fb"), &["recap"]);
    assert!(!neither.status.success(), "recap needs a name or --write");
    let both = run(Some("s-fb"), &["recap", "me-sim-fallback", "--write", "x"]);
    assert!(!both.status.success(), "a name and --write conflict");
    assert_eq!(latest_recap(), None, "nothing was written yet");

    let direct = run(
        Some("s-fb"),
        &["recap", "--write", "next: finish the fallback"],
    );
    assert!(direct.status.success(), "{}", stderr(&direct));
    assert_eq!(
        latest_recap().as_deref(),
        Some("next: finish the fallback"),
        "the recap text"
    );
    let piped = run_with(
        Some("s-fb"),
        &["recap", "--write", "-"],
        Some("from stdin\nsecond line\n"),
    );
    assert!(piped.status.success(), "{}", stderr(&piped));
    assert_eq!(
        latest_recap().as_deref(),
        Some("from stdin\nsecond line\n"),
        "the recap read from standard input"
    );
}

mod wait {
    use std::path::Path;
    use std::process::{Command, Output};

    use headwork::home::Home;
    use headwork_core::config::ParkPolicy;
    use headwork_core::review::Level;
    use headwork_core::{Actor, CloseMode, Config, PermissionMode, ProjectName, Slug, TaskRequest};
    use headwork_store::{EventFilter, NewJob, NewTask, PrSeen, Store, Task};

    use super::{fixture, home_with_fixture, stderr, stdout};

    fn wait(home: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_headwork"))
            .arg("wait")
            .args(args)
            .args(["--poll-ms", "20"])
            .env("HEADWORK_HOME", home)
            .env("HEADWORK_CLAUDE_JSON", home.join(".claude.json"))
            .env("HEADWORK_CLAUDE_DIR", home.join(".claude"))
            .env_remove("HEADWORK_TASK")
            .env_remove("HEADWORK_SESSION")
            .envs(env.iter().copied())
            .output()
            .unwrap()
    }

    fn code(output: &Output) -> i32 {
        output.status.code().unwrap()
    }

    fn open(home: &Path) -> (Store, Config) {
        let config = Config::parse_tuned(&fixture("config.toml"), "config.toml").unwrap();
        let mut store = Home::at(Some(home.to_path_buf()))
            .unwrap()
            .open_store()
            .unwrap();
        store.sync_projects(&config).unwrap();
        (store, config)
    }

    fn task(store: &mut Store, config: &Config, slug: &str) -> Task {
        let request = NewTask {
            request: TaskRequest {
                project: ProjectName::new("me-sim").unwrap(),
                slug: Slug::new(slug).unwrap(),
                kind: "scene".to_owned(),
                model: None,
                effort: None,
                in_main: false,
                keep: false,
                close: CloseMode::Confirm,
                review: None,
                decision: None,
                merge: headwork_core::MergeMode::Ask,
            },
            brief_path: format!("briefs/{slug}.md"),
            depends_on: None,
            permission_mode: PermissionMode::Auto,
            shape: headwork_core::TaskShape::Plain,
            holds: headwork_core::backlog::TaskHolds::default(),
        };
        store.create_task(config, &request, Actor::User).unwrap()
    }

    fn set(home: &Path, sql: &str) {
        let conn = rusqlite::Connection::open(home.join("state.db")).unwrap();
        conn.execute(sql, []).unwrap();
    }

    fn job(store: &mut Store, task: &Task) -> i64 {
        let argv = vec!["bash".to_owned()];
        store
            .register_job(
                &NewJob {
                    task_id: Some(task.id),
                    session_id: None,
                    project: "me-sim",
                    label: "training",
                    park_policy: ParkPolicy::Rerun,
                    argv: &argv,
                    cwd: "S:/Code/me-sim",
                    pid: None,
                    identity: None,
                    checkpoint_path: None,
                    gate: None,
                    restart: false,
                    log_path: "jobs/training.log",
                },
                Actor::Worker,
            )
            .unwrap()
    }

    fn pr(store: &mut Store, task: &Task, number: i64, state: &str) {
        store
            .record_pr(
                task.id,
                &PrSeen {
                    repo: "Ivan091/me-sim",
                    number,
                    url: &format!("https://github.com/Ivan091/me-sim/pull/{number}"),
                    state,
                },
                Actor::Tick,
            )
            .unwrap();
    }

    #[test]
    fn a_review_that_is_no_longer_worked_ends_the_wait() {
        let home = home_with_fixture();
        let (mut store, config) = open(home.path());
        let lead = task(&mut store, &config, "lead");
        let review = store
            .request_review(lead.id, "code", Level::Light, "", Actor::User)
            .unwrap();
        let id = review.id.to_string();
        let pending = wait(home.path(), &["--review", &id, "--timeout", "1s"], &[]);
        assert_eq!(code(&pending), 1, "{}", stderr(&pending));
        assert!(
            stderr(&pending).contains("timed out"),
            "{}",
            stderr(&pending)
        );
        set(home.path(), "UPDATE reviews SET state = 'done'");
        let done = wait(home.path(), &["--review", &id], &[]);
        assert_eq!(code(&done), 0, "{}", stderr(&done));
        assert_eq!(stdout(&done).trim(), format!("review {id} is done"));
        let unknown = wait(home.path(), &["--review", "999"], &[]);
        assert_eq!(code(&unknown), 2, "{}", stderr(&unknown));
        assert!(
            stderr(&unknown).contains("no review 999"),
            "{}",
            stderr(&unknown)
        );
    }

    #[test]
    fn a_job_that_is_over_ends_the_wait() {
        let home = home_with_fixture();
        let (mut store, config) = open(home.path());
        let owner = task(&mut store, &config, "owner");
        let id = job(&mut store, &owner).to_string();
        let running = wait(home.path(), &["--job", &id, "--timeout", "1s"], &[]);
        assert_eq!(code(&running), 1, "{}", stderr(&running));
        set(home.path(), "UPDATE jobs SET state = 'done'");
        let over = wait(home.path(), &["--job", &id], &[]);
        assert_eq!(code(&over), 0, "{}", stderr(&over));
        assert_eq!(stdout(&over).trim(), format!("job {id} is done"));
        assert_eq!(code(&wait(home.path(), &["--job", "99"], &[])), 2);
    }

    #[test]
    fn a_task_whose_pull_requests_merged_ends_the_wait() {
        let home = home_with_fixture();
        let (mut store, config) = open(home.path());
        let merged = task(&mut store, &config, "merged");
        pr(&mut store, &merged, 1, "merged");
        pr(&mut store, &merged, 2, "merged");
        let name = merged.name.to_string();
        let output = wait(home.path(), &["--task", &name, "--merged"], &[]);
        assert_eq!(code(&output), 0, "{}", stderr(&output));
        assert!(
            stdout(&output).contains("every pull request merged"),
            "{}",
            stdout(&output)
        );
        let closed = task(&mut store, &config, "closed");
        pr(&mut store, &closed, 3, "closed");
        let name = closed.name.to_string();
        let output = wait(home.path(), &["--task", &name, "--merged"], &[]);
        assert_eq!(code(&output), 2, "{}", stderr(&output));
        let open = task(&mut store, &config, "open");
        pr(&mut store, &open, 4, "open");
        let name = open.name.to_string();
        let output = wait(
            home.path(),
            &["--task", &name, "--merged", "--timeout", "1s"],
            &[],
        );
        assert_eq!(code(&output), 1, "{}", stderr(&output));
        let output = wait(home.path(), &["--task", "me-sim-nothing", "--merged"], &[]);
        assert_eq!(code(&output), 2, "{}", stderr(&output));
    }

    #[test]
    fn the_target_must_be_exactly_one_and_merged_goes_with_pr_and_task() {
        let home = home_with_fixture();
        for args in [
            &["--pr", "5"][..],
            &["--task", "me-sim-x"],
            &["--review", "1", "--merged"],
            &["--review", "1", "--job", "2"],
            &[],
        ] {
            let output = wait(home.path(), args, &[]);
            assert_eq!(code(&output), 2, "{args:?}: {}", stderr(&output));
        }
        let bad = wait(home.path(), &["--review", "1", "--timeout", "soon"], &[]);
        assert_eq!(code(&bad), 2, "{}", stderr(&bad));
    }

    #[test]
    fn wait_merge_leaves_a_project_with_a_delivery_script_to_that_script() {
        let home = home_with_fixture();
        let (mut store, config) = open(home.path());
        let task_id = task(&mut store, &config, "lead").id.0.to_string();
        let output = Command::new(env!("CARGO_BIN_EXE_headwork"))
            .args([
                "wait",
                "--checks",
                "https://github.com/o/r/pull/1",
                "--merge",
            ])
            .env_remove("HEADWORK_SESSION")
            .env("HEADWORK_TASK", &task_id)
            .env("HEADWORK_HOME", home.path())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{}", stderr(&output));
        assert!(
            stderr(&output).contains("scripts/ship.sh"),
            "{}",
            stderr(&output)
        );
    }

    #[test]
    fn a_registered_wait_logs_its_start_and_its_end() {
        let home = home_with_fixture();
        let (mut store, config) = open(home.path());
        let lead = task(&mut store, &config, "lead");
        let review = store
            .request_review(lead.id, "code", Level::Light, "", Actor::User)
            .unwrap();
        set(home.path(), "UPDATE reviews SET state = 'delivered'");
        let task_id = lead.id.0.to_string();
        let id = review.id.to_string();
        let output = wait(
            home.path(),
            &["--review", &id],
            &[("HEADWORK_TASK", &task_id)],
        );
        assert_eq!(code(&output), 0, "{}", stderr(&output));
        let filter = || EventFilter {
            task: Some(lead.id),
            limit: 100,
        };
        let events = store.events(filter()).unwrap();
        let started = events
            .iter()
            .find(|event| event.kind == "wait-started")
            .unwrap();
        assert_eq!(started.data["target"], format!("--review {id}"));
        assert!(started.data["pid"].as_u64().is_some(), "{:?}", started.data);
        let ended = events
            .iter()
            .find(|event| event.kind == "wait-ended")
            .unwrap();
        assert_eq!(ended.data["code"], 0);
        assert_eq!(ended.data["pid"], started.data["pid"]);
        assert!(
            store.live_wait_records(lead.id).unwrap().is_empty(),
            "ended"
        );
        let bare = wait(home.path(), &["--review", &id], &[]);
        assert_eq!(code(&bare), 0);
        let after = store.events(filter()).unwrap();
        assert_eq!(
            after
                .iter()
                .filter(|event| event.kind == "wait-started")
                .count(),
            1,
            "without HEADWORK_TASK nothing is registered"
        );
    }

    fn wait_ended_codes(store: &Store, task: &Task) -> Vec<u64> {
        store
            .events(EventFilter {
                task: Some(task.id),
                limit: 100,
            })
            .unwrap()
            .iter()
            .filter(|event| event.kind == "wait-ended")
            .filter_map(|event| event.data["code"].as_u64())
            .collect()
    }

    #[test]
    fn a_registered_wait_logs_its_end_on_a_timeout_and_when_it_cannot_tell() {
        let home = home_with_fixture();
        let (mut store, config) = open(home.path());
        let lead = task(&mut store, &config, "lead");
        let review = store
            .request_review(lead.id, "code", Level::Light, "", Actor::User)
            .unwrap();
        let task_id = lead.id.0.to_string();
        let env = [("HEADWORK_TASK", task_id.as_str())];
        let id = review.id.to_string();
        let timed_out = wait(home.path(), &["--review", &id, "--timeout", "1s"], &env);
        assert_eq!(code(&timed_out), 1, "{}", stderr(&timed_out));
        assert_eq!(wait_ended_codes(&store, &lead), [1]);
        let unknown = wait(home.path(), &["--review", "999"], &env);
        assert_eq!(code(&unknown), 2, "{}", stderr(&unknown));
        assert_eq!(wait_ended_codes(&store, &lead), [1, 2]);
        assert_eq!(store.live_wait_records(lead.id).unwrap().len(), 0);
    }

    #[test]
    fn a_wait_that_cannot_be_registered_warns_and_runs_on() {
        let home = home_with_fixture();
        let (mut store, config) = open(home.path());
        let lead = task(&mut store, &config, "lead");
        let review = store
            .request_review(lead.id, "code", Level::Light, "", Actor::User)
            .unwrap();
        set(home.path(), "UPDATE reviews SET state = 'done'");
        let id = review.id.to_string();
        let cases: [(&[(&str, &str)], &str); 4] = [
            (&[("HEADWORK_SESSION", "s1")], "HEADWORK_TASK is not set"),
            (
                &[("HEADWORK_SESSION", "s1"), ("HEADWORK_TASK", "soon")],
                "is not a task id",
            ),
            (
                &[("HEADWORK_SESSION", "s1"), ("HEADWORK_TASK", "999")],
                "is not a task in the store",
            ),
            (
                &[("HEADWORK_SESSION", "s1"), ("HEADWORK_TASK", "1")],
                "HEADWORK_SESSION `s1` is not a session in the store",
            ),
        ];
        for (env, warning) in cases {
            let output = wait(home.path(), &["--review", &id], env);
            assert_eq!(code(&output), 0, "{}", stderr(&output));
            let text = stderr(&output);
            assert!(text.contains("headwork wait: not registered ("), "{text}");
            assert!(text.contains(warning), "{text}");
            assert!(
                text.contains("the Stop guard will not see this wait"),
                "{text}"
            );
        }
        let quiet = wait(home.path(), &["--review", &id], &[]);
        assert_eq!(stderr(&quiet), "", "no session, no warning");
    }

    #[test]
    fn a_pull_request_by_url_is_read_and_a_merged_one_is_recorded_as_merged() {
        use headwork::ops::wait::{Options, Registration, Target, run};
        use headwork_adapters::git::{FakeGit, PrInfo, PrState};
        use headwork_core::wait::PrRef;
        let home = home_with_fixture();
        let (mut store, config) = open(home.path());
        let worker = task(&mut store, &config, "worker");
        pr(&mut store, &worker, 7, "open");
        let url = "https://github.com/Ivan091/me-sim/pull/7";
        let git = FakeGit::new();
        git.set(
            "branch",
            PrInfo {
                repo: "Ivan091/me-sim".to_owned(),
                number: 7,
                url: url.to_owned(),
                state: PrState::Open,
                created_at: None,
                facts: headwork_core::PrFacts::default(),
            },
        );
        let options = |target| Options {
            poll: Some(std::time::Duration::from_millis(5)),
            ..Options::new(target, std::time::Duration::from_millis(100))
        };
        let registration = Registration {
            task: worker.id,
            session: None,
        };
        let state = |store: &Store| store.recorded_prs(worker.id).unwrap()[0].state.clone();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let target = Target::PrMerged(PrRef::Url(url.to_owned()));
        let waited = run(
            &mut store,
            &git,
            home.path(),
            &options(target.clone()),
            Some(&registration),
            &mut out,
            &mut err,
        )
        .unwrap();
        assert_eq!(waited, 1, "still open");
        assert_eq!(state(&store), "open");
        git.set(
            "branch",
            PrInfo {
                repo: "Ivan091/me-sim".to_owned(),
                number: 7,
                url: url.to_owned(),
                state: PrState::Merged,
                created_at: None,
                facts: headwork_core::PrFacts::default(),
            },
        );
        let waited = run(
            &mut store,
            &git,
            home.path(),
            &options(target),
            Some(&registration),
            &mut out,
            &mut err,
        )
        .unwrap();
        assert_eq!(waited, 0, "{}", String::from_utf8_lossy(&err));
        assert_eq!(state(&store), "merged", "the guard stops asking for a wait");
        assert_eq!(wait_ended_codes(&store, &worker), [1, 0]);
    }

    #[test]
    fn a_pull_request_reads_as_a_number_or_a_url_on_the_command_line() {
        let home = home_with_fixture();
        for args in [
            &["--pr", "soon", "--merged"][..],
            &["--checks", "0"],
            &["--pr", "github.com/o/r/pull/1", "--merged"],
        ] {
            let output = wait(home.path(), args, &[]);
            assert_eq!(code(&output), 2, "{args:?}: {}", stderr(&output));
            assert!(
                stderr(&output).contains("pull request"),
                "{args:?}: {}",
                stderr(&output)
            );
        }
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one finding walked through five moves"
)]
fn review_show_prints_a_findings_history_from_open_to_fix_accepted() {
    use headwork_core::review::{Instance, Level, NodeId, ReviewTrigger};
    use headwork_core::{
        Actor, CloseMode, Config, MergeMode, NodeState, PermissionMode, ProjectName, Resolution,
        Severity, Slug, TaskRequest, TaskShape,
    };
    use headwork_store::{FindingBy, NewFinding, NewTask};

    let home = home_with_fixture();
    assert!(
        headwork(home.path(), &["board"]).status.success(),
        "creates the store"
    );
    let config = Config::parse_tuned(&fixture("config.toml"), "config.toml").unwrap();
    let review_id = {
        let mut store = headwork_store::Store::open(&home.path().join("state.db")).unwrap();
        let request = NewTask {
            request: TaskRequest {
                project: ProjectName::new("me-sim").unwrap(),
                slug: Slug::new("feature").unwrap(),
                kind: "scene".to_owned(),
                model: None,
                effort: None,
                in_main: false,
                keep: false,
                close: CloseMode::Confirm,
                review: None,
                decision: None,
                merge: MergeMode::Ask,
            },
            brief_path: "briefs/me-sim-feature.md".to_owned(),
            depends_on: None,
            permission_mode: PermissionMode::Auto,
            shape: TaskShape::Lead,
            holds: headwork_core::backlog::TaskHolds::default(),
        };
        let task = store.create_task(&config, &request, Actor::User).unwrap();
        let review = store
            .request_review(task.id, "code", Level::Strict, "", Actor::Hook)
            .unwrap();
        store
            .set_review_target(review.id, Some(task.id), "base", "head1", Actor::Tick)
            .unwrap();
        store
            .move_review(review.id, ReviewTrigger::Start, false, false, Actor::Worker)
            .unwrap();
        let review = store.review(review.id).unwrap().unwrap();
        let instance = Instance {
            node: NodeId::new("correctness").unwrap(),
            item: 0,
        };
        let finding = NewFinding {
            file: Some("src/lib.rs"),
            line: Some(7),
            severity: Severity::Important,
            summary: "race on the counter",
            scenario: "two writers",
        };
        let ids = store
            .finish_review_node(
                &review,
                &instance,
                NodeState::Done,
                &[finding],
                &[],
                Actor::Worker,
            )
            .unwrap();
        for (resolution, note, by) in [
            (Resolution::Open, None, FindingBy::Reviewer),
            (Resolution::Disputed, Some("single writer"), FindingBy::Lead),
            (Resolution::ReviewerKept, None, FindingBy::Reviewer),
            (Resolution::Fixed, Some("locked in abc"), FindingBy::Lead),
            (Resolution::FixAccepted, None, FindingBy::Reviewer),
        ] {
            store
                .resolve_finding(ids[0], resolution, note, false, by, Actor::Hook)
                .unwrap();
        }
        review.id
    };
    let output = headwork(home.path(), &["review", "show", &review_id.to_string()]);
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    for expected in [
        "src/lib.rs:7",
        "fix-accepted",
        "none -> open  by reviewer",
        "open -> disputed  by lead",
        "(single writer)",
        "disputed -> reviewer-kept  by reviewer",
        "reviewer-kept -> fixed  by lead",
        "fixed -> fix-accepted  by reviewer",
    ] {
        assert!(text.contains(expected), "`{expected}` missing: {text}");
    }
    let json = headwork(
        home.path(),
        &["review", "show", &review_id.to_string(), "--json"],
    );
    let value: serde_json::Value = serde_json::from_str(&stdout(&json)).unwrap();
    assert_eq!(
        value["findings"][0]["history"].as_array().unwrap().len(),
        5,
        "{value}"
    );
    assert!(
        !headwork(home.path(), &["review", "show", "999"])
            .status
            .success(),
        "unknown review"
    );
}

#[test]
fn spawn_names_the_replacement_of_a_removed_flag() {
    let home = common::tempdir();
    std::fs::write(home.path().join("config.toml"), fixture("config.toml")).unwrap();
    std::fs::write(home.path().join("brief.md"), "# Task\n\nDo it.\n").unwrap();
    let brief = home.path().join("brief.md").display().to_string();
    let cases: [(&[&str], &str); 4] = [
        (&["--decided-by", "user"], "decided-by"),
        (&["--close", "confirm"], "--ask-close"),
        (&["--main"], "--kind"),
        (&["--mode", "auto"], "auto mode"),
    ];
    for (flags, expected) in cases {
        let mut args = vec!["spawn", "me-sim", "old", &brief];
        args.extend(flags);
        let output = headwork(home.path(), &args);
        assert!(!output.status.success(), "{flags:?}");
        assert!(
            stderr(&output).contains(expected),
            "{flags:?}: {}",
            stderr(&output)
        );
    }
}

#[test]
fn board_lists_every_live_console_under_sessions_without_a_task() {
    use headwork_core::{Actor, Role};
    use headwork_store::{Launched, NewSession};

    let home = home_with_fixture();
    let mut store = headwork::home::Home::at(Some(home.path().to_path_buf()))
        .unwrap()
        .open_store()
        .unwrap();
    for (id, title) in [("console-1", "console"), ("console-2", "console-2")] {
        store
            .record_session(
                &NewSession {
                    id: id.to_owned(),
                    task_id: None,
                    role: Role::Console,
                    rc_name: title.to_owned(),
                    host: "zellij".to_owned(),
                    host_workspace: None,
                    host_surface: None,
                },
                Actor::User,
            )
            .unwrap();
        let pid = std::process::id();
        store
            .session_launcher_recorded(
                id,
                Launched {
                    pid,
                    identity: headwork_adapters::proc::identify(pid).as_ref(),
                },
            )
            .unwrap();
    }
    drop(store);
    let output = headwork(home.path(), &["board"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("sessions without a task"), "{text}");
    assert!(text.contains("\n  console  "), "{text}");
    assert!(text.contains("\n  console-2  "), "{text}");
    let json = headwork(home.path(), &["board", "--json"]);
    let value: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(value["console"].as_array().unwrap().len(), 2, "{value}");
}

#[test]
fn board_lists_every_live_desk_beside_the_consoles_under_sessions_without_a_task() {
    use headwork_core::{Actor, Role};
    use headwork_store::{Launched, NewSession};

    let home = home_with_fixture();
    let mut store = headwork::home::Home::at(Some(home.path().to_path_buf()))
        .unwrap()
        .open_store()
        .unwrap();
    for (id, role, title) in [
        ("console-1", Role::Console, "console"),
        ("desk-1", Role::Desk, "desk"),
        ("desk-2", Role::Desk, "desk-2"),
    ] {
        store
            .record_session(
                &NewSession {
                    id: id.to_owned(),
                    task_id: None,
                    role,
                    rc_name: title.to_owned(),
                    host: "zellij".to_owned(),
                    host_workspace: None,
                    host_surface: None,
                },
                Actor::User,
            )
            .unwrap();
        let pid = std::process::id();
        store
            .session_launcher_recorded(
                id,
                Launched {
                    pid,
                    identity: headwork_adapters::proc::identify(pid).as_ref(),
                },
            )
            .unwrap();
    }
    drop(store);
    let output = headwork(home.path(), &["board"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("sessions without a task"), "{text}");
    assert!(text.contains("\n  console  "), "{text}");
    assert!(text.contains("\n  desk  "), "{text}");
    assert!(text.contains("\n  desk-2  "), "{text}");
    let json = headwork(home.path(), &["board", "--json"]);
    let value: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(value["console"].as_array().unwrap().len(), 1, "{value}");
    assert_eq!(value["desk"].as_array().unwrap().len(), 2, "{value}");
}

#[test]
fn limits_round_trip_and_persist_across_processes() {
    let home = home_with_fixture();
    let shown = stdout(&headwork(home.path(), &["limit"]));
    assert!(shown.contains("In progress"), "{shown}");
    assert!(shown.contains("limit 5"), "the seeded limit: {shown}");
    let set = headwork(home.path(), &["limit", "set", "needs_you", "3"]);
    assert!(set.status.success(), "{}", stderr(&set));
    let json: serde_json::Value = serde_json::from_str(&stdout(&headwork(
        home.path(),
        &["limit", "show", "--json"],
    )))
    .unwrap();
    assert_eq!(json["needs_you"]["limit"], 3);
    assert_eq!(json["in_progress"]["limit"], 5);
    assert_eq!(json["todo"]["limit"], serde_json::Value::Null);
    let cleared = headwork(home.path(), &["limit", "clear", "in_progress"]);
    assert!(cleared.status.success(), "{}", stderr(&cleared));
    let json: serde_json::Value = serde_json::from_str(&stdout(&headwork(
        home.path(),
        &["limit", "show", "--json"],
    )))
    .unwrap();
    assert_eq!(json["in_progress"]["limit"], serde_json::Value::Null);
    assert_eq!(json["needs_you"]["limit"], 3, "the other limit stays");
}

#[test]
fn a_limit_of_zero_or_an_unknown_column_is_refused() {
    let home = home_with_fixture();
    for args in [
        ["limit", "set", "in_progress", "0"],
        ["limit", "set", "backlog", "2"],
    ] {
        let output = headwork(home.path(), &args);
        assert!(!output.status.success(), "{args:?}");
    }
}

#[test]
fn board_and_status_print_the_in_progress_count_against_its_limit() {
    let home = home_with_fixture();
    for command in ["board", "status"] {
        let text = stdout(&headwork(home.path(), &[command]));
        assert!(text.contains("In progress 0/5"), "{command}: {text}");
    }
    let json: serde_json::Value =
        serde_json::from_str(&stdout(&headwork(home.path(), &["board", "--json"]))).unwrap();
    assert_eq!(json["limits"]["in_progress"]["limit"], 5);
}

#[test]
fn board_json_lists_the_standing_sessions() {
    let home = home_with_fixture();
    let config = headwork_core::Config::parse(&fixture("config.toml"), "config.toml").unwrap();
    let mut store = headwork_store::Store::open(&home.path().join("state.db")).unwrap();
    store.sync_projects(&config).unwrap();
    let task = store
        .create_task(
            &config,
            &headwork_store::NewTask {
                request: headwork_core::TaskRequest {
                    project: headwork_core::ProjectName::new("me-sim").unwrap(),
                    slug: headwork_core::Slug::new("watcher").unwrap(),
                    kind: "scene".to_owned(),
                    model: None,
                    effort: None,
                    in_main: false,
                    keep: true,
                    close: headwork_core::CloseMode::Confirm,
                    review: None,
                    decision: None,
                    merge: headwork_core::MergeMode::Ask,
                },
                brief_path: "brief.md".to_owned(),
                depends_on: None,
                permission_mode: headwork_core::PermissionMode::Auto,
                shape: headwork_core::TaskShape::Plain,
                holds: headwork_core::backlog::TaskHolds::default(),
            },
            headwork_core::Actor::User,
        )
        .unwrap();
    let url = "https://github.com/Ivan091/me-sim/pull/7";
    store
        .record_pr(
            task.id,
            &headwork_store::PrSeen {
                repo: "Ivan091/me-sim",
                number: 7,
                url,
                state: "open",
            },
            headwork_core::Actor::Tick,
        )
        .unwrap();
    drop(store);
    let json: serde_json::Value =
        serde_json::from_str(&stdout(&headwork(home.path(), &["board", "--json"]))).unwrap();
    let standing = json["standing"].as_array().unwrap();
    assert_eq!(standing.len(), 1, "{standing:?}");
    let entry = &standing[0];
    assert_eq!(entry["name"], "me-sim-watcher");
    assert_eq!(entry["project"], "me-sim");
    assert_eq!(entry["state"], "queued");
    assert_eq!(entry["pr"], url);
    assert!(entry["age_s"].as_u64().unwrap() < 600, "{entry}");
}

#[test]
fn closing_a_task_by_hand_with_no_pull_request_blocks_its_item() {
    use headwork_core::backlog::{BacklogActor, BacklogStatus, BlockReason, MoveVia, Target};
    let home = home_with_fixture();
    let config = headwork_core::Config::parse(&fixture("config.toml"), "config.toml").unwrap();
    let mut store = headwork_store::Store::open(&home.path().join("state.db")).unwrap();
    store.sync_projects(&config).unwrap();
    let mut draft = headwork_core::backlog::BacklogDraft::from_line("me-sim", "Do the thing");
    draft.status = BacklogStatus::Backlog;
    let id = store
        .add_backlog_item(&draft, headwork_core::Actor::User)
        .unwrap()
        .id;
    let task = store
        .create_task(
            &config,
            &headwork_store::NewTask {
                request: headwork_core::TaskRequest {
                    project: headwork_core::ProjectName::new("me-sim").unwrap(),
                    slug: headwork_core::Slug::new("thing").unwrap(),
                    kind: "scene".to_owned(),
                    model: None,
                    effort: None,
                    in_main: false,
                    keep: false,
                    close: headwork_core::CloseMode::Confirm,
                    review: None,
                    decision: None,
                    merge: headwork_core::MergeMode::Ask,
                },
                brief_path: "briefs/me-sim-thing.md".to_owned(),
                depends_on: None,
                permission_mode: headwork_core::PermissionMode::Auto,
                shape: headwork_core::TaskShape::Plain,
                holds: headwork_core::backlog::TaskHolds::default(),
            },
            headwork_core::Actor::User,
        )
        .unwrap();
    store
        .move_backlog_item(
            id,
            &headwork_store::BacklogMove {
                link: Some(task.id),
                ..headwork_store::BacklogMove::new(
                    Target::InProgress,
                    BacklogActor::User,
                    headwork_core::Actor::User,
                    true,
                )
                .with_via(MoveVia::Spawn)
            },
        )
        .unwrap();
    drop(store);
    let closed = headwork(home.path(), &["close", &task.name.to_string()]);
    assert!(
        closed.status.success(),
        "{} {}",
        stdout(&closed),
        stderr(&closed)
    );
    let store = headwork_store::Store::open(&home.path().join("state.db")).unwrap();
    assert_eq!(
        store.task(task.id).unwrap().state,
        headwork_core::TaskState::Closed
    );
    let item = store.backlog_item(id).unwrap();
    assert!(
        matches!(
            item.draft.status,
            BacklogStatus::Blocked(ref block) if block.reason == BlockReason::TaskLost
        ),
        "{:?}",
        item.draft.status
    );
}

#[test]
fn every_command_the_parity_map_names_exists_with_its_flags() {
    use headwork::ops::actions::WritePath;
    use headwork::ops::mcp_console::{CLI_ONLY, Cli, parity};
    let home = home_with_fixture();
    let mut named = 0;
    let commands = WritePath::every()
        .into_iter()
        .filter_map(|route| match parity(route).cli {
            Cli::Command(text) => Some((format!("{route:?}"), text)),
            Cli::Excluded(_) => None,
        })
        .chain(CLI_ONLY.map(|(text, _)| ("CLI_ONLY".to_owned(), text)));
    for (route, text) in commands {
        let words: Vec<&str> = text
            .split_whitespace()
            .take_while(|word| !word.starts_with('-'))
            .collect();
        let flags: Vec<&str> = text
            .split_whitespace()
            .filter(|word| word.starts_with('-'))
            .collect();
        let mut args = words.clone();
        args.push("--help");
        let help = headwork(home.path(), &args);
        assert!(
            help.status.success(),
            "{route}: `headwork {text}` is no command: {}",
            stderr(&help)
        );
        let shown = stdout(&help);
        for flag in flags {
            assert!(
                shown.contains(flag),
                "{route}: `{flag}` is no flag of `{}`",
                words.join(" ")
            );
        }
        named += 1;
    }
    assert!(named > 20, "the map names {named} commands");
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one story: seed, list, dismiss, list again"
)]
fn comment_list_and_dismiss_release_a_counting_comment() {
    use headwork_core::pr_comments::{CommentKind, Counting};
    let home = common::tempdir();
    let config = fixture("config.toml").replace(
        "[machine]",
        "[machine]
host_bin = \"S:/no-such-host/zellij\"",
    );
    std::fs::write(home.path().join("config.toml"), config).unwrap();
    std::fs::write(home.path().join("brief.md"), "# Task\n\nDo it.\n").unwrap();
    let brief = home.path().join("brief.md").display().to_string();
    let spawned = headwork(home.path(), &["spawn", "me-sim", "sand", &brief]);
    assert!(
        stdout(&spawned).contains("me-sim-sand"),
        "{}",
        stderr(&spawned)
    );
    let id = {
        let mut store = headwork_store::Store::open(&home.path().join("state.db")).unwrap();
        let task = store.find_task("me-sim-sand").unwrap().unwrap();
        let pr = headwork_store::NewPr {
            repo: "o/r".to_owned(),
            number: 3,
            url: "https://github.com/o/r/pull/3".to_owned(),
        };
        store
            .record_report(task.id, "s", "review", "opened", &[], Some(&pr))
            .unwrap();
        let pr_id = store.prs_to_poll(36500).unwrap()[0].pr_id;
        let seen = headwork_store::SeenComment {
            gh_id: "IC_1",
            database_id: Some(1),
            kind: CommentKind::Issue,
            thread_id: None,
            resolved: false,
            author: "me",
            body: "please rename",
            path: None,
            line: None,
            created_at: "2026-12-01T10:00:00Z",
            edited_at: None,
            review_id: None,
            counting: Counting::Counts,
        };
        store
            .record_pr_comment(pr_id, &seen, headwork_core::Actor::Tick)
            .unwrap();
        let unaddressed = headwork_store::SeenComment {
            gh_id: "IC_2",
            body: "drive-by remark",
            counting: Counting::Unaddressed,
            ..seen
        };
        store
            .record_pr_comment(pr_id, &unaddressed, headwork_core::Actor::Tick)
            .unwrap();
        store.new_pr_comments(task.id).unwrap()[0].id
    };
    let listed = headwork(home.path(), &["comment", "list", "me-sim-sand"]);
    assert!(listed.status.success(), "{}", stderr(&listed));
    assert!(
        stdout(&listed).contains("[new]") && stdout(&listed).contains("please rename"),
        "{}",
        stdout(&listed)
    );
    let as_worker = Command::new(env!("CARGO_BIN_EXE_headwork"))
        .args(["comment", "dismiss", &id.to_string(), "--note", "mine"])
        .env("HEADWORK_HOME", home.path())
        .env("HEADWORK_CLAUDE_JSON", home.path().join(".claude.json"))
        .env("HEADWORK_CLAUDE_DIR", home.path().join(".claude"))
        .env("HEADWORK_SESSION", "some-worker-session")
        .output()
        .unwrap();
    assert!(!as_worker.status.success(), "a worker may not dismiss");
    assert!(
        stderr(&as_worker).contains("does not dismiss comments"),
        "{}",
        stderr(&as_worker)
    );
    let still = headwork(home.path(), &["comment", "list", "me-sim-sand"]);
    assert!(stdout(&still).contains("[new]"), "{}", stdout(&still));
    let unknown = headwork(home.path(), &["comment", "list", "me-sim-nope"]);
    assert!(!unknown.status.success(), "an unknown task is an error");
    let all = headwork(home.path(), &["comment", "list", "--all"]);
    assert!(stdout(&all).contains("please rename"), "{}", stdout(&all));
    assert!(
        stdout(&all).contains("not counting (unaddressed)"),
        "{}",
        stdout(&all)
    );
    assert!(
        !stdout(&still).contains("drive-by remark"),
        "an unaddressed comment is not listed without --all: {}",
        stdout(&still)
    );
    let no_note = headwork(home.path(), &["comment", "dismiss", &id.to_string()]);
    assert!(!no_note.status.success(), "a note is required");
    let dismissed = headwork(
        home.path(),
        &["comment", "dismiss", &id.to_string(), "--note", "deleted"],
    );
    assert!(dismissed.status.success(), "{}", stderr(&dismissed));
    assert!(
        stdout(&dismissed).contains("dismissed"),
        "{}",
        stdout(&dismissed)
    );
    let after = headwork(home.path(), &["comment", "list", "--json"]);
    assert!(
        stdout(&after).contains("dismissed (user)"),
        "{}",
        stdout(&after)
    );
    let store = headwork_store::Store::open(&home.path().join("state.db")).unwrap();
    let task = store.find_task("me-sim-sand").unwrap().unwrap();
    assert_eq!(
        store.unanswered_pr_comments(task.id).unwrap().len(),
        0,
        "the dismissed comment holds nothing"
    );
}

#[test]
fn restart_conflicts_with_close_and_fresh_needs_restart() {
    let home = home_with_fixture();
    let both = headwork(home.path(), &["desk", "--restart", "--close"]);
    assert!(!both.status.success(), "{}", stdout(&both));
    assert!(
        stderr(&both).contains("cannot be used with"),
        "{}",
        stderr(&both)
    );
    let fresh = headwork(home.path(), &["console", "--fresh"]);
    assert!(!fresh.status.success());
    assert!(stderr(&fresh).contains("--restart"), "{}", stderr(&fresh));
}

#[test]
fn restarting_or_closing_with_none_running_says_so() {
    let home = home_with_fixture();
    for args in [["desk", "--restart"], ["console", "--close"]] {
        let output = headwork(home.path(), &args);
        assert!(!output.status.success(), "{args:?}");
        assert!(
            stderr(&output).contains("runs"),
            "{args:?}: {}",
            stderr(&output)
        );
    }
}

#[test]
fn control_restart_is_a_command() {
    let home = home_with_fixture();
    let output = headwork(home.path(), &["control", "restart", "--help"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        stdout(&output).contains("headwork-control"),
        "{}",
        stdout(&output)
    );
}

#[test]
fn the_users_close_of_a_queued_standing_session_releases_and_closes_it() {
    let home = home_with_fixture();
    let config = headwork_core::Config::parse(&fixture("config.toml"), "config.toml").unwrap();
    let mut store = headwork_store::Store::open(&home.path().join("state.db")).unwrap();
    store.sync_projects(&config).unwrap();
    let task = store
        .create_task(
            &config,
            &headwork_store::NewTask {
                request: headwork_core::TaskRequest {
                    project: headwork_core::ProjectName::new("me-sim").unwrap(),
                    slug: headwork_core::Slug::new("workshop").unwrap(),
                    kind: "scene".to_owned(),
                    model: None,
                    effort: None,
                    in_main: false,
                    keep: true,
                    close: headwork_core::CloseMode::Confirm,
                    review: None,
                    decision: None,
                    merge: headwork_core::MergeMode::Ask,
                },
                brief_path: "briefs/me-sim-workshop.md".to_owned(),
                depends_on: None,
                permission_mode: headwork_core::PermissionMode::Auto,
                shape: headwork_core::TaskShape::Plain,
                holds: headwork_core::backlog::TaskHolds::default(),
            },
            headwork_core::Actor::User,
        )
        .unwrap();
    drop(store);
    let closed = headwork(home.path(), &["close", &task.name.to_string()]);
    assert!(
        closed.status.success(),
        "{} {}",
        stdout(&closed),
        stderr(&closed)
    );
    let store = headwork_store::Store::open(&home.path().join("state.db")).unwrap();
    let after = store.task(task.id).unwrap();
    assert_eq!(after.state, headwork_core::TaskState::Closed, "closed");
    assert!(!after.keep, "released");
    let cleared: Vec<_> = store
        .events(headwork_store::EventFilter {
            task: Some(task.id),
            limit: 100,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == headwork_store::EVENT_KEEP_CLEARED)
        .collect();
    assert_eq!(cleared.len(), 1, "one keep-cleared event");
    assert_eq!(cleared.first().unwrap().data["via"], "cli", "from the CLI");
    assert_eq!(
        cleared.first().unwrap().actor,
        headwork_core::Actor::User,
        "the user"
    );
}

#[test]
fn jobs_show_a_stopped_job_and_job_start_runs_it_by_id() {
    let home = home_with_fixture();
    assert!(headwork(home.path(), &["board"]).status.success());
    let mut store = headwork_store::Store::open(&home.path().join("state.db")).unwrap();
    let argv = vec!["git".to_owned(), "--version".to_owned()];
    let cwd = home.path().display().to_string();
    let log = home.path().join("job.log").display().to_string();
    let id = store
        .register_job(
            &headwork_store::NewJob {
                task_id: None,
                session_id: None,
                project: "me-sim",
                label: "train",
                park_policy: headwork_core::config::ParkPolicy::Rerun,
                argv: &argv,
                cwd: &cwd,
                pid: None,
                identity: None,
                checkpoint_path: None,
                gate: None,
                restart: true,
                log_path: &log,
            },
            headwork_core::Actor::User,
        )
        .unwrap();
    store
        .set_job_state(
            id,
            headwork_core::JobMove::Parked(headwork_core::ParkCause::Stopped),
            Some("stopped by its session"),
            headwork_core::Actor::User,
        )
        .unwrap();
    let listed = headwork(home.path(), &["jobs"]);
    assert!(
        stdout(&listed).contains("stopped on purpose, waiting for a start by hand"),
        "{}",
        stdout(&listed)
    );
    let started = headwork(home.path(), &["job", "start", &id.to_string()]);
    assert!(started.status.success(), "{}", stderr(&started));
    assert!(
        stdout(&started).contains("runs as process"),
        "{}",
        stdout(&started)
    );
    let row = store.job(id).unwrap().unwrap();
    assert_eq!(row.state, headwork_core::JobState::Running, "{row:?}");
    assert_eq!(row.park_cause, None, "{row:?}");
    let again = headwork(home.path(), &["job", "start", &id.to_string()]);
    assert!(!again.status.success());
    assert!(stderr(&again).contains("is running"), "{}", stderr(&again));
}

#[cfg(windows)]
#[test]
fn a_captured_job_start_returns_while_its_job_still_runs() {
    use std::sync::mpsc;
    use std::time::Duration;

    let home = home_with_fixture();
    assert!(headwork(home.path(), &["board"]).status.success());
    let mut store = headwork_store::Store::open(&home.path().join("state.db")).unwrap();
    let argv = ["ping", "-n", "120", "127.0.0.1"].map(str::to_owned);
    let cwd = home.path().display().to_string();
    let log = home.path().join("job.log").display().to_string();
    let id = store
        .register_job(
            &headwork_store::NewJob {
                task_id: None,
                session_id: None,
                project: "me-sim",
                label: "train",
                park_policy: headwork_core::config::ParkPolicy::Rerun,
                argv: &argv,
                cwd: &cwd,
                pid: None,
                identity: None,
                checkpoint_path: None,
                gate: None,
                restart: true,
                log_path: &log,
            },
            headwork_core::Actor::User,
        )
        .unwrap();
    store
        .set_job_state(
            id,
            headwork_core::JobMove::Parked(headwork_core::ParkCause::Stopped),
            Some("stopped by its session"),
            headwork_core::Actor::User,
        )
        .unwrap();

    let (sender, receiver) = mpsc::channel();
    let path = home.path().to_path_buf();
    std::thread::spawn(move || sender.send(headwork(&path, &["job", "start", &id.to_string()])));
    let started = receiver.recv_timeout(Duration::from_secs(30));
    let pid = store.job(id).unwrap().unwrap().pid.unwrap();
    let alive = headwork_adapters::proc::is_alive(pid).unwrap();
    headwork_adapters::proc::kill_tree(pid).unwrap();

    let started = started.unwrap();
    assert!(started.status.success(), "{}", stderr(&started));
    assert!(alive, "the job still ran when the output ended");
}
