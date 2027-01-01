//! The console tier's planned add (`backlog_add` with `start`, `ops::backlog::add_planned`): the item, its plan and the go
//! in one transaction, the pump after it and its replies, the fallbacks that leave an idea, and the refusals that write nothing.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::num::NonZeroU32;
use std::path::Path;

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::identity::Identity;
use headwork::ops::mcp::Server;
use headwork_adapters::git::FakeGit;
use headwork_adapters::host::fake::FakeHost;
use headwork_core::backlog::{BacklogActor, BacklogDraft, BacklogOwner, BacklogStatus, OutputKind};
use headwork_core::wip::ColumnKey;
use headwork_core::{Actor, Config, PlannedStart, Role};
use headwork_store::{
    BacklogFilter, DeskPlan, DeskPlanRequest, ItemPlan, ItemShape, NewSession, PlannedAdd, Store,
    StoreError,
};
use serde_json::{Value, json};

const DESK: &str = "desk-session";
const WORKER: &str = "worker-session";
const BRIEF: &str = "Goal: change the demo.\n\nScope: one file.\n\nDone when: the test passes.";

struct World {
    home: Home,
    config: Config,
    store: Store,
    host: FakeHost,
    git: FakeGit,
    /// Declared last so it drops last: the folder cannot be removed while the fields above still hold files open.
    _dir: common::TestDir,
}

fn world(extra: &str) -> World {
    let dir = common::tempdir();
    let main = dir.path().join("demo");
    common::new_repo_with_origin(&main, &dir.path().join("origin.git"));
    let main_text = main.display().to_string().replace('\\', "/");
    let text = format!(
        "[machine]\n\n[project.demo]\nmain = \"{main_text}\"\n\
         worktree_new = \"builtin\"\nworktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\n\
         deliver = \"pr\"\nmerge = \"deliver\"\nallowed_repos = [\"acme/demo\"]\n\
         user_only = [\"scripts/publish.sh\"]\nmain_only = [\"publish\"]\n\n{extra}"
    );
    let mut config = Config::parse_tuned(&text, "test").unwrap();
    config.dispatch.analysis_runner = false;
    config.dispatch.max_in_progress_per_project = 0;
    let home = Home::at(Some(dir.path().join("home")))
        .unwrap()
        .with_claude_json(dir.path().join(".claude.json"))
        .with_claude_dir(dir.path().join(".claude"));
    let mut store = home.open_store().unwrap();
    store.sync_projects(&config).unwrap();
    for (id, role) in [(DESK, Role::Desk), (WORKER, Role::Worker)] {
        store
            .record_session(
                &NewSession {
                    id: id.to_owned(),
                    task_id: None,
                    role,
                    rc_name: id.to_owned(),
                    host: "zellij".to_owned(),
                    host_workspace: None,
                    host_surface: None,
                },
                Actor::Hook,
            )
            .unwrap();
    }
    World {
        _dir: dir,
        home,
        config,
        store,
        host: FakeHost::new(),
        git: FakeGit::new(),
    }
}

impl World {
    fn call(&mut self, session: &str, role: Role, name: &str, arguments: &Value) -> (bool, String) {
        let env = Env {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            exe: Path::new("S:/bin/headwork.exe"),
            actor: Actor::User,
        };
        let message = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": name, "arguments": arguments },
        });
        let result = Server::new(
            &mut self.store,
            env,
            &self.git,
            Identity::recorded(session, role),
        )
        .handle(&message)
        .unwrap()["result"]
            .clone();
        (
            result["isError"].as_bool().unwrap(),
            result["content"][0]["text"].as_str().unwrap().to_owned(),
        )
    }

    fn add(&mut self, arguments: &Value) -> (bool, String) {
        self.call(DESK, Role::Desk, "backlog_add", arguments)
    }

    fn prompt(&self, data: &Value) {
        self.store
            .append_event(Actor::Hook, None, Some(DESK), "prompt", data)
            .unwrap();
    }

    fn typed(&self) {
        self.prompt(&json!({ "cross_session": false, "notification": false }));
    }

    fn ids(&self) -> Vec<i64> {
        self.store
            .backlog_items(&BacklogFilter::default())
            .unwrap()
            .iter()
            .map(|item| item.id)
            .collect()
    }

    fn brief_of(&self, id: i64) -> Option<String> {
        self.store.backlog_plan(id).unwrap().brief
    }

    fn set_limit(&mut self, limit: u32) {
        self.store
            .set_column_limit(
                ColumnKey::InProgress,
                NonZeroU32::new(limit).unwrap(),
                Actor::User,
            )
            .unwrap();
    }
}

fn env_of(w: &World) -> Env<'_> {
    Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new("S:/bin/headwork.exe"),
        actor: Actor::User,
    }
}

fn planned(text: &str) -> Value {
    json!({ "project": "demo", "text": text, "brief": BRIEF, "start": "go" })
}

fn is_idea(w: &World, id: i64) {
    let item = w.store.backlog_item(id).unwrap();
    assert!(item.go_at.is_none(), "no go: {item:?}");
    assert!(item.task.is_none(), "no task");
    assert_eq!(
        item.draft.status,
        BacklogStatus::Backlog,
        "still in the backlog"
    );
    assert!(!w.store.analysis_logged(id).unwrap(), "never analyzed");
}

