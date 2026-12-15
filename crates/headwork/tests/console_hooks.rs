//! The console's hooks in-process: its scope in enforced mode, the config copy kept before an edit, and the rules it
//! is given at session start.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;

use headwork::home::Home;
use headwork::ops::hook::{
    CONSOLE_CONFIG_BACKUP, GitProbe, HookEnv, HookEvent, HookReply, run_hook,
};
use headwork::ops::waiting::FakeSlots;
use headwork_adapters::git::FakeGit;
use headwork_adapters::host::fake::FakeHost;
use headwork_core::{Actor, Config, Role};
use headwork_store::{EventFilter, NewSession, Store};
use serde_json::{Value, json};

mod common;

const EXE: &str = "S:/bin/headwork.exe";
const SESSION: &str = "console-1";
const OLD_CONFIG: &str = "old = 1\n";

#[derive(Debug)]
struct NoGit;

impl GitProbe for NoGit {
    fn branch(&self, _dir: &str) -> Option<String> {
        Some("master".to_owned())
    }

    fn remotes(&self, _dir: &str) -> Vec<(String, String)> {
        Vec::new()
    }

    fn pr_merged(&self, _url: &str) -> Result<bool, String> {
        Ok(false)
    }
}

struct World {
    home: Home,
    config: Config,
    store: Store,
    host: FakeHost,
    slots: FakeSlots,
    /// Declared last so it drops last: the folder cannot be removed while the fields above still hold files open.
    dir: common::TestDir,
}

fn world() -> World {
    let dir = common::tempdir();
    let main = dir.path().join("demo");
    std::fs::create_dir(&main).unwrap();
    let main_text = main.display().to_string().replace('\\', "/");
    let text = format!(
        "[machine]\nhost = \"wmux\"\n\n[hooks]\nplugin_dir = \"S:/plugin\"\npush_settle_ms = 0\nmcp_probe = false\n\
         \n[project.demo]\nmain = \"{main_text}\"\n\
         worktree_new = \"builtin\"\nworktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\n\
         deliver = \"scripts/ship.sh\"\nmerge = \"deliver\"\nallowed_repos = [\"Ivan091/demo\"]\n"
    );
    let config = Config::parse_tuned(&text, "test").unwrap();
    let home = Home::at(Some(dir.path().join("home")))
        .unwrap()
        .with_claude_json(dir.path().join(".claude.json"))
        .with_claude_dir(dir.path().join(".claude"));
    std::fs::create_dir_all(home.root()).unwrap();
    std::fs::write(home.config_path(), OLD_CONFIG).unwrap();
    let mut store = home.open_store().unwrap();
    store.sync_projects(&config).unwrap();
    store
        .record_session(
            &NewSession {
                id: SESSION.to_owned(),
                task_id: None,
                role: Role::Console,
                rc_name: "console".to_owned(),
                host: "wmux".to_owned(),
                host_workspace: None,
                host_surface: None,
            },
            Actor::User,
        )
        .unwrap();
    World {
        dir,
        home,
        config,
        store,
        host: FakeHost::new(),
        slots: FakeSlots::hook_of_claude(false),
    }
}

impl World {
    fn hook(&mut self, event: HookEvent, input: &Value) -> HookReply {
        let temp = self.dir.path().join("temp");
        let env = HookEnv {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            git: &NoGit,
            prs: &FakeGit::new(),
            exe: Path::new(EXE),
            temp: &temp,
            slots: &self.slots,
        };
        run_hook(&mut self.store, &env, event, SESSION, input).unwrap()
    }

    fn cwd(&self) -> String {
        self.home.root().join("console").display().to_string()
    }

    fn pre(&mut self, tool: &str, tool_input: &Value) -> HookReply {
        let cwd = self.cwd();
        let input = json!({ "tool_name": tool, "tool_input": tool_input, "cwd": cwd });
        self.hook(HookEvent::PreToolUse, &input)
    }

    fn bash(&mut self, command: &str) -> HookReply {
        self.pre("Bash", &json!({ "command": command }))
    }

    fn rules(&self) -> Vec<String> {
        self.store
            .events(EventFilter {
                task: None,
                limit: 200,
            })
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == "deny" || event.kind == "would-deny")
            .map(|event| event.data["rule"].as_str().unwrap_or_default().to_owned())
            .collect()
    }
}

#[test]
fn the_console_may_not_edit_a_project_file() {
    let mut w = world();
    let file = w.dir.path().join("demo").join("src.rs");
    let reply = w.pre(
        "Edit",
        &json!({ "file_path": file.display().to_string(), "old_string": "a", "new_string": "b" }),
    );
    assert_eq!(reply.exit, 2, "{reply:?}");
    assert_eq!(w.rules(), ["console-edit"]);
}

