//! The night runner (the night list decision in `docs/decisions`) against a temporary home, the fake host and an in-process
//! store: a pump starts the flagged, analyzed items only while night is on (the window or the switch), as headwork, up to
//! `[night] max_running` and `[watch] many_sessions`, each after a claim; a start that fails after its claim (a plan that
//! does not parse included) blocks the item `task_lost` and keeps the flag, a task started without its link counts as
//! started, and a claim no task took is linked to the live task named for it or blocked by a later pass.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;
use std::process::Command;

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::spawn::{Pumped, pump};
use headwork_adapters::host::fake::FakeHost;
use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogOwner, BacklogStatus, BlockReason, ItemKind, MoveVia, Target,
};
use headwork_core::night::NightSwitch;
use headwork_core::{Actor, Config, MachineMode};
use headwork_store::{BacklogEdit, BacklogMove, ItemPlan, ItemShape, NightClaim, Store};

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
    world_with(night, true)
}

fn world_with(night: &str, plan_folder: bool) -> World {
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
    let hooks = if plan_folder {
        format!("[hooks]\nbrief_writable = [\"{dir_text}/notes\"]\n\n")
    } else {
        String::new()
    };
    let text = format!(
        "[machine]\nhost = \"wmux\"\n\n{hooks}\
         [epics]\nintegration = false\n\n[project.demo]\nmain = \"{main_text}\"\n\
         worktree_new = \"builtin\"\nworktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\n\
         deliver = \"pr\"\nmerge = \"deliver\"\nallowed_repos = [\"acme/demo\"]\n\n{night}"
    );
    let config = Config::parse_tuned(&text, "test").unwrap();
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
        self.pump_as(Actor::Tick)
    }

    fn pump_as(&mut self, actor: Actor) -> Vec<Pumped> {
        let env = Env {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            exe: Path::new(EXE),
            actor,
        };
        pump(
            &mut self.store,
            &env,
            &headwork_adapters::git::FakeGit::new(),
        )
        .unwrap()
    }

    fn flagged(&mut self, text: &str, analyzed: bool) -> i64 {
        self.add(&draft(text), ItemKind::Item, analyzed)
    }

    fn add(&mut self, draft: &BacklogDraft, kind: ItemKind, analyzed: bool) -> i64 {
        let id = self
            .store
            .add_backlog_item_shaped(
                draft,
                Actor::Orchestrator,
                BacklogActor::Orchestrator,
                None,
                &ItemShape {
                    kind: Some(kind),
                    ..ItemShape::default()
                },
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

    /// Puts item `id` where an analyzer leaves it: in progress, then blocked `decision` by a move of kind `analysis`.
    fn in_review(&mut self, id: i64) {
        self.store
            .move_backlog_item(
                id,
                &BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
                    .with_via(MoveVia::Spawn),
            )
            .unwrap();
        self.store
            .move_backlog_item(
                id,
                &BacklogMove::new(
                    Target::Blocked {
                        reason: BlockReason::Decision,
                        note: Some("analysis ready".to_owned()),
                    },
                    BacklogActor::User,
                    Actor::User,
                    true,
                ),
            )
            .unwrap();
        self.store
            .append_event(
                Actor::Worker,
                None,
                None,
                "backlog-moved",
                &serde_json::json!({ "item": id, "to": "blocked", "kind": "analysis" }),
            )
            .unwrap();
    }

    fn backdate_moves(&self, id: i64) {
        let conn = rusqlite::Connection::open(self.home.root().join("state.db")).unwrap();
        conn.execute(
            "UPDATE events SET at = '2000-01-01T00:00:00.000Z' WHERE type = 'backlog-moved'
             AND json_extract(data, '$.item') = ?1",
            [id],
        )
        .unwrap();
    }

    fn sql(&self, statement: &str) {
        rusqlite::Connection::open(self.home.root().join("state.db"))
            .unwrap()
            .execute_batch(statement)
            .unwrap();
    }

    /// Makes every write that links a backlog item to a task fail while `on`, as a link refused after a spawn would.
    fn refuse_links(&self, on: bool) {
        self.sql(if on {
            "CREATE TRIGGER refuse_links BEFORE UPDATE OF task_id ON backlog_items WHEN NEW.task_id IS NOT NULL
             BEGIN SELECT RAISE(ABORT, 'link refused for the test'); END;"
        } else {
            "DROP TRIGGER refuse_links;"
        });
    }

    fn edit_as_user(&mut self, id: i64, edit: &BacklogEdit) -> anyhow::Result<()> {
        let env = Env {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            exe: Path::new(EXE),
            actor: Actor::User,
        };
        headwork::ops::backlog::edit(&mut self.store, &env, id, edit).map(drop)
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

fn local_hour() -> u8 {
    Store::open_in_memory().unwrap().local_hour().unwrap()
}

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
fn the_configured_window_starts_an_item_without_a_switch_and_a_closed_one_does_not() {
    let hour = local_hour();
    let open = format!(
        "[night]\nfrom_hour = {hour}\nuntil_hour = {}\nmax_running = 2\n",
        (hour + 2) % 24
    );
    let mut w = world(&open);
    let id = w.flagged("Window work", true);
    assert_eq!(w.store.night_switch().unwrap(), None, "no switch");
    w.pump();
    assert_eq!(
        w.status(id),
        BacklogStatus::InProgress,
        "the window is open"
    );
    let closed = format!(
        "[night]\nfrom_hour = {}\nuntil_hour = {}\nmax_running = 2\n",
        (hour + 2) % 24,
        (hour + 3) % 24
    );
    let mut w = world(&closed);
    let id = w.flagged("Not yet", true);
    w.pump();
    assert_eq!(w.status(id), BacklogStatus::Backlog, "the window is closed");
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
fn an_item_of_a_project_headwork_does_not_run_is_left_alone() {
    let mut w = world(WINDOW_OFF);
    w.store.set_night_switch(NightSwitch::On, 7).unwrap();
    let id = w.add(
        &BacklogDraft {
            project: "elsewhere".to_owned(),
            ..draft("Foreign work")
        },
        ItemKind::Item,
        true,
    );
    assert!(w.pump().is_empty(), "nothing starts");
    let item = w.store.backlog_item(id).unwrap();
    assert_eq!(item.draft.status, BacklogStatus::Backlog);
    assert!(item.night_ok, "the flag stays");
    assert!(w.events("night-start-failed").is_empty(), "never claimed");
}

#[test]
fn an_item_in_review_is_approved_and_started() {
    let mut w = world(WINDOW_OFF);
    w.store.set_night_switch(NightSwitch::On, 7).unwrap();
    let id = w.flagged("Reviewed work", true);
    w.in_review(id);
    assert!(w.store.analysis_blocked(id).unwrap(), "in review");
    let lines = w.pump();
    assert_eq!(lines.len(), 1, "{lines:?}");
    let item = w.store.backlog_item(id).unwrap();
    assert_eq!(item.draft.status, BacklogStatus::InProgress);
    assert!(item.task.is_some(), "linked to its task");
    assert_eq!(w.events("night-started").len(), 1);
}

#[test]
fn an_epic_moves_to_in_progress_and_no_task_is_named_for_it() {
    let mut w = world(WINDOW_OFF);
    w.store.set_night_switch(NightSwitch::On, 7).unwrap();
    let id = w.add(&draft("Night epic"), ItemKind::Epic, true);
    w.pump();
    assert_eq!(w.status(id), BacklogStatus::InProgress);
    let started = w.events("night-started");
    assert_eq!(started.len(), 1, "{started:?}");
    assert_eq!(started[0]["item"], serde_json::json!(id));
    assert!(started[0]["task"].is_null(), "{started:?}");
}

#[test]
fn a_pump_run_by_a_worker_still_starts_items_as_headwork() {
    let mut w = world(WINDOW_OFF);
    w.store.set_night_switch(NightSwitch::On, 7).unwrap();
    let plain = w.flagged("Worker pumped", true);
    let reviewed = w.flagged("Worker pumped review", true);
    w.in_review(reviewed);
    w.pump_as(Actor::Worker);
    assert_eq!(w.status(plain), BacklogStatus::InProgress);
    assert_eq!(w.status(reviewed), BacklogStatus::InProgress);
    assert!(w.events("night-start-failed").is_empty(), "nothing refused");
    let claims: Vec<serde_json::Value> = w
        .events("backlog-moved")
        .into_iter()
        .filter(|data| data["to"] == "in_progress")
        .collect();
    for id in [plain, reviewed] {
        assert!(
            claims
                .iter()
                .any(|data| data["item"] == id && data["actor"] == "headwork"),
            "{claims:?}"
        );
    }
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
    assert!(
        !w.store.backlog_item(ids[0]).unwrap().night_ok,
        "a cancel clears the flag"
    );
    w.pump();
    assert_eq!(w.status(ids[2]), BacklogStatus::InProgress);
    assert_eq!(w.events("night-started").len(), 3);
}

#[test]
fn many_sessions_bounds_the_starts_of_a_pass() {
    let mut w = world(&format!("{WINDOW_OFF}\n[watch]\nmany_sessions = 1\n"));
    w.store.set_night_switch(NightSwitch::On, 7).unwrap();
    let ids: Vec<i64> = (1..=3)
        .map(|n| w.flagged(&format!("Roomy item {n}"), true))
        .collect();
    w.pump();
    assert_eq!(w.status(ids[0]), BacklogStatus::InProgress);
    assert_eq!(w.status(ids[1]), BacklogStatus::Backlog);
    assert_eq!(w.status(ids[2]), BacklogStatus::Backlog);
    assert_eq!(w.events("night-started").len(), 1);
}

#[test]
fn a_plan_that_does_not_parse_is_blocked_task_lost_after_its_claim() {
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
    assert!(w.pump().is_empty(), "no task starts");
    let item = w.store.backlog_item(id).unwrap();
    let Some(block) = item.draft.status.block() else {
        panic!("blocked: {:?}", item.draft.status);
    };
    assert_eq!(block.reason, BlockReason::TaskLost, "{block:?}");
    assert!(
        block
            .note
            .as_deref()
            .is_some_and(|note| note.contains("no-such-model")),
        "{block:?}"
    );
    assert!(item.night_ok, "the flag stays");
    let failed = w.events("night-start-failed");
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(failed[0]["item"], serde_json::json!(id), "{failed:?}");
}

#[test]
fn a_start_without_a_plan_folder_still_spawns_its_task() {
    let mut w = world_with(WINDOW_OFF, false);
    w.store.set_night_switch(NightSwitch::On, 7).unwrap();
    let id = w.flagged("No plan folder", true);
    w.pump();
    let item = w.store.backlog_item(id).unwrap();
    assert_eq!(item.draft.status, BacklogStatus::InProgress, "{item:?}");
    assert!(item.task.is_some(), "its task is spawned");
    assert!(item.night_ok, "the flag stays");
    assert_eq!(w.events("night-start-failed").len(), 0);
}

#[test]
fn an_item_held_by_a_live_task_is_not_claimed_and_logs_item_held_once() {
    let mut w = world(WINDOW_OFF);
    w.store.set_night_switch(NightSwitch::On, 7).unwrap();
    let first = w.flagged("First migration", true);
    let second = w.flagged("Second migration", true);
    let free = w.flagged("Needs nothing", true);
    for id in [first, second] {
        w.store
            .edit_backlog_item(
                id,
                &BacklogEdit {
                    plan: ItemPlan {
                        migration: Some(true),
                        ..ItemPlan::default()
                    },
                    ..BacklogEdit::default()
                },
                Actor::User,
            )
            .unwrap();
    }
    for _ in 0..2 {
        w.pump();
    }
    assert_eq!(
        w.status(first),
        BacklogStatus::InProgress,
        "the first starts"
    );
    assert_eq!(
        w.status(second),
        BacklogStatus::Backlog,
        "the second is not claimed"
    );
    assert_eq!(
        w.status(free),
        BacklogStatus::InProgress,
        "the runner moves on"
    );
    let held = w.events("item-held");
    assert_eq!(held.len(), 1, "{held:?}");
    assert_eq!(held[0]["item"], serde_json::json!(second), "{held:?}");
    assert!(
        held[0]["holder"]
            .as_str()
            .is_some_and(|holder| holder.starts_with("demo-")),
        "{held:?}"
    );
}

#[test]
fn the_claim_refuses_a_second_claim_and_one_past_max_running() {
    let mut w = world(WINDOW_OFF);
    let first = w.flagged("Claimed once", true);
    let second = w.flagged("Over the limit", true);
    let claim = w.store.claim_night_item(first, 1, Actor::Tick).unwrap();
    assert!(matches!(claim, NightClaim::Claimed(_)), "{claim:?}");
    assert_eq!(w.status(first), BacklogStatus::InProgress);
    let again = w.store.claim_night_item(first, 0, Actor::Tick).unwrap();
    assert!(matches!(again, NightClaim::Skipped(_)), "{again:?}");
    let over = w.store.claim_night_item(second, 1, Actor::Tick).unwrap();
    assert!(matches!(over, NightClaim::Skipped(_)), "{over:?}");
    assert_eq!(w.status(second), BacklogStatus::Backlog);
    let unlimited = w.store.claim_night_item(second, 0, Actor::Tick).unwrap();
    assert!(matches!(unlimited, NightClaim::Claimed(_)), "{unlimited:?}");
}

#[test]
fn a_claim_no_task_took_is_blocked_task_lost_by_the_next_pass() {
    let mut w = world(WINDOW_OFF);
    let id = w.flagged("Cut off", true);
    let claim = w.store.claim_night_item(id, 0, Actor::Tick).unwrap();
    assert!(matches!(claim, NightClaim::Claimed(_)), "{claim:?}");
    w.pump();
    assert_eq!(w.status(id), BacklogStatus::InProgress, "inside the grace");
    w.backdate_moves(id);
    w.pump();
    let item = w.store.backlog_item(id).unwrap();
    let Some(block) = item.draft.status.block() else {
        panic!("blocked: {:?}", item.draft.status);
    };
    assert_eq!(block.reason, BlockReason::TaskLost);
    assert_eq!(block.note.as_deref(), Some("claimed but never linked"));
    assert!(item.night_ok, "the flag stays");
}

/// Starts flagged item `text` while every link is refused, so its task runs unlinked; returns the item and its task.
fn unlinked_start(w: &mut World, text: &str) -> (i64, headwork_store::Task) {
    w.store.set_night_switch(NightSwitch::On, 7).unwrap();
    let id = w.flagged(text, true);
    w.refuse_links(true);
    let lines = w.pump();
    w.refuse_links(false);
    assert_eq!(lines.len(), 1, "the queue lines are kept: {lines:?}");
    let started = w.events("night-started");
    assert_eq!(started.len(), 1, "{started:?}");
    assert_eq!(started[0]["unlinked"], true, "{started:?}");
    assert_eq!(started[0]["linked"], false, "{started:?}");
    let name = started[0]["task"].as_str().unwrap().to_owned();
    let task = w.store.find_task(&name).unwrap().unwrap();
    (id, task)
}

#[test]
fn a_task_started_without_its_link_counts_as_started_and_the_reconcile_links_it() {
    let mut w = world(WINDOW_OFF);
    let (id, task) = unlinked_start(&mut w, "Unlinked work");
    let item = w.store.backlog_item(id).unwrap();
    assert_eq!(
        item.draft.status,
        BacklogStatus::InProgress,
        "left in progress"
    );
    assert!(item.task.is_none(), "not linked yet");
    assert!(
        w.events("night-start-failed").is_empty(),
        "not a failed start"
    );
    w.backdate_moves(id);
    w.pump();
    let item = w.store.backlog_item(id).unwrap();
    assert_eq!(
        item.draft.status,
        BacklogStatus::InProgress,
        "still running"
    );
    assert_eq!(
        item.task.map(|linked| linked.id),
        Some(task.id.0),
        "linked to its task"
    );
}

#[test]
fn the_reconcile_links_a_live_task_whose_slug_has_a_number() {
    let mut w = world(WINDOW_OFF);
    let (id, task) = unlinked_start(&mut w, "Numbered work");
    w.sql(&format!(
        "UPDATE tasks SET slug = slug || '-2' WHERE id = {}",
        task.id.0
    ));
    w.backdate_moves(id);
    w.pump();
    let item = w.store.backlog_item(id).unwrap();
    assert_eq!(
        item.task.map(|linked| linked.id),
        Some(task.id.0),
        "linked to the numbered task"
    );
}

#[test]
fn the_reconcile_blocks_a_claim_whose_task_with_its_slug_is_closed_or_dropped() {
    for state in ["closed", "dropped"] {
        let mut w = world(WINDOW_OFF);
        let (id, task) = unlinked_start(&mut w, "Ended work");
        w.sql(&format!(
            "UPDATE tasks SET state = '{state}' WHERE id = {}",
            task.id.0
        ));
        w.backdate_moves(id);
        w.pump();
        let item = w.store.backlog_item(id).unwrap();
        let Some(block) = item.draft.status.block() else {
            panic!("{state}: blocked: {:?}", item.draft.status);
        };
        assert_eq!(block.reason, BlockReason::TaskLost, "{state}");
        assert_eq!(
            block.note.as_deref(),
            Some("claimed but never linked"),
            "{state}"
        );
        assert!(item.task.is_none(), "{state}: an ended task is not linked");
    }
}

#[test]
fn a_claim_whose_flag_was_cleared_inside_the_grace_is_still_settled() {
    let mut w = world(WINDOW_OFF);
    let id = w.flagged("Unflagged after the claim", true);
    let claim = w.store.claim_night_item(id, 0, Actor::Tick).unwrap();
    assert!(matches!(claim, NightClaim::Claimed(_)), "{claim:?}");
    w.set_flag(id, false);
    w.backdate_moves(id);
    w.pump();
    let item = w.store.backlog_item(id).unwrap();
    let Some(block) = item.draft.status.block() else {
        panic!("blocked: {:?}", item.draft.status);
    };
    assert_eq!(block.reason, BlockReason::TaskLost, "{block:?}");
}

#[test]
fn night_ok_follows_only_a_pass_that_reached_the_candidates() {
    let mut w = world(WINDOW_OFF);
    w.store
        .append_event(
            Actor::Tick,
            None,
            None,
            "night-error",
            &serde_json::json!({ "error": "disk full" }),
        )
        .unwrap();
    w.pump();
    assert!(w.events("night-ok").is_empty(), "the window is closed");
    w.store
        .set_machine_mode(MachineMode::Parking, Actor::User)
        .unwrap();
    w.store.set_night_switch(NightSwitch::On, 7).unwrap();
    w.pump();
    assert!(w.events("night-ok").is_empty(), "the machine is not normal");
    w.store
        .set_machine_mode(MachineMode::Normal, Actor::User)
        .unwrap();
    w.pump();
    assert_eq!(w.events("night-ok").len(), 1, "a full pass");
}

#[test]
fn the_night_flag_is_refused_on_an_item_never_analyzed() {
    let mut w = world(WINDOW_OFF);
    let raw = w.flagged("Raw idea", false);
    w.set_flag(raw, false);
    let ready = w.flagged("Analyzed idea", true);
    w.set_flag(ready, false);
    let on = BacklogEdit {
        night_ok: Some(true),
        ..BacklogEdit::default()
    };
    let error = w.edit_as_user(raw, &on).unwrap_err();
    assert!(error.to_string().contains("backlog analyze"), "{error:#}");
    assert!(!w.store.backlog_item(raw).unwrap().night_ok, "still off");
    w.edit_as_user(ready, &on).unwrap();
    assert!(w.store.backlog_item(ready).unwrap().night_ok, "set");
}
