//! Sandbox homes: `headwork dev init` in a temporary checkout, the commands that run over the home it makes, and the ones
//! refused because they act outside the store.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use headwork_adapters::runtime::{ENV_ROLE, ENV_SESSION};

/// A temporary git checkout to make sandbox homes in.
struct Checkout {
    dir: tempfile::TempDir,
}

impl Checkout {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let ran = Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(ran.status.success(), "git init");
        Self { dir }
    }

    fn root(&self) -> PathBuf {
        std::fs::canonicalize(self.dir.path()).unwrap()
    }

    fn command(&self, home: Option<&Path>, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_headwork"));
        command
            .current_dir(self.dir.path())
            .args(args)
            .env_remove(ENV_SESSION)
            .env_remove(ENV_ROLE)
            .env(
                "HEADWORK_CLAUDE_JSON",
                self.dir.path().join("outside.claude.json"),
            )
            .env(
                "HEADWORK_CLAUDE_DIR",
                self.dir.path().join("outside-claude"),
            );
        match home {
            Some(home) => command.env("HEADWORK_HOME", home),
            None => command.env("HEADWORK_HOME", self.dir.path().join("unused-home")),
        };
        command
    }

    fn run(&self, home: Option<&Path>, args: &[&str]) -> Output {
        self.command(home, args).output().unwrap()
    }

    fn init(&self, args: &[&str]) -> PathBuf {
        let mut all = vec!["dev", "init"];
        all.extend_from_slice(args);
        all.push("--json");
        let output = self.run(None, &all);
        assert!(output.status.success(), "dev init: {}", stderr(&output));
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        PathBuf::from(value["home"].as_str().unwrap())
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn dev_init_makes_a_seeded_home_under_the_checkouts_target() {
    let checkout = Checkout::new();
    let home = checkout.init(&["demo"]);
    assert_eq!(
        std::fs::canonicalize(&home).unwrap(),
        checkout
            .root()
            .join("target")
            .join("headwork-dev")
            .join("demo"),
        "the home lies under the checkout's target/headwork-dev"
    );
    for file in [
        "config.toml",
        "state.db",
        "projects/demo-app",
        "projects/demo-docs",
    ] {
        assert!(home.join(file).exists(), "{file} is made");
    }
    let text = checkout.run(None, &["dev", "init", "other"]);
    assert!(text.status.success(), "{}", stderr(&text));
    assert!(
        stdout(&text).contains("export HEADWORK_HOME=")
            && stdout(&text).contains("cargo run -p headwork -- board"),
        "the text names how to use the home: {}",
        stdout(&text)
    );
}

#[test]
fn the_store_commands_run_over_a_sandbox_home_and_show_the_demo_data() {
    let checkout = Checkout::new();
    let home = checkout.init(&["demo"]);
    let table: [(&[&str], &str); 6] = [
        (&["board"], "demo-app-search"),
        (&["status"], "demo-docs-getting-started"),
        (&["backlog", "list"], "Search across every page"),
        (
            &["backlog", "list", "--status", "blocked"],
            "Translate the guide",
        ),
        (
            &["digest"],
            "Should the login form remember the last user name?",
        ),
        (&["graph", "--json"], "demo-app-search-index"),
    ];
    for (args, shown) in table {
        let output = checkout.run(Some(&home), args);
        assert!(output.status.success(), "{args:?}: {}", stderr(&output));
        assert!(
            stdout(&output).contains(shown),
            "{args:?} shows {shown}: {}",
            stdout(&output)
        );
    }
    let graph: serde_json::Value =
        serde_json::from_slice(&checkout.run(Some(&home), &["graph", "--json"]).stdout).unwrap();
    assert!(
        graph["nodes"].as_array().unwrap().len() > 5,
        "the graph has the demo's nodes"
    );
    let review = checkout.run(Some(&home), &["review", "show", "1"]);
    assert!(
        stdout(&review).contains("2 finding(s)"),
        "{}",
        stdout(&review)
    );
}

#[test]
fn commands_that_act_outside_the_store_are_refused_over_a_sandbox_home() {
    let checkout = Checkout::new();
    let home = checkout.init(&["demo"]);
    let brief = checkout.dir.path().join("brief.md");
    std::fs::write(&brief, "a brief\n").unwrap();
    let brief = brief.display().to_string();
    let table: [&[&str]; 8] = [
        &["spawn", "demo-app", "new-thing", &brief],
        &["tick", "--install"],
        &["tick", "--uninstall"],
        &["mcp"],
        &["install", "--dir", "bin"],
        &["close", "demo-app-search"],
        &["backlog", "start", "5"],
        &["dash"],
    ];
    for args in table {
        let output = checkout.run(Some(&home), args);
        assert!(!output.status.success(), "{args:?} is refused");
        assert!(
            stderr(&output).contains("acts outside the store"),
            "{args:?}: {}",
            stderr(&output)
        );
    }
    let output = checkout.run(Some(&home), &["status", "--json"]);
    let lines: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        !lines.to_string().contains("new-thing"),
        "the refused spawn made no task"
    );
    assert!(
        !checkout.dir.path().join("bin").exists(),
        "the refused install wrote nothing"
    );
}

