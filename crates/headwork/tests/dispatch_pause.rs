//! The dispatch pause against a temporary home, the fake host and an
//! in-process store: while paused nothing moves new work to in progress, live work and its parts go on, and a resume
//! starts what waited, in order and under the caps.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::path::{Path, PathBuf};

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::dispatch;
use headwork::ops::spawn::{Outcome, Pumped, SpawnRequest, pump, spawn, spawn_shaped};
use headwork_adapters::git::FakeGit;
use headwork_adapters::host::fake::FakeHost;
use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogOwner, BacklogStatus, ItemKind, TaskHolds,
};
use headwork_core::{
    Actor, Config, MachineMode, Model, PermissionMode, ProjectName, Slug, TaskRequest, TaskShape,
    TaskState, Trigger,
};
use headwork_store::{BacklogEdit, Dispatch, ItemShape, LaunchFailure, Store, Task};

const EXE: &str = "S:/bin/headwork.exe";

struct World {
    _dir: tempfile::TempDir,
    home: Home,
    config: Config,
    store: Store,
    host: FakeHost,
    brief: PathBuf,
}

fn world() -> World {
    let dir = common::tempdir();
    let dir_text = dir.path().display().to_string().replace('\\', "/");
    let main = dir.path().join("demo");
    let origin = dir.path().join("origin.git");
    common::new_repo_with_origin(&main, &origin);
    let main_text = main.display().to_string().replace('\\', "/");
    let text = format!(
        "[machine]\nhost = \"wmux\"\n\n[hooks]\nbrief_writable = [\"{dir_text}/notes\"]\n\n\
         [items]\nmax_running = 2\n\n[project.demo]\nmain = \"{main_text}\"\n\
         worktree_new = \"builtin\"\nworktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\n\
         deliver = \"pr\"\nmerge = \"deliver\"\nallowed_repos = [\"acme/demo\"]\n"
    );
    let config = Config::parse_tuned(&text, "test").unwrap();
    let home = Home::at(Some(dir.path().join("home")))
        .unwrap()
        .with_claude_json(dir.path().join(".claude.json"))
        .with_claude_dir(dir.path().join(".claude"));
    let mut store = home.open_store().unwrap();
    store.sync_projects(&config).unwrap();
    store
        .set_column_limit(
            headwork_core::wip::ColumnKey::InProgress,
            std::num::NonZeroU32::new(2).unwrap(),
            Actor::User,
        )
        .unwrap();
    let brief = dir.path().join("brief.md");
    std::fs::write(&brief, "# Task\n\nSay ready.\n").unwrap();
    World {
        _dir: dir,
        home,
        config,
        store,
        host: FakeHost::new(),
        brief,
    }
}

fn names(pumped: &[Pumped], wanted: fn(&Outcome) -> bool) -> Vec<String> {
    pumped
        .iter()
        .filter(|line| wanted(&line.outcome))
        .map(|line| line.name.clone())
        .collect()
}

fn started(pumped: &[Pumped]) -> Vec<String> {
    names(pumped, |outcome| matches!(outcome, Outcome::Started { .. }))
}

fn waiting(pumped: &[Pumped]) -> Vec<String> {
    names(pumped, |outcome| matches!(outcome, Outcome::Waiting { .. }))
}

macro_rules! env {
    ($w:expr, $actor:expr) => {
        Env {
            home: &$w.home,
            config: &$w.config,
            host: &$w.host,
            exe: Path::new(EXE),
            actor: $actor,
        }
    };
}

fn request<'a>(brief: &'a Path, slug: &str, holds: TaskHolds) -> SpawnRequest<'a> {
    SpawnRequest {
        holds,
        base: None,
        request: TaskRequest {
            project: ProjectName::new("demo").unwrap(),
            slug: Slug::new(slug).unwrap(),
            kind: "task".to_owned(),
            model: Some(Model::Haiku),
            effort: None,
            in_main: false,
            keep: false,
            close: headwork_core::CloseMode::Confirm,
            review: None,
            decision: None,
            merge: headwork_core::MergeMode::Ask,
        },
        brief,
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        allow_ask: &[],
        epic: None,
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
        pump(&mut self.store, &env, &FakeGit::new()).unwrap()
    }

    fn spawn(&mut self, slug: &str, holds: TaskHolds) -> anyhow::Result<Task> {
        let request = request(&self.brief, slug, holds);
        let env = env!(self, Actor::User);
        spawn(&mut self.store, &env, &request).map(|(task, _)| task)
    }

    fn pause(&mut self) {
        let text = dispatch::pause(&mut self.store, Some("freeze"), Actor::User).unwrap();
        assert!(text.contains("dispatch paused since"), "{text}");
    }

    fn resume(&mut self) -> Vec<Pumped> {
        let env = Env {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            exe: Path::new(EXE),
            actor: Actor::User,
        };
        dispatch::resume(&mut self.store, &env, &FakeGit::new())
            .unwrap()
            .pumped
    }

    fn sql(&self, statement: &str) {
        rusqlite::Connection::open(self.home.root().join("state.db"))
            .unwrap()
            .execute_batch(statement)
            .unwrap();
    }

    fn state(&self, slug: &str) -> TaskState {
        self.store
            .find_task(&format!("demo-{slug}"))
            .unwrap()
            .unwrap()
            .state
    }

    fn item(&mut self, text: &str, go: bool) -> i64 {
        let draft = BacklogDraft {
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
        };
        let id = self
            .store
            .add_backlog_item_shaped(
                &draft,
                Actor::User,
                BacklogActor::User,
                None,
                &ItemShape {
                    kind: Some(ItemKind::Item),
                    ..ItemShape::default()
                },
            )
            .unwrap()
            .id;
        self.store
            .append_event(
                Actor::Worker,
                None,
                None,
                "backlog-moved",
                &serde_json::json!({ "item": id, "kind": "analysis" }),
            )
            .unwrap();
        if go {
            self.store
                .edit_backlog_item(
                    id,
                    &BacklogEdit {
                        go: Some(true),
                        ..BacklogEdit::default()
                    },
                    Actor::User,
                )
                .unwrap();
        }
        id
    }

    fn status(&self, id: i64) -> BacklogStatus {
        self.store.backlog_item(id).unwrap().draft.status
    }
}

