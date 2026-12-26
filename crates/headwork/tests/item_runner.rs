//! The item runner (`docs/backlog.md`, section 17) against a temporary home, the fake host and an in-process store: a pump
//! starts the items with the user's go that were analyzed, at any hour, as headwork, up to the In progress limit and
//! `[watch] many_sessions`, each after a claim; a start that fails after its claim (a plan that does not parse included)
//! blocks the item `task_lost` and keeps the go, a task started without its link counts as started, and a claim no task
//! took is linked to the live task named for it or blocked by a later pass.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::num::NonZeroU32;
use std::path::Path;

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::spawn::{Pumped, pump};
use headwork_adapters::host::fake::FakeHost;
use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogOwner, BacklogStatus, BlockReason, ItemKind, MoveVia, Target,
};
use headwork_core::wip::ColumnKey;
use headwork_core::{Actor, Config, MachineMode};
use headwork_store::{BacklogEdit, BacklogMove, ItemClaim, ItemPlan, ItemShape, Store};

const EXE: &str = "S:/bin/headwork.exe";

struct World {
    home: Home,
    config: Config,
    store: Store,
    host: FakeHost,
    /// Declared last so it drops last: the folder cannot be removed while the fields above still hold files open.
    _dir: common::TestDir,
}

fn world(items: &str) -> World {
    world_with(items, true)
}