#[test]
fn start_go_stores_the_plan_and_the_go_and_starts_the_task() {
    let mut w = world("");
    w.typed();
    let (error, reply) = w.add(&planned("Change the demo"));
    assert!(!error, "{reply}");
    let id = w.ids()[0];
    assert!(
        reply.starts_with(&format!("#{id} started demo-")),
        "{reply}"
    );
    let item = w.store.backlog_item(id).unwrap();
    assert!(item.go_at.is_some(), "{item:?}");
    assert!(item.task.is_some(), "its task runs");
    assert!(
        w.store.analysis_logged(id).unwrap(),
        "the plan stands in for the analysis"
    );
    assert_eq!(w.brief_of(id).as_deref(), Some(BRIEF));
    let outputs = w.store.item_outputs(id).unwrap();
    let plan = outputs.newest(OutputKind::Plan).unwrap();
    assert_eq!(plan.title, "Desk plan");
    assert_eq!(plan.meta["by"], "desk");
    assert_eq!(plan.meta["session"], DESK);
}

fn task_of(w: &World, id: i64) -> headwork_store::Task {
    let linked = w.store.backlog_item(id).unwrap().task.unwrap();
    w.store.task(headwork_store::TaskId(linked.id)).unwrap()
}

#[test]
fn start_go_with_keep_starts_a_standing_session_and_logs_it() {
    let mut w = world("");
    w.typed();
    let mut arguments = planned("Long session");
    arguments["keep"] = json!(true);
    let (error, reply) = w.add(&arguments);
    assert!(!error, "{reply}");
    let id = w.ids()[0];
    let task = task_of(&w, id);
    assert!(task.keep, "the task is a standing session");
    assert!(
        w.store.backlog_plan(id).unwrap().keep.is_some(),
        "the plan carries keep"
    );
    let events = w
        .store
        .events(headwork_store::EventFilter {
            task: None,
            limit: 1000,
        })
        .unwrap();
    let created = events
        .iter()
        .find(|event| event.kind == "task-created")
        .unwrap();
    assert_eq!(created.data["keep"], true, "{created:?}");
    let set = events
        .iter()
        .find(|event| event.kind == headwork_store::EVENT_KEEP_SET)
        .unwrap();
    assert_eq!(set.data["via"], "start", "{set:?}");
    let files = headwork::ops::rules::current(&w.home, &w.config).unwrap();
    let card = headwork::ops::rules::Card {
        task: &task,
        dir: Path::new(""),
        parent: None,
        epic: false,
        analyzer: false,
    };
    let rules = files.render(
        Role::Worker,
        &w.config,
        Path::new("S:/bin/headwork.exe"),
        Some(&card),
    );
    assert!(rules.contains("## Standing session"), "{rules}");
    assert!(!rules.contains("## Closing yourself"), "{rules}");
}

#[test]
fn start_go_without_keep_starts_a_plain_task() {
    let mut w = world("");
    w.typed();
    let (error, reply) = w.add(&planned("Short session"));
    assert!(!error, "{reply}");
    let id = w.ids()[0];
    assert!(!task_of(&w, id).keep, "not standing");
    assert!(w.store.backlog_plan(id).unwrap().keep.is_none());
}

#[test]
fn keep_with_close_silent_is_refused_and_starts_nothing() {
    let mut w = world("");
    w.typed();
    let mut arguments = planned("Long and silent");
    arguments["keep"] = json!(true);
    arguments["close"] = json!("silent");
    let (_error, reply) = w.add(&arguments);
    assert!(reply.contains("keep is refused with close"), "{reply}");
    let id = w.ids()[0];
    assert!(w.store.backlog_item(id).unwrap().task.is_none(), "no task");
}

#[test]
fn backlog_start_with_keep_marks_the_plan_before_the_task_starts() {
    let mut w = world("");
    w.typed();
    let mut arguments = planned("Long start");
    arguments["start"] = json!("idea");
    let (error, reply) = w.add(&arguments);
    assert!(!error, "{reply}");
    let id = w.ids()[0];
    let (error, reply) = w.call(
        DESK,
        Role::Desk,
        "backlog_start",
        &json!({ "id": id, "now": true, "keep": true }),
    );
    assert!(!error, "{reply}");
    assert!(task_of(&w, id).keep, "the started task is standing");
}

#[test]
fn backlog_start_with_keep_is_refused_for_a_silent_plan_and_leaves_the_plan_alone() {
    let mut w = world("");
    w.typed();
    let mut arguments = planned("Silent start");
    arguments["start"] = json!("idea");
    arguments["close"] = json!("silent");
    let (error, reply) = w.add(&arguments);
    assert!(!error, "{reply}");
    let id = w.ids()[0];
    let (error, reply) = w.call(
        DESK,
        Role::Desk,
        "backlog_start",
        &json!({ "id": id, "now": true, "keep": true }),
    );
    assert!(
        error && reply.contains("keep is refused with close"),
        "{reply}"
    );
    assert!(
        w.store.backlog_plan(id).unwrap().keep.is_none(),
        "keep not stored"
    );
}