fn migrating() -> TaskHolds {
    TaskHolds::new(true, None)
}

#[test]
fn a_held_task_stays_queued_when_its_holder_closes_during_a_pause_and_starts_after_the_resume() {
    let mut w = world();
    w.spawn("holder", migrating()).unwrap();
    let held = w.spawn("held", migrating()).unwrap();
    assert_eq!(w.state("held"), TaskState::Queued, "held by the holder");
    w.pause();
    w.sql("UPDATE tasks SET state = 'closed' WHERE slug = 'holder'");
    let pumped = w.pump();
    assert_eq!(waiting(&pumped), ["demo-held"], "{pumped:?}");
    assert_eq!(w.state("held"), TaskState::Queued);
    let Outcome::Waiting { reason: text } = &pumped[0].outcome else {
        panic!("{pumped:?}");
    };
    assert!(text.contains("dispatch is paused"), "{text}");
    let resumed = w.resume();
    assert_eq!(started(&resumed), ["demo-held"], "{resumed:?}");
    assert_eq!(w.store.task(held.id).unwrap().state, TaskState::Spawning);
}

#[test]
fn a_task_whose_dependency_merged_stays_queued_during_a_pause() {
    let mut w = world();
    let first = w.spawn("first", TaskHolds::default()).unwrap();
    w.sql("UPDATE tasks SET state = 'merged' WHERE slug = 'first'");
    let brief = w.brief.clone();
    let mut request = request(&brief, "second", TaskHolds::default());
    request.depends_on = Some(first.id);
    w.pause();
    let env = env!(w, Actor::User);
    let refused = spawn(&mut w.store, &env, &request);
    assert!(
        refused.is_err(),
        "a new top-level task is refused while paused"
    );
    w.sql("UPDATE machine SET dispatch_paused_at = NULL");
    let env = env!(w, Actor::User);
    let created = spawn(&mut w.store, &env, &request).unwrap().0;
    w.sql("UPDATE tasks SET state = 'queued' WHERE slug = 'second'");
    w.pause();
    let pumped = w.pump();
    assert!(started(&pumped).is_empty(), "{pumped:?}");
    assert_eq!(w.store.task(created.id).unwrap().state, TaskState::Queued);
}

#[test]
fn a_part_of_a_live_lead_spawns_and_starts_while_paused() {
    let mut w = world();
    let lead = w.spawn("lead", TaskHolds::default()).unwrap();
    w.pause();
    let request = request(&w.brief, "piece", TaskHolds::default());
    let env = env!(w, Actor::Worker);
    let (part, pumped) = spawn_shaped(
        &mut w.store,
        &env,
        &request,
        TaskShape::Part { parent: lead.id },
    )
    .unwrap();
    assert_eq!(started(&pumped), ["demo-piece"], "{pumped:?}");
    assert_eq!(w.store.task(part.id).unwrap().state, TaskState::Spawning);
}

#[test]
fn a_top_level_spawn_is_refused_while_paused_and_an_override_starts_only_that_one() {
    let mut w = world();
    w.pause();
    let error = w.spawn("fresh", TaskHolds::default()).unwrap_err();
    assert!(
        format!("{error:#}").contains("dispatch is paused"),
        "{error:#}"
    );
    assert!(
        w.store.find_task("demo-fresh").unwrap().is_none(),
        "nothing was created"
    );
    let refused = dispatch::refuse_while_paused(&w.store).unwrap_err();
    let text = format!("{refused:#}");
    assert!(
        text.contains("dispatch is paused (since")
            && text.contains("by user: freeze")
            && text.contains("headwork dispatch resume"),
        "{text}"
    );
    w.store.allow_despite_pause();
    dispatch::refuse_while_paused(&w.store).unwrap();
    let chosen = w.spawn("chosen", TaskHolds::default()).unwrap();
    assert_eq!(
        w.store.task(chosen.id).unwrap().state,
        TaskState::Spawning,
        "started at once"
    );
    assert!(matches!(
        w.store.dispatch().unwrap(),
        Dispatch::Paused { .. }
    ));
    let id = w.item("Idea", true);
    assert!(w.pump().is_empty(), "the next runner pass starts nothing");
    assert_eq!(w.status(id), BacklogStatus::Backlog);
}