fn world_with(items: &str, plan_folder: bool) -> World {
    let dir = common::tempdir();
    let dir_text = dir.path().display().to_string().replace('\\', "/");
    let main = dir.path().join("demo");
    let origin = dir.path().join("origin.git");
    common::new_repo_with_origin(&main, &origin);
    let main_text = main.display().to_string().replace('\\', "/");
    let hooks = if plan_folder {
        format!("[hooks]\nbrief_writable = [\"{dir_text}/notes\"]\n\n")
    } else {
        String::new()
    };
    let text = format!(
        "[machine]\n\n{hooks}\
         [project.demo]\nmain = \"{main_text}\"\n\
         worktree_new = \"builtin\"\nworktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\n\
         deliver = \"pr\"\nmerge = \"deliver\"\nallowed_repos = [\"acme/demo\"]\n\n{items}"
    );
    let mut config = Config::parse_tuned(&text, "test").unwrap();
    config.dispatch.max_analyzers = 0;
    config.dispatch.max_in_progress_per_project = 0;
    let home = Home::at(Some(dir.path().join("home")))
        .unwrap()
        .with_claude_json(dir.path().join(".claude.json"))
        .with_claude_dir(dir.path().join(".claude"));
    let mut store = home.open_store().unwrap();
    store.sync_projects(&config).unwrap();
    store
        .set_column_limit(
            ColumnKey::InProgress,
            NonZeroU32::new(2).unwrap(),
            Actor::User,
        )
        .unwrap();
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
        pump(&mut self.store, &env).unwrap()
    }

    fn flagged(&mut self, text: &str, analyzed: bool) -> i64 {
        self.add(&draft(text), ItemKind::Item, analyzed)
    }

    fn add(&mut self, draft: &BacklogDraft, kind: ItemKind, analyzed: bool) -> i64 {
        let id = self
            .store
            .add_backlog_item_shaped(
                draft,
                Actor::User,
                BacklogActor::User,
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
                    go: Some(on),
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

const ITEMS: &str = "";

#[test]
fn an_item_with_a_go_starts_at_any_hour_without_a_switch() {
    let mut w = world(ITEMS);
    let id = w.flagged("Any hour work", true);
    let lines = w.pump();
    assert_eq!(lines.len(), 1, "{lines:?}");
    let item = w.store.backlog_item(id).unwrap();
    assert_eq!(item.draft.status, BacklogStatus::InProgress);
    assert!(item.task.is_some(), "linked to its task");
    assert!(item.go_at.is_some(), "a start keeps the go");
    let started = w.events("item-started");
    assert_eq!(started.len(), 1, "{started:?}");
    assert_eq!(started[0]["item"], serde_json::json!(id));
    assert!(started[0]["task"].is_string(), "{started:?}");
}

#[test]
fn an_unflagged_or_unanalyzed_item_is_left_alone() {
    let mut w = world(ITEMS);
    let raw = w.flagged("Never analyzed", false);
    let plain = w.flagged("Not flagged", true);
    w.set_flag(plain, false);
    assert!(w.pump().is_empty(), "nothing is ready");
    assert_eq!(w.status(raw), BacklogStatus::Backlog);
    assert_eq!(w.status(plain), BacklogStatus::Backlog);
    assert!(w.events("item-started").is_empty(), "nothing started");
}

#[test]
fn an_item_of_a_project_headwork_does_not_run_is_left_alone() {
    let mut w = world(ITEMS);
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
    assert!(item.go_at.is_some(), "the go stays");
    assert!(w.events("item-start-failed").is_empty(), "never claimed");
}

#[test]
fn an_item_in_review_is_approved_and_started() {
    let mut w = world(ITEMS);
    let id = w.flagged("Reviewed work", true);
    w.in_review(id);
    assert!(w.store.analysis_blocked(id).unwrap(), "in review");
    let lines = w.pump();
    assert_eq!(lines.len(), 1, "{lines:?}");
    let item = w.store.backlog_item(id).unwrap();
    assert_eq!(item.draft.status, BacklogStatus::InProgress);
    assert!(item.task.is_some(), "linked to its task");
    assert_eq!(w.events("item-started").len(), 1);
}

#[test]
fn an_epic_moves_to_in_progress_and_no_task_is_named_for_it() {
    let mut w = world(ITEMS);
    let id = w.add(&draft("Epic"), ItemKind::Epic, true);
    w.pump();
    assert_eq!(w.status(id), BacklogStatus::InProgress);
    let started = w.events("item-started");
    assert_eq!(started.len(), 1, "{started:?}");
    assert_eq!(started[0]["item"], serde_json::json!(id));
    assert!(started[0]["task"].is_null(), "{started:?}");
}

#[test]
fn a_pump_run_by_a_worker_still_starts_items_as_headwork() {
    let mut w = world(ITEMS);
    let plain = w.flagged("Worker pumped", true);
    let reviewed = w.flagged("Worker pumped review", true);
    w.in_review(reviewed);
    w.pump_as(Actor::Worker);
    assert_eq!(w.status(plain), BacklogStatus::InProgress);
    assert_eq!(w.status(reviewed), BacklogStatus::InProgress);
    assert!(w.events("item-start-failed").is_empty(), "nothing refused");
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
    let mut w = world(ITEMS);
    let id = w.flagged("Held", true);
    w.store
        .set_machine_mode(MachineMode::Parking, Actor::User)
        .unwrap();
    w.pump();
    assert_eq!(w.status(id), BacklogStatus::Backlog);
}

#[test]
fn the_in_progress_limit_bounds_the_items_in_progress_and_a_done_one_frees_a_slot() {
    let mut w = world(ITEMS);
    let ids: Vec<i64> = (1..=3)
        .map(|n| w.flagged(&format!("Item {n}"), true))
        .collect();
    w.pump();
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
        w.store.backlog_item(ids[0]).unwrap().go_at.is_none(),
        "a cancel clears the go"
    );
    w.pump();
    assert_eq!(w.status(ids[2]), BacklogStatus::InProgress);
    assert_eq!(w.events("item-started").len(), 3);
}

#[test]
fn many_sessions_bounds_the_starts_of_a_pass() {
    let mut w = world(&format!("{ITEMS}\n[watch]\nmany_sessions = 1\n"));
    let ids: Vec<i64> = (1..=3)
        .map(|n| w.flagged(&format!("Roomy item {n}"), true))
        .collect();
    w.pump();
    assert_eq!(w.status(ids[0]), BacklogStatus::InProgress);
    assert_eq!(w.status(ids[1]), BacklogStatus::Backlog);
    assert_eq!(w.status(ids[2]), BacklogStatus::Backlog);
    assert_eq!(w.events("item-started").len(), 1);
}

#[test]
fn a_plan_that_does_not_parse_is_blocked_task_lost_after_its_claim() {
    let mut w = world(ITEMS);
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
    assert!(item.go_at.is_some(), "the go stays");
    let failed = w.events("item-start-failed");
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(failed[0]["item"], serde_json::json!(id), "{failed:?}");
}

#[test]
fn a_start_without_a_plan_folder_still_spawns_its_task() {
    let mut w = world_with(ITEMS, false);
    let id = w.flagged("No plan folder", true);
    w.pump();
    let item = w.store.backlog_item(id).unwrap();
    assert_eq!(item.draft.status, BacklogStatus::InProgress, "{item:?}");
    assert!(item.task.is_some(), "its task is spawned");
    assert!(item.go_at.is_some(), "the go stays");
    assert_eq!(w.events("item-start-failed").len(), 0);
}

#[test]
fn an_item_held_by_a_live_task_is_not_claimed_and_logs_item_held_once() {
    let mut w = world(ITEMS);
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
fn the_runner_reads_the_per_project_limit_from_the_config() {
    let mut w = world(ITEMS);
    w.config.dispatch.max_in_progress_per_project = 1;
    let first = w.flagged("First", true);
    let second = w.flagged("Second", true);
    for _ in 0..2 {
        w.pump();
    }
    assert_eq!(w.status(first), BacklogStatus::InProgress);
    assert_eq!(
        w.status(second),
        BacklogStatus::Backlog,
        "the project holds its one place; the total limit of 2 has room"
    );
}

#[test]
fn the_claim_refuses_a_second_claim_and_one_past_the_in_progress_limit() {
    let mut w = world(ITEMS);
    w.store
        .set_column_limit(ColumnKey::InProgress, NonZeroU32::MIN, Actor::User)
        .unwrap();
    let first = w.flagged("Claimed once", true);
    let second = w.flagged("Over the limit", true);
    let claim = w.store.claim_item(first, Actor::Tick).unwrap();
    assert!(matches!(claim, ItemClaim::Claimed(_)), "{claim:?}");
    assert_eq!(w.status(first), BacklogStatus::InProgress);
    let again = w.store.claim_item(first, Actor::Tick).unwrap();
    assert!(matches!(again, ItemClaim::Skipped(_)), "{again:?}");
    let over = w.store.claim_item(second, Actor::Tick).unwrap();
    assert!(matches!(over, ItemClaim::Skipped(_)), "{over:?}");
    assert_eq!(w.status(second), BacklogStatus::Backlog);
    w.store
        .clear_column_limit(ColumnKey::InProgress, Actor::User)
        .unwrap();
    let unlimited = w.store.claim_item(second, Actor::Tick).unwrap();
    assert!(matches!(unlimited, ItemClaim::Claimed(_)), "{unlimited:?}");
}

#[test]
fn a_claim_no_task_took_is_blocked_task_lost_by_the_next_pass() {
    let mut w = world(ITEMS);
    let id = w.flagged("Cut off", true);
    let claim = w.store.claim_item(id, Actor::Tick).unwrap();
    assert!(matches!(claim, ItemClaim::Claimed(_)), "{claim:?}");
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
    assert!(item.go_at.is_some(), "the go stays");
}

/// Starts flagged item `text` while every link is refused, so its task runs unlinked; returns the item and its task.
fn unlinked_start(w: &mut World, text: &str) -> (i64, headwork_store::Task) {
    let id = w.flagged(text, true);
    w.refuse_links(true);
    let lines = w.pump();
    w.refuse_links(false);
    assert_eq!(lines.len(), 1, "the queue lines are kept: {lines:?}");
    let started = w.events("item-started");
    assert_eq!(started.len(), 1, "{started:?}");
    assert_eq!(started[0]["unlinked"], true, "{started:?}");
    assert_eq!(started[0]["linked"], false, "{started:?}");
    let name = started[0]["task"].as_str().unwrap().to_owned();
    let task = w.store.find_task(&name).unwrap().unwrap();
    (id, task)
}

#[test]
fn a_task_started_without_its_link_counts_as_started_and_the_reconcile_links_it() {
    let mut w = world(ITEMS);
    let (id, task) = unlinked_start(&mut w, "Unlinked work");
    let item = w.store.backlog_item(id).unwrap();
    assert_eq!(
        item.draft.status,
        BacklogStatus::InProgress,
        "left in progress"
    );
    assert!(item.task.is_none(), "not linked yet");
    assert!(
        w.events("item-start-failed").is_empty(),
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
    let mut w = world(ITEMS);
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
fn the_reconcile_links_a_live_task_with_the_old_item_prefix() {
    let mut w = world(ITEMS);
    let (id, task) = unlinked_start(&mut w, "Old prefix work");
    assert!(
        task.slug().as_str().starts_with(&format!("i{id}")),
        "new marker"
    );
    w.sql(&format!(
        "UPDATE tasks SET slug = 'item-' || substr(slug, 2) WHERE id = {}",
        task.id.0
    ));
    w.backdate_moves(id);
    w.pump();
    let item = w.store.backlog_item(id).unwrap();
    assert_eq!(
        item.task.map(|linked| linked.id),
        Some(task.id.0),
        "linked to the item-<id> task"
    );
}

#[test]
fn the_reconcile_blocks_a_claim_whose_task_with_its_slug_is_closed_or_dropped() {
    for state in ["closed", "dropped"] {
        let mut w = world(ITEMS);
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
    let mut w = world(ITEMS);
    let id = w.flagged("Unflagged after the claim", true);
    let claim = w.store.claim_item(id, Actor::Tick).unwrap();
    assert!(matches!(claim, ItemClaim::Claimed(_)), "{claim:?}");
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
fn item_runner_ok_follows_only_a_pass_that_reached_the_candidates() {
    let mut w = world(ITEMS);
    w.store
        .append_event(
            Actor::Tick,
            None,
            None,
            "item-runner-error",
            &serde_json::json!({ "error": "disk full" }),
        )
        .unwrap();
    w.store
        .set_machine_mode(MachineMode::Parking, Actor::User)
        .unwrap();
    w.pump();
    assert!(
        w.events("item-runner-ok").is_empty(),
        "the machine is not normal"
    );
    w.store
        .set_machine_mode(MachineMode::Normal, Actor::User)
        .unwrap();
    w.pump();
    assert_eq!(w.events("item-runner-ok").len(), 1, "a full pass");
}

#[test]
fn the_go_is_refused_on_an_item_never_analyzed() {
    let mut w = world(ITEMS);
    let raw = w.flagged("Raw idea", false);
    w.set_flag(raw, false);
    let ready = w.flagged("Analyzed idea", true);
    w.set_flag(ready, false);
    let on = BacklogEdit {
        go: Some(true),
        ..BacklogEdit::default()
    };
    let error = w.edit_as_user(raw, &on).unwrap_err();
    assert!(error.to_string().contains("backlog analyze"), "{error:#}");
    assert!(
        w.store.backlog_item(raw).unwrap().go_at.is_none(),
        "still off"
    );
    w.edit_as_user(ready, &on).unwrap();
    assert!(w.store.backlog_item(ready).unwrap().go_at.is_some(), "set");
}

#[test]
fn the_go_is_refused_to_anyone_but_the_user() {
    let mut w = world(ITEMS);
    let id = w.flagged("User go", true);
    w.set_flag(id, false);
    let actor = Actor::Worker;
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor,
    };
    let on = BacklogEdit {
        go: Some(true),
        ..BacklogEdit::default()
    };
    let error = headwork::ops::backlog::edit(&mut w.store, &env, id, &on).unwrap_err();
    assert!(
        error.to_string().contains("only the user"),
        "{actor:?}: {error:#}"
    );
    assert!(
        w.store.backlog_item(id).unwrap().go_at.is_none(),
        "{actor:?}: still off"
    );
}

impl World {
    fn wait_on_user(&mut self, text: &str) -> i64 {
        let id = self.flagged(text, true);
        self.set_flag(id, false);
        for target in [
            Target::InProgress,
            Target::Blocked {
                reason: BlockReason::Decision,
                note: Some("which way".to_owned()),
            },
        ] {
            self.store
                .move_backlog_item(
                    id,
                    &BacklogMove::new(target, BacklogActor::User, Actor::User, true)
                        .with_via(MoveVia::Spawn),
                )
                .unwrap();
        }
        id
    }
}

#[test]
fn the_needs_you_limit_holds_a_pull_until_the_user_answers() {
    let mut w = world(ITEMS);
    let waiting = w.wait_on_user("Waits on the user");
    let wip = headwork::ops::kanban::wip(&w.store).unwrap();
    assert_eq!(
        wip.count(ColumnKey::NeedsYou),
        1,
        "the blocked item is in Needs you"
    );
    w.store
        .set_column_limit(ColumnKey::NeedsYou, NonZeroU32::MIN, Actor::User)
        .unwrap();
    let id = w.flagged("Ready", true);
    assert!(
        w.pump().is_empty(),
        "no pull with the user's column at its limit"
    );
    assert_eq!(w.status(id), BacklogStatus::Backlog);
    w.store
        .move_backlog_item(
            waiting,
            &BacklogMove::new(Target::Cancelled, BacklogActor::User, Actor::User, true),
        )
        .unwrap();
    assert_eq!(
        w.pump().len(),
        1,
        "the pull resumes once the column has room"
    );
    assert_eq!(w.status(id), BacklogStatus::InProgress);
}

#[test]
fn a_pull_resumes_when_the_in_progress_limit_is_raised() {
    let mut w = world(ITEMS);
    let ids: Vec<i64> = (1..=3)
        .map(|n| w.flagged(&format!("Item {n}"), true))
        .collect();
    w.pump();
    assert_eq!(
        w.status(ids[2]),
        BacklogStatus::Backlog,
        "the limit of 2 holds it"
    );
    w.store
        .set_column_limit(
            ColumnKey::InProgress,
            NonZeroU32::new(3).unwrap(),
            Actor::User,
        )
        .unwrap();
    w.pump();
    assert_eq!(w.status(ids[2]), BacklogStatus::InProgress);
}

#[test]
fn a_manual_start_at_the_limit_succeeds_with_a_warning_and_an_event() {
    let mut w = world(ITEMS);
    for n in 1..=2 {
        w.flagged(&format!("Auto {n}"), true);
    }
    w.pump();
    let manual = w.flagged("Started by hand", true);
    w.set_flag(manual, false);
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::User,
    };
    let change = headwork::ops::backlog::start(&mut w.store, &env, manual).unwrap();
    assert_eq!(w.status(manual), BacklogStatus::InProgress, "never refused");
    let warning = change.wip_over.as_deref().unwrap();
    assert!(warning.contains("2 of 2"), "{warning}");
    assert!(change.text().contains(warning), "the output carries it");
    let over = w.events("wip-over");
    assert_eq!(over.len(), 1, "{over:?}");
    assert_eq!(over[0]["via"], "start");
    assert_eq!(over[0]["item"], serde_json::json!(manual));
    assert!(
        headwork::ops::kanban::wip(&w.store)
            .unwrap()
            .over(ColumnKey::InProgress),
        "the column is flagged over its limit"
    );
}

#[test]
fn a_standing_session_on_a_blocked_item_counts_in_needs_you_for_the_board_and_the_runners() {
    let mut w = world(ITEMS);
    let id = w.flagged("Watch", true);
    w.set_flag(id, false);
    let task = w
        .store
        .create_task(
            &w.config,
            &headwork_store::NewTask {
                loop_spec: None,
                request: headwork_core::TaskRequest {
                    project: headwork_core::ProjectName::new("demo").unwrap(),
                    slug: headwork_core::Slug::new("watcher").unwrap(),
                    kind: "code".to_owned(),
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
            Actor::User,
        )
        .unwrap();
    w.store.start_task(task.id, Actor::Tick).unwrap();
    w.store
        .transition(
            task.id,
            &headwork_core::Trigger::SessionStarted(headwork_core::lifecycle::SessionFacts {
                session_matches: true,
                launcher_alive: true,
            }),
            Actor::Tick,
        )
        .unwrap();
    for (target, link) in [
        (Target::InProgress, Some(task.id)),
        (
            Target::Blocked {
                reason: BlockReason::Decision,
                note: Some("which way".to_owned()),
            },
            None,
        ),
    ] {
        w.store
            .move_backlog_item(
                id,
                &BacklogMove {
                    link,
                    ..BacklogMove::new(target, BacklogActor::User, Actor::User, true)
                        .with_via(MoveVia::Spawn)
                },
            )
            .unwrap();
    }
    let board = headwork::ops::kanban::kanban(
        &w.store,
        &w.config.usage,
        &[],
        &headwork_core::kanban::Options::default(),
    )
    .unwrap();
    let wip = headwork::ops::kanban::wip(&w.store).unwrap();
    assert_eq!(wip.count(ColumnKey::Standing), 1, "it stands");
    assert_eq!(wip.count(ColumnKey::NeedsYou), 1, "for the runners");
    assert_eq!(board.wip([]).count(ColumnKey::NeedsYou), 1, "for the board");
}

#[test]
fn the_runners_count_matches_the_boards_columns() {
    let mut w = world(ITEMS);
    w.wait_on_user("Waits");
    for n in 1..=3 {
        w.flagged(&format!("Item {n}"), true);
    }
    w.pump();
    let board = headwork::ops::kanban::kanban(
        &w.store,
        &w.config.usage,
        &[],
        &headwork_core::kanban::Options::default(),
    )
    .unwrap();
    let wip = headwork::ops::kanban::wip(&w.store).unwrap();
    for column in &board.columns {
        let key: ColumnKey = column.key.parse().unwrap();
        let expected = match key {
            ColumnKey::InProgress => column.count - column.waiting,
            ColumnKey::NeedsYou => column.count + wip.waiting(),
            ColumnKey::Analyze
            | ColumnKey::Todo
            | ColumnKey::OnHold
            | ColumnKey::Paused
            | ColumnKey::Standing => column.count,
        };
        assert_eq!(wip.count(key), expected, "{}", column.key);
        assert_eq!(
            wip.limit(key).map(NonZeroU32::get),
            column.limit,
            "{}",
            column.key
        );
        assert_eq!(wip.over(key), column.over, "{}", column.key);
    }
    assert!(wip.count(ColumnKey::InProgress) > 0);
}

fn task_of(w: &World, item: i64) -> i64 {
    w.store.backlog_item(item).unwrap().task.unwrap().id
}

fn session_of(w: &mut World, task: i64, id: &str) {
    w.store
        .record_session(
            &headwork_store::NewSession {
                id: id.to_owned(),
                task_id: Some(headwork_store::TaskId(task)),
                role: headwork_core::Role::Worker,
                rc_name: id.to_owned(),
                host: "zellij".to_owned(),
                host_workspace: None,
                host_surface: None,
            },
            Actor::Hook,
        )
        .unwrap();
}

fn drive(w: &mut World, task: i64, triggers: &[headwork_core::Trigger]) {
    for trigger in triggers {
        w.store
            .transition(headwork_store::TaskId(task), trigger, Actor::Tick)
            .unwrap();
    }
}

const fn session_started() -> headwork_core::Trigger {
    headwork_core::Trigger::SessionStarted(headwork_core::lifecycle::SessionFacts {
        session_matches: true,
        launcher_alive: true,
    })
}

const fn review_opened() -> headwork_core::Trigger {
    headwork_core::Trigger::ReviewOpened { repo_allowed: true }
}

#[test]
fn the_board_the_runners_count_and_the_claim_bound_agree_in_a_mixed_case() {
    let mut w = world(ITEMS);
    w.store
        .set_column_limit(
            ColumnKey::InProgress,
            NonZeroU32::new(9).unwrap(),
            Actor::User,
        )
        .unwrap();
    let ids: Vec<i64> = ["Working", "Idle in review", "Asks in a dialog", "Analyzed"]
        .into_iter()
        .map(|text| w.flagged(text, true))
        .collect();
    assert_eq!(w.pump().len(), 4);
    let tasks: Vec<i64> = ids.iter().map(|id| task_of(&w, *id)).collect();
    for (task, name) in tasks.iter().zip(["a", "b", "c", "d"]) {
        session_of(&mut w, *task, name);
    }
    for task in &tasks[..3] {
        drive(&mut w, *task, &[session_started()]);
    }
    drive(&mut w, tasks[1], &[review_opened()]);
    w.store.set_session_idle("b", true, Actor::Tick).unwrap();
    w.store
        .open_ask(
            &headwork_store::NewAsk {
                task_id: Some(headwork_store::TaskId(tasks[2])),
                session_id: Some("c".to_owned()),
                kind: headwork_core::AskKind::Question,
                question: "Which?".to_owned(),
                options: Vec::new(),
                header: None,
            },
            Actor::Hook,
        )
        .unwrap();
    w.store.set_session_waiting("c", true, Actor::Tick).unwrap();
    w.store
        .append_event(
            Actor::Worker,
            None,
            None,
            "backlog-moved",
            &serde_json::json!({ "item": ids[3], "kind": "analyze", "task": tasks[3] }),
        )
        .unwrap();

    let board = headwork::ops::kanban::kanban(
        &w.store,
        &w.config.usage,
        &[],
        &headwork_core::kanban::Options::default(),
    )
    .unwrap();
    let wip = headwork::ops::kanban::wip(&w.store).unwrap();
    let column = |key: &str| {
        board
            .columns
            .iter()
            .find(|column| column.key == key)
            .unwrap()
    };
    assert_eq!(
        column("in_progress").count,
        3,
        "working and the two waiting"
    );
    assert_eq!(column("in_progress").waiting, 2);
    assert_eq!(column("analyze").count, 1, "the analyzer");
    assert_eq!(wip.count(ColumnKey::InProgress), 1);
    assert_eq!(wip.waiting(), 2);
    assert_eq!(wip.count(ColumnKey::NeedsYou), 2);
    assert_eq!(
        usize::try_from(w.store.in_progress_held().unwrap()).unwrap(),
        wip.count(ColumnKey::InProgress),
        "the claim bound is the runners' count"
    );
    assert_eq!(board.wip(w.store.column_limits().unwrap()), wip);
    assert_eq!(
        headwork::ops::limits::line(&wip),
        "In progress 1/9 \u{b7} 2 waiting \u{b7} Needs you 2/5"
    );
}

#[test]
fn the_runner_stops_at_the_needs_you_limit_and_logs_one_wip_full_for_the_stretch() {
    let mut w = world(ITEMS);
    let mut waiting = Vec::new();
    for n in 1..=5 {
        waiting.push(w.wait_on_user(&format!("Waits {n}")));
    }
    let id = w.flagged("Ready", true);
    for _ in 0..3 {
        assert!(w.pump().is_empty(), "five wait on the user: no pull");
    }
    assert_eq!(w.status(id), BacklogStatus::Backlog);
    let full = w.events("wip-full");
    assert_eq!(full.len(), 1, "one for the stretch: {full:?}");
    assert_eq!(full[0]["column"], "needs_you");
    assert_eq!(full[0]["count"], 5);
    assert_eq!(full[0]["limit"], 5);
    assert_eq!(full[0]["runner"], "item");
    assert_eq!(full[0]["item"], serde_json::json!(id));

    w.store
        .move_backlog_item(
            waiting[0],
            &BacklogMove::new(Target::Cancelled, BacklogActor::User, Actor::User, true),
        )
        .unwrap();
    assert_eq!(w.pump().len(), 1, "room again");
    assert_eq!(w.status(id), BacklogStatus::InProgress);
    let second = w.flagged("Next", true);
    w.wait_on_user("Fifth again");
    assert_eq!(w.pump().len(), 0);
    assert_eq!(w.pump().len(), 0);
    assert_eq!(w.status(second), BacklogStatus::Backlog);
    assert_eq!(w.events("wip-full").len(), 2, "a new stretch logs again");
}

#[test]
fn a_brief_naming_a_user_only_command_is_blocked_task_lost_without_a_runner_error() {
    let mut w = world(&format!(
        "user_only = [\"scripts/release.sh\"]\nmain_only = [\"release\"]\n\n{ITEMS}"
    ));
    let id = w.flagged("Quoting plan", true);
    w.store
        .edit_backlog_item(
            id,
            &BacklogEdit {
                plan: ItemPlan {
                    brief: Some(
                        "Goal: fix\n\nThe user runs `scripts/release.sh` later.".to_owned(),
                    ),
                    ..ItemPlan::default()
                },
                ..BacklogEdit::default()
            },
            Actor::User,
        )
        .unwrap();
    assert!(w.pump().is_empty(), "no task starts");
    let item = w.store.backlog_item(id).unwrap();
    let block = item.draft.status.block().cloned().unwrap();
    assert_eq!(block.reason, BlockReason::TaskLost, "{block:?}");
    assert_eq!(w.events("item-start-failed").len(), 1);
    let errors = w.events("item-runner-error");
    assert!(errors.is_empty(), "{errors:?}");
}

#[test]
fn a_started_loop_item_gives_its_task_the_loop_and_keep() {
    let mut w = world(ITEMS);
    let id = w.flagged("Improve it", true);
    let spec = headwork_core::backlog::LoopSpec::new("fewer spawns", Some(3), None).unwrap();
    w.store
        .edit_backlog_item(
            id,
            &BacklogEdit {
                plan: ItemPlan {
                    loop_spec: Some(Box::new(spec.clone())),
                    close: Some(headwork_core::CloseMode::Confirm),
                    ..ItemPlan::default()
                },
                ..BacklogEdit::default()
            },
            Actor::User,
        )
        .unwrap();
    w.pump();
    let linked = w.store.backlog_item(id).unwrap().task.unwrap();
    let task = w.store.task(headwork_store::TaskId(linked.id)).unwrap();
    assert_eq!(task.loop_spec, Some(spec), "the loop");
    assert!(task.keep, "a loop is a standing session");
    let set = w.events(headwork_store::EVENT_KEEP_SET);
    assert_eq!(set, [serde_json::json!({ "via": "start" })], "keep-set");
}

#[test]
fn a_loop_task_counts_against_the_standing_cap() {
    let mut w = world(&format!("{ITEMS}\n[standing]\nmax = 1\n"));
    w.store
        .create_task(
            &w.config,
            &headwork_store::NewTask {
                loop_spec: None,
                request: headwork_core::TaskRequest {
                    project: headwork_core::ProjectName::new("demo").unwrap(),
                    slug: headwork_core::Slug::new("watcher").unwrap(),
                    kind: "code".to_owned(),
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
            Actor::User,
        )
        .unwrap();
    let id = w.flagged("Improve it", true);
    let spec = headwork_core::backlog::LoopSpec::new("fewer spawns", None, None).unwrap();
    w.store
        .edit_backlog_item(
            id,
            &BacklogEdit {
                plan: ItemPlan {
                    loop_spec: Some(Box::new(spec)),
                    close: Some(headwork_core::CloseMode::Confirm),
                    ..ItemPlan::default()
                },
                ..BacklogEdit::default()
            },
            Actor::User,
        )
        .unwrap();
    let item = w.store.backlog_item(id).unwrap();
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::User,
    };
    let error = headwork::ops::backlog::spawn_planned(&mut w.store, &env, &item).unwrap_err();
    let text = format!("{error:#}");
    assert!(
        text.contains("capped at `[standing] max` = 1") && text.contains("demo-watcher"),
        "{text}"
    );
    assert!(w.store.backlog_item(id).unwrap().task.is_none(), "no task");
}