#[test]
fn a_worker_cannot_edit_keep_into_a_plan() {
    let mut w = world("");
    w.typed();
    let mut arguments = planned("Plain");
    arguments["start"] = json!("idea");
    w.add(&arguments);
    let id = w.ids()[0];
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new("S:/bin/headwork.exe"),
        actor: Actor::Worker,
    };
    let error = headwork::ops::backlog::mark_keep(&mut w.store, &env, id).unwrap_err();
    assert!(format!("{error:#}").contains("keep-not-user"), "{error:#}");
    let edit = headwork_store::BacklogEdit {
        plan: ItemPlan {
            keep: Some(true),
            ..ItemPlan::default()
        },
        ..headwork_store::BacklogEdit::default()
    };
    let error = headwork::ops::backlog::edit(&mut w.store, &env, id, &edit).unwrap_err();
    assert!(format!("{error:#}").contains("keep-not-user"), "{error:#}");
    assert!(
        w.store.backlog_plan(id).unwrap().keep.is_none(),
        "nothing stored"
    );
}

#[test]
fn a_worker_cannot_plan_keep() {
    let mut w = world("");
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new("S:/bin/headwork.exe"),
        actor: Actor::Worker,
    };
    let created = headwork::ops::backlog::add(
        &mut w.store,
        &env,
        &headwork::ops::backlog::AddRequest {
            project: "demo".to_owned(),
            text: "Sneaky".to_owned(),
            title: None,
            section: None,
            owner: None,
            not_before: None,
            due: None,
            notes: Vec::new(),
            shape: ItemShape {
                plan: ItemPlan {
                    keep: Some(true),
                    ..ItemPlan::default()
                },
                ..ItemShape::default()
            },
        },
    );
    let error = created.unwrap_err();
    assert!(format!("{error:#}").contains("keep-not-user"), "{error:#}");
    assert!(w.ids().is_empty(), "nothing written");
}

#[test]
fn a_worker_cannot_plan_a_loop() {
    let mut w = world("");
    w.typed();
    let mut arguments = planned("Plain");
    arguments["start"] = json!("idea");
    w.add(&arguments);
    let id = w.ids()[0];
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new("S:/bin/headwork.exe"),
        actor: Actor::Worker,
    };
    let spec = headwork_core::backlog::LoopSpec::new("fewer spawns", None, None).unwrap();
    let plan = ItemPlan {
        loop_spec: Some(Box::new(spec.clone())),
        ..ItemPlan::default()
    };
    let edit = headwork_store::BacklogEdit {
        loop_change: headwork_core::backlog::LoopChange::Set(spec),
        ..headwork_store::BacklogEdit::default()
    };
    let error = headwork::ops::backlog::edit(&mut w.store, &env, id, &edit).unwrap_err();
    assert!(format!("{error:#}").contains("keep-not-user"), "{error:#}");
    let created = headwork::ops::backlog::add(
        &mut w.store,
        &env,
        &headwork::ops::backlog::AddRequest {
            project: "demo".to_owned(),
            text: "Sneaky".to_owned(),
            title: None,
            section: None,
            owner: None,
            not_before: None,
            due: None,
            notes: Vec::new(),
            shape: ItemShape {
                plan,
                ..ItemShape::default()
            },
        },
    );
    let error = created.unwrap_err();
    assert!(format!("{error:#}").contains("keep-not-user"), "{error:#}");
    assert_eq!(w.ids(), [id], "nothing added");
    assert!(
        w.store.backlog_plan(id).unwrap().loop_spec.is_none(),
        "nothing stored"
    );
}

#[test]
fn start_go_without_a_brief_uses_the_items_own_brief() {
    let mut w = world("");
    w.typed();
    let (error, reply) =
        w.add(&json!({ "project": "demo", "text": "Fix the demo", "start": "go" }));
    assert!(!error, "{reply}");
    let id = w.ids()[0];
    assert!(reply.contains("started"), "{reply}");
    let brief = w.brief_of(id).unwrap();
    assert!(
        brief.contains("Goal: Fix the demo") && brief.contains(&format!("#{id}")),
        "{brief}"
    );
}

#[test]
fn start_idea_adds_an_idea_with_the_brief_as_its_plan() {
    let mut w = world("");
    w.typed();
    let mut arguments = planned("Note it");
    arguments["start"] = json!("idea");
    let (error, reply) = w.add(&arguments);
    assert!(!error, "{reply}");
    let id = w.ids()[0];
    is_idea(&w, id);
    assert_eq!(w.brief_of(id).as_deref(), Some(BRIEF));
}

#[test]
fn start_analyze_adds_the_idea_and_runs_its_analysis() {
    let mut w = world("");
    w.typed();
    let mut arguments = planned("Analyze it");
    arguments["start"] = json!("analyze");
    let (error, reply) = w.add(&arguments);
    assert!(!error, "{reply}");
    let id = w.ids()[0];
    let item = w.store.backlog_item(id).unwrap();
    assert!(item.go_at.is_none(), "no go: {item:?}");
    assert!(item.task.is_some(), "an analyzer is linked: {reply}");
    assert_eq!(item.draft.status, BacklogStatus::InProgress, "analyzing");
    assert_eq!(w.brief_of(id).as_deref(), Some(BRIEF));
}