#[test]
fn a_go_marked_item_gets_no_task_during_a_pause_and_starts_after_the_resume() {
    let mut w = world();
    let id = w.item("Analyzed idea", true);
    w.pause();
    for _ in 0..3 {
        assert_eq!(w.pump().len(), 0);
    }
    assert_eq!(w.status(id), BacklogStatus::Backlog);
    assert!(w.store.backlog_item(id).unwrap().task.is_none());
    let resumed = w.resume();
    assert_eq!(started(&resumed).len(), 1, "{resumed:?}");
    assert_eq!(w.status(id), BacklogStatus::InProgress);
}

#[test]
fn an_agent_idea_gets_no_analyzer_during_a_pause_and_one_after_the_resume() {
    let mut w = world();
    let id = w.item("A new idea", false);
    w.sql("DELETE FROM events WHERE type = 'backlog-moved'");
    w.pause();
    for _ in 0..3 {
        assert_eq!(w.pump().len(), 0);
    }
    assert_eq!(w.status(id), BacklogStatus::Backlog);
    let resumed = w.resume();
    assert_eq!(started(&resumed).len(), 1, "{resumed:?}");
    assert_eq!(w.status(id), BacklogStatus::InProgress);
}

#[test]
fn a_resume_starts_the_waiting_items_in_order_under_the_cap() {
    let mut w = world();
    let ids: Vec<i64> = (1..=4)
        .map(|n| w.item(&format!("Item {n}"), true))
        .collect();
    w.pause();
    assert_eq!(w.pump().len(), 0);
    let resumed = w.resume();
    assert_eq!(started(&resumed).len(), 2, "{resumed:?}");
    assert_eq!(w.status(ids[0]), BacklogStatus::InProgress);
    assert_eq!(w.status(ids[1]), BacklogStatus::InProgress);
    assert_eq!(w.status(ids[2]), BacklogStatus::Backlog);
    assert_eq!(w.status(ids[3]), BacklogStatus::Backlog);
}

#[test]
fn a_launch_retry_requeues_the_task_and_the_pause_keeps_it_queued() {
    let mut w = world();
    let task = w.spawn("flaky", TaskHolds::default()).unwrap();
    assert_eq!(w.state("flaky"), TaskState::Spawning);
    w.store
        .transition(task.id, &Trigger::LaunchFailed, Actor::Tick)
        .unwrap();
    w.pause();
    w.store
        .retry_launch(
            task.id,
            Actor::Tick,
            &LaunchFailure {
                error: "host timed out".to_owned(),
                host_timeout: true,
                failed_age_s: 5,
            },
        )
        .unwrap();
    assert_eq!(w.state("flaky"), TaskState::Queued);
    assert_eq!(started(&w.pump()).len(), 0);
    assert_eq!(w.state("flaky"), TaskState::Queued);
    assert_eq!(started(&w.resume()), ["demo-flaky"]);
}

#[test]
fn the_machine_mode_and_the_pause_are_separate_and_a_park_keeps_the_pause() {
    let mut w = world();
    w.pause();
    w.store
        .set_machine_mode(MachineMode::Parked, Actor::User)
        .unwrap();
    w.store
        .set_machine_mode(MachineMode::Normal, Actor::User)
        .unwrap();
    assert!(!dispatch::may_dispatch(&w.store).unwrap());
    w.resume();
    assert!(dispatch::may_dispatch(&w.store).unwrap());
}

#[test]
fn status_pause_and_resume_say_what_they_did() {
    let mut w = world();
    assert_eq!(
        dispatch::status(&w.store, false).unwrap(),
        "dispatch running\n"
    );
    let first = dispatch::pause(&mut w.store, Some("one"), Actor::User).unwrap();
    assert!(first.starts_with("dispatch paused since"), "{first}");
    let again = dispatch::pause(&mut w.store, Some("two"), Actor::User).unwrap();
    assert!(
        again.contains("paused already; note updated") && again.contains("two"),
        "{again}"
    );
    w.item("Waiting item", true);
    let status = dispatch::status(&w.store, false).unwrap();
    assert!(
        status.contains("by user: two")
            && status.contains("0 queued task(s) and 1 go-marked item(s)"),
        "{status}"
    );
    let json: serde_json::Value =
        serde_json::from_str(&dispatch::status(&w.store, true).unwrap()).unwrap();
    assert_eq!(json["dispatch"]["state"], "paused");
    assert_eq!(json["waiting"]["go_marked"], 1);
    w.resume();
    let env = env!(w, Actor::User);
    let none = dispatch::resume(&mut w.store, &env, &FakeGit::new()).unwrap();
    assert_eq!(none.text, "dispatch is running; nothing to resume\n");
}