fn files_outside(root: &Path, home: &Path) -> Vec<PathBuf> {
    let home = std::fs::canonicalize(home).unwrap();
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(folder) = pending.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.starts_with(&home) || path.ends_with(".git") {
                continue;
            }
            if path.is_dir() {
                pending.push(path);
            } else {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

#[test]
fn tick_over_a_sandbox_home_runs_reports_and_writes_nothing_outside_the_home() {
    let checkout = Checkout::new();
    let home = checkout.init(&["demo"]);
    let before = files_outside(&checkout.root(), &home);
    let output = checkout.run(Some(&home), &["tick", "--json"]);
    assert!(output.status.success(), "tick: {}", stderr(&output));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(report["lines"].is_array(), "a report: {report}");
    assert_eq!(report["host_up"], true, "the fake host answers");
    assert!(
        report["usage"].is_null(),
        "no transcript was read: {report}"
    );
    assert_eq!(
        files_outside(&checkout.root(), &home),
        before,
        "nothing was written outside the home"
    );
    assert!(
        !checkout.dir.path().join("outside.claude.json").exists()
            && !checkout.dir.path().join("outside-claude").exists(),
        "Claude's own files stayed out of reach"
    );
}

#[test]
fn tick_over_a_sandbox_home_marks_a_session_with_the_test_process_pid_lost_and_signals_nothing() {
    let checkout = Checkout::new();
    let home = checkout.init(&["demo"]);
    let own = std::process::id();
    {
        let mut store = headwork_store::Store::open(&home.join("state.db")).unwrap();
        store
            .session_launched("demo-lead", own, own, "job")
            .unwrap();
    }
    let output = checkout.run(Some(&home), &["tick", "--json"]);
    assert!(output.status.success(), "tick: {}", stderr(&output));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let lost = report["lines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|line| line["rule"] == "pane-lost")
        .unwrap();
    assert_eq!(lost["task"], "demo-app-search", "{lost}");
    assert!(
        lost["detail"].as_str().unwrap().contains("launcher"),
        "lost because its launcher is gone: {lost}"
    );
    assert!(
        headwork_adapters::proc::is_alive(own).unwrap(),
        "the test process was not signalled"
    );
}

#[test]
fn a_recorded_orchestrator_session_gives_no_rights_over_a_sandbox_home() {
    let checkout = Checkout::new();
    let home = checkout.init(&["demo"]);
    let brief = checkout.dir.path().join("brief.md");
    std::fs::write(&brief, "a brief\n").unwrap();
    let spawn = checkout
        .command(
            Some(&home),
            &["spawn", "demo-app", "forged", &brief.display().to_string()],
        )
        .env(ENV_SESSION, "demo-orchestrator")
        .env(ENV_ROLE, "orchestrator")
        .output()
        .unwrap();
    assert!(!spawn.status.success(), "spawn stays refused");
    assert!(
        stderr(&spawn).contains("acts outside the store"),
        "{}",
        stderr(&spawn)
    );
    let add = checkout
        .command(
            Some(&home),
            &["backlog", "add", "demo-app", "Try a new idea"],
        )
        .env(ENV_SESSION, "no-such-session")
        .output()
        .unwrap();
    assert!(
        add.status.success(),
        "an unknown session acts as the user over a sandbox home: {}",
        stderr(&add)
    );
}

#[cfg(unix)]
#[test]
fn a_sandbox_path_that_links_to_another_home_is_refused() {
    let checkout = Checkout::new();
    checkout.init(&["demo"]);
    let other = tempfile::tempdir().unwrap();
    std::fs::write(other.path().join("config.toml"), "[machine]\n").unwrap();
    let link = checkout.root().join("target/headwork-dev/evil");
    std::os::unix::fs::symlink(other.path(), &link).unwrap();
    let output = checkout.run(Some(&link), &["board"]);
    assert!(!output.status.success(), "refused");
    assert!(
        stderr(&output).contains("which is not one"),
        "{}",
        stderr(&output)
    );
    assert!(
        !other.path().join("state.db").exists(),
        "nothing was opened in the other home"
    );
    let init = checkout.run(None, &["dev", "init", "evil", "--force"]);
    assert!(!init.status.success(), "dev init does not replace a link");
    assert!(
        other.path().join("config.toml").exists(),
        "the other home is untouched"
    );
}

#[cfg(unix)]
#[test]
fn a_sandbox_home_with_a_linked_file_inside_is_refused() {
    let checkout = Checkout::new();
    let other = tempfile::tempdir().unwrap();
    let real = other.path().join("state.db");
    std::fs::write(&real, "the user's store").unwrap();
    let symlinked = checkout.init(&["symlinked", "--empty"]);
    let store = symlinked.join("state.db");
    std::fs::remove_file(&store).unwrap();
    std::os::unix::fs::symlink(&real, &store).unwrap();
    let hard = checkout.init(&["hard", "--empty"]);
    let store = hard.join("state.db");
    std::fs::remove_file(&store).unwrap();
    std::fs::hard_link(&real, &store).unwrap();
    let nested = checkout.init(&["nested", "--empty"]);
    std::os::unix::fs::symlink(other.path(), nested.join("projects/demo-app/out")).unwrap();
    for (home, needle) in [
        (&symlinked, "symbolic link"),
        (&hard, "hard link"),
        (&nested, "symbolic link"),
    ] {
        let output = checkout.run(Some(home), &["backlog", "add", "demo-app", "x"]);
        assert!(!output.status.success(), "refused over {}", home.display());
        assert!(stderr(&output).contains(needle), "{}", stderr(&output));
    }
    assert_eq!(
        std::fs::read_to_string(&real).unwrap(),
        "the user's store",
        "the linked file is untouched"
    );
}

#[test]
fn dev_init_keeps_a_home_unless_forced_and_empty_leaves_the_store_bare() {
    let checkout = Checkout::new();
    let home = checkout.init(&["demo"]);
    let again = checkout.run(None, &["dev", "init", "demo"]);
    assert!(
        !again.status.success(),
        "a home that holds something is kept"
    );
    assert!(stderr(&again).contains("--force"), "{}", stderr(&again));
    assert_eq!(
        checkout.init(&["demo", "--force", "--empty"]),
        home,
        "forced, the same home"
    );
    let list = checkout.run(Some(&home), &["backlog", "list"]);
    assert!(
        stdout(&list).contains("no matching backlog items"),
        "{}",
        stdout(&list)
    );
    let bad = checkout.run(None, &["dev", "init", "Not_Kebab"]);
    assert!(
        !bad.status.success(),
        "a name that is not kebab-case is refused"
    );
}

#[test]
fn a_sandbox_project_outside_the_home_is_refused() {
    let checkout = Checkout::new();
    let home = checkout.init(&["demo"]);
    let outside = checkout.dir.path().join("real-project");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(
        home.join("config.toml"),
        format!(
            "[machine]\n\n[project.real]\nmain = \"{}\"\n",
            outside.display().to_string().replace('\\', "/")
        ),
    )
    .unwrap();
    let output = checkout.run(Some(&home), &["board"]);
    assert!(!output.status.success(), "refused");
    assert!(
        stderr(&output).contains("outside the sandbox home"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn a_sandbox_backlog_writes_its_file_inside_the_home_whatever_the_config_says() {
    let checkout = Checkout::new();
    let home = checkout.init(&["demo", "--empty"]);
    let elsewhere = checkout.dir.path().join("elsewhere.md");
    let config = format!(
        "{}\n[backlog]\nfile = \"{}\"\n",
        std::fs::read_to_string(home.join("config.toml")).unwrap(),
        elsewhere.display().to_string().replace('\\', "/")
    );
    std::fs::write(home.join("config.toml"), config).unwrap();
    let add = checkout.run(Some(&home), &["backlog", "add", "demo-app", "An idea"]);
    assert!(add.status.success(), "{}", stderr(&add));
    assert!(!elsewhere.exists(), "nothing written outside the home");
    assert!(
        home.join("backlog.md").is_file(),
        "the export went inside the home"
    );
}

fn serve(
    checkout: &Checkout,
    home: &Path,
    session: Option<&str>,
    role: Option<&str>,
    requests: &[serde_json::Value],
) -> Vec<serde_json::Value> {
    use std::io::Write as _;
    use std::process::Stdio;

    let mut command = checkout.command(Some(home), &["mcp", "--serve"]);
    if let Some(session) = session {
        command.env(ENV_SESSION, session);
    }
    if let Some(role) = role {
        command.env(ENV_ROLE, role);
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for request in requests {
        writeln!(input, "{request}").unwrap();
    }
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "mcp --serve: {}", stderr(&output));
    stdout(&output)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn rpc(id: u64, method: &str, params: serde_json::Value) -> serde_json::Value {
    let mut request = serde_json::json!({ "jsonrpc": "2.0", "id": id, "method": method });
    request["params"] = params;
    request
}

fn call(id: u64, tool: &str, arguments: serde_json::Value) -> serde_json::Value {
    let mut params = serde_json::json!({ "name": tool });
    params["arguments"] = arguments;
    rpc(id, "tools/call", params)
}

fn tool_names(response: &serde_json::Value) -> Vec<String> {
    response["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect()
}

fn answer_text(response: &serde_json::Value) -> String {
    response["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn mcp_serve_runs_the_store_tools_over_a_sandbox_home() {
    let checkout = Checkout::new();
    let home = checkout.init(&["demo"]);
    let answers = serve(
        &checkout,
        &home,
        Some("demo-orchestrator"),
        None,
        &[
            rpc(1, "initialize", serde_json::json!({})),
            rpc(2, "tools/list", serde_json::json!({})),
            call(3, "board", serde_json::json!({})),
            call(
                4,
                "backlog_add",
                serde_json::json!({ "project": "demo-app", "text": "Try the sandbox server" }),
            ),
            call(
                5,
                "spawn",
                serde_json::json!({ "project": "demo-app", "slug": "x", "brief": "b" }),
            ),
        ],
    );
    assert_eq!(answers.len(), 5, "{answers:?}");
    assert_eq!(answers[0]["result"]["serverInfo"]["name"], "headwork");
    let names = tool_names(&answers[1]);
    for tool in ["board", "backlog_add", "spawn"] {
        assert!(names.iter().any(|name| name == tool), "{tool} is listed");
    }
    assert_eq!(answers[2]["result"]["isError"], false, "{}", answers[2]);
    assert!(
        answer_text(&answers[2]).contains("demo-app-search"),
        "the board shows the demo data: {}",
        answer_text(&answers[2])
    );
    assert_eq!(answers[3]["result"]["isError"], false, "{}", answers[3]);
    assert_eq!(answers[4]["result"]["isError"], true, "spawn stays refused");
    assert!(
        answer_text(&answers[4]).contains("sandbox home"),
        "{}",
        answer_text(&answers[4])
    );
    let listed = checkout.run(Some(&home), &["backlog", "list"]);
    assert!(
        stdout(&listed).contains("Try the sandbox server"),
        "the tool wrote the sandbox store: {}",
        stdout(&listed)
    );
}

#[test]
fn mcp_tools_that_start_or_end_something_answer_with_the_sandbox_refusal() {
    let checkout = Checkout::new();
    let home = checkout.init(&["demo"]);
    let answers = serve(
        &checkout,
        &home,
        Some("demo-login"),
        None,
        &[
            call(
                1,
                "job_start",
                serde_json::json!({ "label": "build", "argv": ["echo", "hi"] }),
            ),
            call(2, "worktree_add", serde_json::json!({ "slug": "extra" })),
            call(
                3,
                "job_register",
                serde_json::json!({ "label": "build", "argv": ["echo", "hi"], "pid": 1 }),
            ),
            call(4, "job_status", serde_json::json!({})),
        ],
    );
    for answer in &answers[..3] {
        assert_eq!(answer["result"]["isError"], true, "{answer}");
        assert!(
            answer_text(answer).contains("acts outside the store")
                && answer_text(answer).contains("sandbox home"),
            "{}",
            answer_text(answer)
        );
    }
    assert_eq!(
        answers[3]["result"]["isError"], false,
        "job_status reads the store: {}",
        answers[3]
    );
    assert!(
        !home.join("jobs").exists()
            || std::fs::read_dir(home.join("jobs"))
                .unwrap()
                .next()
                .is_none(),
        "no job log was made"
    );
}

#[test]
fn a_seeded_session_gives_its_role_to_mcp_serve_over_a_sandbox_home_only() {
    let checkout = Checkout::new();
    let home = checkout.init(&["demo"]);
    let list = [rpc(1, "tools/list", serde_json::json!({}))];
    let orchestrator =
        tool_names(&serve(&checkout, &home, Some("demo-orchestrator"), None, &list)[0]);
    let worker = tool_names(&serve(&checkout, &home, Some("demo-login"), None, &list)[0]);
    assert!(
        orchestrator.contains(&"backlog_add".to_owned()),
        "{orchestrator:?}"
    );
    assert!(
        !orchestrator.contains(&"done".to_owned()),
        "{orchestrator:?}"
    );
    assert!(worker.contains(&"done".to_owned()), "{worker:?}");
    assert!(!worker.contains(&"backlog_add".to_owned()), "{worker:?}");
    let forged = tool_names(
        &serve(
            &checkout,
            &home,
            Some("demo-login"),
            Some("orchestrator"),
            &list,
        )[0],
    );
    assert_eq!(forged, worker, "HEADWORK_ROLE is never read");
    let unmanaged = tool_names(&serve(&checkout, &home, None, None, &list)[0]);
    assert!(unmanaged.is_empty(), "no session, no tools: {unmanaged:?}");
    let unknown = tool_names(&serve(&checkout, &home, Some("no-such-session"), None, &list)[0]);
    assert!(
        unknown.is_empty(),
        "an unknown session sees no tools: {unknown:?}"
    );

    let report = serve(
        &checkout,
        &home,
        Some("demo-login"),
        None,
        &[call(
            1,
            "report",
            serde_json::json!({ "status": "progress", "summary": "trying it" }),
        )],
    );
    assert_eq!(report[0]["result"]["isError"], false, "{}", report[0]);

    let add = checkout
        .command(
            Some(&home),
            &["backlog", "add", "demo-app", "Through the CLI"],
        )
        .env(ENV_SESSION, "demo-login")
        .output()
        .unwrap();
    assert!(
        add.status.success(),
        "every other command keeps the user as the actor over a sandbox home: {}",
        stderr(&add)
    );
}

#[test]
fn every_refused_mcp_tool_answers_with_the_sandbox_refusal_and_the_done_check_does_not_run() {
    let checkout = Checkout::new();
    let home = checkout.init(&["demo"]);
    let calls = |names: &[&str]| -> Vec<serde_json::Value> {
        names
            .iter()
            .enumerate()
            .map(|(at, name)| call(u64::try_from(at).unwrap() + 1, name, serde_json::json!({})))
            .collect()
    };
    let cases: [(&str, &[&str]); 3] = [
        (
            "demo-orchestrator",
            &[
                "spawn",
                "drop",
                "close",
                "answer",
                "queue",
                "clean",
                "reap",
                "update",
                "config_sync",
                "migrate_list",
                "migrate_mark",
                "park",
                "resume",
                "backlog_start",
                "backlog_analyze",
                "backlog_unblock",
                "backlog_retry",
                "backlog_integrate",
            ],
        ),
        (
            "demo-login",
            &[
                "job_register",
                "job_start",
                "job_stop",
                "job_forget",
                "worktree_add",
                "item_unblock",
            ],
        ),
        (
            "demo-lead",
            &["part_spawn", "part_drop", "review_start", "review_resolve"],
        ),
    ];
    for (session, names) in cases {
        let answers = serve(&checkout, &home, Some(session), None, &calls(names));
        assert_eq!(answers.len(), names.len(), "{session}");
        for (name, answer) in names.iter().zip(&answers) {
            assert_eq!(answer["result"]["isError"], true, "{name}: {answer}");
            assert!(
                answer_text(answer).contains("sandbox home"),
                "{name}: {}",
                answer_text(answer)
            );
        }
    }
    let config = home.join("config.toml");
    let mut text = std::fs::read_to_string(&config).unwrap();
    text.push_str("\n[project.demo-docs.done_check]\nkinds = [\"task\"]\ncommand = [\"definitely-not-a-program\"]\n");
    std::fs::write(&config, text).unwrap();
    let done = serve(
        &checkout,
        &home,
        Some("demo-guide"),
        None,
        &[call(1, "done", serde_json::json!({ "scenes": ["s1"] }))],
    );
    assert_eq!(done[0]["result"]["isError"], true, "{}", done[0]);
    assert!(
        answer_text(&done[0]).contains("the done check")
            && answer_text(&done[0]).contains("sandbox home"),
        "{}",
        answer_text(&done[0])
    );
}