#[test]
fn an_absent_start_follows_planned_start_and_a_bad_one_is_refused() {
    let mut w = world("");
    w.typed();
    w.config.dispatch.planned_start = PlannedStart::Idea;
    let mut arguments = planned("Default idea");
    arguments.as_object_mut().unwrap().remove("start");
    let (error, reply) = w.add(&arguments);
    assert!(!error, "{reply}");
    let first = w.ids()[0];
    is_idea(&w, first);
    w.config.dispatch.planned_start = PlannedStart::Go;
    let mut arguments = planned("Default go");
    arguments.as_object_mut().unwrap().remove("start");
    let (error, reply) = w.add(&arguments);
    assert!(!error && reply.contains("started"), "{reply}");
    let mut arguments = planned("Bad start");
    arguments["start"] = json!("now");
    let (error, reply) = w.add(&arguments);
    assert!(error && reply.contains("`start`"), "{reply}");
    assert_eq!(w.ids().len(), 2, "the bad start wrote nothing");
}

#[test]
fn a_refused_go_leaves_an_idea_with_the_brief_as_its_plan_and_the_reason_in_the_reply() {
    let table: [(&str, Value, &str); 4] = [
        (
            "main only",
            json!({ "text": "Release", "kind": "publish" }),
            "kind `publish` is main only",
        ),
        (
            "not listed",
            json!({ "text": "Docs", "kind": "docs" }),
            "kind `docs` is not in `[dispatch] start_now_kinds`",
        ),
        (
            "for the user",
            json!({ "text": "For you: call the bank" }),
            "it is for the user",
        ),
        (
            "not typed",
            json!({ "text": "Untyped" }),
            "not one the user typed",
        ),
    ];
    for (name, extra, reason) in table {
        let mut w = world("");
        if name != "not typed" {
            w.typed();
        }
        let mut arguments = planned("x");
        for (key, value) in extra.as_object().unwrap() {
            arguments[key] = value.clone();
        }
        let (error, reply) = w.add(&arguments);
        assert!(!error, "{name}: {reply}");
        assert!(reply.contains(reason), "{name}: {reply}");
        let ids = w.ids();
        assert_eq!(ids.len(), 1, "{name}: one item, no rolled-back twin");
        is_idea(&w, ids[0]);
        assert_eq!(w.brief_of(ids[0]).as_deref(), Some(BRIEF), "{name}");
    }
}

#[test]
fn only_a_typed_newest_prompt_takes_the_go() {
    let table: [(&str, Value, bool); 3] = [
        (
            "typed",
            json!({ "cross_session": false, "notification": false }),
            true,
        ),
        (
            "a notification",
            json!({ "cross_session": false, "notification": true }),
            false,
        ),
        (
            "another session",
            json!({ "cross_session": true, "notification": false }),
            false,
        ),
    ];
    for (name, prompt, taken) in table {
        let mut w = world("");
        w.prompt(&prompt);
        let (error, reply) = w.add(&planned("Turn"));
        assert!(!error, "{name}: {reply}");
        let id = w.ids()[0];
        assert_eq!(
            w.store.backlog_item(id).unwrap().go_at.is_some(),
            taken,
            "{name}: {reply}"
        );
    }
}

#[test]
fn a_user_only_command_in_the_brief_refuses_the_whole_add() {
    let mut w = world("");
    w.typed();
    let mut arguments = planned("Publish it");
    arguments["brief"] = json!(
        "Goal: ship it.

Then run `scripts/publish.sh --video wheel`."
    );
    let (error, reply) = w.add(&arguments);
    assert!(error, "{reply}");
    assert!(w.ids().is_empty(), "nothing written");
}

#[test]
fn the_reply_names_a_dispatch_pause() {
    let mut w = world("");
    w.typed();
    w.store.pause_dispatch(None, Actor::User).unwrap();
    let (error, reply) = w.add(&planned("Paused"));
    assert!(!error, "{reply}");
    let id = w.ids()[0];
    assert!(
        reply.starts_with(&format!("#{id} waits: dispatch paused")),
        "{reply}"
    );
    assert!(
        w.store.backlog_item(id).unwrap().go_at.is_some(),
        "the go is recorded"
    );
}

#[test]
fn the_reply_names_a_full_in_progress_column() {
    let mut w = world("");
    w.typed();
    w.set_limit(1);
    let (_, first) = w.add(&planned("First"));
    assert!(first.contains("started"), "{first}");
    let (error, second) = w.add(&planned("Second"));
    assert!(!error, "{second}");
    let id = w.ids()[1];
    assert!(
        second.starts_with(&format!("#{id} waits: In progress 1/1")),
        "{second}"
    );
}

#[test]
fn the_reply_names_the_task_that_holds_the_start() {
    let mut w = world("");
    w.typed();
    let mut first = planned("First migration");
    first["migration"] = json!(true);
    let (_, started) = w.add(&first);
    assert!(started.contains("started"), "{started}");
    let mut second = planned("Second migration");
    second["migration"] = json!(true);
    let (error, reply) = w.add(&second);
    assert!(!error, "{reply}");
    let id = w.ids()[1];
    assert!(
        reply.starts_with(&format!("#{id} waits: held by demo-")),
        "{reply}"
    );
}

