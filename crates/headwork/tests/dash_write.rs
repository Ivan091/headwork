//! The dashboard write API: each route through `dash_write::run` against the fake host, and the live server over raw HTTP.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use headwork_adapters::spawn::Logged;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::actions::{
    self, EVENT_DASH_WRITE, ItemVerb, WriteAction, WriteAnswer, WritePath,
};
use headwork::ops::backlog::{self, AddRequest};
use headwork::ops::dash::{self, DashOptions};
use headwork::ops::dash_write::{self, Token, WriteHeaders, Writes};
use headwork::ops::detached::Detach;
use headwork_adapters::host::fake::FakeHost;
use headwork_core::backlog::{
    BacklogActor, BacklogStatus, BlockReason, ItemKind, ItemStatus, MoveVia, OutputKind, Target,
};
use headwork_core::lifecycle::{CleanupFacts, WorktreeEnd};
use headwork_core::{Actor, Config, Trigger};
use headwork_store::{
    BacklogFilter, BacklogMove, EventFilter, ItemPlan, ItemShape, NewOutput, Store,
};

struct World {
    home: Home,
    config: Config,
    store: Store,
    host: FakeHost,
    /// Declared last so it drops last: the folder cannot be removed while the fields above still hold files open.
    dir: common::TestDir,
}

