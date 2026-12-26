//! The desk's hooks in-process: its scope in enforced mode, the config copy kept before an edit, and the rules it is
//! given at session start.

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
const SESSION: &str = "desk-1";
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
        "[machine]\n\n[hooks]\npush_settle_ms = 0\n\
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
                role: Role::Desk,
                rc_name: "desk".to_owned(),
                host: "zellij".to_owned(),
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
        self.home.root().join("desk").display().to_string()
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

impl World {
    fn project_file(&self, name: &str) -> String {
        self.dir
            .path()
            .join("demo")
            .join(name)
            .display()
            .to_string()
    }
}

#[test]
fn the_desk_may_not_edit_a_project_file_or_headworks_store() {
    let mut w = world();
    let file = w.project_file("src.rs");
    let reply = w.pre(
        "Edit",
        &json!({ "file_path": file, "old_string": "a", "new_string": "b" }),
    );
    assert_eq!(reply.exit, 2, "{reply:?}");
    assert_eq!(w.rules(), ["desk-edit"]);
    let store = w.home.root().join("state.db").display().to_string();
    let reply = w.pre("Write", &json!({ "file_path": store, "content": "x" }));
    assert_eq!(reply.exit, 2, "{reply:?}");
    assert_eq!(w.rules(), ["desk-edit", "desk-edit"]);
}

#[test]
fn the_desk_may_edit_files_outside_the_projects_and_config_toml_with_a_copy_kept() {
    let mut w = world();
    let config = w.home.config_path();
    let reply = w.pre(
        "Edit",
        &json!({ "file_path": config.display().to_string(), "old_string": "old = 1", "new_string": "old = 2" }),
    );
    assert_eq!(reply.exit, 0, "{reply:?}");
    let backup = config.with_file_name(CONSOLE_CONFIG_BACKUP);
    assert_eq!(std::fs::read_to_string(backup).unwrap(), OLD_CONFIG);
    for place in [
        w.dir.path().join("temp").join("note.md"),
        w.dir.path().join("elsewhere.md"),
    ] {
        let reply = w.pre(
            "Write",
            &json!({ "file_path": place.display().to_string(), "content": "x" }),
        );
        assert_eq!(reply.exit, 0, "{place:?}: {reply:?}");
    }
    assert!(w.rules().is_empty(), "{:?}", w.rules());
}

#[test]
fn builds_git_writes_delivery_and_admin_commands_are_denied_in_a_project_by_their_rules() {
    let mut w = world();
    let main = w
        .dir
        .path()
        .join("demo")
        .display()
        .to_string()
        .replace('\\', "/");
    for (command, rule) in [
        (format!("cd {main} && cargo build"), "desk-build"),
        (format!("cd {main} && git commit -m x"), "desk-git"),
        ("headwork spawn demo x brief".to_owned(), "desk-admin"),
        ("headwork park".to_owned(), "desk-admin"),
        ("scripts/ship.sh".to_owned(), "desk-delivery"),
    ] {
        let reply = w.bash(&command);
        assert_eq!(reply.exit, 2, "{command}: {reply:?}");
        assert_eq!(
            w.rules().last().map(String::as_str),
            Some(rule),
            "{command}"
        );
    }
}

#[test]
fn machine_commands_run_only_while_the_newest_prompt_is_the_users() {
    let mut w = world();
    let main = w.project_file("").replace('\\', "/");
    let main = main.trim_end_matches('/');
    let commands = [
        (format!("git -C {main} pull --ff-only"), "desk-git"),
        (format!("cd {main} && git pull --ff-only"), "desk-git"),
        (
            "headwork migrate apply demo/x --from 1 --confirmed".to_owned(),
            "desk-admin",
        ),
        (
            "headwork migrate mark demo/x applied --reason done".to_owned(),
            "desk-admin",
        ),
    ];
    let prompts = [
        (None, false),
        (Some("apply the migrations as well"), true),
        (
            Some("<task-notification><status>completed</status></task-notification>"),
            false,
        ),
        (Some("pull claude-config"), true),
        (
            Some(
                "<cross-session-message from=\"s\" from-name=\"demo-x\">pull</cross-session-message>",
            ),
            false,
        ),
    ];
    for (prompt, allowed) in prompts {
        if let Some(prompt) = prompt {
            w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": prompt }));
        }
        for (command, rule) in &commands {
            let before = w.rules().len();
            let reply = w.bash(command);
            assert_eq!(reply.exit == 0, allowed, "{prompt:?} {command}: {reply:?}");
            assert_eq!(w.rules().len() == before, allowed, "{prompt:?} {command}");
            if !allowed {
                assert_eq!(
                    w.rules().last().map(String::as_str),
                    Some(*rule),
                    "{command}"
                );
            }
        }
    }
}