fn plain_draft(text: &str) -> BacklogDraft {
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

#[test]
fn the_reply_names_an_open_dependency() {
    let mut w = world("");
    let first = w
        .store
        .add_backlog_item_shaped(
            &plain_draft("First"),
            Actor::User,
            BacklogActor::User,
            None,
            &ItemShape::default(),
        )
        .unwrap();
    let second = w
        .store
        .add_backlog_item_shaped(
            &plain_draft("Second"),
            Actor::User,
            BacklogActor::User,
            None,
            &ItemShape {
                after: vec![first.id],
                ..ItemShape::default()
            },
        )
        .unwrap();
    let item = w.store.backlog_item(second.id).unwrap();
    let why = headwork::ops::backlog::waits_because(&w.store, &env_of(&w), &item).unwrap();
    assert_eq!(why, format!("waits for #{}", first.id));
}

#[test]
fn a_start_that_is_not_confirmed_is_reported_with_its_error() {
    let mut w = world("");
    w.typed();
    w.host.fail_spawn();
    let (error, reply) = w.add(&planned("Cannot start"));
    assert!(!error, "{reply}");
    let id = w.ids()[0];
    let task = w.store.backlog_item(id).unwrap().task.unwrap();
    assert!(
        reply.starts_with(&format!(
            "#{id} start of demo-i{id}-cannot-start not confirmed yet: "
        )),
        "{reply}"
    );
    assert!(reply.contains("not a pane id"), "{reply}");
    assert_eq!(task.state, headwork_core::TaskState::Spawning);
    assert!(
        w.store.backlog_item(id).unwrap().go_at.is_some(),
        "the go stays"
    );
}

#[test]
fn no_state_has_the_item_without_its_plan() {
    let mut w = world("");
    let draft = plain_draft("Atomic");
    let shape = ItemShape::default();
    let plan = ItemPlan {
        brief: Some(BRIEF.to_owned()),
        task_kind: Some("code".to_owned()),
        ..ItemPlan::default()
    };
    let added = |has_project: bool| PlannedAdd {
        draft: &draft,
        title: None,
        mover: BacklogActor::User,
        shape: &shape,
        desk: DeskPlan {
            by: Actor::Desk,
            has_project,
            request: DeskPlanRequest {
                session: DESK,
                kind: "code",
                kind_listed: true,
                kind_main_only: false,
            },
            plan: &plan,
        },
    };
    w.typed();
    let refused = w.store.add_planned_backlog_item(&added(false)).unwrap_err();
    assert!(
        matches!(refused, StoreError::BacklogRefused { .. }),
        "{refused:?}"
    );
    assert!(
        w.ids().is_empty(),
        "a refusal that is no fallback writes nothing"
    );
    let stored = w.store.add_planned_backlog_item(&added(true)).unwrap();
    assert!(stored.idea_because.is_none(), "{stored:?}");
    let id = stored.item.id;
    assert!(stored.item.go_at.is_some());
    assert!(w.store.analysis_logged(id).unwrap());
    assert_eq!(w.brief_of(id).as_deref(), Some(BRIEF));
    assert_eq!(w.ids(), vec![id]);
}

#[test]
fn a_worker_session_has_no_start_and_no_planned_add() {
    let mut w = world("");
    let (error, reply) = w.call(WORKER, Role::Worker, "backlog_add", &planned("Forged"));
    assert!(error, "{reply}");
    assert!(w.ids().is_empty(), "nothing written: {reply}");
}

#[test]
fn an_epic_and_a_project_this_machine_does_not_run_fall_back_to_an_idea() {
    let mut w = world("");
    w.typed();
    let draft = plain_draft("An epic");
    let shape = ItemShape {
        kind: Some(headwork_core::backlog::ItemKind::Epic),
        ..ItemShape::default()
    };
    let plan = ItemPlan {
        brief: Some(BRIEF.to_owned()),
        task_kind: Some("code".to_owned()),
        ..ItemPlan::default()
    };
    let stored = w
        .store
        .add_planned_backlog_item(&PlannedAdd {
            draft: &draft,
            title: None,
            mover: BacklogActor::User,
            shape: &shape,
            desk: DeskPlan {
                by: Actor::Desk,
                has_project: true,
                request: DeskPlanRequest {
                    session: DESK,
                    kind: "code",
                    kind_listed: true,
                    kind_main_only: false,
                },
                plan: &plan,
            },
        })
        .unwrap();
    let reason = stored.idea_because.unwrap();
    assert!(reason.contains("epic"), "{reason}");
    assert!(stored.item.go_at.is_none());
    let mut other = planned("Elsewhere");
    other["project"] = json!("not-run-here");
    let (error, reply) = w.add(&other);
    assert!(!error && reply.contains("added as an idea"), "{reply}");
    assert_eq!(w.ids().len(), 2);
}

#[test]
fn an_analysis_that_cannot_start_is_reported_beside_the_added_item() {
    let mut w = world("");
    w.typed();
    w.store.pause_dispatch(None, Actor::User).unwrap();
    let mut arguments = planned("Analyze while paused");
    arguments["start"] = json!("analyze");
    let (error, reply) = w.add(&arguments);
    assert!(!error, "{reply}");
    let id = w.ids()[0];
    assert!(
        reply.contains(&format!("the analysis of #{id} did not start")),
        "{reply}"
    );
    is_idea(&w, id);
}

#[test]
fn the_reply_names_a_machine_that_is_not_normal_and_a_full_session_room() {
    let mut w = world("");
    w.typed();
    w.store
        .set_machine_mode(headwork_core::MachineMode::Parking, Actor::User)
        .unwrap();
    let (error, reply) = w.add(&planned("Parked"));
    assert!(!error, "{reply}");
    let id = w.ids()[0];
    assert!(
        reply.starts_with(&format!("#{id} waits: machine mode")),
        "{reply}"
    );

    let mut w = world(
        "[watch]
many_sessions = 3
",
    );
    w.typed();
    let (_, first) = w.add(&planned("First"));
    assert!(first.contains("started"), "{first}");
    let (error, second) = w.add(&planned("Second"));
    assert!(!error, "{second}");
    let id = w.ids()[1];
    assert!(
        second.starts_with(&format!("#{id} waits: no free session")),
        "{second}"
    );
}

#[test]
fn an_add_with_no_start_takes_the_go_by_default() {
    let mut w = world("");
    w.typed();
    let mut arguments = planned("Default");
    arguments.as_object_mut().unwrap().remove("start");
    let (error, reply) = w.add(&arguments);
    assert!(!error && reply.contains("started"), "{reply}");
}

#[test]
fn a_refused_start_with_keep_leaves_the_plan_without_it() {
    let mut w = world("");
    w.typed();
    let mut arguments = planned("First");
    arguments["start"] = json!("idea");
    w.add(&arguments);
    let mut arguments = planned("Second");
    arguments["start"] = json!("idea");
    w.add(&arguments);
    let ids = w.ids();
    let (first, second) = (ids[0], ids[1]);
    w.store
        .add_backlog_dependency(second, first, Actor::User, None)
        .unwrap();
    let (error, reply) = w.call(
        DESK,
        Role::Desk,
        "backlog_start",
        &json!({ "id": second, "now": true, "keep": true }),
    );
    assert!(error, "{reply}");
    assert!(
        w.store.backlog_plan(second).unwrap().keep.is_none(),
        "{reply}"
    );
}

#[test]
fn backlog_edit_sets_and_clears_keep() {
    let mut w = world("");
    w.typed();
    let mut arguments = planned("Editable");
    arguments["start"] = json!("idea");
    w.add(&arguments);
    let id = w.ids()[0];
    for keep in [true, false] {
        let (error, reply) = w.call(
            DESK,
            Role::Desk,
            "backlog_edit",
            &json!({ "id": id, "keep": keep }),
        );
        assert!(!error, "{reply}");
        assert_eq!(
            w.store.backlog_plan(id).unwrap().keep.is_some(),
            keep,
            "{reply}"
        );
    }
}

#[test]
fn the_console_tools_set_and_end_a_loop() {
    let mut w = world("");
    w.typed();
    let mut arguments = planned("Loop it");
    arguments["loop"] = json!("fewer spawns");
    arguments["loop_max_cycles"] = json!(3);
    let (error, reply) = w.add(&arguments);
    assert!(!error, "{reply}");
    let id = w.ids()[0];
    let spec = headwork_core::backlog::LoopSpec::new("fewer spawns", Some(3), None).unwrap();
    let task = task_of(&w, id);
    assert!(task.keep, "a standing session");
    assert_eq!(task.loop_spec, Some(spec));

    let mut idea = planned("Later loop");
    idea["start"] = json!("idea");
    let (error, reply) = w.add(&idea);
    assert!(!error, "{reply}");
    let second = w.ids()[1];
    let edit =
        |w: &mut World, arguments: Value| w.call(DESK, Role::Desk, "backlog_edit", &arguments);
    let (error, reply) = edit(
        &mut w,
        json!({ "id": second, "loop": "smaller", "loop_metric": "bash size.sh" }),
    );
    assert!(!error, "{reply}");
    let plan = w.store.backlog_plan(second).unwrap();
    assert_eq!(plan.keep, Some(true), "a loop sets keep");
    assert_eq!(plan.loop_spec.unwrap().metric(), Some("bash size.sh"));
    let (error, reply) = edit(&mut w, json!({ "id": second, "loop": "Off" }));
    assert!(!error, "{reply}");
    let plan = w.store.backlog_plan(second).unwrap();
    assert_eq!((plan.loop_spec, plan.keep), (None, None), "both ended");

    let mut unkept = planned("Unkept");
    unkept["loop"] = json!("x");
    unkept["keep"] = json!(false);
    let (error, reply) = w.add(&unkept);
    assert!(error && reply.contains("`loop off` ends both"), "{reply}");
    assert_eq!(w.ids().len(), 2, "nothing added");

    let mut never = planned("Never");
    never["loop"] = json!(" OFF ");
    let (error, reply) = w.add(&never);
    assert!(error && reply.contains("a new item takes none"), "{reply}");
    assert_eq!(w.ids().len(), 2, "nothing added");
}

impl World {
    fn prerequisite(&mut self) -> i64 {
        let (error, reply) = self.add(
            &json!({ "project": "demo", "text": "The prerequisite", "start": "idea", "owner": "user" }),
        );
        assert!(!error, "{reply}");
        self.ids()[0]
    }

    fn finish(&mut self, id: i64) {
        let env = Env {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            exe: Path::new("S:/bin/headwork.exe"),
            actor: Actor::User,
        };
        headwork::ops::backlog::finish(&mut self.store, &env, id, None).unwrap();
    }

    fn pump_and_analyze(&mut self) {
        let env = Env {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            exe: Path::new("S:/bin/headwork.exe"),
            actor: Actor::Tick,
        };
        headwork::ops::spawn::pump(&mut self.store, &env).unwrap();
        headwork::ops::analysis_runner::run(&mut self.store, &env);
    }

    fn newest(&self) -> i64 {
        self.ids().into_iter().max().unwrap()
    }
}

fn waiting_on(w: &World, id: i64, dep: i64) {
    let item = w.store.backlog_item(id).unwrap();
    assert!(
        matches!(item.draft.status, BacklogStatus::Blocked(_)),
        "{item:?}"
    );
    assert_eq!(item.deps, vec![dep], "{item:?}");
    assert!(item.task.is_none(), "no task while it waits");
}

#[test]
fn an_add_after_another_item_waits_and_then_starts_as_asked() {
    for start in ["go", "analyze", "idea"] {
        let mut w = world("");
        w.config.dispatch.analysis_runner = true;
        w.typed();
        let dep = w.prerequisite();
        let mut arguments = planned("Change the demo");
        arguments["start"] = json!(start);
        arguments["after"] = json!([dep]);
        let (error, reply) = w.add(&arguments);
        assert!(!error, "{start}: {reply}");
        assert!(reply.contains(&format!("#{dep}")), "{start}: {reply}");
        let id = w.newest();
        waiting_on(&w, id, dep);
        assert_eq!(
            w.store.backlog_item(id).unwrap().go_at.is_some(),
            start == "go",
            "{start}"
        );
        w.pump_and_analyze();
        waiting_on(&w, id, dep);
        assert!(
            !w.store
                .analysis_candidates()
                .unwrap()
                .iter()
                .any(|item| item.id == id)
        );

        w.finish(dep);
        w.pump_and_analyze();
        let item = w.store.backlog_item(id).unwrap();
        assert!(item.task.is_some(), "{start}: {item:?}");
    }
}

#[test]
fn an_add_after_a_finished_item_starts_at_once() {
    let mut w = world("");
    w.typed();
    let dep = w.prerequisite();
    w.finish(dep);
    let mut arguments = planned("Change the demo");
    arguments["after"] = json!([dep]);
    let (error, reply) = w.add(&arguments);
    assert!(!error, "{reply}");
    assert!(reply.contains("started demo-"), "{reply}");
}

#[test]
fn an_add_after_an_unknown_own_or_cancelled_item_writes_nothing() {
    let mut w = world("");
    w.typed();
    let dep = w.prerequisite();
    let (error, reply) = w.call(DESK, Role::Desk, "backlog_cancel", &json!({ "ids": [dep] }));
    assert!(!error, "{reply}");
    for start in ["go", "analyze", "idea"] {
        for bad in [9999, dep + 1, dep] {
            let mut arguments = planned("Change the demo");
            arguments["start"] = json!(start);
            arguments["after"] = json!([bad]);
            let (error, reply) = w.add(&arguments);
            assert!(error, "{start} after {bad}: {reply}");
            assert_eq!(w.ids().len(), 1, "{start} after {bad}: {reply}");
        }
    }
}

#[test]
fn an_analysis_nothing_would_start_later_refuses_the_add() {
    let mut w = world("");
    w.typed();
    let dep = w.prerequisite();
    let mut arguments = planned("Change the demo");
    arguments["start"] = json!("analyze");
    arguments["after"] = json!([dep]);
    let (error, reply) = w.add(&arguments);
    assert!(error && reply.contains("analysis_runner"), "{reply}");
    assert_eq!(w.ids().len(), 1, "{reply}");
}

#[test]
fn an_analysis_of_an_item_that_may_not_start_yet_waits_for_its_day() {
    let mut w = world("");
    w.config.dispatch.analysis_runner = true;
    w.typed();
    let mut arguments = planned("Later work");
    arguments["start"] = json!("analyze");
    arguments["not_before"] = json!("2999-01-01");
    let (error, reply) = w.add(&arguments);
    assert!(!error, "{reply}");
    assert!(reply.contains("not before 2999-01-01"), "{reply}");
    let id = w.newest();
    assert!(w.store.backlog_item(id).unwrap().task.is_none(), "{reply}");
}

#[test]
fn the_desk_add_takes_the_fields_of_the_command_line() {
    let mut w = world("");
    w.typed();
    let (error, reply) = w.add(&json!({
        "project": "demo", "text": "The epic", "start": "idea", "epic": true,
    }));
    assert!(!error, "{reply}");
    let epic = w.newest();
    let (error, reply) = w.add(&json!({
        "project": "demo", "text": "The child", "start": "idea", "parent": epic, "owner": "user",
        "not_before": "2999-01-01", "due": "2999-02-01",
    }));
    assert!(!error, "{reply}");
    let child = w.store.backlog_item(w.newest()).unwrap();
    assert_eq!(child.parent, Some(epic), "{child:?}");
    assert_eq!(child.draft.owner, BacklogOwner::User, "{child:?}");
    assert_eq!(
        child
            .draft
            .not_before
            .as_ref()
            .map(ToString::to_string)
            .as_deref(),
        Some("2999-01-01"),
        "{child:?}"
    );
    assert_eq!(
        child.draft.due.as_ref().map(ToString::to_string).as_deref(),
        Some("2999-02-01"),
        "{child:?}"
    );
    let (error, reply) = w.add(&json!({
        "project": "demo", "text": "x", "start": "idea", "owner": "nobody",
    }));
    assert!(error && reply.contains("owner"), "{reply}");
    let (error, reply) = w.add(&json!({
        "project": "demo", "text": "x", "start": "idea", "due": "soon",
    }));
    assert!(error && reply.contains("due"), "{reply}");
}

#[test]
fn an_untyped_turn_adds_the_waiting_item_without_the_go() {
    let mut w = world("");
    w.prompt(&json!({ "cross_session": true, "notification": false }));
    let dep = w.prerequisite();
    let mut arguments = planned("Change the demo");
    arguments["after"] = json!([dep]);
    let (error, reply) = w.add(&arguments);
    assert!(!error && reply.contains("not started"), "{reply}");
    let id = w.newest();
    waiting_on(&w, id, dep);
    assert!(w.store.backlog_item(id).unwrap().go_at.is_none());
}

#[test]
fn a_go_for_a_later_day_says_so() {
    let mut w = world("");
    w.typed();
    let mut arguments = planned("Later work");
    arguments["not_before"] = json!("2999-01-01");
    let (error, reply) = w.add(&arguments);
    assert!(
        !error && reply.contains("waits: not before 2999-01-01"),
        "{reply}"
    );
}

const INSTALL_PROJECT: &str = "[update]\nproject = \"demo\"\n";

#[test]
fn an_add_installed_after_a_done_item_waits_for_the_install_and_says_so() {
    for (start, said) in [("go", "waits: waits for"), ("analyze", "waits: for")] {
        let mut w = world(INSTALL_PROJECT);
        w.config.dispatch.analysis_runner = true;
        w.typed();
        let dep = w.prerequisite();
        w.finish(dep);
        let mut arguments = planned("Change the demo");
        arguments["start"] = json!(start);
        arguments["installed"] = json!([dep]);
        let (error, reply) = w.add(&arguments);
        assert!(!error, "{start}: {reply}");
        assert!(
            reply.contains(&format!("{said} #{dep} to be installed")),
            "{start}: {reply}"
        );
        let id = w.newest();
        waiting_on(&w, id, dep);
        assert_eq!(
            w.store.uninstalled_backlog_dependencies(id).unwrap(),
            vec![dep],
            "{start}: the edge needs the install"
        );
        w.pump_and_analyze();
        waiting_on(&w, id, dep);
    }
}

#[test]
fn an_add_installed_after_an_item_of_another_project_writes_nothing() {
    for start in ["go", "analyze", "idea"] {
        let mut w = world("[update]\nproject = \"headwork\"\n");
        w.config.dispatch.analysis_runner = true;
        w.typed();
        let dep = w.prerequisite();
        let mut arguments = planned("Change the demo");
        arguments["start"] = json!(start);
        arguments["installed"] = json!([dep]);
        let (error, reply) = w.add(&arguments);
        assert!(error && reply.contains("installed"), "{start}: {reply}");
        assert_eq!(w.ids().len(), 1, "{start}: {reply}");
    }
}

#[test]
fn an_analysis_of_a_waiting_item_the_runner_never_takes_refuses_the_add() {
    let mut w = world("");
    w.config.dispatch.analysis_runner = true;
    w.typed();
    let dep = w.prerequisite();
    let (error, reply) = w.add(&json!({
        "project": "demo", "text": "The epic", "start": "idea", "epic": true,
    }));
    assert!(!error, "{reply}");
    let epic = w.newest();
    for (key, value) in [
        ("parent", json!(epic)),
        ("owner", json!("user")),
        ("project", json!("elsewhere")),
    ] {
        let mut arguments = planned("Change the demo");
        arguments["start"] = json!("analyze");
        arguments["after"] = json!([dep]);
        arguments[key] = value;
        let (error, reply) = w.add(&arguments);
        assert!(
            error && reply.contains("nothing would analyze"),
            "{key}: {reply}"
        );
        assert_eq!(w.ids().len(), 2, "{key}: {reply}");
    }
}

#[test]
fn an_analysis_waiting_for_its_day_or_its_install_needs_the_runner() {
    let mut w = world(INSTALL_PROJECT);
    w.typed();
    let dep = w.prerequisite();
    w.finish(dep);
    for (key, value) in [
        ("not_before", json!("2999-01-01")),
        ("installed", json!([dep])),
    ] {
        let mut arguments = planned("Change the demo");
        arguments["start"] = json!("analyze");
        arguments[key] = value;
        let (error, reply) = w.add(&arguments);
        assert!(
            error && reply.contains("nothing would analyze"),
            "{key}: {reply}"
        );
        assert_eq!(w.ids().len(), 1, "{key}: {reply}");
    }
    let mut arguments = planned("Change the demo (not before 2999-01-01)");
    arguments["start"] = json!("analyze");
    let (error, reply) = w.add(&arguments);
    assert!(error && reply.contains("nothing would analyze"), "{reply}");
}

#[test]
fn an_add_of_an_epics_child_takes_no_go_and_stays_an_idea() {
    let mut w = world("");
    w.typed();
    let (error, reply) = w.add(&json!({
        "project": "demo", "text": "The epic", "start": "idea", "epic": true,
    }));
    assert!(!error, "{reply}");
    let epic = w.newest();
    let mut arguments = planned("The child");
    arguments["parent"] = json!(epic);
    arguments.as_object_mut().unwrap().remove("start");
    let (error, reply) = w.add(&arguments);
    assert!(!error && reply.contains("added as an idea"), "{reply}");
    let child = w.newest();
    assert_eq!(
        w.store.backlog_item(child).unwrap().parent,
        Some(epic),
        "{reply}"
    );
    is_idea(&w, child);
}
