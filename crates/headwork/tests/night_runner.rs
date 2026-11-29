//! The night runner (the night list decision in `docs/decisions`) against a temporary home, the fake host and an in-process
//! store: a pump starts the flagged, analyzed items only while night is on, up to `[night] max_running`, and a start that
//! fails clears the flag.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;
use std::process::Command;

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::spawn::{Pumped, pump};
use headwork_adapters::host::fake::FakeHost;
use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogOwner, BacklogStatus, ItemKind, Target,
};
use headwork_core::night::NightSwitch;
use headwork_core::{Actor, Config, MachineMode};
use headwork_store::{BacklogEdit, ItemPlan, ItemShape, Store};

const EXE: &str = "S:/bin/headwork.exe";

struct World {
    _dir: tempfile::TempDir,
    home: Home,
    config: Config,
    store: Store,
    host: FakeHost,
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
        .status;
    assert!(status.success(), "git {args:?}");
}

fn world(night: &str) -> World {
    let dir = tempfile::tempdir().unwrap();
    let dir_text = dir.path().display().to_string().replace('\\', "/");
    let main = dir.path().join("demo");
    std::fs::create_dir(&main).unwrap();
    git(&main, &["init", "-q", "-b", "master"]);
    git(&main, &["commit", "-q", "--allow-empty", "-m", "init"]);
    let origin = dir.path().join("origin.git");
    std::fs::create_dir(&origin).unwrap();
    git(&origin, &["init", "-q", "--bare", "-b", "master"]);
    let origin_text = origin.display().to_string().replace('\\', "/");
    git(&main, &["remote", "add", "origin", &origin_text]);
    git(&main, &["push", "-q", "origin", "master"]);
    git(&main, &["fetch", "-q", "origin"]);
    let main_text = main.display().to_string().replace('\\', "/");
    let text = format!(
        "[machine]\nhost = \"wmux\"\n\n[hooks]\nbrief_writable = [\"{dir_text}/notes\"]\n\n\
         [epics]\nintegration = false\n\n[project.demo]\nmain = \"{main_text}\"\n\
         worktree_new = \"builtin\"\nworktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\n\
         deliver = \"pr\"\nmerge = \"deliver\"\nallowed_repos = [\"acme/demo\"]\n\n{night}"
    );
    let config = Config::parse(&text, "test").unwrap();
    let home = Home::at(Some(dir.path().join("home")))
        .unwrap()
        .with_claude_json(dir.path().join(".claude.json"))
        .with_claude_dir(dir.path().join(".claude"));
    let mut store = home.open_store().unwrap();
    store.sync_projects(&config).unwrap();
    World {
        _dir: dir,
        home,
        config,
        store,
        host: FakeHost::new(),
    }
}

fn draft(text: &str) -> BacklogDraft {
    BacklogDraft {
        project: "demo".to_owned(),
        section: None,
        text: text.to_owned(),
        notes: Vec::new(),
        status: BacklogStatus::Backlog,
        owner: BacklogOwner::Agent,
        added: None,
        not_before: None,
        due: None,
        done_on: None,
        done_note: None,
    }
}

impl World {
    fn pump(&mut self) -> Vec<Pumped> {
        let env = Env {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            exe: Path::new(EXE),
            actor: Actor::Tick,
        };
        pump(&mut self.store, &env).unwrap()
    }

    fn flagged(&mut self, text: &str, analyzed: bool) -> i64 {
        let id = self
            .store
            .add_backlog_item_shaped(
                &draft(text),
                Actor::Orchestrator,
                BacklogActor::Orchestrator,
                None,
                &ItemShape::default(),
            )
            .unwrap()
            .id;
        if analyzed {
            self.store
                .append_event(
                    Actor::Worker,
                    None,
                    None,
                    "backlog-moved",
                    &serde_json::json!({ "item": id, "kind": "analysis" }),
                )
                .unwrap();
        }
        self.set_flag(id, true);
        id
    }

    fn set_flag(&mut self, id: i64, on: bool) {
        self.store
            .edit_backlog_item(
                id,
                &BacklogEdit {
                    night_ok: Some(on),
                    ..BacklogEdit::default()
                },
                Actor::User,
            )
            .unwrap();
    }

    fn status(&self, id: i64) -> BacklogStatus {
        self.store.backlog_item(id).unwrap().draft.status
    }

    fn events(&self, kind: &str) -> Vec<serde_json::Value> {
        self.store
            .events(headwork_store::EventFilter {
                task: None,
                limit: 1000,
            })
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == kind)
            .map(|event| event.data)
            .collect()
    }
}