#[test]
fn a_typed_prompt_does_not_open_a_pull_in_a_recorded_worktree() {
    let mut w = world();
    let worktree = w.dir.path().join("demo-sand");
    let folder = worktree.display().to_string().replace('\\', "/");
    let task = w
        .store
        .create_task(
            &w.config,
            &headwork_store::NewTask {
                loop_spec: None,
                request: headwork_core::TaskRequest {
                    project: headwork_core::ProjectName::new("demo").unwrap(),
                    slug: headwork_core::Slug::new("sand").unwrap(),
                    kind: "work".to_owned(),
                    model: None,
                    effort: None,
                    in_main: false,
                    keep: false,
                    close: headwork_core::CloseMode::Silent,
                    review: None,
                    decision: None,
                    merge: headwork_core::MergeMode::Ask,
                },
                brief_path: "briefs/demo-sand.md".to_owned(),
                depends_on: None,
                permission_mode: headwork_core::PermissionMode::Auto,
                shape: headwork_core::TaskShape::Plain,
                holds: headwork_core::backlog::TaskHolds::default(),
            },
            Actor::User,
        )
        .unwrap();
    w.store
        .record_worktree(task.id, &folder, "sand", Actor::User)
        .unwrap();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "pull it" }));
    let reply = w.bash(&format!("git -C {folder} pull --ff-only"));
    assert_eq!(reply.exit, 2, "{reply:?}");
    assert_eq!(w.rules(), ["desk-git"]);
}

#[test]
fn reads_and_machine_commands_are_allowed() {
    let mut w = world();
    let main = w
        .dir
        .path()
        .join("demo")
        .display()
        .to_string()
        .replace('\\', "/");
    for command in [
        "headwork board".to_owned(),
        "headwork log".to_owned(),
        "ls".to_owned(),
        format!("cd {main} && git log --oneline"),
        "cargo --version".to_owned(),
    ] {
        let reply = w.bash(&command);
        assert_eq!(reply.exit, 0, "{command}: {reply:?}");
    }
    assert!(w.rules().is_empty(), "{:?}", w.rules());
}

#[test]
fn the_desk_may_not_end_a_turn_with_a_plain_question() {
    let mut w = world();
    let reply = w.hook(
        HookEvent::Stop,
        &json!({ "last_assistant_message": "Which project should I look at?" }),
    );
    assert_eq!(reply.exit, 2, "{reply:?}");
    assert_eq!(w.rules(), ["stop-plain-question"]);
}

#[test]
fn session_start_injects_the_desk_rules_and_no_worker_or_console_rules() {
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
    assert!(text.contains("rules for the desk"), "{text}");
    assert!(text.contains("desk-edit"), "{text}");
    assert!(!text.contains("worker session"), "{text}");
    assert!(!text.contains("rules for the console"), "{text}");
    assert!(!text.contains("{exe}"), "{text}");
}

#[test]
fn clear_gives_the_desk_a_fresh_conversation_in_the_same_row_tab_and_name() {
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
        text.contains("rules for the desk"),
        "the rules come again: {text}"
    );
    let (row, _) = w.store.session(SESSION).unwrap().unwrap();
    assert_ne!(row.state, headwork_core::SessionState::Ended, "still live");
    assert_eq!(row.rc_name, "desk", "same name");
    assert_eq!(row.host_surface.as_deref(), Some("surf-1"), "same tab");
    let hooked = w.store.hook_session(SESSION).unwrap().unwrap();
    assert_eq!(hooked.conversation_id.as_deref(), Some(next), "adopted");
}