#[test]
fn an_edit_of_config_toml_is_allowed_and_keeps_a_copy_of_the_old_file() {
    let mut w = world();
    let config = w.home.config_path();
    assert!(
        !config.with_file_name(CONSOLE_CONFIG_BACKUP).exists(),
        "no copy yet"
    );
    let reply = w.pre(
        "Edit",
        &json!({ "file_path": config.display().to_string(), "old_string": "old = 1", "new_string": "old = 2" }),
    );
    assert_eq!(reply.exit, 0, "{reply:?}");
    let backup = config.with_file_name(CONSOLE_CONFIG_BACKUP);
    assert_eq!(std::fs::read_to_string(backup).unwrap(), OLD_CONFIG);
    assert!(w.rules().is_empty(), "{:?}", w.rules());
}

#[test]
fn a_write_to_the_scratchpad_is_allowed_and_keeps_no_copy() {
    let mut w = world();
    let note = w.dir.path().join("temp").join("note.md");
    let reply = w.pre(
        "Write",
        &json!({ "file_path": note.display().to_string(), "content": "x" }),
    );
    assert_eq!(reply.exit, 0, "{reply:?}");
    assert!(
        !w.home
            .config_path()
            .with_file_name(CONSOLE_CONFIG_BACKUP)
            .exists(),
        "only config.toml is copied"
    );
}

#[test]
fn builds_git_writes_and_admin_commands_are_denied_by_their_rules() {
    let mut w = world();
    for (command, rule) in [
        ("cargo build", "console-build"),
        ("git commit -m x", "console-git"),
        ("headwork spawn demo x brief", "console-admin"),
        ("scripts/ship.sh", "console-delivery"),
    ] {
        let reply = w.bash(command);
        assert_eq!(reply.exit, 2, "{command}: {reply:?}");
        assert_eq!(
            w.rules().last().map(String::as_str),
            Some(rule),
            "{command}"
        );
    }
}

#[test]
fn reading_commands_are_allowed() {
    let mut w = world();
    for command in ["headwork board", "git log --oneline", "headwork log", "ls"] {
        let reply = w.bash(command);
        assert_eq!(reply.exit, 0, "{command}: {reply:?}");
    }
    assert!(w.rules().is_empty(), "{:?}", w.rules());
}

#[test]
fn the_console_may_end_a_turn_with_a_plain_question() {
    let mut w = world();
    let reply = w.hook(
        HookEvent::Stop,
        &json!({ "last_assistant_message": "Which project should I look at?" }),
    );
    assert_eq!(reply.exit, 0, "{reply:?}");
    assert!(w.rules().is_empty(), "{:?}", w.rules());
}

#[test]
fn session_start_injects_the_console_rules_and_no_worker_rules() {
    let mut w = world();
    let reply = w.hook(
        HookEvent::SessionStart,
        &json!({ "session_id": SESSION, "source": "startup" }),
    );
    assert_eq!(reply.exit, 0, "{reply:?}");
    let body: Value = serde_json::from_str(reply.stdout.as_deref().unwrap()).unwrap();
    let text = body["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(text.contains("rules for the console"), "{text}");
    assert!(!text.contains("worker session"), "{text}");
}

#[test]
fn clear_gives_the_console_a_fresh_conversation_in_the_same_row_tab_and_name() {
    let mut w = world();
    w.store
        .set_session_surface(SESSION, "surf-1", Actor::User)
        .unwrap();
    let next = "99999999-2222-4333-8444-555555555555";
    w.hook(
        HookEvent::SessionEnd,
        &json!({ "session_id": SESSION, "reason": "clear" }),
    );
    let reply = w.hook(
        HookEvent::SessionStart,
        &json!({ "session_id": next, "source": "clear" }),
    );
    assert_eq!(reply.exit, 0, "{reply:?}");
    let body: Value = serde_json::from_str(reply.stdout.as_deref().unwrap()).unwrap();
    let text = body["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(
        text.contains("rules for the console"),
        "the rules come again: {text}"
    );
    let (row, _) = w.store.session(SESSION).unwrap().unwrap();
    assert_ne!(row.state, headwork_core::SessionState::Ended, "still live");
    assert_eq!(row.rc_name, "console", "same name");
    assert_eq!(row.host_surface.as_deref(), Some("surf-1"), "same tab");
    let hooked = w.store.hook_session(SESSION).unwrap().unwrap();
    assert_eq!(hooked.conversation_id.as_deref(), Some(next), "adopted");
}