fn forward(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

fn analysis_world() -> World {
    let dir = common::tempdir();
    let main = dir.path().join("demo");
    common::new_repo(&main);
    let notes = forward(&dir.path().join("notes"));
    let text = format!(
        "[machine]\nhost = \"wmux\"\n\n[hooks]\nbrief_writable = [\"{notes}\"]\n\n[project.demo]\nmain = \"{}\"\n\
         worktree_new = \"builtin\"\nworktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\n\
         deliver = \"pr\"\nmerge = \"deliver\"\nallowed_repos = [\"acme/demo\"]\n\n[watch]\nexit_grace_s = 2\n",
        forward(&main)
    );
    let config = Config::parse_tuned(&text, "test").unwrap();
    let home = Home::at(Some(dir.path().join("home")))
        .unwrap()
        .with_claude_json(dir.path().join(".claude.json"))
        .with_claude_dir(dir.path().join(".claude"));
    std::fs::create_dir_all(home.root()).unwrap();
    std::fs::write(home.config_path(), &text).unwrap();
    let mut store = home.open_store().unwrap();
    store.sync_projects(&config).unwrap();
    World {
        dir,
        home,
        config,
        store,
        host: FakeHost::new(),
    }
}

macro_rules! env {
    ($w:expr) => {
        Env {
            home: &$w.home,
            config: &$w.config,
            host: &$w.host,
            exe: Path::new("S:/bin/headwork.exe"),
            actor: Actor::User,
        }
    };
}

fn add_item(w: &mut World, text: &str) -> i64 {
    add_shaped(w, text, ItemShape::default())
}

fn add_shaped(w: &mut World, text: &str, shape: ItemShape) -> i64 {
    let env = env!(w);
    backlog::add(
        &mut w.store,
        &env,
        &AddRequest {
            project: "demo".to_owned(),
            text: text.to_owned(),
            title: None,
            section: None,
            owner: None,
            not_before: None,
            due: None,
            notes: Vec::new(),
            shape,
        },
    )
    .unwrap();
    w.store
        .backlog_items(&BacklogFilter::default())
        .unwrap()
        .last()
        .unwrap()
        .id
}

/// Records the detached commands a park or resume would start, and starts nothing. With `db` it also records the
/// machine mode the store was in when each command started; with `fail` it refuses to start.
#[derive(Debug, Default)]
struct RecordDetach {
    started: std::cell::RefCell<Vec<Vec<String>>>,
    logs: std::cell::RefCell<Vec<PathBuf>>,
    modes: std::cell::RefCell<Vec<String>>,
    db: Option<PathBuf>,
    fail: bool,
}

impl Detach for RecordDetach {
    fn detach(&self, command: &mut Command, log: &Path) -> anyhow::Result<u32> {
        if self.fail {
            anyhow::bail!("no such program");
        }
        let argv = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        self.started.borrow_mut().push(argv);
        self.logs.borrow_mut().push(log.to_path_buf());
        if let Some(db) = &self.db {
            let store = Store::open_read_only(db)?;
            self.modes
                .borrow_mut()
                .push(store.machine_mode()?.to_string());
        }
        Ok(4242)
    }
}

fn write(w: &mut World, action: &WriteAction) -> WriteAnswer {
    write_detached(w, action, &RecordDetach::default())
}

fn write_detached(w: &mut World, action: &WriteAction, detach: &RecordDetach) -> WriteAnswer {
    write_with_git(w, action, detach, &headwork_adapters::git::FakeGit::new())
}

fn write_with_git(
    w: &mut World,
    action: &WriteAction,
    detach: &RecordDetach,
    git: &headwork_adapters::git::FakeGit,
) -> WriteAnswer {
    let env = env!(w);
    actions::run(&mut w.store, &env, git, detach, action)
}

fn item_write(w: &mut World, id: i64, verb: ItemVerb) -> WriteAnswer {
    write(w, &WriteAction::Item { id, verb })
}

fn status(w: &World, id: i64) -> BacklogStatus {
    w.store.backlog_item(id).unwrap().draft.status
}

fn analyzer_of(answer: &WriteAnswer) -> String {
    answer.body["results"][0]["spawned"]["task"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn close_analyzer(w: &mut World, name: &str) {
    let task = w.store.find_task(name).unwrap().unwrap();
    w.store
        .transition(task.id, &Trigger::ForceClose, Actor::User)
        .unwrap();
    w.store
        .transition(
            task.id,
            &Trigger::Cleaned(CleanupFacts {
                pane_gone: true,
                processes_gone: true,
                worktree: WorktreeEnd::Removed,
            }),
            Actor::Tick,
        )
        .unwrap();
}

fn in_review(w: &mut World, text: &str) -> i64 {
    let id = add_shaped(
        w,
        text,
        ItemShape {
            plan: ItemPlan {
                brief: Some(format!("Goal: {text}.")),
                ..ItemPlan::default()
            },
            ..ItemShape::default()
        },
    );
    let answer = write(
        w,
        &WriteAction::Analyze {
            ids: vec![id],
            note: None,
        },
    );
    assert_eq!(answer.status, 200, "{}", answer.body);
    let name = analyzer_of(&answer);
    close_analyzer(w, &name);
    assert!(w.store.analysis_blocked(id).unwrap(), "{id} is in review");
    id
}

fn dash_events(w: &World) -> Vec<serde_json::Value> {
    w.store
        .events(EventFilter {
            task: None,
            limit: 500,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == EVENT_DASH_WRITE)
        .map(|event| event.data)
        .collect()
}

fn last_event(w: &World, action: &str, items: &[i64]) {
    let events = dash_events(w);
    let last = events.last().expect("a dash-write event");
    assert_eq!(last["action"], action, "{last}");
    assert_eq!(last["items"], serde_json::json!(items), "{last}");
}

#[test]
fn add_creates_the_item_and_logs_the_write() {
    let mut w = analysis_world();
    let action = WriteAction::Add {
        project: "demo".to_owned(),
        text: "A new idea".to_owned(),
        notes: Vec::new(),
        section: None,
        plan: ItemPlan::default(),
    };
    let answer = write(&mut w, &action);
    assert_eq!(answer.status, 200, "{}", answer.body);
    let items = w.store.backlog_items(&BacklogFilter::default()).unwrap();
    assert!(
        items
            .iter()
            .any(|item| item.draft.text.contains("A new idea"))
    );
    last_event(&w, "add", &[]);
    assert_eq!(dash_events(&w)[0]["status"], 200);
}

#[test]
fn analyze_spawns_an_analyzer_and_refuses_a_for_you_item() {
    let mut w = analysis_world();
    let idea = add_item(&mut w, "Weigh me");
    let answer = write(
        &mut w,
        &WriteAction::Analyze {
            ids: vec![idea],
            note: None,
        },
    );
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(status(&w, idea), BacklogStatus::InProgress);
    assert!(w.store.find_task(&analyzer_of(&answer)).unwrap().is_some());
    last_event(&w, "analyze", &[idea]);
    let mine = add_item(&mut w, "For you: mine");
    let refused = write(
        &mut w,
        &WriteAction::Analyze {
            ids: vec![mine],
            note: None,
        },
    );
    assert_eq!(refused.status, 409, "{}", refused.body);
    assert!(
        refused.body["results"][0]["refused"]
            .as_str()
            .unwrap()
            .contains("For you"),
        "{}",
        refused.body
    );
    last_event(&w, "analyze", &[mine]);
}

#[test]
fn start_on_an_idea_never_analyzed_is_refused() {
    let mut w = analysis_world();
    let idea = add_item(&mut w, "Never weighed");
    let answer = item_write(&mut w, idea, ItemVerb::Start);
    assert_eq!(answer.status, 409, "{}", answer.body);
    assert!(
        answer.body["error"]
            .as_str()
            .unwrap()
            .contains("never analyzed"),
        "{}",
        answer.body
    );
    assert_eq!(status(&w, idea), BacklogStatus::Backlog);
    let last = dash_events(&w).pop().unwrap();
    assert_eq!(last["action"], "start", "{last}");
    assert_eq!(last["status"], 409, "{last}");
    assert!(
        last["error"].as_str().unwrap().contains("never analyzed"),
        "{last}"
    );
}

#[test]
fn start_on_an_item_under_review_unblocks_it_and_spawns_from_the_plan() {
    let mut w = analysis_world();
    let id = in_review(&mut w, "Approve it");
    let answer = item_write(&mut w, id, ItemVerb::Start);
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert!(!w.store.analysis_blocked(id).unwrap());
    assert_eq!(status(&w, id), BacklogStatus::InProgress);
    let spawned = answer.body.get("spawned").is_some();
    let failed = answer.body.get("spawn_failed").is_some();
    assert!(
        spawned ^ failed,
        "exactly one of spawned and spawn_failed: {}",
        answer.body
    );
    assert!(
        spawned,
        "the plain item spawned from its plan: {}",
        answer.body
    );
    last_event(&w, "start", &[id]);
}

fn flagged(kind: &str) -> ItemShape {
    ItemShape {
        plan: ItemPlan {
            task_kind: Some(kind.to_owned()),
            model: Some("sonnet".to_owned()),
            review: Some(2),
            ..ItemPlan::default()
        },
        ..ItemShape::default()
    }
}

#[test]
fn add_stores_the_flags_the_user_chose_as_the_item_s_plan() {
    let mut w = analysis_world();
    let action = WriteAction::parse(
        WritePath::Add,
        br#"{"project":"demo","text":"Small fix","kind":"code","model":"opus","review":3,"close":"silent","merge":"ask"}"#,
    )
    .unwrap();
    let answer = write(&mut w, &action);
    assert_eq!(answer.status, 200, "{}", answer.body);
    let id = w
        .store
        .backlog_items(&BacklogFilter::default())
        .unwrap()
        .last()
        .unwrap()
        .id;
    let plan = w.store.backlog_plan(id).unwrap();
    assert_eq!(plan.task_kind.as_deref(), Some("code"), "{plan:?}");
    assert_eq!(plan.model.as_deref(), Some("opus"), "{plan:?}");
    assert_eq!(plan.review, Some(3), "{plan:?}");
}

#[test]
fn start_now_spawns_an_item_never_analyzed_from_the_user_s_flags_and_links_it() {
    let mut w = analysis_world();
    let id = add_shaped(&mut w, "Rename the flag", flagged("code"));
    let answer = item_write(&mut w, id, ItemVerb::StartNow);
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(status(&w, id), BacklogStatus::InProgress);
    let item = w.store.backlog_item(id).unwrap();
    let task = item.task.expect("the item is linked to its task");
    assert!(task.name.contains("rename"), "{}", task.name);
    let stored = w.store.find_task(&task.name).unwrap().unwrap();
    assert_eq!(stored.kind, "code");
    assert_eq!(stored.model.to_string(), "sonnet");
    let moved = w
        .store
        .events(EventFilter {
            task: None,
            limit: 500,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "backlog-moved" && event.data["item"] == id)
        .map(|event| event.data)
        .next_back()
        .expect("the move into progress");
    assert_eq!(moved["reason"], backlog::START_NOW_REASON, "{moved}");
    assert_eq!(moved["kind"], "start", "{moved}");
    let created = w
        .store
        .events(EventFilter {
            task: Some(headwork_store::TaskId(task.id)),
            limit: 50,
        })
        .unwrap()
        .into_iter()
        .find(|event| event.kind == "task-created")
        .expect("the task's creation event")
        .data;
    assert_eq!(created["decided_by"], "user", "{created}");
    assert_eq!(created["review"], 2, "{created}");
    last_event(&w, "start-now", &[id]);
    assert!(
        !w.store.analysis_logged(id).unwrap(),
        "no analysis was made"
    );
}

#[test]
fn start_now_takes_the_flag_table_for_a_ticket_with_no_flags() {
    let mut w = analysis_world();
    let id = add_item(&mut w, "Plain request");
    let answer = item_write(&mut w, id, ItemVerb::StartNow);
    assert_eq!(answer.status, 200, "{}", answer.body);
    let task = w.store.backlog_item(id).unwrap().task.unwrap();
    let stored = w.store.find_task(&task.name).unwrap().unwrap();
    assert_eq!(stored.kind, "code");
}

#[test]
fn start_now_refuses_what_it_must_not_start() {
    let mut w = analysis_world();
    let review = add_shaped(&mut w, "Needs a plan", flagged("review"));
    let answer = item_write(&mut w, review, ItemVerb::StartNow);
    assert_eq!(answer.status, 409, "{}", answer.body);
    assert!(
        answer.body["error"]
            .as_str()
            .unwrap()
            .contains("start_now_kinds"),
        "{}",
        answer.body
    );
    assert_eq!(status(&w, review), BacklogStatus::Backlog);

    let epic = add_shaped(
        &mut w,
        "An epic",
        ItemShape {
            kind: Some(ItemKind::Epic),
            ..ItemShape::default()
        },
    );
    let answer = item_write(&mut w, epic, ItemVerb::StartNow);
    assert_eq!(answer.status, 409, "{}", answer.body);
    assert_eq!(status(&w, epic), BacklogStatus::Backlog);

    let child = add_shaped(
        &mut w,
        "A child",
        ItemShape {
            parent: Some(epic),
            ..ItemShape::default()
        },
    );
    let answer = item_write(&mut w, child, ItemVerb::StartNow);
    assert_eq!(answer.status, 409, "{}", answer.body);

    let analyzed = in_review(&mut w, "Already weighed");
    let answer = item_write(&mut w, analyzed, ItemVerb::StartNow);
    assert_eq!(answer.status, 409, "{}", answer.body);

    let started = add_item(&mut w, "Started once");
    assert_eq!(item_write(&mut w, started, ItemVerb::StartNow).status, 200);
    let again = item_write(&mut w, started, ItemVerb::StartNow);
    assert_eq!(again.status, 409, "{}", again.body);
    for event in dash_events(&w)
        .iter()
        .filter(|event| event["action"] == "start-now")
    {
        assert!(event["status"] == 409 || event["status"] == 200, "{event}");
    }
}

#[test]
fn start_now_follows_the_configured_kinds() {
    let mut w = analysis_world();
    let text = std::fs::read_to_string(w.home.config_path()).unwrap();
    let text = format!("{text}\n[dispatch]\nstart_now_kinds = [\"explore\"]\n");
    w.config = Config::parse_tuned(&text, "test").unwrap();
    let code = add_shaped(&mut w, "A code task", flagged("code"));
    let answer = item_write(&mut w, code, ItemVerb::StartNow);
    assert_eq!(answer.status, 409, "{}", answer.body);
    let explore = add_shaped(&mut w, "A question", flagged("explore"));
    let answer = item_write(&mut w, explore, ItemVerb::StartNow);
    assert_eq!(answer.status, 200, "{}", answer.body);
}

#[test]
fn later_parks_an_item_under_review_back_in_the_backlog() {
    let mut w = analysis_world();
    let id = in_review(&mut w, "Park me");
    let answer = item_write(&mut w, id, ItemVerb::Later);
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(status(&w, id), BacklogStatus::Backlog);
    last_event(&w, "later", &[id]);
}

#[test]
fn reanalyze_with_a_note_spawns_again_and_keeps_the_note() {
    let mut w = analysis_world();
    let id = in_review(&mut w, "Look again");
    let action = WriteAction::Reanalyze {
        id,
        note: Some("narrow it to the CLI".to_owned()),
    };
    let answer = write(&mut w, &action);
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(status(&w, id), BacklogStatus::InProgress);
    let notes = format!("{:?}", w.store.backlog_item(id).unwrap().draft.notes);
    assert!(notes.contains("narrow it to the CLI"), "{notes}");
    last_event(&w, "reanalyze", &[id]);
}

#[test]
fn cancel_reports_each_item_and_answers_409_when_none_was_cancelled() {
    let mut w = analysis_world();
    let first = add_item(&mut w, "Cancel me");
    let second = add_item(&mut w, "Cancelled already");
    let env = env!(w);
    backlog::cancel(&mut w.store, &env, second, None).unwrap();
    let both = WriteAction::Cancel {
        ids: vec![first, second],
        reason: Some("not needed".to_owned()),
    };
    let answer = write(&mut w, &both);
    assert_eq!(answer.status, 200, "{}", answer.body);
    let results = answer.body["results"].as_array().unwrap();
    assert_eq!(results.len(), 2, "{}", answer.body);
    assert!(
        results[0].get("change").is_some() && results[0].get("refused").is_none(),
        "{}",
        answer.body
    );
    assert!(
        results[1].get("refused").is_some() && results[1].get("change").is_none(),
        "{}",
        answer.body
    );
    assert_eq!(status(&w, first).kind(), ItemStatus::Cancelled);
    last_event(&w, "cancel", &[first, second]);
    let only = WriteAction::Cancel {
        ids: vec![second],
        reason: None,
    };
    let refused = write(&mut w, &only);
    assert_eq!(refused.status, 409, "{}", refused.body);
    assert!(
        refused.body["results"][0]["refused"].is_string(),
        "{}",
        refused.body
    );
}

fn block(w: &mut World, id: i64, reason: BlockReason) {
    let lost = BacklogMove::new(
        Target::Blocked {
            reason,
            note: Some("gone".to_owned()),
        },
        BacklogActor::Headwork,
        Actor::Tick,
        true,
    );
    w.store.move_backlog_item(id, &lost).unwrap();
}

fn lose_task(w: &mut World, id: i64, _name: &str) {
    block(w, id, BlockReason::TaskLost);
}

fn start_then_block(w: &mut World, id: i64) {
    let start = BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
        .with_via(MoveVia::Spawn);
    w.store.move_backlog_item(id, &start).unwrap();
    block(w, id, BlockReason::TaskLost);
}

fn started_then_dropped(w: &mut World, text: &str) -> (i64, String) {
    let id = in_review(w, text);
    let started = item_write(w, id, ItemVerb::Start);
    assert_eq!(started.status, 200, "{}", started.body);
    let name = started.body["spawned"]["task"].as_str().unwrap().to_owned();
    lose_task(w, id, &name);
    assert_eq!(
        status(w, id).block().map(|block| block.reason),
        Some(BlockReason::TaskLost),
        "#{id} is lost"
    );
    (id, name)
}

#[test]
fn retry_respawns_an_analyzed_lost_item_counts_it_and_writes_its_brief() {
    let mut w = analysis_world();
    let (id, name) = started_then_dropped(&mut w, "Lose me");
    assert_eq!(w.store.backlog_respawns(id).unwrap(), 0);
    let retried = item_write(&mut w, id, ItemVerb::Retry);
    assert_eq!(retried.status, 200, "{}", retried.body);
    let spawned = retried.body["respawned"]["task"].as_str().unwrap();
    assert_ne!(spawned, name, "a new task");
    let task = w.store.find_task(spawned).unwrap().unwrap();
    assert!(Path::new(&task.brief_path).exists(), "{}", task.brief_path);
    assert_eq!(w.store.backlog_respawns(id).unwrap(), 1);
    assert_eq!(status(&w, id), BacklogStatus::InProgress);
    last_event(&w, "retry", &[id]);
}

fn spawn_from_brief(w: &mut World, id: i64, slug: &str, text: &str) -> String {
    let brief = w.home.root().join(format!("{slug}-brief.md"));
    std::fs::write(&brief, text).unwrap();
    let env = env!(w);
    let request = headwork::ops::spawn::SpawnRequest {
        holds: headwork_core::backlog::TaskHolds::default(),
        request: headwork_core::TaskRequest {
            project: headwork_core::ProjectName::new("demo").unwrap(),
            slug: headwork_core::Slug::new(slug).unwrap(),
            kind: "code".to_owned(),
            model: Some(headwork_core::Model::Sonnet),
            effort: None,
            in_main: false,
            keep: false,
            close: headwork_core::CloseMode::Confirm,
            review: None,
            decision: None,
            merge: headwork_core::MergeMode::Ask,
        },
        brief: &brief,
        depends_on: None,
        permission_mode: headwork_core::PermissionMode::Auto,
        allow_ask: &[],
        epic: None,
    };
    backlog::spawn_linked(&mut w.store, &env, &request, Some(id), MoveVia::Spawn)
        .unwrap()
        .task
        .name
        .to_string()
}

#[test]
fn retry_respawns_an_item_never_analyzed_from_the_brief_of_its_lost_task() {
    let mut w = analysis_world();
    let id = add_item(&mut w, "Spawned by hand");
    let name = spawn_from_brief(&mut w, id, "by-hand", "# Do the thing\n");
    lose_task(&mut w, id, &name);
    assert!(!w.store.item_analyzed(id).unwrap());
    let retried = item_write(&mut w, id, ItemVerb::Retry);
    assert_eq!(retried.status, 200, "{}", retried.body);
    let spawned = retried.body["respawned"]["task"].as_str().unwrap();
    assert_ne!(spawned, name, "a new task");
    let task = w.store.find_task(spawned).unwrap().unwrap();
    let brief = std::fs::read_to_string(&task.brief_path).unwrap();
    assert!(brief.contains("# Do the thing"), "{brief}");
    assert!(brief.contains("Before the restart"), "{brief}");
    assert_eq!(status(&w, id), BacklogStatus::InProgress);
}

#[test]
fn cancel_task_drops_and_closes_a_live_task_and_its_item_is_lost() {
    let mut w = analysis_world();
    let id = add_item(&mut w, "Cancel its task");
    let name = spawn_from_brief(&mut w, id, "doomed", "# Brief\n");
    let task = w.store.find_task(&name).unwrap().unwrap();
    let answer = write(&mut w, &WriteAction::CancelTask { id: task.id.0 });
    assert_eq!(answer.status, 200, "{}", answer.body);
    let after = w.store.find_task(&name).unwrap().unwrap();
    assert!(
        matches!(
            after.state,
            headwork_core::TaskState::Closing | headwork_core::TaskState::Closed
        ),
        "{:?}",
        after.state
    );
    let again = write(&mut w, &WriteAction::CancelTask { id: task.id.0 });
    assert_eq!(again.status, 409, "{}", again.body);
    assert!(again.body["error"].is_string(), "{}", again.body);
}

#[test]
fn a_refused_analysis_says_why_in_error() {
    let mut w = analysis_world();
    let id = add_item(&mut w, "Not mine");
    let first = write(
        &mut w,
        &WriteAction::Analyze {
            ids: vec![id],
            note: None,
        },
    );
    lose_task(&mut w, id, &analyzer_of(&first));
    let mut config = w.config.clone();
    config.projects.clear();
    let env = Env {
        home: &w.home,
        config: &config,
        host: &w.host,
        exe: Path::new("S:/bin/headwork.exe"),
        actor: Actor::User,
    };
    let refused = actions::run(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &RecordDetach::default(),
        &WriteAction::Reanalyze { id, note: None },
    );
    assert_eq!(refused.status, 409, "{}", refused.body);
    assert!(
        refused.body["error"]
            .as_str()
            .unwrap()
            .contains("not a project headwork runs"),
        "{}",
        refused.body
    );
}

#[test]
fn retry_accepts_a_partial_block() {
    let mut w = analysis_world();
    let (id, _) = started_then_dropped(&mut w, "Half done");
    let start = BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
        .with_via(MoveVia::Spawn);
    w.store.move_backlog_item(id, &start).unwrap();
    block(&mut w, id, BlockReason::Partial);
    let retried = item_write(&mut w, id, ItemVerb::Retry);
    assert_eq!(retried.status, 200, "{}", retried.body);
    assert_eq!(w.store.backlog_respawns(id).unwrap(), 1);
}

#[test]
fn retry_refuses_an_item_whose_lost_task_was_its_analyzer_after_an_earlier_analysis() {
    let mut w = analysis_world();
    let reviewed = in_review(&mut w, "Reviewed once");
    let again = write(
        &mut w,
        &WriteAction::Reanalyze {
            id: reviewed,
            note: None,
        },
    );
    assert_eq!(again.status, 200, "{}", again.body);
    lose_task(&mut w, reviewed, &analyzer_of(&again));
    let refused = item_write(&mut w, reviewed, ItemVerb::Retry);
    assert_eq!(refused.status, 409, "{}", refused.body);
    assert!(
        refused.body["error"]
            .to_string()
            .contains("lost its analyzer"),
        "{}",
        refused.body
    );
    assert_eq!(w.store.backlog_respawns(reviewed).unwrap(), 0);
}

#[test]
fn retry_refuses_what_it_must_not_respawn() {
    let mut w = analysis_world();

    let never = add_item(&mut w, "Never analyzed");
    let answer = write(
        &mut w,
        &WriteAction::Analyze {
            ids: vec![never],
            note: None,
        },
    );
    lose_task(&mut w, never, &analyzer_of(&answer));

    let epic = add_shaped(
        &mut w,
        "An epic",
        ItemShape {
            kind: Some(ItemKind::Epic),
            ..ItemShape::default()
        },
    );
    let child = add_shaped(
        &mut w,
        "Its child",
        ItemShape {
            parent: Some(epic),
            ..ItemShape::default()
        },
    );
    start_then_block(&mut w, child);
    start_then_block(&mut w, epic);

    let idle = add_item(&mut w, "Just waiting");

    let cases = [
        (never, "lost its analyzer"),
        (child, "belongs to an epic"),
        (epic, "is an epic"),
        (idle, "is not blocked"),
    ];
    for (id, reason) in cases {
        let before = status(&w, id);
        let refused = item_write(&mut w, id, ItemVerb::Retry);
        assert_eq!(refused.status, 409, "#{id}: {}", refused.body);
        let message = refused.body["error"].to_string();
        assert!(message.contains(reason), "#{id}: {message}");
        assert_eq!(status(&w, id), before, "#{id} stays as it was");
        assert_eq!(w.store.backlog_respawns(id).unwrap(), 0, "#{id}");
    }
}

#[test]
fn unblock_takes_an_event_block_back_to_its_previous_status() {
    let mut w = analysis_world();
    let id = add_item(&mut w, "Wait for it");
    let env = env!(w);
    backlog::block(
        &mut w.store,
        &env,
        None,
        id,
        BlockReason::Event,
        Some("a release"),
    )
    .unwrap();
    assert_eq!(
        status(&w, id).block().map(|block| block.reason),
        Some(BlockReason::Event)
    );
    let answer = item_write(&mut w, id, ItemVerb::Unblock);
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(status(&w, id), BacklogStatus::Backlog);
    last_event(&w, "unblock", &[id]);
}

#[test]
fn reopen_takes_a_done_item_back_to_the_backlog() {
    let mut w = analysis_world();
    let id = add_item(&mut w, "Finished");
    let env = env!(w);
    backlog::finish(&mut w.store, &env, id, Some("done")).unwrap();
    assert_eq!(status(&w, id).kind(), ItemStatus::Done);
    let answer = item_write(&mut w, id, ItemVerb::Reopen);
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(status(&w, id), BacklogStatus::Backlog);
    last_event(&w, "reopen", &[id]);
}

#[test]
fn read_and_unread_move_the_mark_and_log_the_write() {
    let mut w = analysis_world();
    let id = add_item(&mut w, "Explored");
    let env = env!(w);
    backlog::finish(&mut w.store, &env, id, Some("done")).unwrap();
    let ticket = write(
        &mut w,
        &WriteAction::Groom {
            project: "demo".to_owned(),
        },
    );
    let explorer = w
        .store
        .find_task(ticket.body["spawned"]["task"].as_str().unwrap())
        .unwrap()
        .unwrap();
    w.store
        .add_output(
            &NewOutput {
                item_id: id,
                task_id: Some(explorer.id.0),
                kind: OutputKind::Report,
                title: "findings",
                body: "body",
                url: None,
                path: None,
                meta: None,
                created_by: "explorer",
            },
            Actor::User,
        )
        .unwrap();
    assert_eq!(
        w.store.unread_results().unwrap().len(),
        1,
        "unread at first"
    );
    assert!(w.store.backlog_item(id).unwrap().results_read_at.is_none());

    let answer = item_write(&mut w, id, ItemVerb::Read);
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert!(w.store.backlog_item(id).unwrap().results_read_at.is_some());
    assert!(w.store.unread_results().unwrap().is_empty(), "read");
    last_event(&w, "read", &[id]);

    let answer = item_write(&mut w, id, ItemVerb::Unread);
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert!(w.store.backlog_item(id).unwrap().results_read_at.is_none());
    assert_eq!(w.store.unread_results().unwrap().len(), 1, "unread again");
    last_event(&w, "unread", &[id]);
}

fn explored_item(w: &mut World, explorer: i64, text: &str) -> i64 {
    let id = add_item(w, text);
    let env = env!(w);
    backlog::finish(&mut w.store, &env, id, Some("done")).unwrap();
    w.store
        .add_output(
            &NewOutput {
                item_id: id,
                task_id: Some(explorer),
                kind: OutputKind::Report,
                title: "findings",
                body: "body",
                url: None,
                path: None,
                meta: None,
                created_by: "explorer",
            },
            Actor::User,
        )
        .unwrap();
    id
}

fn read_events(w: &World) -> Vec<i64> {
    w.store
        .events(EventFilter {
            task: None,
            limit: 500,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == headwork_store::EVENT_ITEM_READ)
        .map(|event| event.data["item"].as_i64().unwrap())
        .collect()
}

#[test]
fn read_all_marks_every_unread_result_with_one_event_each_and_a_worker_is_refused() {
    let mut w = analysis_world();
    let ticket = write(
        &mut w,
        &WriteAction::Groom {
            project: "demo".to_owned(),
        },
    );
    let explorer = w
        .store
        .find_task(ticket.body["spawned"]["task"].as_str().unwrap())
        .unwrap()
        .unwrap()
        .id
        .0;
    let first = explored_item(&mut w, explorer, "First explored");
    let second = explored_item(&mut w, explorer, "Second explored");
    assert_eq!(w.store.unread_results().unwrap().len(), 2, "two unread");

    let env = Env {
        actor: Actor::Worker,
        ..env!(w)
    };
    let refused = actions::run(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &RecordDetach::default(),
        &post("/api/items/read-all", "{}"),
    );
    assert_ne!(refused.status, 200, "{}", refused.body);
    assert_eq!(w.store.unread_results().unwrap().len(), 2, "nothing marked");
    assert!(read_events(&w).is_empty(), "no event");

    let answer = write(&mut w, &post("/api/items/read-all", "{}"));
    assert_eq!(answer.status, 200, "{}", answer.body);
    let mut marked: Vec<i64> = answer.body["marked"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_i64().unwrap())
        .collect();
    marked.sort_unstable();
    assert_eq!(marked, vec![first, second], "{}", answer.body);
    assert!(w.store.unread_results().unwrap().is_empty(), "all read");
    let mut events = read_events(&w);
    events.sort_unstable();
    assert_eq!(events, vec![first, second], "one item-read each");

    let again = write(&mut w, &post("/api/items/read-all", "{}"));
    assert_eq!(again.status, 200, "{}", again.body);
    assert_eq!(again.body["marked"], serde_json::json!([]), "nothing left");
    assert_eq!(read_events(&w).len(), 2, "no new event");
}

#[test]
fn read_all_takes_an_empty_body_only_and_needs_the_token() {
    assert_eq!(refused_body("/api/items/read-all", r#"{"id":3}"#), 400);
    assert_eq!(refused_body("/api/items/read-all", r#"{"all":true}"#), 400);
    let (w, port, token, _db) = serve_world();
    let hex = token.hex();
    let path = "/api/items/read-all";
    let without_token = send(
        port,
        &request(
            "POST",
            path,
            port,
            &without(good(port, &hex), "X-Headwork-Token"),
            "{}",
        ),
    );
    assert_eq!(without_token.status, 403, "{}", without_token.body);
    let ok = send(port, &request("POST", path, port, &good(port, &hex), "{}"));
    assert_eq!(ok.status, 200, "{}", ok.body);
    assert!(ok.body.contains("\"marked\""), "{}", ok.body);
    drop(w);
}

#[test]
fn the_go_button_sets_the_go_of_an_analyzed_item_and_starts_an_idea_never_analyzed() {
    let mut w = analysis_world();
    let analyzed = in_review(&mut w, "Analyzed");
    let idea = add_item(&mut w, "Never analyzed");
    let go = write(
        &mut w,
        &WriteAction::Go {
            ids: vec![analyzed],
            on: true,
        },
    );
    assert_eq!(go.status, 200, "{}", go.body);
    assert!(w.store.backlog_item(analyzed).unwrap().go_at.is_some());
    let refused = write(
        &mut w,
        &WriteAction::Go {
            ids: vec![idea],
            on: true,
        },
    );
    assert_eq!(refused.status, 409, "{}", refused.body);
    assert!(w.store.backlog_item(idea).unwrap().go_at.is_none());
    let started = item_write(&mut w, idea, ItemVerb::StartNow);
    assert_eq!(started.status, 200, "{}", started.body);
    assert_eq!(status(&w, idea), BacklogStatus::InProgress);
    assert!(
        WritePath::of("/api/items/1/groom").is_none(),
        "the groom item action is gone"
    );
}

#[test]
fn drop_cancelled_deps_frees_an_item_blocked_for_a_cancelled_dependency() {
    let mut w = analysis_world();
    let dep = add_item(&mut w, "Dependency");
    let id = add_item(&mut w, "Waiter");
    {
        let env = env!(w);
        backlog::depend(&mut w.store, &env, id, &[dep]).unwrap();
    }
    let refused = item_write(&mut w, id, ItemVerb::DropCancelledDeps);
    assert_eq!(refused.status, 409, "{}", refused.body);
    let env = env!(w);
    backlog::cancel(&mut w.store, &env, dep, None).unwrap();
    assert_eq!(
        status(&w, id).block().map(|block| block.reason),
        Some(BlockReason::DepCancelled)
    );
    let answer = item_write(&mut w, id, ItemVerb::DropCancelledDeps);
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(w.store.backlog_item(id).unwrap().deps, Vec::<i64>::new());
    assert_eq!(status(&w, id), BacklogStatus::Backlog);
    last_event(&w, "drop-cancelled-deps", &[id]);
}

#[test]
fn start_deps_analyzes_the_idea_on_the_frontier_and_refuses_an_id_off_it() {
    let mut w = analysis_world();
    let far = add_item(&mut w, "Far");
    let near = add_item(&mut w, "Near");
    let top = add_item(&mut w, "Top");
    {
        let env = env!(w);
        backlog::depend(&mut w.store, &env, near, &[far]).unwrap();
        backlog::depend(&mut w.store, &env, top, &[near]).unwrap();
    }
    let off = write(
        &mut w,
        &post(
            &format!("/api/items/{top}/start-deps"),
            &format!(r#"{{"ids":[{near}]}}"#),
        ),
    );
    assert_eq!(off.status, 409, "{}", off.body);
    let started = write(&mut w, &post(&format!("/api/items/{top}/start-deps"), "{}"));
    assert_eq!(started.status, 200, "{}", started.body);
    assert_eq!(started.body["results"][0]["item"], far);
    assert_eq!(started.body["results"][0]["action"], "Analyze");
    assert_eq!(started.body["results"][0]["started"], true);
    last_event(&w, "start-deps", &[top]);
    let again = write(&mut w, &post(&format!("/api/items/{top}/start-deps"), "{}"));
    assert_eq!(again.status, 409, "{}", again.body);
}

fn post(path: &str, body: &str) -> WriteAction {
    WriteAction::parse(WritePath::of(path).unwrap(), body.as_bytes()).unwrap()
}

fn refused_body(path: &str, body: &str) -> u16 {
    WriteAction::parse(WritePath::of(path).unwrap(), body.as_bytes())
        .unwrap_err()
        .status
}

#[test]
fn edit_changes_the_fields_and_clears_a_date_with_null() {
    let mut w = analysis_world();
    let id = add_item(&mut w, "Old text");
    let action = post(
        &format!("/api/items/{id}/edit"),
        r#"{"text":"New text","project":"demo","not_before":"2026-12-20","due":"2026-12-31","owner":"user",
            "append":"a note","section":"Ideas","review":2,"model":"sonnet","effort":"medium"}"#,
    );
    let answer = write(&mut w, &action);
    assert_eq!(answer.status, 200, "{}", answer.body);
    let item = w.store.backlog_item(id).unwrap();
    assert_eq!(item.draft.text, "New text");
    assert_eq!(item.draft.not_before.unwrap().as_str(), "2026-12-20");
    assert_eq!(item.draft.due.unwrap().as_str(), "2026-12-31");
    assert_eq!(item.draft.section.as_deref(), Some("Ideas"));
    assert!(item.draft.notes.contains(&"a note".to_owned()));
    let plan = w.store.backlog_plan(id).unwrap();
    assert_eq!(plan.review, Some(2));
    assert_eq!(plan.model.as_deref(), Some("sonnet"));
    last_event(&w, "edit", &[id]);

    let cleared = write(
        &mut w,
        &post(
            &format!("/api/items/{id}/edit"),
            r#"{"not_before":null,"due":null,"section":null}"#,
        ),
    );
    assert_eq!(cleared.status, 200, "{}", cleared.body);
    let item = w.store.backlog_item(id).unwrap();
    assert!(
        item.draft.not_before.is_none() && item.draft.due.is_none() && item.draft.section.is_none()
    );
    assert_eq!(item.draft.text, "New text", "an absent field stays");
}

#[test]
fn edit_moves_an_item_under_an_epic_and_out_again() {
    let mut w = analysis_world();
    let epic = add_shaped(
        &mut w,
        "An epic",
        ItemShape {
            kind: Some(ItemKind::Epic),
            ..ItemShape::default()
        },
    );
    let id = add_item(&mut w, "A child");
    let into = write(
        &mut w,
        &post(
            &format!("/api/items/{id}/edit"),
            &format!(r#"{{"parent":{epic}}}"#),
        ),
    );
    assert_eq!(into.status, 200, "{}", into.body);
    assert_eq!(w.store.backlog_item(id).unwrap().parent, Some(epic));
    let out = write(
        &mut w,
        &post(&format!("/api/items/{id}/edit"), r#"{"parent":null}"#),
    );
    assert_eq!(out.status, 200, "{}", out.body);
    assert_eq!(w.store.backlog_item(id).unwrap().parent, None);
}

#[test]
fn edit_bodies_are_checked() {
    for body in [
        r#"{"unknown":1}"#,
        r#"{"not_before":"2026-13-40"}"#,
        r#"{"review":9}"#,
        r#"{"owner":"nobody"}"#,
        r#"{"parent":0}"#,
        r#"{"merge":"sometimes"}"#,
        r#"{"scene":"a\nb"}"#,
    ] {
        assert_eq!(refused_body("/api/items/3/edit", body), 400, "{body}");
    }
    let long = "s".repeat(101);
    assert_eq!(
        refused_body("/api/items/3/edit", &format!(r#"{{"scene":"{long}"}}"#)),
        400,
        "a 101-character scene"
    );
    assert_eq!(
        refused_body(
            "/api/items",
            &format!(r#"{{"text":"x","project":"demo","scene":"{long}"}}"#)
        ),
        400,
        "a 101-character scene on an add"
    );
    assert_eq!(
        refused_body(
            "/api/items",
            r#"{"text":"x","project":"demo","scene":"a\u0007b"}"#
        ),
        400,
        "a control character in a scene on an add"
    );
    let mut w = analysis_world();
    let answer = write(&mut w, &post("/api/items/99/edit", r#"{"text":"x"}"#));
    assert_eq!(answer.status, 409, "{}", answer.body);
}

#[test]
fn depend_and_undepend_block_and_free_an_item() {
    let mut w = analysis_world();
    let dep = add_item(&mut w, "Dependency");
    let id = add_item(&mut w, "Waiter");
    let answer = write(
        &mut w,
        &post(
            &format!("/api/items/{id}/depend"),
            &format!(r#"{{"on":[{dep}]}}"#),
        ),
    );
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(w.store.backlog_item(id).unwrap().deps, vec![dep]);
    assert_eq!(
        status(&w, id).block().map(|block| block.reason),
        Some(BlockReason::Depends)
    );
    last_event(&w, "depend", &[id]);

    let own = write(
        &mut w,
        &post(
            &format!("/api/items/{id}/depend"),
            &format!(r#"{{"on":[{id}]}}"#),
        ),
    );
    assert_eq!(own.status, 409, "{}", own.body);
    let cycle = write(
        &mut w,
        &post(
            &format!("/api/items/{dep}/depend"),
            &format!(r#"{{"on":[{id}]}}"#),
        ),
    );
    assert_eq!(cycle.status, 409, "{}", cycle.body);

    let freed = write(
        &mut w,
        &post(
            &format!("/api/items/{id}/undepend"),
            &format!(r#"{{"on":{dep}}}"#),
        ),
    );
    assert_eq!(freed.status, 200, "{}", freed.body);
    assert_eq!(status(&w, id), BacklogStatus::Backlog);
    last_event(&w, "undepend", &[id]);
    let again = write(
        &mut w,
        &post(
            &format!("/api/items/{id}/undepend"),
            &format!(r#"{{"on":{dep}}}"#),
        ),
    );
    assert_eq!(again.status, 409, "{}", again.body);
    assert_eq!(refused_body("/api/items/1/depend", r#"{"on":[]}"#), 400);
}

#[test]
fn block_takes_a_decision_or_an_event_with_a_note_and_unblock_returns() {
    let mut w = analysis_world();
    let id = add_item(&mut w, "Waits");
    let answer = write(
        &mut w,
        &post(
            &format!("/api/items/{id}/block"),
            r#"{"reason":"event","note":"after the release"}"#,
        ),
    );
    assert_eq!(answer.status, 200, "{}", answer.body);
    let block = status(&w, id).block().cloned().unwrap();
    assert_eq!(block.reason, BlockReason::Event);
    assert_eq!(block.note.as_deref(), Some("after the release"));
    last_event(&w, "block", &[id]);
    assert_eq!(item_write(&mut w, id, ItemVerb::Unblock).status, 200);
    assert_eq!(status(&w, id), BacklogStatus::Backlog);
    let decision = write(
        &mut w,
        &post(
            &format!("/api/items/{id}/block"),
            r#"{"reason":"decision","note":"which one?"}"#,
        ),
    );
    assert_eq!(decision.status, 200, "{}", decision.body);
    assert_eq!(
        status(&w, id).block().map(|block| block.reason),
        Some(BlockReason::Decision)
    );
    assert_eq!(
        refused_body("/api/items/1/block", r#"{"reason":"depends","note":"x"}"#),
        400
    );
    assert_eq!(
        refused_body("/api/items/1/block", r#"{"reason":"event","note":"  "}"#),
        400
    );
    assert_eq!(
        refused_body("/api/items/1/block", r#"{"reason":"event"}"#),
        400
    );
}

#[test]
fn go_sets_the_go_of_several_items_and_reports_each_refusal() {
    let mut w = analysis_world();
    let first = in_review(&mut w, "First analyzed");
    let second = in_review(&mut w, "Second analyzed");
    let idea = add_item(&mut w, "Never analyzed");
    let on = write(
        &mut w,
        &WriteAction::Go {
            ids: vec![first, second, idea],
            on: true,
        },
    );
    assert_eq!(on.status, 200, "{}", on.body);
    assert!(w.store.backlog_item(first).unwrap().go_at.is_some());
    assert!(w.store.backlog_item(second).unwrap().go_at.is_some());
    assert!(w.store.backlog_item(idea).unwrap().go_at.is_none());
    let results = on.body["results"].as_array().unwrap();
    assert_eq!(results[2]["status"], 409, "{}", on.body);
    let off = write(
        &mut w,
        &WriteAction::Go {
            ids: vec![first, second],
            on: false,
        },
    );
    assert_eq!(off.status, 200, "{}", off.body);
    assert!(w.store.backlog_item(first).unwrap().go_at.is_none());
    let none = write(
        &mut w,
        &WriteAction::Go {
            ids: vec![idea],
            on: true,
        },
    );
    assert_eq!(none.status, 409, "{}", none.body);
    assert_eq!(
        refused_body("/api/items/go", r#"{"ids":[],"on":true}"#),
        400
    );
    assert_eq!(refused_body("/api/items/go", r#"{"ids":[1]}"#), 400);
}

fn order_of(w: &World) -> Vec<i64> {
    w.store
        .backlog_items(&BacklogFilter::default())
        .unwrap()
        .iter()
        .map(|item| item.id)
        .collect()
}

#[test]
fn order_puts_an_item_before_another_or_last_and_the_flagged_ones_keep_the_order() {
    let mut w = analysis_world();
    let a = in_review(&mut w, "A analyzed");
    let b = in_review(&mut w, "B analyzed");
    let c = in_review(&mut w, "C analyzed");
    assert_eq!(order_of(&w), vec![a, b, c]);
    let flagged = write(
        &mut w,
        &WriteAction::Go {
            ids: vec![a, b, c],
            on: true,
        },
    );
    assert_eq!(flagged.status, 200, "{}", flagged.body);

    let first = write(
        &mut w,
        &post("/api/items/order", &format!(r#"{{"id":{c},"before":{a}}}"#)),
    );
    assert_eq!(first.status, 200, "{}", first.body);
    assert_eq!(order_of(&w), vec![c, a, b]);
    last_event(&w, "order", &[c, a]);

    let last = write(
        &mut w,
        &post(
            "/api/items/order",
            &format!(r#"{{"id":{c},"before":null}}"#),
        ),
    );
    assert_eq!(last.status, 200, "{}", last.body);
    assert_eq!(order_of(&w), vec![a, b, c]);
    let middle = write(
        &mut w,
        &post("/api/items/order", &format!(r#"{{"id":{a},"before":{c}}}"#)),
    );
    assert_eq!(middle.status, 200, "{}", middle.body);
    assert_eq!(order_of(&w), vec![b, a, c]);
    let same = write(
        &mut w,
        &post("/api/items/order", &format!(r#"{{"id":{a},"before":{a}}}"#)),
    );
    assert_eq!(same.status, 409, "{}", same.body);
    let unknown = write(
        &mut w,
        &post("/api/items/order", &format!(r#"{{"id":{a},"before":999}}"#)),
    );
    assert_eq!(unknown.status, 409, "{}", unknown.body);
    assert_eq!(
        order_of(&w),
        vec![b, a, c],
        "a refused order changes nothing"
    );
    assert_eq!(refused_body("/api/items/order", r#"{"id":0}"#), 400);
    assert_eq!(refused_body("/api/items/order", r#"{"before":2}"#), 400);
}

#[test]
fn a_groom_ticket_starts_a_read_only_explorer_on_its_own_item() {
    let mut w = analysis_world();
    let answer = write(
        &mut w,
        &WriteAction::Groom {
            project: "demo".to_owned(),
        },
    );
    assert_eq!(answer.status, 200, "{}", answer.body);
    let started = &answer.body["spawned"];
    assert!(started.is_object(), "{}", answer.body);
    let id = started["item"].as_i64().unwrap();
    let item = w.store.backlog_item(id).unwrap();
    assert_eq!(item.draft.text, headwork::ops::groom::GROOM_TEXT);
    assert_eq!(status(&w, id), BacklogStatus::InProgress);
    let task = w
        .store
        .find_task(started["task"].as_str().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(task.kind, "explore");
    let refused = write(
        &mut w,
        &WriteAction::Groom {
            project: "nowhere".to_owned(),
        },
    );
    assert_ne!(refused.status, 200, "{}", refused.body);
    assert_eq!(refused_body("/api/groom", "{}"), 400);
}

#[test]
fn a_groom_ticket_whose_explorer_cannot_start_is_cancelled_not_left_open() {
    let mut w = analysis_world();
    std::fs::write(w.home.root().join("incoming"), "not a folder").unwrap();
    let refused = write(
        &mut w,
        &WriteAction::Groom {
            project: "demo".to_owned(),
        },
    );
    assert_ne!(refused.status, 200, "{}", refused.body);
    let open = w
        .store
        .backlog_items(&BacklogFilter::default())
        .unwrap()
        .into_iter()
        .filter(|item| item.draft.text == headwork::ops::groom::GROOM_TEXT)
        .collect::<Vec<_>>();
    assert_eq!(open.len(), 1, "{open:?}");
    assert_eq!(open[0].draft.status, BacklogStatus::Cancelled);
}

#[test]
fn the_new_paths_name_their_writes() {
    for (path, ok) in [
        ("/api/items/go", true),
        ("/api/groom", true),
        ("/api/items/order", true),
        ("/api/items/read-all", true),
        ("/api/items/read-all/x", false),
        ("/api/items/4/edit", true),
        ("/api/items/4/depend", true),
        ("/api/items/4/undepend", true),
        ("/api/items/4/block", true),
        ("/api/items/0/edit", false),
        ("/api/items/4/edit/x", false),
        ("/api/items/go/x", false),
    ] {
        assert_eq!(WritePath::of(path).is_some(), ok, "{path}");
    }
}

struct Reply {
    status: u16,
    head: String,
    body: String,
}

fn send(port: u16, request: &[u8]) -> Reply {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    drop(stream.write_all(request));
    let mut raw = Vec::new();
    drop(stream.read_to_end(&mut raw));
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or(0);
    Reply {
        status,
        head: head.to_ascii_lowercase(),
        body: body.to_owned(),
    }
}

type Headers = Vec<(&'static str, String)>;

fn request(method: &str, path: &str, port: u16, extra: &Headers, body: &str) -> Vec<u8> {
    let mut lines = vec![format!("{method} {path} HTTP/1.1")];
    if !extra
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("host"))
    {
        lines.push(format!("Host: 127.0.0.1:{port}"));
    }
    lines.extend(extra.iter().map(|(name, value)| format!("{name}: {value}")));
    lines.push(format!("Content-Length: {}", body.len()));
    lines.push("Connection: close".to_owned());
    let text = format!("{}\r\n\r\n{body}", lines.join("\r\n"));
    text.into_bytes()
}

fn good(port: u16, token: &str) -> Headers {
    vec![
        ("Content-Type", "application/json".to_owned()),
        ("X-Headwork-Token", token.to_owned()),
        ("Origin", format!("http://127.0.0.1:{port}")),
    ]
}

fn without(mut headers: Headers, name: &str) -> Headers {
    headers.retain(|(field, _)| !field.eq_ignore_ascii_case(name));
    headers
}

fn with(mut headers: Headers, name: &'static str, value: &str) -> Headers {
    headers.retain(|(field, _)| !field.eq_ignore_ascii_case(name));
    headers.push((name, value.to_owned()));
    headers
}

fn count(db: &Path) -> usize {
    Store::open_read_only(db)
        .unwrap()
        .backlog_items(&BacklogFilter::default())
        .unwrap()
        .len()
}

fn serve_world() -> (World, u16, Token, PathBuf) {
    serve_world_holding(Token::random())
}

fn serve_world_holding(token: Token) -> (World, u16, Token, PathBuf) {
    let w = analysis_world();
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let db = w.home.store_path();
    let options = DashOptions {
        bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
        port,
        db: db.clone(),
        takeover: false,
        open: false,
        writes: Writes::new(token.clone(), w.home.root().to_path_buf()),
    };
    std::thread::spawn(move || {
        drop(dash::serve(&options, &mut std::io::sink()));
    });
    let deadline = Instant::now() + Duration::from_secs(20);
    while !dash::is_serving(port) {
        assert!(Instant::now() < deadline, "the server did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    (w, port, token, db)
}

#[test]
fn the_live_server_admits_only_a_page_write_and_never_answers_cors() {
    let (w, port, token, db) = serve_world();
    let hex = token.hex();
    let page = send(port, &request("GET", "/", port, &Vec::new(), ""));
    assert_eq!(page.status, 200, "{}", page.head);
    assert!(!page.body.contains(&hex), "the page holds no token");
    let listing = send(port, &request("GET", "/api/backlog", port, &Vec::new(), ""));
    assert_eq!(listing.status, 200, "{}", listing.head);
    assert!(
        !listing.body.contains(&hex),
        "no GET answer holds the token"
    );
    assert!(
        !page.head.contains("access-control-allow-origin"),
        "{}",
        page.head
    );
    assert_eq!(dash_write::saved_token(w.home.root(), port), Some(token));
    assert_eq!(
        std::fs::read_to_string(dash_write::token_file(w.home.root(), port))
            .unwrap()
            .trim(),
        hex
    );

    let json = r#"{"project":"demo","text":"From the page"}"#;
    let before = count(&db);
    let ok = send(
        port,
        &request("POST", "/api/items", port, &good(port, &hex), json),
    );
    assert_eq!(ok.status, 200, "{} {}", ok.head, ok.body);
    assert!(
        !ok.head.contains("access-control-allow-origin"),
        "{}",
        ok.head
    );
    assert_eq!(count(&db), before + 1);

    refused_writes(port, &hex, &db);
    drop(w);
}

fn first_status(port: u16, request: &[u8]) -> u16 {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    stream.write_all(request).unwrap();
    let mut line = Vec::new();
    let mut byte = [0_u8; 1];
    while !line.ends_with(b"\r\n") && stream.read(&mut byte).unwrap_or(0) == 1 {
        line.push(byte[0]);
    }
    String::from_utf8_lossy(&line)
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or(0)
}

#[test]
fn the_live_server_takes_a_tailnet_request_only_with_the_login_and_its_own_origin() {
    let (w, port, token, db) = serve_world();
    let hex = token.hex();
    let name = "pc.tail1234.ts.net";
    let json = r#"{"project":"demo","text":"From the phone"}"#;
    let tailnet = vec![
        ("Host", name.to_owned()),
        ("Tailscale-User-Login", "user@example.com".to_owned()),
        ("Content-Type", "application/json".to_owned()),
        ("X-Headwork-Token", hex),
        ("Origin", format!("https://{name}")),
        ("Sec-Fetch-Site", "same-origin".to_owned()),
    ];
    let page = send(port, &request("GET", "/", port, &tailnet, ""));
    assert_eq!(page.status, 200, "{}", page.head);
    let funnel = without(tailnet.clone(), "Tailscale-User-Login");
    assert_eq!(
        send(port, &request("GET", "/", port, &funnel, "")).status,
        403,
        "no login: Funnel traffic or a rebound name"
    );
    assert_eq!(
        first_status(port, &request("GET", "/api/stream", port, &tailnet, "")),
        200,
        "the live stream through the tailnet"
    );
    assert_eq!(
        first_status(port, &request("GET", "/api/stream", port, &funnel, "")),
        403,
        "no stream without the login"
    );
    let before = count(&db);
    let written = send(port, &request("POST", "/api/items", port, &tailnet, json));
    assert_eq!(written.status, 200, "{} {}", written.head, written.body);
    assert_eq!(count(&db), before + 1, "the tailnet write ran");
    let stale = send(
        port,
        &request(
            "POST",
            "/api/items",
            port,
            &with(tailnet.clone(), "X-Headwork-Token", &"0".repeat(64)),
            json,
        ),
    );
    assert_eq!(stale.status, 403, "{}", stale.body);
    assert!(
        stale
            .body
            .contains(&format!("headwork dash --port {port} --tailnet {name}")),
        "a stale phone token names the command that gives a new one: {}",
        stale.body
    );
    let refused: Vec<(&str, Headers)> = vec![
        ("no login", without(tailnet.clone(), "Tailscale-User-Login")),
        (
            "empty login",
            with(tailnet.clone(), "Tailscale-User-Login", " "),
        ),
        (
            "loopback origin",
            with(
                tailnet.clone(),
                "Origin",
                &format!("http://127.0.0.1:{port}"),
            ),
        ),
        (
            "plain http origin",
            with(tailnet.clone(), "Origin", &format!("http://{name}")),
        ),
        (
            "upper-case origin",
            with(tailnet.clone(), "Origin", "https://PC.tail1234.ts.net"),
        ),
        (
            "another tailnet's origin",
            with(tailnet.clone(), "Origin", "https://pc.other.ts.net"),
        ),
        ("no token", without(tailnet.clone(), "X-Headwork-Token")),
        (
            "not a tailnet name",
            with(tailnet.clone(), "Host", "pc.evil.example"),
        ),
        (
            "loopback Host with a tailnet origin",
            with(tailnet.clone(), "Host", &format!("127.0.0.1:{port}")),
        ),
    ];
    for (what, headers) in refused {
        let reply = send(port, &request("POST", "/api/items", port, &headers, json));
        assert_eq!(reply.status, 403, "{what}: {}", reply.body);
    }
    assert_eq!(count(&db), before + 1, "no refused request wrote");
    drop(w);
}

fn dash_cli(home: &Path, args: &[&str]) -> std::process::Output {
    Command::new(std::env!("CARGO_BIN_EXE_headwork"))
        .args(args)
        .env("HEADWORK_HOME", home)
        .output_logged()
        .unwrap()
}

#[test]
fn dash_tailnet_prints_the_phone_address_only_with_a_token_the_server_accepts() {
    let (w, port, token, _db) = serve_world();
    let home = w.home.root().to_path_buf();
    let port_text = port.to_string();
    let name = "pc.tail1234.ts.net";
    let printed = dash_cli(&home, &["dash", "--port", &port_text, "--tailnet", name]);
    assert!(
        printed.status.success(),
        "{}",
        String::from_utf8_lossy(&printed.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&printed.stdout).trim(),
        format!("https://{name}/#t={}", token.hex()),
        "the accepted token in the fragment"
    );
    let on_port = dash_cli(
        &home,
        &[
            "dash",
            "--port",
            &port_text,
            "--tailnet",
            "pc.tail1234.ts.net:8443",
        ],
    );
    assert_eq!(
        String::from_utf8_lossy(&on_port.stdout).trim(),
        format!("https://pc.tail1234.ts.net:8443/#t={}", token.hex()),
        "a serve on another HTTPS port keeps it in the address"
    );
    let bad_name = dash_cli(
        &home,
        &["dash", "--port", &port_text, "--tailnet", "pc.evil.example"],
    );
    assert!(
        !bad_name.status.success(),
        "a name outside ts.net is refused"
    );
    assert!(String::from_utf8_lossy(&bad_name.stderr).contains("not a tailnet name"));
    let with_open = dash_cli(
        &home,
        &["dash", "--port", &port_text, "--tailnet", name, "--open"],
    );
    assert!(
        !with_open.status.success(),
        "--tailnet starts and opens nothing, so --open is refused"
    );
    let free = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let idle = dash_cli(
        &home,
        &["dash", "--port", &free.to_string(), "--tailnet", name],
    );
    assert!(!idle.status.success(), "nothing serves the port");
    assert!(String::from_utf8_lossy(&idle.stderr).contains("nothing serves port"));
    let other = common::tempdir();
    let other_home = other.path().to_path_buf();
    std::fs::write(dash_write::token_file(&other_home, port), "0".repeat(64)).unwrap();
    let stale = dash_cli(
        &other_home,
        &["dash", "--port", &port_text, "--tailnet", name],
    );
    assert!(
        !stale.status.success(),
        "a token the server does not hold is never printed"
    );
    assert!(
        String::from_utf8_lossy(&stale.stderr).contains("does not accept the token"),
        "{}",
        String::from_utf8_lossy(&stale.stderr)
    );
    assert!(stale.stdout.is_empty(), "nothing printed");
    std::fs::remove_file(dash_write::token_file(&other_home, port)).unwrap();
    let unsaved = dash_cli(
        &other_home,
        &["dash", "--port", &port_text, "--tailnet", name],
    );
    assert!(!unsaved.status.success(), "no saved token");
    assert!(
        String::from_utf8_lossy(&unsaved.stderr).contains("no readable token is saved"),
        "{}",
        String::from_utf8_lossy(&unsaved.stderr)
    );
    drop(w);
}

type Case = (&'static str, Vec<u8>, &'static [u16]);

fn refusal_cases(port: u16, hex: &str) -> Vec<Case> {
    let json = r#"{"project":"demo","text":"From the page"}"#;
    let wrong = "0".repeat(64);
    vec![
        (
            "no token",
            request(
                "POST",
                "/api/items",
                port,
                &without(good(port, hex), "X-Headwork-Token"),
                json,
            ),
            &[403],
        ),
        (
            "wrong token",
            request(
                "POST",
                "/api/items",
                port,
                &with(good(port, hex), "X-Headwork-Token", &wrong),
                json,
            ),
            &[403],
        ),
        (
            "foreign origin",
            request(
                "POST",
                "/api/items",
                port,
                &with(good(port, hex), "Origin", "http://evil.example"),
                json,
            ),
            &[403],
        ),
        (
            "cross-site fetch",
            request(
                "POST",
                "/api/items",
                port,
                &with(good(port, hex), "Sec-Fetch-Site", "cross-site"),
                json,
            ),
            &[403],
        ),
    ]
}

fn transport_cases(port: u16, hex: &str) -> Vec<Case> {
    let json = r#"{"project":"demo","text":"From the page"}"#;
    let big = format!("{json}{}", " ".repeat(17 * 1024));
    let form = "project=demo&text=cross-site";
    let rebinding = {
        let mut headers = good(port, hex);
        headers.push(("Host", format!("evil.example:{port}")));
        headers
    };
    let preflight: Headers = vec![
        ("Access-Control-Request-Method", "POST".to_owned()),
        ("Origin", "http://evil.example".to_owned()),
    ];
    let form_headers: Headers = vec![(
        "Content-Type",
        "application/x-www-form-urlencoded".to_owned(),
    )];
    vec![
        (
            "form post",
            request("POST", "/api/items", port, &form_headers, form),
            &[415, 403],
        ),
        (
            "text/plain",
            request(
                "POST",
                "/api/items",
                port,
                &with(good(port, hex), "Content-Type", "text/plain"),
                json,
            ),
            &[415],
        ),
        (
            "rebinding host",
            request("POST", "/api/items", port, &rebinding, json),
            &[403],
        ),
        (
            "oversized body",
            request("POST", "/api/items", port, &good(port, hex), &big),
            &[413],
        ),
        (
            "preflight",
            request("OPTIONS", "/api/items", port, &preflight, ""),
            &[405],
        ),
        (
            "post to a read route",
            request("POST", "/api/graph", port, &good(port, hex), "{}"),
            &[405],
        ),
        (
            "get on a write path",
            request("GET", "/api/items/1/start", port, &Vec::new(), ""),
            &[404, 405],
        ),
    ]
}

fn refused_writes(port: u16, hex: &str, db: &Path) {
    let before = count(db);
    for (name, bytes, expected) in refusal_cases(port, hex)
        .into_iter()
        .chain(transport_cases(port, hex))
    {
        let reply = send(port, &bytes);
        assert!(
            expected.contains(&reply.status),
            "{name}: {} {}",
            reply.head,
            reply.body
        );
        assert!(
            !reply.head.contains("access-control-allow-origin"),
            "{name}: {}",
            reply.head
        );
        assert!(
            !reply.body.contains(hex),
            "{name}: the token is never echoed"
        );
    }
    assert_eq!(count(db), before, "no refused request changed the store");
    let written = Store::open_read_only(db)
        .unwrap()
        .events(EventFilter {
            task: None,
            limit: 100,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == EVENT_DASH_WRITE)
        .count();
    assert_eq!(written, 1, "only the admitted write was logged");
}

const fn page_headers(hex: &str) -> WriteHeaders<'_> {
    WriteHeaders {
        despite_pause: false,
        origin: None,
        fetch_site: Some("same-origin"),
        content_type: Some("application/json"),
        token: Some(hex),
        tailnet: None,
    }
}

fn post_item(writes: &Writes, hex: &str, text: &str) -> WriteAnswer {
    let body = format!(r#"{{"project":"demo","text":"{text}"}}"#);
    writes.answer(WritePath::Add, &page_headers(hex), 8740, body.as_bytes())
}

#[test]
fn a_write_while_the_lock_is_held_answers_503_at_once_and_lands_after_the_release() {
    let w = analysis_world();
    let token = Token::random();
    let hex = token.hex();
    let db = w.home.store_path();
    let writes = Writes::new(token, w.home.root().to_path_buf());
    let events = dash_events(&w).len();

    let guard = writes.hold();
    let refused = post_item(&writes, &hex, "one");
    assert_eq!(refused.status, 503, "{}", refused.body);
    assert_eq!(refused.body["error"], "another write is running; try again");
    assert_eq!(count(&db), 0, "the held lock keeps the write out");
    assert_eq!(dash_events(&w).len(), events, "a 503 logs no event");
    drop(guard);

    let landed = post_item(&writes, &hex, "one");
    assert_eq!(landed.status, 200, "{}", landed.body);
    assert_eq!(count(&db), 1);

    let mut threads = Vec::new();
    for text in ["two", "three"] {
        let writes = writes.clone();
        let hex = hex.clone();
        threads.push(std::thread::spawn(move || post_item(&writes, &hex, text)));
    }
    let statuses: Vec<u16> = threads
        .into_iter()
        .map(|thread| thread.join().unwrap().status)
        .collect();
    assert!(
        statuses.iter().all(|status| matches!(status, 200 | 503)),
        "{statuses:?}"
    );
    let landed = statuses.iter().filter(|status| **status == 200).count();
    assert!(landed >= 1, "{statuses:?}");
    assert_eq!(
        count(&db),
        1 + landed,
        "each 200 is one item, each 503 none"
    );
}

#[test]
fn start_whose_spawn_fails_after_the_unblock_answers_500_and_logs_the_error() {
    let mut w = analysis_world();
    let text = "Break the plan";
    let id = add_shaped(
        &mut w,
        text,
        ItemShape {
            plan: ItemPlan {
                brief: Some(format!("Goal: {text}.")),
                model: Some("not-a-model".to_owned()),
                ..ItemPlan::default()
            },
            ..ItemShape::default()
        },
    );
    let analyzed = write(
        &mut w,
        &WriteAction::Analyze {
            ids: vec![id],
            note: None,
        },
    );
    assert_eq!(analyzed.status, 200, "{}", analyzed.body);
    let name = analyzer_of(&analyzed);
    close_analyzer(&mut w, &name);
    assert!(w.store.analysis_blocked(id).unwrap());

    let answer = item_write(&mut w, id, ItemVerb::Start);
    assert_eq!(answer.status, 500, "{}", answer.body);
    let error = answer.body["error"].as_str().unwrap().to_owned();
    assert_ne!(error, "", "the error says why");
    assert_eq!(
        answer.body["spawn_failed"],
        error.as_str(),
        "{}",
        answer.body
    );
    assert!(!w.store.analysis_blocked(id).unwrap(), "the unblock stayed");
    assert_eq!(status(&w, id), BacklogStatus::InProgress);

    let events = dash_events(&w);
    let last = events.last().unwrap();
    assert_eq!(last["action"], "start", "{last}");
    assert_eq!(last["status"], 500, "{last}");
    assert_eq!(last["error"], error.as_str(), "{last}");
}

#[derive(Clone, Default)]
struct Capture(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl Write for Capture {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .map_err(|_| std::io::Error::other("poisoned"))?
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

#[test]
fn open_target_is_writable_only_with_a_token_the_running_server_accepts() {
    let (w, port, token, db) = serve_world();
    let home = w.home.root();
    let items = count(&db);
    let events = dash_events(&w).len();
    let other = Token::random();
    std::fs::write(dash_write::token_file(home, port), other.hex()).unwrap();
    assert!(
        !dash_write::token_accepted(port, &other),
        "a stale token is refused"
    );
    assert!(
        matches!(
            dash_write::open_target(home, port),
            dash_write::OpenTarget::ReadOnly(_)
        ),
        "a stale saved token opens the read-only page"
    );
    std::fs::write(dash_write::token_file(home, port), token.hex()).unwrap();
    assert!(dash_write::token_accepted(port, &token), "the real token");
    assert_eq!(
        dash_write::open_target(home, port),
        dash_write::OpenTarget::Writable(dash_write::page_url(port, &token)),
        "the server's own token opens the writable page"
    );
    assert_eq!(count(&db), items, "the probe added no item");
    assert_eq!(dash_events(&w).len(), events, "the probe logged no event");
}

#[test]
fn a_server_whose_token_file_cannot_be_followed_says_so_logs_it_and_opens_read_only() {
    let w = analysis_world();
    let port = free_port();
    std::fs::create_dir_all(dash_write::token_file(w.home.root(), port)).unwrap();
    let out = Capture::default();
    let options = DashOptions {
        bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
        port,
        db: w.home.store_path(),
        takeover: false,
        open: false,
        writes: Writes::new(Token::random(), w.home.root().to_path_buf()),
    };
    let mut sink = out.clone();
    std::thread::spawn(move || {
        drop(dash::serve(&options, &mut sink));
    });
    let deadline = Instant::now() + Duration::from_secs(20);
    while !dash::is_serving(port) {
        assert!(Instant::now() < deadline, "the server did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    let printed = String::from_utf8_lossy(&out.0.lock().unwrap()).into_owned();
    assert!(printed.contains("cannot follow port"), "{printed}");
    assert!(
        !printed.contains("token was not saved"),
        "the old wording is gone: {printed}"
    );
    let log = std::fs::read_to_string(dash_write::log_file(w.home.root(), port)).unwrap();
    assert!(
        log.contains("cannot follow port"),
        "a server with no console leaves the note in its log: {log}"
    );
    assert_eq!(
        log.matches("cannot follow port").count(),
        1,
        "the startup failure is noted once, not again by the watcher: {log}"
    );
    assert!(
        matches!(
            dash_write::open_target(w.home.root(), port),
            dash_write::OpenTarget::ReadOnly(_)
        ),
        "no usable token is saved"
    );
    std::thread::sleep(dash::TOKEN_POLL * 2);
    let later = std::fs::read_to_string(dash_write::log_file(w.home.root(), port)).unwrap();
    assert_eq!(
        later.matches("cannot follow port").count(),
        1,
        "the watcher does not repeat a failure the startup already noted: {later}"
    );
}

#[test]
fn nothing_listening_means_no_token_is_accepted_and_the_page_is_read_only() {
    let dir = common::tempdir();
    let port = free_port();
    let token = Token::random();
    dash_write::save_token(dir.path(), port, &token).unwrap();
    let started = Instant::now();
    assert!(!dash_write::token_accepted(port, &token), "no server");
    assert!(
        matches!(
            dash_write::open_target(dir.path(), port),
            dash_write::OpenTarget::ReadOnly(_)
        ),
        "read only without a server"
    );
    assert!(started.elapsed() < Duration::from_secs(5), "no hang");
}

fn board_of(w: &World) -> headwork_core::kanban::Kanban {
    headwork::ops::kanban::kanban(
        &w.home.open_store().unwrap(),
        &headwork_core::usage::UsageConfig::default(),
        &[],
        &headwork_core::kanban::Options::default(),
    )
    .unwrap()
}

fn column_of(board: &headwork_core::kanban::Kanban, id: i64) -> Option<&'static str> {
    board.columns.iter().find_map(|column| {
        let on_card = column.cards.iter().any(|card| card.item.id == id);
        on_card.then_some(column.key)
    })
}

#[test]
fn the_board_shows_an_item_under_analysis_in_analyzing_and_the_finished_one_in_review() {
    let mut w = analysis_world();
    let id = add_item(&mut w, "Weigh me");
    assert_eq!(column_of(&board_of(&w), id), None);
    let answer = write(
        &mut w,
        &WriteAction::Analyze {
            ids: vec![id],
            note: None,
        },
    );
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(column_of(&board_of(&w), id), Some("analyze"));
    close_analyzer(&mut w, &analyzer_of(&answer));
    let board = board_of(&w);
    assert_eq!(column_of(&board, id), Some("needs_you"));
    let review = board.columns.iter().find(|c| c.key == "needs_you").unwrap();
    assert!(review.cards[0].analysis_ready, "told from other decisions");
}

#[test]
fn the_analysis_answer_serves_the_plan_file_its_analyzer_was_told_to_write() {
    let mut w = analysis_world();
    let id = in_review(&mut w, "Plan me");
    let db = w.home.store_path();
    let missing = dash::answer(
        &db,
        &dash::route(
            "GET",
            "/api/items/9999/analysis",
            Some("127.0.0.1:8740"),
            8740,
        ),
    );
    assert_eq!(missing.status, 404, "no such item");
    let route = dash::route(
        "GET",
        &format!("/api/items/{id}/analysis"),
        Some("127.0.0.1:8740"),
        8740,
    );
    let bare = dash::answer(&db, &route);
    assert_eq!(bare.status, 200, "{}", String::from_utf8_lossy(&bare.body));
    let body: serde_json::Value = serde_json::from_slice(&bare.body).unwrap();
    assert_eq!(body["review"], "analysis");
    assert!(body["plan"].is_null(), "no plan file yet");
    assert!(
        body["plan_error"]
            .as_str()
            .unwrap()
            .contains("reading the plan file"),
        "the reason a plan is missing: {body}"
    );
    assert_eq!(body["brief"], "Goal: Plan me.");
    let task = w.store.analyzer_task(id).unwrap().unwrap();
    let brief = std::fs::read_to_string(w.store.task(task).unwrap().brief_path).unwrap();
    let file = headwork_core::guard::grants::brief_writes(&brief)
        .last()
        .map(|path| (*path).to_owned())
        .unwrap();
    std::fs::create_dir_all(Path::new(&file).parent().unwrap()).unwrap();
    std::fs::write(
        &file,
        concat!(
            "# Plan me

## Summary

Do it.

## Verdict

single

",
            "## Estimate

S, 1M tokens

## Questions

1. Which one?
2. When?

",
            "## Risks

none
"
        ),
    )
    .unwrap();
    let full = dash::answer(&db, &route);
    let body: serde_json::Value = serde_json::from_slice(&full.body).unwrap();
    assert_eq!(
        body["plan"]["source"], "file",
        "no stored plan: read from the file"
    );
    assert_eq!(body["plan"]["summary"], "Do it.");
    assert_eq!(body["plan"]["verdict"], "single");
    assert_eq!(body["plan"]["estimate"], "S, 1M tokens");
    assert_eq!(
        body["plan"]["questions"],
        serde_json::json!(["Which one?", "When?"])
    );
    assert!(body["plan"]["text"].as_str().unwrap().contains("## Risks"));
    assert_eq!(body["analyzer"]["id"], task.0);
}

#[test]
fn the_analysis_route_rejects_ids_that_are_not_positive_numbers_or_carry_a_query() {
    for url in [
        "/api/items/0/analysis",
        "/api/items/-3/analysis",
        "/api/items/x/analysis",
        "/api/items/4/analysis?y=1",
    ] {
        let route = dash::route("GET", url, Some("127.0.0.1:8740"), 8740);
        assert!(
            matches!(route, dash::Route::BadRequest(_)),
            "{url}: {route:?}"
        );
    }
}

#[test]
fn the_guards_write_routes_are_the_servers() {
    use headwork_core::guard::dash_write::{is_write_path, write_route_samples};
    for path in write_route_samples() {
        assert!(WritePath::of(&path).is_some(), "{path}");
        assert!(is_write_path(&path), "{path}");
    }
    for path in dash_write::route_samples() {
        assert!(WritePath::of(&path).is_some(), "{path}");
        assert!(
            is_write_path(&path),
            "the guard does not know the server's {path}"
        );
    }
    for path in [
        "/api/items/",
        "/api/items/4",
        "/api/items/4/analysis",
        "/api/items/4/start/x",
        "/api/items/x/start",
        "/api/items/0/start",
        "/api/items/analyze/x",
        "/api/graph",
        "/api/backlog",
        "/api/itemsx",
        "/api/findings",
        "/api/findings/4",
        "/api/findings/4/reopen/x",
        "/api/findings/4/drop",
        "/api/findings/0/reopen",
        "/api/findings/x/reopen",
        "/api/findings/-3/reopen",
        "/api/findingsx/4/reopen",
        "/api/findings/99999999999999999999/reopen",
        "/api/tasks/4",
        "/api/tasks/4/close/x",
        "/api/tasks/0/drop",
        "/api/tasks/4/start",
        "/api/asks/4",
        "/api/asks/0/answer",
        "/api/asks/4/close",
        "/api/clean/x",
        "/api/parks",
        "/api/machine",
    ] {
        assert_eq!(is_write_path(path), WritePath::of(path).is_some(), "{path}");
    }
}

#[test]
fn the_item_route_serves_the_ticket_page_and_refuses_what_is_not_an_item() {
    let mut w = analysis_world();
    let id = in_review(&mut w, "Page me");
    let db = w.home.store_path();
    let get = |url: &str| dash::route("GET", url, Some("127.0.0.1:8740"), 8740);
    let missing = dash::answer(&db, &get("/api/items/9999"));
    assert_eq!(missing.status, 404, "no such item");
    let page = dash::answer(&db, &get(&format!("/api/items/{id}")));
    assert_eq!(page.status, 200, "{}", String::from_utf8_lossy(&page.body));
    let body: serde_json::Value = serde_json::from_slice(&page.body).unwrap();
    assert_eq!(body["id"], id);
    assert_eq!(body["text"], "Page me");
    assert_eq!(body["tasks"][0]["role"], "analyzer");
    for url in [
        "/api/items/0",
        "/api/items/-3",
        "/api/items/x",
        "/api/items/4?y=1",
    ] {
        let route = get(url);
        assert!(
            matches!(route, dash::Route::BadRequest(_)),
            "{url}: {route:?}"
        );
    }
    assert!(matches!(
        get(&format!("/api/items/{id}/analysis")),
        dash::Route::Analysis(_)
    ));
}

#[test]
fn a_stored_plan_output_is_served_from_the_store_whatever_the_file_holds() {
    let mut w = analysis_world();
    let id = in_review(&mut w, "Plan me");
    let analyzer = w.store.analyzer_task(id).unwrap().unwrap();
    let stored = w
        .store
        .add_output(
            &NewOutput {
                item_id: id,
                task_id: Some(analyzer.0),
                kind: OutputKind::Plan,
                title: "Analysis plan",
                body: "# Plan me

## Summary

From the store.

## Verdict

single
",
                url: None,
                path: Some("S:/gone/plan.md"),
                meta: None,
                created_by: "demo-plan",
            },
            Actor::Worker,
        )
        .unwrap();
    let db = w.home.store_path();
    let get = |url: &str| dash::route("GET", url, Some("127.0.0.1:8740"), 8740);
    let answer = dash::answer(&db, &get(&format!("/api/items/{id}/analysis")));
    assert_eq!(
        answer.status,
        200,
        "{}",
        String::from_utf8_lossy(&answer.body)
    );
    let body: serde_json::Value = serde_json::from_slice(&answer.body).unwrap();
    assert_eq!(body["plan"]["source"], "store", "{body}");
    assert_eq!(body["plan"]["output"], stored.id, "{body}");
    assert_eq!(body["plan"]["summary"], "From the store.", "{body}");
    assert!(body["plan_error"].is_null(), "no error: {body}");
    let page = dash::answer(&db, &get(&format!("/api/items/{id}")));
    let page: serde_json::Value = serde_json::from_slice(&page.body).unwrap();
    assert_eq!(
        page["outputs"]["current"][0]["id"], stored.id,
        "the ticket page lists outputs: {page}"
    );
    assert_eq!(page["outputs"]["current"][0]["kind"], "plan", "{page}");
}

#[test]
fn only_the_analyzers_plan_output_is_served_as_the_plan() {
    use headwork_core::backlog::OutputKind;
    let mut w = analysis_world();
    let id = in_review(&mut w, "Plan me");
    let analyzer = w.store.analyzer_task(id).unwrap().unwrap();
    let task = w.store.task(analyzer).unwrap();
    let brief = std::fs::read_to_string(&task.brief_path).unwrap();
    let file = headwork_core::guard::grants::brief_writes(&brief)
        .last()
        .map(|path| (*path).to_owned())
        .unwrap();
    std::fs::create_dir_all(Path::new(&file).parent().unwrap()).unwrap();
    std::fs::write(
        &file,
        "# Plan me

## Summary

From the file.
",
    )
    .unwrap();
    let mut store = |kind, title, task_id, body| {
        w.store
            .add_output(
                &NewOutput {
                    item_id: id,
                    task_id,
                    kind,
                    title,
                    body,
                    url: None,
                    path: None,
                    meta: None,
                    created_by: "someone",
                },
                Actor::Worker,
            )
            .unwrap();
    };
    store(
        OutputKind::Report,
        "Exploration report",
        Some(analyzer.0),
        "## Summary

A report.
",
    );
    store(
        OutputKind::Plan,
        "Analysis plan",
        None,
        "## Summary

A plan from nobody.
",
    );
    let db = w.home.store_path();
    let route = dash::route(
        "GET",
        &format!("/api/items/{id}/analysis"),
        Some("127.0.0.1:8740"),
        8740,
    );
    let answer = dash::answer(&db, &route);
    let body: serde_json::Value = serde_json::from_slice(&answer.body).unwrap();
    assert_eq!(
        body["plan"]["source"], "file",
        "a report or a foreign plan is not the plan: {body}"
    );
    assert_eq!(body["plan"]["summary"], "From the file.", "{body}");
}

#[test]
fn the_live_server_follows_a_rotated_token_and_saves_its_own_again_when_the_file_is_lost() {
    let (w, port, token, _db) = serve_world();
    assert!(dash_write::token_accepted(port, &token), "the first token");
    let rotated = dash_write::rotate_token(w.home.root(), port).unwrap();
    let deadline = Instant::now() + dash::TOKEN_POLL * 5;
    while !dash_write::token_accepted(port, &rotated) {
        assert!(
            Instant::now() < deadline,
            "the server did not adopt the rotated token"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(
        !dash_write::token_accepted(port, &token),
        "the old token is refused"
    );
    std::fs::remove_file(dash_write::token_file(w.home.root(), port)).unwrap();
    let deadline = Instant::now() + dash::TOKEN_POLL * 5;
    while dash_write::saved_token(w.home.root(), port).is_none() {
        assert!(
            Instant::now() < deadline,
            "the server did not save its token again"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(
        dash_write::saved_token(w.home.root(), port),
        Some(rotated),
        "the held token, saved again"
    );
    drop(w);
}

#[test]
fn dash_rotate_token_replaces_the_saved_token_and_the_running_server_takes_it() {
    let (w, port, token, _db) = serve_world();
    let home = w.home.root().to_path_buf();
    let rotated = dash_cli(
        &home,
        &["dash", "--port", &port.to_string(), "--rotate-token"],
    );
    let stdout = String::from_utf8_lossy(&rotated.stdout);
    assert!(
        rotated.status.success(),
        "{}",
        String::from_utf8_lossy(&rotated.stderr)
    );
    assert!(stdout.contains("took it"), "{stdout}");
    let saved = dash_write::saved_token(&home, port).unwrap();
    assert_ne!(saved, token, "a fresh token");
    assert!(!stdout.contains(&saved.hex()), "no token printed");
    assert!(
        dash_write::token_accepted(port, &saved),
        "the server holds the new one"
    );
    assert!(
        !dash_write::token_accepted(port, &token),
        "the old one is refused"
    );
    let with_open = dash_cli(
        &home,
        &[
            "dash",
            "--port",
            &port.to_string(),
            "--rotate-token",
            "--open",
        ],
    );
    assert!(!with_open.status.success(), "--rotate-token opens nothing");
    let idle_home = common::tempdir();
    let free = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let idle = dash_cli(
        idle_home.path(),
        &["dash", "--port", &free.to_string(), "--rotate-token"],
    );
    assert!(
        idle.status.success(),
        "{}",
        String::from_utf8_lossy(&idle.stderr)
    );
    assert!(
        String::from_utf8_lossy(&idle.stdout).contains("the next `headwork dash` takes it"),
        "{}",
        String::from_utf8_lossy(&idle.stdout)
    );
    assert!(
        dash_write::saved_token(idle_home.path(), free).is_some(),
        "saved for the next start"
    );
    drop(w);
}

#[test]
fn a_starting_server_takes_a_token_saved_after_it_read_the_file() {
    let held = Token::random();
    let (w, port, _, _db) = serve_world_rotated_before_bind(held.clone(), free_port());
    let rotated = dash_write::saved_token(w.home.root(), port).unwrap();
    assert_ne!(rotated, held, "the file holds the rotation");
    assert!(
        dash_write::token_accepted(port, &rotated),
        "the server took the rotation at once"
    );
    assert!(
        !dash_write::token_accepted(port, &held),
        "not the token it was started with"
    );
    drop(w);
}

fn serve_world_rotated_before_bind(held: Token, port: u16) -> (World, u16, Token, PathBuf) {
    let w = analysis_world();
    dash_write::rotate_token(w.home.root(), port).unwrap();
    let db = w.home.store_path();
    let options = DashOptions {
        bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
        port,
        db: db.clone(),
        takeover: false,
        open: false,
        writes: Writes::new(held.clone(), w.home.root().to_path_buf()),
    };
    std::thread::spawn(move || {
        drop(dash::serve(&options, &mut std::io::sink()));
    });
    let deadline = Instant::now() + Duration::from_secs(20);
    while !dash::is_serving(port) {
        assert!(Instant::now() < deadline, "the server did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    (w, port, held, db)
}

#[test]
fn dash_rotate_token_refuses_every_flag_it_conflicts_with_and_keep_token_still_parses() {
    let home = common::tempdir();
    let port = free_port().to_string();
    for extra in [
        &["--bind", "127.0.0.1"][..],
        &["--open"],
        &["--takeover"],
        &["--keep-token"],
        &["--tailnet", "pc.tail1234.ts.net"],
    ] {
        let mut args = vec!["dash", "--port", &port, "--rotate-token"];
        args.extend_from_slice(extra);
        let refused = dash_cli(home.path(), &args);
        assert!(!refused.status.success(), "{extra:?}");
        assert!(
            String::from_utf8_lossy(&refused.stderr).contains("cannot be used with"),
            "{extra:?}: {}",
            String::from_utf8_lossy(&refused.stderr)
        );
    }
    let older = dash_cli(
        home.path(),
        &[
            "dash",
            "--port",
            &port,
            "--keep-token",
            "--takeover",
            "--bind",
            "0.0.0.0",
        ],
    );
    let stderr = String::from_utf8_lossy(&older.stderr);
    assert!(
        stderr.contains("loopback only"),
        "the arguments an older server passes its replacement still parse: {stderr}"
    );
}

#[test]
fn dash_rotate_token_replaces_a_stale_file_and_fails_without_deleting_it_or_when_nothing_takes_it()
{
    let home = common::tempdir();
    let port = free_port();
    let stale = Token::random();
    dash_write::save_token(home.path(), port, &stale).unwrap();
    let rotated = dash_cli(
        home.path(),
        &["dash", "--port", &port.to_string(), "--rotate-token"],
    );
    assert!(
        rotated.status.success(),
        "{}",
        String::from_utf8_lossy(&rotated.stderr)
    );
    let fresh = dash_write::saved_token(home.path(), port).unwrap();
    assert_ne!(fresh, stale, "a stale file with no server is replaced");

    let not_a_home = home.path().join("file");
    std::fs::write(&not_a_home, "x").unwrap();
    let failed = dash_cli(
        &not_a_home,
        &["dash", "--port", &port.to_string(), "--rotate-token"],
    );
    assert!(
        !failed.status.success(),
        "a home that is a file cannot hold the token"
    );
    assert_eq!(
        dash_write::saved_token(home.path(), port),
        Some(fresh),
        "the other home's file is untouched"
    );

    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let silent_port = silent.local_addr().unwrap().port();
    let timed_out = dash_cli(
        home.path(),
        &["dash", "--port", &silent_port.to_string(), "--rotate-token"],
    );
    assert!(
        !timed_out.status.success(),
        "a listener that never takes the token"
    );
    assert!(
        String::from_utf8_lossy(&timed_out.stderr).contains("has not taken it yet"),
        "{}",
        String::from_utf8_lossy(&timed_out.stderr)
    );
    assert!(
        dash_write::saved_token(home.path(), silent_port).is_some(),
        "the rotated token stays saved for the next start"
    );
    drop(silent);
}

#[test]
fn dash_refuses_to_start_when_the_token_file_exists_but_cannot_be_read() {
    let home = common::tempdir();
    let port = free_port();
    std::fs::create_dir(dash_write::token_file(home.path(), port)).unwrap();
    let refused = dash_cli(home.path(), &["dash", "--port", &port.to_string()]);
    assert!(
        !refused.status.success(),
        "no server on a token no page holds"
    );
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("cannot read"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(!dash::is_serving(port), "nothing was started");
}

fn spawn_lead(w: &mut World, slug: &str) -> headwork_store::Task {
    spawn_shape(w, slug, headwork_core::TaskShape::Lead)
}

fn spawn_part(w: &mut World, slug: &str, lead: &headwork_store::Task) -> headwork_store::Task {
    spawn_shape(w, slug, headwork_core::TaskShape::Part { parent: lead.id })
}

fn spawn_shape(
    w: &mut World,
    slug: &str,
    shape: headwork_core::TaskShape<headwork_store::TaskId>,
) -> headwork_store::Task {
    let brief = w.home.root().join(format!("{slug}-brief.md"));
    std::fs::write(&brief, "# Brief\n").unwrap();
    let env = env!(w);
    let request = headwork::ops::spawn::SpawnRequest {
        holds: headwork_core::backlog::TaskHolds::default(),
        request: headwork_core::TaskRequest {
            project: headwork_core::ProjectName::new("demo").unwrap(),
            slug: headwork_core::Slug::new(slug).unwrap(),
            kind: "code".to_owned(),
            model: Some(headwork_core::Model::Sonnet),
            effort: None,
            in_main: false,
            keep: false,
            close: headwork_core::CloseMode::Confirm,
            review: None,
            decision: None,
            merge: headwork_core::MergeMode::Ask,
        },
        brief: &brief,
        depends_on: None,
        permission_mode: headwork_core::PermissionMode::Auto,
        allow_ask: &[],
        epic: None,
    };
    headwork::ops::spawn::spawn_shaped(&mut w.store, &env, &request, shape)
        .unwrap()
        .0
}

fn act(w: &mut World, path: &str, body: &str, detach: &RecordDetach) -> WriteAnswer {
    post_with_git(
        w,
        path,
        body,
        detach,
        &headwork_adapters::git::FakeGit::new(),
    )
}

fn post_with_git(
    w: &mut World,
    path: &str,
    body: &str,
    detach: &RecordDetach,
    git: &headwork_adapters::git::FakeGit,
) -> WriteAnswer {
    let path = WritePath::of(path).unwrap();
    match WriteAction::parse(path, body.as_bytes()) {
        Ok(action) => write_with_git(w, &action, detach, git),
        Err(refused) => WriteAnswer {
            status: refused.status,
            body: serde_json::json!({ "error": refused.message }),
        },
    }
}

fn task_state(w: &World, id: headwork_store::TaskId) -> headwork_core::TaskState {
    w.store.task(id).unwrap().state
}

fn last_dash_event(w: &World) -> serde_json::Value {
    dash_events(w).pop().expect("a dash-write event")
}

fn error_of(answer: &WriteAnswer) -> String {
    answer.body["error"].as_str().unwrap_or_default().to_owned()
}

fn worktree_ask_of(w: &mut World, task: &headwork_store::Task) -> headwork_store::AskId {
    w.store
        .open_topic_ask(
            task.id,
            "worktree",
            "worktree could not be removed: boom; keep or delete?",
            &[
                headwork::ops::tick::KEEP_WORKTREE.to_owned(),
                headwork::ops::tick::DELETE_WORKTREE.to_owned(),
            ],
            Actor::Tick,
        )
        .unwrap()
}

fn dropped_closing_with_ask(
    w: &mut World,
    slug: &str,
) -> (headwork_store::Task, headwork_store::AskId) {
    let task = spawn_lead(w, slug);
    w.store
        .transition(task.id, &Trigger::Drop, Actor::User)
        .unwrap();
    w.store
        .transition(task.id, &Trigger::BeginClosing, Actor::User)
        .unwrap();
    let ask = worktree_ask_of(w, &task);
    (task, ask)
}

#[test]
fn every_action_route_is_refused_before_admission_and_logs_nothing() {
    let w = analysis_world();
    let token = Token::random();
    let hex = token.hex();
    let writes = Writes::new(token, w.home.root().to_path_buf());
    let routes = [
        ("/api/asks/3/answer", r#"{"choice":"1"}"#),
        ("/api/tasks/4/close", "{}"),
        ("/api/tasks/4/drop", "{}"),
        ("/api/clean", r#"{"dry_run":true}"#),
        ("/api/reap", r#"{"dry_run":true}"#),
        ("/api/park", "{}"),
        ("/api/resume", "{}"),
        ("/api/console", "{}"),
        ("/api/desk", "{}"),
    ];
    for (path, body) in routes {
        let route = WritePath::of(path).unwrap();
        let good = page_headers(&hex);
        let wrong = "0".repeat(64);
        let cases = [
            (
                "foreign origin",
                WriteHeaders {
                    origin: Some("http://evil.example"),
                    ..good
                },
                403,
            ),
            (
                "cross-site",
                WriteHeaders {
                    fetch_site: Some("cross-site"),
                    ..good
                },
                403,
            ),
            (
                "form content type",
                WriteHeaders {
                    content_type: Some("application/x-www-form-urlencoded"),
                    ..good
                },
                415,
            ),
            (
                "no token",
                WriteHeaders {
                    token: None,
                    ..good
                },
                403,
            ),
            (
                "wrong token",
                WriteHeaders {
                    token: Some(wrong.as_str()),
                    ..good
                },
                403,
            ),
        ];
        for (name, headers, status) in cases {
            let answer = writes.answer(route, &headers, 8740, body.as_bytes());
            assert_eq!(answer.status, status, "{path} {name}: {}", answer.body);
        }
    }
    assert!(
        dash_events(&w).is_empty(),
        "a refused request logs no event"
    );
}

#[test]
fn action_bodies_are_checked_before_anything_runs() {
    let mut w = analysis_world();
    let detach = RecordDetach::default();
    for (path, body, why) in [
        ("/api/clean", "{}", "dry_run is required"),
        ("/api/reap", "{}", "dry_run is required"),
        ("/api/clean", r#"{"dry_run":true,"x":1}"#, "unknown field"),
        ("/api/reap", r#"{"dry_run":true,"x":1}"#, "unknown field"),
        ("/api/tasks/4/close", r#"{"x":1}"#, "unknown field"),
        ("/api/tasks/4/drop", r#"{"x":1}"#, "unknown field"),
        ("/api/asks/3/answer", "{}", "choice is required"),
        ("/api/asks/3/answer", r#"{"choice":"  "}"#, "a blank choice"),
        (
            "/api/park",
            r#"{"deadline_s":5}"#,
            "deadline below the floor",
        ),
        (
            "/api/park",
            r#"{"deadline_s":99999}"#,
            "deadline above the ceiling",
        ),
        ("/api/resume", r#"{"x":1}"#, "resume takes no fields"),
        ("/api/console", r#"{"x":1}"#, "console takes no fields"),
        ("/api/desk", r#"{"x":1}"#, "desk takes no fields"),
    ] {
        let answer = act(&mut w, path, body, &detach);
        assert_eq!(answer.status, 400, "{path} {why}: {}", answer.body);
    }
    assert!(
        dash_events(&w).is_empty(),
        "a 400 is refused before the write"
    );
    assert!(detach.started.borrow().is_empty(), "nothing started");
}

#[test]
fn answer_keep_on_a_tick_worktree_ask_closes_the_dropped_task_and_logs_the_write() {
    let mut w = analysis_world();
    let (task, ask) = dropped_closing_with_ask(&mut w, "sand");
    let detach = RecordDetach::default();
    let answer = act(
        &mut w,
        &format!("/api/asks/{}/answer", ask.0),
        r#"{"choice":"1"}"#,
        &detach,
    );
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(
        answer.body["answer"],
        headwork::ops::tick::KEEP_WORKTREE,
        "{}",
        answer.body
    );
    assert_eq!(
        answer.body["task"],
        task.name.to_string(),
        "{}",
        answer.body
    );
    assert!(
        w.store.waiting_tick_asks().unwrap().is_empty(),
        "the ask no longer waits"
    );
    assert_eq!(
        task_state(&w, task.id),
        headwork_core::TaskState::Closed,
        "keeping the worktree finishes the close"
    );
    let event = last_dash_event(&w);
    assert_eq!(event["action"], "answer", "{event}");
    assert_eq!(event["status"], 200, "{event}");
}

#[test]
fn answering_an_unknown_ask_a_non_option_or_a_session_dialog_is_409() {
    let mut w = analysis_world();
    let detach = RecordDetach::default();
    let unknown = act(
        &mut w,
        "/api/asks/9999/answer",
        r#"{"choice":"1"}"#,
        &detach,
    );
    assert_eq!(unknown.status, 409, "{}", unknown.body);
    assert!(error_of(&unknown).contains("no ask"), "{}", unknown.body);

    let (task, ask) = dropped_closing_with_ask(&mut w, "sand");
    let path = format!("/api/asks/{}/answer", ask.0);
    let wrong = act(&mut w, &path, r#"{"choice":"Maybe"}"#, &detach);
    assert_eq!(wrong.status, 409, "{}", wrong.body);
    assert!(
        error_of(&wrong).contains("none of the options"),
        "{}",
        wrong.body
    );
    assert_eq!(
        w.store.waiting_tick_asks().unwrap(),
        vec![ask],
        "the refused answer left the ask waiting"
    );

    let session = w.store.session_of(task.id).unwrap().unwrap();
    let dialog = w
        .store
        .open_ask(
            &headwork_store::NewAsk {
                task_id: Some(task.id),
                session_id: Some(session.id),
                kind: headwork_core::AskKind::Question,
                question: "Ship it?".to_owned(),
                options: vec!["Yes".to_owned(), "No".to_owned()],
                header: None,
            },
            Actor::Hook,
        )
        .unwrap();
    let own = act(
        &mut w,
        &format!("/api/asks/{}/answer", dialog.0),
        r#"{"choice":"1"}"#,
        &detach,
    );
    assert_eq!(own.status, 409, "{}", own.body);
    assert!(error_of(&own).contains("own dialog"), "{}", own.body);
    let event = last_dash_event(&w);
    assert_eq!(event["action"], "answer", "{event}");
    assert_eq!(event["status"], 409, "{event}");
    assert!(
        event["error"].as_str().unwrap().contains("own dialog"),
        "{event}"
    );
}

#[test]
fn close_ends_a_working_task_and_logs_the_write_with_its_task() {
    let mut w = analysis_world();
    let task = spawn_lead(&mut w, "sand");
    let answer = act(
        &mut w,
        &format!("/api/tasks/{}/close", task.id.0),
        "{}",
        &RecordDetach::default(),
    );
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert!(
        matches!(
            task_state(&w, task.id),
            headwork_core::TaskState::Closing | headwork_core::TaskState::Closed
        ),
        "{:?}",
        task_state(&w, task.id)
    );
    let event = last_dash_event(&w);
    assert_eq!(event["action"], "close", "{event}");
    assert_eq!(event["task"], task.id.0, "{event}");
    assert_eq!(event["status"], 200, "{event}");
}

#[test]
fn force_close_of_a_task_not_in_closing_is_409_and_logged_as_force_close() {
    let mut w = analysis_world();
    let task = spawn_lead(&mut w, "sand");
    let answer = act(
        &mut w,
        &format!("/api/tasks/{}/close", task.id.0),
        r#"{"force":true}"#,
        &RecordDetach::default(),
    );
    assert_eq!(answer.status, 409, "{}", answer.body);
    assert!(
        error_of(&answer).contains("stuck in closing"),
        "{}",
        answer.body
    );
    let event = last_dash_event(&w);
    assert_eq!(event["action"], "force-close", "{event}");
    assert_eq!(event["task"], task.id.0, "{event}");
    assert_eq!(event["status"], 409, "{event}");
    assert!(
        !matches!(
            task_state(&w, task.id),
            headwork_core::TaskState::Closing | headwork_core::TaskState::Closed
        ),
        "the refusal changed nothing"
    );
}

#[test]
fn close_of_an_unknown_task_is_409() {
    let mut w = analysis_world();
    let answer = act(
        &mut w,
        "/api/tasks/9999/close",
        "{}",
        &RecordDetach::default(),
    );
    assert_eq!(answer.status, 409, "{}", answer.body);
}

#[test]
fn drop_of_a_lead_drops_its_part_closes_the_lead_and_lists_the_part() {
    let mut w = analysis_world();
    let lead = spawn_lead(&mut w, "sand");
    let part = spawn_part(&mut w, "sand-review", &lead);
    let answer = act(
        &mut w,
        &format!("/api/tasks/{}/drop", lead.id.0),
        r#"{"reason":"  not  needed "}"#,
        &RecordDetach::default(),
    );
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(
        answer.body["parts"],
        serde_json::json!([part.name.to_string()]),
        "{}",
        answer.body
    );
    assert_eq!(
        answer.body["dropped"],
        serde_json::json!([part.name.to_string()]),
        "{}",
        answer.body
    );
    assert!(
        matches!(
            task_state(&w, lead.id),
            headwork_core::TaskState::Closing | headwork_core::TaskState::Closed
        ),
        "{:?}",
        task_state(&w, lead.id)
    );
    assert!(
        matches!(
            task_state(&w, part.id),
            headwork_core::TaskState::Dropped
                | headwork_core::TaskState::Closing
                | headwork_core::TaskState::Closed
        ),
        "{:?}",
        task_state(&w, part.id)
    );
    let reasons: Vec<_> = w
        .store
        .events(EventFilter {
            task: Some(lead.id),
            limit: 500,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "drop-reason")
        .collect();
    assert_eq!(reasons.len(), 1, "one drop reason is recorded");
    assert_eq!(
        reasons[0].data["user_words"], "not needed",
        "folded to one line"
    );
    let event = last_dash_event(&w);
    assert_eq!(event["action"], "drop", "{event}");
    assert_eq!(event["task"], lead.id.0, "{event}");
}

#[test]
fn dropping_a_task_that_is_over_is_409() {
    let mut w = analysis_world();
    let task = spawn_lead(&mut w, "sand");
    let path = format!("/api/tasks/{}/drop", task.id.0);
    let first = act(&mut w, &path, "{}", &RecordDetach::default());
    assert_eq!(first.status, 200, "{}", first.body);
    let again = act(&mut w, &path, "{}", &RecordDetach::default());
    assert_eq!(again.status, 409, "{}", again.body);
    let unknown = act(
        &mut w,
        "/api/tasks/9999/drop",
        "{}",
        &RecordDetach::default(),
    );
    assert_eq!(unknown.status, 409, "{}", unknown.body);
}

#[test]
fn clean_and_reap_dry_runs_answer_200_change_nothing_and_log_their_own_names() {
    let mut w = analysis_world();
    let task = spawn_lead(&mut w, "sand");
    let before = w.store.task(task.id).unwrap().state;
    let events_before = w
        .store
        .events(EventFilter {
            task: None,
            limit: 10_000,
        })
        .unwrap()
        .len();
    let detach = RecordDetach::default();
    let clean = act(&mut w, "/api/clean", r#"{"dry_run":true}"#, &detach);
    assert_eq!(clean.status, 200, "{}", clean.body);
    assert_eq!(clean.body["dry_run"], true, "{}", clean.body);
    assert_eq!(last_dash_event(&w)["action"], "clean-dry-run");
    let reap = act(&mut w, "/api/reap", r#"{"dry_run":true}"#, &detach);
    assert_eq!(reap.status, 200, "{}", reap.body);
    assert_eq!(reap.body["dry_run"], true, "{}", reap.body);
    assert_eq!(last_dash_event(&w)["action"], "reap-dry-run");
    assert_eq!(
        w.store.task(task.id).unwrap().state,
        before,
        "no task changed"
    );
    let events_after = w
        .store
        .events(EventFilter {
            task: None,
            limit: 10_000,
        })
        .unwrap()
        .len();
    assert_eq!(
        events_after,
        events_before + 2,
        "only the two dash-write events were added"
    );
    assert!(
        Path::new(&w.store.worktree_of(task.id).unwrap().unwrap().path).exists(),
        "the worktree stays"
    );
}

#[test]
fn park_and_resume_start_the_detached_commands_and_log_detached() {
    let mut w = analysis_world();
    let detach = RecordDetach {
        db: Some(w.home.store_path()),
        ..RecordDetach::default()
    };
    let park = act(&mut w, "/api/park", r#"{"deadline_s":120}"#, &detach);
    assert_eq!(park.status, 200, "{}", park.body);
    assert_eq!(park.body["started"], "park", "{}", park.body);
    assert_eq!(park.body["pid"], 4242, "{}", park.body);
    assert!(
        park.body["log"].as_str().unwrap().ends_with("park.log"),
        "{}",
        park.body
    );
    assert_eq!(
        *detach.modes.borrow(),
        ["normal"],
        "the process, not the dashboard, begins the park"
    );
    assert_eq!(last_dash_event(&w)["action"], "park");
    assert_eq!(
        events_of(&w, "park-begun"),
        0,
        "the dashboard records no park"
    );
    assert_eq!(
        machine_view(&w)["park_running"],
        true,
        "{}",
        machine_view(&w)
    );
    let record = w.store.begin_park(120, Actor::User).unwrap();
    w.store.finish_park(record.id, Actor::User).unwrap();
    let resume = act(&mut w, "/api/resume", "{}", &detach);
    assert_eq!(resume.status, 200, "{}", resume.body);
    assert_eq!(resume.body["started"], "resume", "{}", resume.body);
    assert_eq!(last_dash_event(&w)["action"], "resume");
    let started = detach.started.borrow().clone();
    assert_eq!(started.len(), 2, "{started:?}");
    for (argv, word) in started.iter().zip(["park", "resume"]) {
        assert!(argv.iter().any(|arg| arg == word), "{word}: {argv:?}");
        assert!(argv.iter().any(|arg| arg == "--home"), "{word}: {argv:?}");
    }
    assert!(
        started[0].iter().any(|arg| arg == "120"),
        "the deadline is passed on: {:?}",
        started[0]
    );
    let detached: Vec<_> = w
        .store
        .events(EventFilter {
            task: None,
            limit: 500,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "detached")
        .collect();
    assert_eq!(detached.len(), 2, "one detached event per start");
    assert_eq!(detached[0].data["command"], "park");
    assert_eq!(detached[0].data["via"], "dashboard");
    assert_eq!(detached[1].data["command"], "resume");
}

fn events_of(w: &World, kind: &str) -> usize {
    w.store
        .events(EventFilter {
            task: None,
            limit: 10_000,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == kind)
        .count()
}

#[test]
fn a_second_park_click_is_409_and_starts_nothing() {
    let mut w = analysis_world();
    let detach = RecordDetach::default();
    let first = act(&mut w, "/api/park", "{}", &detach);
    assert_eq!(first.status, 200, "{}", first.body);
    let running = hold_park_lock(&w);
    let second = act(&mut w, "/api/park", "{}", &detach);
    assert_eq!(second.status, 409, "{}", second.body);
    assert_eq!(detach.started.borrow().len(), 1, "nothing more started");
    assert_eq!(
        events_of(&w, "park-begun"),
        0,
        "the dashboard records no park"
    );
    assert_eq!(events_of(&w, "park-start-failed"), 0);
    drop(running);
}

fn backdate_park_marker(w: &World) {
    let path = w.home.root().join("park.starting");
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(60))
        .unwrap();
}

#[test]
fn a_double_click_on_park_starts_one_process_and_the_marker_shows_it_running() {
    let mut w = analysis_world();
    let detach = RecordDetach::default();
    let first = act(&mut w, "/api/park", "{}", &detach);
    assert_eq!(first.status, 200, "{}", first.body);
    let second = act(&mut w, "/api/park", "{}", &detach);
    assert_eq!(second.status, 409, "{}", second.body);
    assert!(
        error_of(&second).contains("running or starting"),
        "{}",
        second.body
    );
    assert_eq!(detach.started.borrow().len(), 1, "one process started");
    assert_eq!(
        events_of(&w, "park-begun"),
        0,
        "the dashboard records no park"
    );
    assert_eq!(events_of(&w, "park-start-failed"), 0);
    assert_eq!(
        w.store.machine_mode().unwrap(),
        headwork_core::MachineMode::Normal
    );
    assert_eq!(
        machine_view(&w)["park_running"],
        true,
        "a park starting is running: {}",
        machine_view(&w)
    );
}

#[test]
fn a_click_from_normal_after_the_starting_marker_went_stale_starts_again() {
    let mut w = analysis_world();
    let detach = RecordDetach::default();
    let first = act(&mut w, "/api/park", "{}", &detach);
    assert_eq!(first.status, 200, "{}", first.body);
    backdate_park_marker(&w);
    assert_eq!(
        machine_view(&w)["park_running"],
        false,
        "{}",
        machine_view(&w)
    );
    let second = act(&mut w, "/api/park", "{}", &detach);
    assert_eq!(second.status, 200, "{}", second.body);
    assert_eq!(detach.started.borrow().len(), 2, "a second process started");
    assert_eq!(
        events_of(&w, "park-begun"),
        0,
        "the dashboard records no park"
    );
    assert_eq!(events_of(&w, "park-start-failed"), 0);
}

#[test]
fn a_park_whose_process_does_not_start_leaves_no_starting_marker() {
    let mut w = analysis_world();
    let detach = RecordDetach {
        fail: true,
        ..RecordDetach::default()
    };
    let park = act(&mut w, "/api/park", "{}", &detach);
    assert_eq!(park.status, 500, "{}", park.body);
    assert!(
        !w.home.root().join("park.starting").exists(),
        "the marker was taken back"
    );
    assert_eq!(
        w.store.machine_mode().unwrap(),
        headwork_core::MachineMode::Normal
    );
    let again = act(&mut w, "/api/park", "{}", &RecordDetach::default());
    assert_eq!(
        again.status, 200,
        "a new click is not held off: {}",
        again.body
    );
}

#[test]
fn a_park_click_while_parking_with_no_park_recorded_is_500_and_starts_nothing() {
    let mut w = analysis_world();
    let detach = RecordDetach::default();
    w.store
        .set_machine_mode(headwork_core::MachineMode::Parking, Actor::User)
        .unwrap();
    assert!(w.store.current_park().unwrap().is_none());
    let park = act(&mut w, "/api/park", "{}", &detach);
    assert_eq!(park.status, 500, "{}", park.body);
    assert!(detach.started.borrow().is_empty(), "nothing started");
    assert_eq!(events_of(&w, "detached"), 0);
}

fn hold_park_lock(w: &World) -> headwork::ops::park_lock::ParkLock {
    headwork::ops::park_lock::acquire(w.home.root(), Duration::ZERO)
        .unwrap()
        .expect("the park lock is free")
}

#[test]
fn a_park_is_stalled_when_no_process_holds_the_lock_whatever_the_deadline() {
    let mut w = analysis_world();
    w.store.begin_park(3600, Actor::User).unwrap();
    assert_eq!(
        machine_view(&w)["park"]["stalled"],
        true,
        "a free lock inside the deadline is a dead process: {}",
        machine_view(&w)
    );
    let lock = hold_park_lock(&w);
    let id = w.store.current_park().unwrap().unwrap().id;
    w.store.extend_park(id, 0).unwrap();
    assert_eq!(
        machine_view(&w)["park"]["stalled"],
        false,
        "a held lock is a live process even after the deadline: {}",
        machine_view(&w)
    );
    drop(lock);
    assert_eq!(
        machine_view(&w)["park"]["stalled"],
        true,
        "the lock is free again"
    );
}

#[test]
fn a_stalled_park_starts_again_without_a_new_record_and_a_running_one_is_409() {
    let mut w = analysis_world();
    let detach = RecordDetach::default();
    let record = w.store.begin_park(0, Actor::User).unwrap();
    let again = act(&mut w, "/api/park", r#"{"deadline_s":60}"#, &detach);
    assert_eq!(again.status, 200, "{}", again.body);
    assert_eq!(detach.started.borrow().len(), 1, "one process started");
    assert_eq!(events_of(&w, "park-begun"), 1, "no new park record");
    assert_eq!(w.store.current_park().unwrap().unwrap().id, record.id);
    let running = hold_park_lock(&w);
    let third = act(&mut w, "/api/park", "{}", &detach);
    assert_eq!(third.status, 409, "{}", third.body);
    assert!(
        error_of(&third).contains("a park is running"),
        "{}",
        third.body
    );
    assert_eq!(detach.started.borrow().len(), 1, "nothing more started");
    assert_eq!(events_of(&w, "detached"), 1, "nothing more detached");
    drop(running);
    backdate_park_marker(&w);
    let fourth = act(&mut w, "/api/park", "{}", &detach);
    assert_eq!(fourth.status, 200, "{}", fourth.body);
    assert_eq!(
        detach.started.borrow().len(),
        2,
        "a free lock starts one more"
    );
}

#[test]
fn a_failed_detached_event_after_the_process_started_is_a_warning_and_the_start_stays() {
    let mut w = analysis_world();
    rusqlite::Connection::open(w.home.store_path())
        .unwrap()
        .execute_batch(concat!(
            "CREATE TRIGGER no_detached_log BEFORE INSERT ON events WHEN NEW.type = 'detached' ",
            "BEGIN SELECT RAISE(ABORT, 'events are full'); END;"
        ))
        .unwrap();
    let detach = RecordDetach::default();
    let park = act(&mut w, "/api/park", "{}", &detach);
    assert_eq!(park.status, 200, "{}", park.body);
    assert!(
        park.body["warning"]
            .as_str()
            .unwrap()
            .contains("not logged"),
        "{}",
        park.body
    );
    assert_eq!(detach.started.borrow().len(), 1, "the process started");
    assert_eq!(
        w.store.machine_mode().unwrap(),
        headwork_core::MachineMode::Normal,
        "the dashboard did not begin a park"
    );
    assert_eq!(events_of(&w, "park-start-failed"), 0, "no abort");
}

#[test]
fn a_park_whose_process_does_not_start_leaves_the_machine_normal() {
    let mut w = analysis_world();
    let detach = RecordDetach {
        fail: true,
        ..RecordDetach::default()
    };
    let park = act(&mut w, "/api/park", "{}", &detach);
    assert_eq!(park.status, 500, "{}", park.body);
    assert!(error_of(&park).contains("did not start"), "{}", park.body);
    assert_eq!(
        w.store.machine_mode().unwrap(),
        headwork_core::MachineMode::Normal
    );
    assert!(w.store.current_park().unwrap().is_none(), "no park left");
    assert_eq!(events_of(&w, "park-start-failed"), 0);
    assert_eq!(events_of(&w, "detached"), 0, "nothing started");
}

#[test]
fn park_while_parked_and_resume_while_parking_are_409_and_start_nothing() {
    let mut w = analysis_world();
    let detach = RecordDetach::default();
    w.store
        .set_machine_mode(headwork_core::MachineMode::Parked, Actor::User)
        .unwrap();
    let park = act(&mut w, "/api/park", "{}", &detach);
    assert_eq!(park.status, 409, "{}", park.body);
    assert!(error_of(&park).contains("parked"), "{}", park.body);
    w.store
        .set_machine_mode(headwork_core::MachineMode::Parking, Actor::User)
        .unwrap();
    let resume = act(&mut w, "/api/resume", "{}", &detach);
    assert_eq!(resume.status, 409, "{}", resume.body);
    assert!(
        error_of(&resume).contains("still running"),
        "{}",
        resume.body
    );
    assert!(detach.started.borrow().is_empty(), "nothing started");
    let event = last_dash_event(&w);
    assert_eq!(event["action"], "resume", "{event}");
    assert_eq!(event["status"], 409, "{event}");
}

fn machine_view(w: &World) -> serde_json::Value {
    let route = dash::route("GET", "/api/machine", Some("127.0.0.1:8740"), 8740);
    let answer = dash::answer(&w.home.store_path(), &route);
    assert_eq!(
        answer.status,
        200,
        "{}",
        String::from_utf8_lossy(&answer.body)
    );
    serde_json::from_slice(&answer.body).unwrap()
}

#[test]
fn the_machine_route_shows_the_mode_a_waiting_tick_ask_and_the_parks_summary() {
    let mut w = analysis_world();
    let quiet = machine_view(&w);
    assert_eq!(quiet["mode"], "normal", "{quiet}");
    assert_eq!(quiet["asks"], serde_json::json!([]), "{quiet}");
    assert!(quiet["park"].is_null(), "{quiet}");

    let (task, ask) = dropped_closing_with_ask(&mut w, "sand");
    let park = w.store.begin_park(60, Actor::User).unwrap();
    w.store.finish_park(park.id, Actor::User).unwrap();
    let recaps = w.home.recaps_dir();
    std::fs::create_dir_all(&recaps).unwrap();
    let summary = recaps.join(format!("{}.md", park.id));
    std::fs::write(&summary, "# Resumed\n\nAll back.\n").unwrap();
    w.store
        .finish_resume(
            Some(park.id),
            &summary.display().to_string().replace('\\', "/"),
            Actor::User,
        )
        .unwrap();

    let view = machine_view(&w);
    assert_eq!(view["mode"], "normal", "{view}");
    assert_eq!(view["asks"][0]["id"], ask.0, "{view}");
    assert_eq!(view["asks"][0]["task"], task.name.to_string(), "{view}");
    assert_eq!(view["asks"][0]["task_id"], task.id.0, "{view}");
    assert_eq!(view["asks"][0]["topic"], "worktree", "{view}");
    assert_eq!(
        view["asks"][0]["options"],
        serde_json::json!([
            headwork::ops::tick::KEEP_WORKTREE,
            headwork::ops::tick::DELETE_WORKTREE
        ]),
        "{view}"
    );
    assert_eq!(view["park"]["id"], park.id, "{view}");
    assert_eq!(
        view["park"]["summary_text"], "# Resumed\n\nAll back.\n",
        "{view}"
    );
    assert_eq!(view["park"]["summary_truncated"], false, "{view}");

    w.store
        .set_machine_mode(headwork_core::MachineMode::Parked, Actor::User)
        .unwrap();
    assert_eq!(machine_view(&w)["mode"], "parked");
}

fn drop_reasons(w: &World, task: headwork_store::TaskId) -> usize {
    w.store
        .events(EventFilter {
            task: Some(task),
            limit: 500,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "drop-reason")
        .count()
}

#[test]
fn a_drop_of_an_already_dropped_task_closes_it_without_a_second_drop_reason() {
    let mut w = analysis_world();
    let task = spawn_lead(&mut w, "sand");
    w.store.drop_task(task.id, Actor::User).unwrap();
    w.store
        .append_event(
            Actor::User,
            Some(task.id),
            None,
            "drop-reason",
            &serde_json::json!({ "user_words": "first try" }),
        )
        .unwrap();
    let answer = act(
        &mut w,
        &format!("/api/tasks/{}/drop", task.id.0),
        r#"{"reason":"again"}"#,
        &RecordDetach::default(),
    );
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(
        answer.body["dropped"],
        serde_json::json!([]),
        "{}",
        answer.body
    );
    assert!(
        matches!(
            task_state(&w, task.id),
            headwork_core::TaskState::Closing | headwork_core::TaskState::Closed
        ),
        "{:?}",
        task_state(&w, task.id)
    );
    assert_eq!(drop_reasons(&w, task.id), 1, "no second drop-reason");
}

#[test]
fn a_task_cancel_answers_the_close_and_the_parts_and_runs_the_queue() {
    let mut w = analysis_world();
    let lead = spawn_lead(&mut w, "sand");
    let part = spawn_part(&mut w, "sand-review", &lead);
    let waiting = spawn_lead(&mut w, "wait");
    let changed = rusqlite::Connection::open(w.home.store_path())
        .unwrap()
        .execute(
            "UPDATE tasks SET state = 'queued' WHERE id = ?1",
            [waiting.id.0],
        )
        .unwrap();
    assert_eq!(changed, 1, "the second task waits in the queue");
    let answer = act(
        &mut w,
        &format!("/api/tasks/{}/cancel", lead.id.0),
        "{}",
        &RecordDetach::default(),
    );
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(
        answer.body["task"],
        lead.name.to_string(),
        "{}",
        answer.body
    );
    assert!(answer.body.get("state").is_some(), "{}", answer.body);
    assert!(answer.body.get("pending").is_some(), "{}", answer.body);
    assert_eq!(
        answer.body["parts"],
        serde_json::json!([part.name.to_string()]),
        "{}",
        answer.body
    );
    assert_eq!(drop_reasons(&w, lead.id), 1);
    assert_ne!(
        task_state(&w, waiting.id),
        headwork_core::TaskState::Queued,
        "the queue pump started the task that waited behind the cancelled one"
    );
}

fn world_without_main_checkout() -> World {
    let w = analysis_world();
    std::fs::remove_dir_all(w.dir.path().join("demo")).unwrap();
    w
}

#[test]
fn a_clean_dry_run_over_an_unreadable_project_is_200_with_a_warning() {
    let mut w = world_without_main_checkout();
    let answer = act(
        &mut w,
        "/api/clean",
        r#"{"dry_run":true}"#,
        &RecordDetach::default(),
    );
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert!(answer.body["warning"].is_string(), "{}", answer.body);
    assert!(
        answer.body["projects"][0]["error"].is_string(),
        "the project's error is in the report: {}",
        answer.body
    );
}

#[test]
fn a_real_clean_over_an_unreadable_project_is_500_and_keeps_the_report() {
    let mut w = world_without_main_checkout();
    let answer = act(
        &mut w,
        "/api/clean",
        r#"{"dry_run":false,"gc":true}"#,
        &RecordDetach::default(),
    );
    assert_eq!(answer.status, 500, "{}", answer.body);
    assert!(answer.body["error"].is_string(), "{}", answer.body);
    assert!(answer.body["projects"].is_array(), "{}", answer.body);
    assert!(
        answer.body["projects"][0]["error"].is_string(),
        "{}",
        answer.body
    );
}

#[test]
fn close_on_a_task_that_ended_dropped_but_not_closed_closes_it() {
    let mut w = analysis_world();
    let task = spawn_lead(&mut w, "sand");
    w.store.drop_task(task.id, Actor::User).unwrap();
    assert_eq!(
        task_state(&w, task.id),
        headwork_core::TaskState::Dropped,
        "dropped, not closed"
    );
    let answer = act(
        &mut w,
        &format!("/api/tasks/{}/close", task.id.0),
        "{}",
        &RecordDetach::default(),
    );
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert!(
        matches!(
            task_state(&w, task.id),
            headwork_core::TaskState::Closing | headwork_core::TaskState::Closed
        ),
        "{:?}",
        task_state(&w, task.id)
    );
}

#[test]
fn a_real_clean_with_gc_over_a_quiet_main_checkout_runs_git_gc() {
    let mut w = analysis_world();
    let answer = act(
        &mut w,
        "/api/clean",
        r#"{"dry_run":false,"gc":true}"#,
        &RecordDetach::default(),
    );
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(
        answer.body["projects"][0]["gc"],
        serde_json::json!({ "gc": "ran" }),
        "{}",
        answer.body
    );
    assert_eq!(events_of(&w, "git-gc"), 1, "the run is logged");
}

#[test]
fn a_close_whose_dependency_refresh_fails_is_200_with_the_warning() {
    let mut w = analysis_world();
    let first = spawn_lead(&mut w, "sand");
    let waiting = spawn_lead(&mut w, "wait");
    w.store
        .record_pr(
            first.id,
            &headwork_store::PrSeen {
                repo: "acme/demo",
                number: 7,
                url: "https://github.com/acme/demo/pull/7",
                state: "open",
            },
            Actor::User,
        )
        .unwrap();
    let db = rusqlite::Connection::open(w.home.store_path()).unwrap();
    let changed = db
        .execute(
            "UPDATE tasks SET state = 'queued', depends_on = ?1 WHERE id = ?2",
            [first.id.0, waiting.id.0],
        )
        .unwrap();
    assert_eq!(changed, 1, "the second task waits on the first");
    db.execute_batch(concat!(
        "CREATE TRIGGER no_lookup_log BEFORE INSERT ON events WHEN NEW.type = 'pr-lookup-error' ",
        "BEGIN SELECT RAISE(ABORT, 'events are full'); END;"
    ))
    .unwrap();
    let git = headwork_adapters::git::FakeGit::new();
    git.set_lookups_down(true);
    let answer = post_with_git(
        &mut w,
        &format!("/api/tasks/{}/close", first.id.0),
        "{}",
        &RecordDetach::default(),
        &git,
    );
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert!(
        answer.body["warning"]
            .as_str()
            .unwrap()
            .contains("dependencies were not refreshed"),
        "{}",
        answer.body
    );
}

fn live_console(w: &mut World, surface: Option<&str>) -> String {
    live_console_as(w, "console-1", "console", surface)
}

fn live_console_as(w: &mut World, id: &str, title: &str, surface: Option<&str>) -> String {
    let id = id.to_owned();
    w.store
        .record_session(
            &headwork_store::NewSession {
                id: id.clone(),
                task_id: None,
                role: headwork_core::Role::Console,
                rc_name: title.to_owned(),
                host: "wmux".to_owned(),
                host_workspace: None,
                host_surface: None,
            },
            Actor::User,
        )
        .unwrap();
    w.store
        .session_launched(&id, std::process::id(), std::process::id(), "process-group")
        .unwrap();
    if let Some(surface) = surface {
        w.store
            .set_session_place(
                &id,
                &headwork_store::Place {
                    workspace: "ws-1",
                    surface,
                    pane: None,
                    kind: None,
                },
                Actor::User,
            )
            .unwrap();
    }
    id
}

#[test]
fn the_console_route_takes_an_empty_body_and_opens_then_focuses_the_console() {
    let mut w = analysis_world();
    let detach = RecordDetach::default();
    let path = WritePath::of("/api/console").unwrap();
    assert!(
        WriteAction::parse(path, b"{}").is_ok(),
        "an empty object parses"
    );
    let opened = act(&mut w, "/api/console", "{}", &detach);
    assert_eq!(opened.status, 200, "{}", opened.body);
    assert_eq!(opened.body["outcome"], "opened", "{}", opened.body);
    assert_eq!(last_dash_event(&w)["action"], "console");
    assert!(
        w.host.calls().iter().any(|call| call.starts_with("spawn ")),
        "{:?}",
        w.host.calls()
    );
}

#[test]
fn the_console_route_takes_new_project_and_session() {
    let mut w = analysis_world();
    let detach = RecordDetach::default();
    live_console(&mut w, Some("surf-1"));
    let focused = act(&mut w, "/api/console", "{}", &detach);
    assert_eq!(focused.status, 200, "{}", focused.body);
    assert_eq!(focused.body["outcome"], "focused", "{}", focused.body);
    let again = act(&mut w, "/api/console", r#"{"new":true}"#, &detach);
    assert_eq!(again.status, 200, "{}", again.body);
    assert_eq!(again.body["outcome"], "opened", "{}", again.body);
    assert_eq!(again.body["title"], "console-2", "{}", again.body);
    let main = forward(&w.dir.path().join("demo"));
    let project = act(
        &mut w,
        "/api/console",
        r#"{"new":true,"project":"demo"}"#,
        &detach,
    );
    assert_eq!(project.status, 200, "{}", project.body);
    let spawns: Vec<String> = w
        .host
        .calls()
        .into_iter()
        .filter(|call| call.starts_with("spawn "))
        .collect();
    assert_eq!(spawns.len(), 2, "{spawns:?}");
    assert!(
        spawns.last().unwrap().contains(&format!(" in {main} ")),
        "{spawns:?}"
    );
    let session = act(
        &mut w,
        "/api/console",
        r#"{"session":"console-1"}"#,
        &detach,
    );
    assert_eq!(session.status, 200, "{}", session.body);
    assert_eq!(session.body["session"], "console-1", "{}", session.body);
}

#[test]
fn the_console_route_refuses_an_unknown_project_and_a_session_with_new() {
    let mut w = analysis_world();
    let detach = RecordDetach::default();
    let unknown = act(&mut w, "/api/console", r#"{"project":"nope"}"#, &detach);
    assert_ne!(unknown.status, 200, "{}", unknown.body);
    assert!(
        unknown.body.to_string().contains("known projects: demo"),
        "{}",
        unknown.body
    );
    let both = act(
        &mut w,
        "/api/console",
        r#"{"new":true,"session":"console-1"}"#,
        &detach,
    );
    assert_eq!(both.status, 400, "{}", both.body);
    assert!(
        w.host
            .calls()
            .iter()
            .all(|call| !call.starts_with("spawn ")),
        "{:?}",
        w.host.calls()
    );
}

#[test]
fn the_machine_view_lists_every_live_console_and_the_projects_to_pick() {
    let mut w = analysis_world();
    let db = w.home.store_path();
    let view = headwork::ops::dash_machine::machine(&db).unwrap();
    assert!(view.console.is_empty(), "no console yet");
    assert_eq!(view.projects, vec!["demo".to_owned()], "the project pick");
    let first = live_console(&mut w, Some("surf-9"));
    live_console_as(&mut w, "console-2", "console-2", None);
    let view = headwork::ops::dash_machine::machine(&db).unwrap();
    assert_eq!(view.console.len(), 2, "{:?}", view.console);
    assert_eq!(view.console[0].title, "console-2", "newest first");
    assert_eq!(view.console[0].project, None);
    assert_eq!(view.console[1].session, first);
    assert_eq!(view.console[1].surface.as_deref(), Some("surf-9"));
    assert_eq!(view.console[1].title, "console");
}

#[test]
fn a_dispatch_pause_refuses_the_dashboards_starts_until_confirmed_and_the_routes_toggle_it() {
    let mut w = analysis_world();
    let idea = add_item(&mut w, "Weigh me while paused");
    let detach = RecordDetach::default();
    let paused = act(
        &mut w,
        "/api/dispatch/pause",
        r#"{"note":"freeze"}"#,
        &detach,
    );
    assert_eq!(paused.status, 200, "{}", paused.body);
    assert_eq!(
        paused.body["dispatch"]["state"], "paused",
        "{}",
        paused.body
    );
    let refused = write(
        &mut w,
        &WriteAction::Analyze {
            ids: vec![idea],
            note: None,
        },
    );
    assert_eq!(refused.status, 409, "{}", refused.body);
    let text = refused.body["error"].as_str().unwrap();
    assert!(
        text.starts_with("dispatch is paused (since") && text.contains("by user: freeze"),
        "{text}"
    );
    assert_eq!(status(&w, idea), BacklogStatus::Backlog, "nothing started");
    w.store.allow_despite_pause();
    let confirmed = write(
        &mut w,
        &WriteAction::Analyze {
            ids: vec![idea],
            note: None,
        },
    );
    assert_eq!(confirmed.status, 200, "{}", confirmed.body);
    assert_eq!(status(&w, idea), BacklogStatus::InProgress);
    assert!(
        matches!(
            w.store.dispatch().unwrap(),
            headwork_store::Dispatch::Paused { .. }
        ),
        "the pause stays"
    );
    let resumed = act(&mut w, "/api/dispatch/resume", "{}", &detach);
    assert_eq!(resumed.status, 200, "{}", resumed.body);
    assert!(w.store.dispatch().unwrap().is_running());
}

#[test]
fn the_machine_panel_reports_the_pause() {
    let w = analysis_world();
    let mut store = w.home.open_store().unwrap();
    store.pause_dispatch(Some("freeze"), Actor::User).unwrap();
    let view = headwork::ops::dash_machine::machine(&w.home.store_path()).unwrap();
    assert!(view.dispatch.paused);
    assert!(view.dispatch.line.unwrap().contains("by user: freeze"));
}

fn live_desk(w: &mut World, id: &str, title: &str, surface: Option<&str>) {
    w.store
        .record_session(
            &headwork_store::NewSession {
                id: id.to_owned(),
                task_id: None,
                role: headwork_core::Role::Desk,
                rc_name: title.to_owned(),
                host: "wmux".to_owned(),
                host_workspace: None,
                host_surface: None,
            },
            Actor::User,
        )
        .unwrap();
    w.store
        .session_launched(id, std::process::id(), std::process::id(), "process-group")
        .unwrap();
    if let Some(surface) = surface {
        w.store
            .set_session_place(
                id,
                &headwork_store::Place {
                    workspace: "ws-1",
                    surface,
                    pane: None,
                    kind: None,
                },
                Actor::User,
            )
            .unwrap();
    }
}

#[test]
fn the_desk_route_opens_a_desk_with_the_desk_config_then_focuses_it() {
    let mut w = analysis_world();
    let detach = RecordDetach::default();
    let opened = act(&mut w, "/api/desk", "{}", &detach);
    assert_eq!(opened.status, 200, "{}", opened.body);
    assert_eq!(opened.body["outcome"], "opened", "{}", opened.body);
    assert_eq!(opened.body["title"], "desk", "{}", opened.body);
    assert_eq!(last_dash_event(&w)["action"], "desk");
    let panes = headwork_adapters::host::TerminalHost::panes(&w.host).unwrap();
    let command = &panes.last().unwrap().command;
    assert!(command.contains("desk --here"), "{command}");
    assert!(command.contains("--model opus --effort high"), "{command}");
    live_desk(&mut w, "desk-1", "desk", Some("surf-3"));
    let focused = act(&mut w, "/api/desk", "{}", &detach);
    assert_eq!(focused.body["outcome"], "focused", "{}", focused.body);
    let again = act(&mut w, "/api/desk", r#"{"new":true}"#, &detach);
    assert_eq!(again.body["title"], "desk-2", "{}", again.body);
    let session = act(&mut w, "/api/desk", r#"{"session":"desk-1"}"#, &detach);
    assert_eq!(session.status, 200, "{}", session.body);
    assert_eq!(session.body["session"], "desk-1", "{}", session.body);
}

#[test]
fn the_desk_route_takes_a_project_and_refuses_an_unknown_one_and_a_session_with_new() {
    let mut w = analysis_world();
    let detach = RecordDetach::default();
    let main = forward(&w.dir.path().join("demo"));
    let project = act(
        &mut w,
        "/api/desk",
        r#"{"new":true,"project":"demo"}"#,
        &detach,
    );
    assert_eq!(project.status, 200, "{}", project.body);
    let spawns: Vec<String> = w
        .host
        .calls()
        .into_iter()
        .filter(|call| call.starts_with("spawn "))
        .collect();
    assert!(
        spawns.last().unwrap().contains(&format!(" in {main} ")),
        "{spawns:?}"
    );
    let unknown = act(&mut w, "/api/desk", r#"{"project":"nope"}"#, &detach);
    assert_ne!(unknown.status, 200, "{}", unknown.body);
    assert!(
        unknown.body.to_string().contains("known projects: demo"),
        "{}",
        unknown.body
    );
    let both = act(
        &mut w,
        "/api/desk",
        r#"{"new":true,"session":"desk-1"}"#,
        &detach,
    );
    assert_eq!(both.status, 400, "{}", both.body);
}

#[test]
fn the_machine_view_lists_every_live_desk_apart_from_the_consoles() {
    let mut w = analysis_world();
    let db = w.home.store_path();
    let view = headwork::ops::dash_machine::machine(&db).unwrap();
    assert!(view.desk.is_empty(), "no desk yet");
    live_console(&mut w, Some("surf-1"));
    live_desk(&mut w, "desk-1", "desk", Some("surf-9"));
    live_desk(&mut w, "desk-2", "desk-2", None);
    let view = headwork::ops::dash_machine::machine(&db).unwrap();
    assert_eq!(view.console.len(), 1, "{:?}", view.console);
    assert_eq!(view.desk.len(), 2, "{:?}", view.desk);
    assert_eq!(view.desk[0].title, "desk-2", "newest first");
    assert_eq!(view.desk[1].session, "desk-1");
    assert_eq!(view.desk[1].surface.as_deref(), Some("surf-9"));
}
