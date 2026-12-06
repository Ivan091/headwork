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
    let table: [&[&str]; 7] = [
        &["spawn", "demo-app", "new-thing", &brief],
        &["tick"],
        &["mcp", "--serve"],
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