const WINDOW_OFF: &str = "[night]\nfrom_hour = 3\nuntil_hour = 3\nmax_running = 2\n";

#[test]
fn a_flagged_analyzed_item_starts_while_the_switch_is_on_and_not_while_it_is_off() {
    let mut w = world(WINDOW_OFF);
    let id = w.flagged("Night work", true);
    assert!(w.pump().is_empty(), "the window is off");
    assert_eq!(w.status(id), BacklogStatus::Backlog);
    w.store.set_night_switch(NightSwitch::Off, 7).unwrap();
    assert!(w.pump().is_empty(), "the switch holds night off");
    assert_eq!(w.status(id), BacklogStatus::Backlog);
    w.store.set_night_switch(NightSwitch::On, 7).unwrap();
    let lines = w.pump();
    assert_eq!(lines.len(), 1, "{lines:?}");
    let item = w.store.backlog_item(id).unwrap();
    assert_eq!(item.draft.status, BacklogStatus::InProgress);
    assert!(item.task.is_some(), "linked to its task");
    assert!(item.night_ok, "a start keeps the flag");
    let started = w.events("night-started");
    assert_eq!(started.len(), 1, "{started:?}");
    assert_eq!(started[0]["item"], serde_json::json!(id));
    assert!(started[0]["task"].is_string(), "{started:?}");
}

#[test]
fn an_unflagged_or_unanalyzed_item_is_left_alone() {
    let mut w = world(WINDOW_OFF);
    w.store.set_night_switch(NightSwitch::On, 7).unwrap();
    let raw = w.flagged("Never analyzed", false);
    let plain = w.flagged("Not flagged", true);
    w.set_flag(plain, false);
    assert!(w.pump().is_empty(), "nothing is ready");
    assert_eq!(w.status(raw), BacklogStatus::Backlog);
    assert_eq!(w.status(plain), BacklogStatus::Backlog);
    assert!(w.events("night-started").is_empty(), "nothing started");
}

#[test]
fn the_runner_waits_while_the_machine_is_not_normal() {
    let mut w = world(WINDOW_OFF);
    w.store.set_night_switch(NightSwitch::On, 7).unwrap();
    let id = w.flagged("Held", true);
    w.store
        .set_machine_mode(MachineMode::Parking, Actor::User)
        .unwrap();
    w.pump();
    assert_eq!(w.status(id), BacklogStatus::Backlog);
}

#[test]
fn max_running_bounds_the_flagged_items_in_progress_and_a_done_one_frees_a_slot() {
    let mut w = world(WINDOW_OFF);
    w.store.set_night_switch(NightSwitch::On, 7).unwrap();
    let ids: Vec<i64> = (1..=3)
        .map(|n| w.flagged(&format!("Night item {n}"), true))
        .collect();
    w.pump();
    assert_eq!(w.store.night_running().unwrap(), 2);
    assert_eq!(w.status(ids[0]), BacklogStatus::InProgress);
    assert_eq!(w.status(ids[1]), BacklogStatus::InProgress);
    assert_eq!(w.status(ids[2]), BacklogStatus::Backlog);
    w.pump();
    assert_eq!(w.status(ids[2]), BacklogStatus::Backlog, "no room yet");
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::User,
    };
    headwork::ops::backlog::move_item(
        &mut w.store,
        &env,
        None,
        ids[0],
        Target::Cancelled,
        Some("done for the test"),
    )
    .unwrap();
    w.pump();
    assert_eq!(w.status(ids[2]), BacklogStatus::InProgress);
    assert_eq!(w.events("night-started").len(), 3);
}

#[test]
fn a_start_that_fails_clears_the_flag_and_logs_why() {
    let mut w = world(WINDOW_OFF);
    w.store.set_night_switch(NightSwitch::On, 7).unwrap();
    let id = w.flagged("Broken plan", true);
    w.store
        .edit_backlog_item(
            id,
            &BacklogEdit {
                plan: ItemPlan {
                    model: Some("no-such-model".to_owned()),
                    ..ItemPlan::default()
                },
                ..BacklogEdit::default()
            },
            Actor::User,
        )
        .unwrap();
    w.pump();
    let item = w.store.backlog_item(id).unwrap();
    assert!(!item.night_ok, "the flag is cleared");
    let failed = w.events("night-start-failed");
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(failed[0]["item"], serde_json::json!(id));
    assert!(
        failed[0]["error"]
            .as_str()
            .is_some_and(|error| !error.is_empty() && error.chars().count() <= 300),
        "{failed:?}"
    );
    w.pump();
    assert_eq!(w.events("night-start-failed").len(), 1, "tried once");
    assert_eq!(item.kind, ItemKind::Item);
}
