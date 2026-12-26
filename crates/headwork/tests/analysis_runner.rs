//! The analysis runner (`docs/backlog.md`, section 17a) against a temporary home, the fake host and an in-process store: a
//! pump starts an analyzer for an idea never worked on, in backlog order, as headwork, one at a time by default (`[dispatch]
//! max_analyzers`, 0 turns it off), inside `[watch] many_sessions`, only in `normal` mode, and never twice for one item: a
//! grill Park, an earlier analysis or a linked task keeps it out for good. Each start is a claim first, which holds the slot
//! against a second pump.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::path::Path;

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::spawn::{Pumped, pump};
use headwork_adapters::host::fake::FakeHost;
use headwork_core::backlog::{
    BacklogActor, BacklogDate, BacklogDraft, BacklogOwner, BacklogStatus, BlockReason, ItemKind,
    MoveVia, Target,
};
use headwork_core::{Actor, Config, MachineMode};
use headwork_store::{AnalysisClaim, AnalysisFinish, BacklogMove, ItemShape, Store, TaskId};

const EXE: &str = "S:/bin/headwork.exe";

struct World {
    home: Home,
    config: Config,
    store: Store,
    host: FakeHost,
    /// Declared last so it drops last: the folder cannot be removed while the fields above still hold files open.
    _dir: common::TestDir,
}

fn world(extra: &str) -> World {
    let dir = common::tempdir();
    let dir_text = dir.path().display().to_string().replace('\\', "/");
    let main = dir.path().join("demo");
    let origin = dir.path().join("origin.git");
    common::new_repo_with_origin(&main, &origin);
    let main_text = main.display().to_string().replace('\\', "/");
    let text = format!(
        "[machine]\n\n[hooks]\nbrief_writable = [\"{dir_text}/notes\"]\n\n\
         [project.demo]\nmain = \"{main_text}\"\n\
         worktree_new = \"builtin\"\nworktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\n\
         deliver = \"pr\"\nmerge = \"deliver\"\nallowed_repos = [\"acme/demo\"]\n\n{extra}"
    );
    let config = Config::parse_tuned(&text.replace("@MAIN@", &main_text), "test").unwrap();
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

fn draft(project: &str, text: &str) -> BacklogDraft {
    BacklogDraft {
        project: project.to_owned(),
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

    fn idea(&mut self, text: &str) -> i64 {
        self.add(&draft("demo", text), &ItemShape::default())
    }

    fn add(&mut self, draft: &BacklogDraft, shape: &ItemShape) -> i64 {
        self.store
            .add_backlog_item_shaped(draft, Actor::User, BacklogActor::User, None, shape)
            .unwrap()
            .id
    }

    fn status(&self, id: i64) -> BacklogStatus {
        self.store.backlog_item(id).unwrap().draft.status
    }

    fn analyzer_of(&self, id: i64) -> Option<headwork_store::Task> {
        self.store
            .analyzer_task(id)
            .unwrap()
            .map(|task| self.store.task(task).unwrap())
    }

    fn sql(&self, statement: &str) {
        rusqlite::Connection::open(self.home.root().join("state.db"))
            .unwrap()
            .execute_batch(statement)
            .unwrap();
    }

    /// Ends every task, as a close does, so no analyzer holds a slot.
    fn end_tasks(&self) {
        self.sql("UPDATE tasks SET state = 'closed'; UPDATE sessions SET state = 'ended';");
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

    /// The analysis block of item `id` that its analyzer's end makes, by `actor` as `mover`.
    fn analysis_block(
        id: i64,
        task: TaskId,
        mover: BacklogActor,
        actor: Actor,
    ) -> BacklogMove<'static> {
        BacklogMove {
            actor_task: Some(task),
            ..BacklogMove::new(
                Target::Blocked {
                    reason: BlockReason::Decision,
                    note: Some(format!("analysis ready: #{id}")),
                },
                mover,
                actor,
                true,
            )
            .with_via(MoveVia::Analysis)
        }
    }

    /// Parks item `id` at the grill through the store's own analysis finish (`analysis_finish` with the pick Park): the
    /// analysis block by its analyzer, then the later `via grill`; then the analyzer closes.
    fn park_at_grill(&mut self, id: i64) {
        let task = self.store.analyzer_task(id).unwrap().unwrap();
        let finish = AnalysisFinish {
            block: Self::analysis_block(id, task, BacklogActor::Worker, Actor::Worker),
            then: Some(BacklogMove {
                actor_task: Some(task),
                ..BacklogMove::new(Target::Backlog, BacklogActor::Worker, Actor::Worker, true)
                    .with_via(MoveVia::Grill)
            }),
            cancel_children: None,
        };
        self.store.finish_analysis(id, &finish).unwrap();
        self.end_tasks();
    }

    /// Ends the analyzer of item `id` with no pick, as its task end does (the analysis block by headwork), then the user
    /// moves the item back to the backlog (`backlog later`).
    fn end_without_a_pick(&mut self, id: i64) {
        let task = self.store.analyzer_task(id).unwrap().unwrap();
        self.store
            .move_backlog_item(
                id,
                &Self::analysis_block(id, task, BacklogActor::Headwork, Actor::Tick),
            )
            .unwrap();
        self.end_tasks();
        let env = Env {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            exe: Path::new(EXE),
            actor: Actor::User,
        };
        headwork::ops::backlog::later(&mut self.store, &env, id).unwrap();
    }
}

#[test]
fn the_first_idea_in_backlog_order_gets_one_analyzer_and_the_rest_wait() {
    let mut w = world("");
    let ids: Vec<i64> = (1..=3).map(|n| w.idea(&format!("Idea {n}"))).collect();
    w.pump();
    assert_eq!(w.status(ids[0]), BacklogStatus::InProgress);
    let analyzer = w.analyzer_of(ids[0]).unwrap();
    assert_eq!(analyzer.kind, "explore", "an analyzer is an explore task");
    assert_eq!(w.status(ids[1]), BacklogStatus::Backlog);
    assert_eq!(w.status(ids[2]), BacklogStatus::Backlog);
    w.pump();
    assert_eq!(
        w.status(ids[1]),
        BacklogStatus::Backlog,
        "one analyzer at a time"
    );
    let started = w.events("analysis-started");
    assert_eq!(started.len(), 1, "{started:?}");
    assert_eq!(started[0]["item"], serde_json::json!(ids[0]));
    assert_eq!(
        started[0]["task"],
        serde_json::json!(analyzer.name.to_string())
    );
}

#[test]
fn the_next_idea_starts_once_the_analyzer_ends() {
    let mut w = world("");
    let first = w.idea("First idea");
    let second = w.idea("Second idea");
    w.pump();
    w.park_at_grill(first);
    w.pump();
    assert_eq!(w.status(second), BacklogStatus::InProgress);
    assert_eq!(w.events("analysis-started").len(), 2);
}

#[test]
fn a_grill_park_is_never_analyzed_again() {
    let mut w = world("");
    let id = w.idea("Parked idea");
    w.pump();
    w.park_at_grill(id);
    assert_eq!(w.status(id), BacklogStatus::Backlog);
    for _ in 0..3 {
        w.pump();
    }
    assert_eq!(
        w.status(id),
        BacklogStatus::Backlog,
        "a park is final for the runner"
    );
    assert_eq!(w.events("analysis-started").len(), 1, "analyzed once");
}

#[test]
fn an_analyzer_that_ended_without_a_pick_is_not_restarted() {
    let mut w = world("");
    let id = w.idea("Abandoned analysis");
    w.pump();
    w.end_without_a_pick(id);
    assert_eq!(w.status(id), BacklogStatus::Backlog);
    w.pump();
    assert_eq!(w.status(id), BacklogStatus::Backlog);
    assert_eq!(w.events("analysis-started").len(), 1);
}

#[test]
fn max_analyzers_zero_turns_the_runner_off() {
    let mut w = world("[dispatch]\nmax_analyzers = 0\n");
    let id = w.idea("Quiet idea");
    w.pump();
    assert_eq!(w.status(id), BacklogStatus::Backlog);
    assert_eq!(
        w.events("analysis-started"),
        Vec::<serde_json::Value>::new(),
        "nothing started"
    );
    assert_eq!(
        w.events("analysis-claimed"),
        Vec::<serde_json::Value>::new(),
        "nothing claimed"
    );
}

#[test]
fn max_analyzers_bounds_the_analyzers_and_many_sessions_bounds_a_pass() {
    let mut w = world("[dispatch]\nmax_analyzers = 2\n");
    let ids: Vec<i64> = (1..=3).map(|n| w.idea(&format!("Wide idea {n}"))).collect();
    w.pump();
    assert_eq!(w.status(ids[0]), BacklogStatus::InProgress);
    assert_eq!(w.status(ids[1]), BacklogStatus::InProgress);
    assert_eq!(w.status(ids[2]), BacklogStatus::Backlog);
    assert_eq!(w.store.analyzers_holding().unwrap(), 2);

    let mut narrow = world("[dispatch]\nmax_analyzers = 3\n\n[watch]\nmany_sessions = 1\n");
    let ids: Vec<i64> = (1..=3)
        .map(|n| narrow.idea(&format!("Narrow idea {n}")))
        .collect();
    narrow.pump();
    assert_eq!(narrow.status(ids[0]), BacklogStatus::InProgress);
    assert_eq!(narrow.status(ids[1]), BacklogStatus::Backlog);
    assert_eq!(narrow.events("analysis-started").len(), 1);
}

#[test]
fn an_analyzer_the_user_started_holds_the_slot() {
    let mut w = world("");
    let first = w.idea("Runner's pick");
    let second = w.idea("User's pick");
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::User,
    };
    let results =
        headwork::ops::backlog::analyze(&mut w.store, &env, &[second], (None, false)).unwrap();
    assert!(results[0].spawned.is_some(), "{results:?}");
    w.pump();
    assert_eq!(
        w.status(first),
        BacklogStatus::Backlog,
        "the cap counts the user's analyzer"
    );
    assert_eq!(
        w.events("analysis-started"),
        Vec::<serde_json::Value>::new(),
        "nothing started"
    );
}

#[test]
fn the_runner_waits_while_the_machine_is_not_normal() {
    let mut w = world("");
    let id = w.idea("Held idea");
    w.store
        .set_machine_mode(MachineMode::Parking, Actor::User)
        .unwrap();
    w.pump();
    assert_eq!(w.status(id), BacklogStatus::Backlog);
    w.store
        .set_machine_mode(MachineMode::Normal, Actor::User)
        .unwrap();
    w.pump();
    assert_eq!(w.status(id), BacklogStatus::InProgress);
}

#[test]
fn a_pump_run_by_a_worker_still_starts_the_analyzer_as_headwork() {
    let mut w = world("");
    let id = w.idea("Worker pumped idea");
    w.pump_as(Actor::Worker);
    assert_eq!(w.status(id), BacklogStatus::InProgress);
    let moved: Vec<serde_json::Value> = w
        .events("backlog-moved")
        .into_iter()
        .filter(|data| data["item"] == id && data["kind"] == "analyze")
        .collect();
    assert_eq!(moved.len(), 1, "{moved:?}");
    assert_eq!(moved[0]["actor"], "headwork");
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one item per rule of what an idea is"
)]
fn items_that_are_not_ideas_are_left_alone() {
    let mut w = world("");
    let mut later = draft("demo", "Not yet");
    later.not_before = Some(BacklogDate::parse("2999-01-01").unwrap());
    let not_before = w.add(&later, &ItemShape::default());
    let mut mine = draft("demo", "For the user");
    mine.owner = BacklogOwner::User;
    let user_owned = w.add(&mine, &ItemShape::default());
    let unknown = w.add(
        &draft("elsewhere", "Unknown project"),
        &ItemShape::default(),
    );
    let epic = w.add(
        &draft("demo", "An epic"),
        &ItemShape {
            kind: Some(ItemKind::Epic),
            ..ItemShape::default()
        },
    );
    let child = w.add(
        &draft("demo", "A child"),
        &ItemShape {
            parent: Some(epic),
            ..ItemShape::default()
        },
    );
    let dep = w.add(&draft("demo", "A dependency"), &ItemShape::default());
    let waiting = w.add(
        &draft("demo", "Waits on it"),
        &ItemShape {
            after: vec![dep],
            ..ItemShape::default()
        },
    );
    let paused = w.idea("Paused idea");
    w.store
        .move_backlog_item(
            paused,
            &BacklogMove::new(
                Target::Blocked {
                    reason: BlockReason::Paused,
                    note: None,
                },
                BacklogActor::User,
                Actor::User,
                true,
            ),
        )
        .unwrap();
    let analyzed = w.idea("Analyzed before");
    w.store
        .append_event(
            Actor::Worker,
            None,
            None,
            "backlog-moved",
            &serde_json::json!({ "item": analyzed, "kind": "analysis" }),
        )
        .unwrap();
    let worked = w.idea("Worked on before");
    w.store
        .append_event(
            Actor::Tick,
            None,
            None,
            "backlog-moved",
            &serde_json::json!({ "item": worked, "kind": "start", "task": 4242 }),
        )
        .unwrap();
    let mut by_status = Vec::new();
    for (status, reason) in [
        ("in_progress", None),
        ("done", None),
        ("cancelled", None),
        ("blocked", Some("decision")),
        ("blocked", Some("task_lost")),
        ("blocked", Some("event")),
    ] {
        let id = w.idea(&format!("An item {status} {}", reason.unwrap_or("plain")));
        let (reason, before) = reason.map_or_else(
            || ("NULL".to_owned(), "NULL"),
            |reason| (format!("'{reason}'"), "'backlog'"),
        );
        w.sql(&format!(
            "UPDATE backlog_items SET status = '{status}', blocked_reason = {reason}, status_before_block = {before}
             WHERE id = {id};"
        ));
        by_status.push(id);
    }
    let candidates: Vec<i64> = w
        .store
        .analysis_candidates()
        .unwrap()
        .iter()
        .map(|item| item.id)
        .collect();
    for id in [
        not_before, user_owned, child, waiting, paused, analyzed, worked,
    ]
    .into_iter()
    .chain(by_status)
    {
        assert!(
            !candidates.contains(&id),
            "#{id} is no idea: {candidates:?}"
        );
    }
    assert!(
        candidates.contains(&unknown),
        "the project is the runner's to check"
    );
    w.pump();
    assert_eq!(
        w.status(unknown),
        BacklogStatus::Backlog,
        "a project headwork does not run"
    );
    let started: Vec<serde_json::Value> = w.events("analysis-started");
    assert_eq!(started.len(), 1, "{started:?}");
    assert!(
        [epic, dep].contains(&started[0]["item"].as_i64().unwrap()),
        "only the epic or the dependency is an idea: {started:?}"
    );
}

#[test]
fn the_claim_holds_the_slot_refuses_a_second_and_frees_it_after_the_hold() {
    let mut w = world("");
    let first = w.idea("Claimed idea");
    let second = w.idea("Second claimed idea");
    assert_eq!(
        w.store.claim_analysis(first, 1, Actor::Tick).unwrap(),
        AnalysisClaim::Claimed
    );
    assert_eq!(
        w.store.analyzers_holding().unwrap(),
        1,
        "the claim holds a slot"
    );
    assert!(matches!(
        w.store.claim_analysis(first, 2, Actor::Tick).unwrap(),
        AnalysisClaim::Skipped(_)
    ));
    assert!(matches!(
        w.store.claim_analysis(second, 1, Actor::Tick).unwrap(),
        AnalysisClaim::Skipped(_)
    ));
    assert!(matches!(
        w.store.claim_analysis(second, 0, Actor::Tick).unwrap(),
        AnalysisClaim::Skipped(_)
    ));
    w.pump();
    assert_eq!(
        w.status(first),
        BacklogStatus::Backlog,
        "a second pump stops at the claim"
    );
    assert_eq!(w.status(second), BacklogStatus::Backlog);
    w.sql("UPDATE events SET at = '2000-01-01T00:00:00.000Z' WHERE type = 'analysis-claimed';");
    assert_eq!(
        w.store.analyzers_holding().unwrap(),
        0,
        "an old claim frees its slot"
    );
    w.pump();
    assert_eq!(w.status(first), BacklogStatus::InProgress);
    assert_eq!(
        w.store.analyzers_holding().unwrap(),
        1,
        "the linked analyzer, not its claim"
    );
}

#[test]
fn a_start_that_fails_frees_the_slot_for_the_next_idea_and_waits_an_hour() {
    let mut w = world("");
    let first = w.idea("Failing idea");
    let second = w.idea("Good idea");
    w.sql(&format!(
        "CREATE TRIGGER refuse_first BEFORE INSERT ON tasks WHEN NEW.slug GLOB 'a{first}-*'
         BEGIN SELECT RAISE(ABORT, 'no task for the first idea'); END;"
    ));
    w.pump();
    assert_eq!(w.status(first), BacklogStatus::Backlog);
    assert_eq!(
        w.status(second),
        BacklogStatus::InProgress,
        "the failed idea holds up nothing"
    );
    let failures = w.events("analysis-start-failed");
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert_eq!(failures[0]["item"], serde_json::json!(first));
    let errors = w.events("analysis-runner-error");
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        errors[0]["error"]
            .as_str()
            .unwrap()
            .contains(&format!("#{first}")),
        "{errors:?}"
    );
    w.park_at_grill(second);
    w.sql("DROP TRIGGER refuse_first;");
    w.pump();
    assert_eq!(
        w.status(first),
        BacklogStatus::Backlog,
        "it waits out the hour"
    );
    assert_eq!(
        w.events("analysis-claimed").len(),
        2,
        "no retry inside the hour"
    );
    assert_eq!(
        w.events("analysis-runner-ok"),
        Vec::<serde_json::Value>::new(),
        "an idea waiting out a failed start proves nothing"
    );
    w.sql("UPDATE events SET at = '2000-01-01T00:00:00.000Z' WHERE type IN ('analysis-claimed', 'analysis-start-failed');");
    w.pump();
    assert_eq!(w.status(first), BacklogStatus::InProgress);
    assert_eq!(w.events("analysis-runner-ok").len(), 1, "the streak ends");
}

#[test]
fn a_start_that_fails_is_logged_once_and_ends_no_streak_while_it_waits() {
    let mut w = world("");
    let id = w.idea("Failing idea");
    w.sql(
        "CREATE TRIGGER refuse_tasks BEFORE INSERT ON tasks BEGIN SELECT RAISE(ABORT, 'no tasks for the test'); END;",
    );
    w.pump();
    assert_eq!(
        w.store.analyzers_holding().unwrap(),
        0,
        "a failed start frees its slot"
    );
    w.pump();
    assert_eq!(w.status(id), BacklogStatus::Backlog);
    assert_eq!(w.events("analysis-runner-error").len(), 1);
    assert_eq!(
        w.events("analysis-claimed").len(),
        1,
        "no retry inside the hour"
    );
    assert_eq!(
        w.events("analysis-runner-ok"),
        Vec::<serde_json::Value>::new(),
        "the second pump tried nothing, so it ends no streak"
    );
}

#[test]
fn a_full_in_progress_column_holds_the_analyzers_and_analyzers_hold_no_place() {
    use headwork_core::backlog::{BacklogActor, MoveVia, Target};
    use headwork_core::wip::ColumnKey;
    use headwork_store::BacklogMove;
    let mut w = world("[dispatch]\nmax_analyzers = 3\n");
    w.store
        .set_column_limit(
            ColumnKey::InProgress,
            std::num::NonZeroU32::MIN,
            Actor::User,
        )
        .unwrap();
    let busy = w.idea("Busy");
    w.store
        .move_backlog_item(
            busy,
            &BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
                .with_via(MoveVia::Spawn),
        )
        .unwrap();
    let ids: Vec<i64> = (1..=3).map(|n| w.idea(&format!("Idea {n}"))).collect();
    w.pump();
    w.pump();
    assert_eq!(
        w.status(ids[0]),
        BacklogStatus::Backlog,
        "the column is full"
    );
    assert_eq!(w.events("analysis-started").len(), 0);
    let full = w.events("wip-full");
    assert_eq!(full.len(), 1, "one for the stretch: {full:?}");
    assert_eq!(full[0]["runner"], "analysis");
    assert_eq!(full[0]["column"], "in_progress");
    w.store
        .set_column_limit(
            ColumnKey::InProgress,
            std::num::NonZeroU32::new(2).unwrap(),
            Actor::User,
        )
        .unwrap();
    w.pump();
    for id in &ids {
        assert_eq!(w.status(*id), BacklogStatus::InProgress, "room again");
    }
    assert_eq!(
        w.store.in_progress_held().unwrap(),
        1,
        "the analyzers hold no In progress place"
    );
}

/// Starts a task for an item of its own, then makes `then` happen in the store the moment the runner claims an idea; `$TASK` and
/// `$ITEM` in it are the task and the claimed item.
fn on_claim(w: &mut World, then: &str) {
    let other = w.idea("Another item");
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::User,
    };
    headwork::ops::backlog::start_now(&mut w.store, &env, other).unwrap();
    let task = w.store.backlog_item(other).unwrap().task.unwrap().id;
    let then = then
        .replace("$TASK", &task.to_string())
        .replace("$ITEM", "json_extract(NEW.data, '$.item')");
    w.sql(&format!(
        "CREATE TRIGGER on_claim AFTER INSERT ON events WHEN NEW.type = 'analysis-claimed' BEGIN {then}; END;"
    ));
}

#[test]
fn an_idea_another_start_took_after_the_claim_is_left_alone() {
    let mut w = world("");
    on_claim(
        &mut w,
        "UPDATE backlog_items SET status = 'in_progress', task_id = $TASK WHERE id = $ITEM",
    );
    let id = w.idea("Raced idea");
    w.pump();
    assert_eq!(w.events("analysis-claimed").len(), 1, "it was claimed");
    assert!(w.events("analysis-started").is_empty(), "not started");
    assert!(w.events("analysis-start-failed").is_empty(), "no failure");
    assert!(w.events("analysis-runner-error").is_empty(), "no error");
    assert_eq!(w.status(id), BacklogStatus::InProgress, "as it was taken");
}

#[test]
fn an_analyzer_that_took_the_slot_after_the_claim_sends_the_idea_back_without_an_error() {
    let mut w = world("");
    on_claim(
        &mut w,
        "INSERT INTO events (at, actor, type, data) VALUES (NEW.at, 'user', 'backlog-moved',
             json_object('item', 0, 'kind', 'analyze', 'task', $TASK))",
    );
    let id = w.idea("Capped idea");
    w.pump();
    assert_eq!(w.events("analysis-claimed").len(), 1, "it was claimed");
    assert_eq!(w.events("analysis-claim-released").len(), 1, "given back");
    assert!(w.events("analysis-started").is_empty(), "not started");
    assert!(w.events("analysis-start-failed").is_empty(), "no failure");
    assert!(w.events("analysis-runner-error").is_empty(), "no error");
    assert_eq!(w.status(id), BacklogStatus::Backlog, "still an idea");
    assert_eq!(
        w.store.analyzers_holding().unwrap(),
        1,
        "only the other analyzer holds a slot"
    );
}

#[test]
fn the_cap_holds_for_headwork_and_not_for_the_user() {
    let mut w = world("");
    let ideas = ["One", "Two", "Three"].map(|text| w.idea(text));
    let mut analyze = |actor: Actor, id: i64| {
        let env = Env {
            home: &w.home,
            config: &w.config,
            host: &w.host,
            exe: Path::new(EXE),
            actor,
        };
        headwork::ops::backlog::analyze(&mut w.store, &env, &[id], (None, false))
            .unwrap()
            .remove(0)
            .refused
    };
    assert_eq!(analyze(Actor::User, ideas[0]), None, "the first");
    let refused = analyze(Actor::Tick, ideas[1]).unwrap();
    assert!(refused.contains("max_analyzers 1"), "{refused}");
    assert_eq!(analyze(Actor::User, ideas[2]), None, "the user's own");
}

impl World {
    fn worktree_command(&mut self, project: &str, command: &str) {
        let name = headwork_core::ProjectName::new(project).unwrap();
        self.config.projects.get_mut(&name).unwrap().worktree_new = command.to_owned().into();
    }

    fn analyze_as_user(&mut self, id: i64) -> Option<String> {
        let env = Env {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            exe: Path::new(EXE),
            actor: Actor::User,
        };
        headwork::ops::backlog::analyze(&mut self.store, &env, &[id], (None, false))
            .unwrap()
            .remove(0)
            .refused
    }

    fn move_as_user(&mut self, id: i64, target: Target) {
        let request = BacklogMove::new(target, BacklogActor::User, Actor::User, true)
            .with_reason(Some("not now"));
        self.store.move_backlog_item(id, &request).unwrap();
    }
}

/// A world of two projects where the worktree command of `demo` is broken and the runner has met it with the returned idea; the
/// second idea of `demo` waits.
fn broken_demo() -> (World, i64, i64) {
    let mut w = world(
        "[project.rock]\nmain = \"@MAIN@\"\nworktree_new = \"builtin\"\nworktree_remove = \"builtin\"\n\
         worktree_path = \"{main}-rock-{slug}\"\ndeliver = \"pr\"\nmerge = \"deliver\"\nallowed_repos = [\"acme/rock\"]\n",
    );
    w.worktree_command("demo", "exit 3");
    let first = w.idea("First idea");
    let second = w.idea("Second idea");
    for _ in 0..3 {
        w.pump();
    }
    assert!(w.status(first).block().is_some(), "{:?}", w.status(first));
    assert_eq!(w.status(second), BacklogStatus::Backlog, "not tried");
    (w, first, second)
}

#[test]
fn an_analyzer_that_fails_at_launch_blocks_its_idea_and_holds_the_project_for_an_hour() {
    let (mut w, first, second) = broken_demo();
    let errors = w.events("analysis-runner-error");
    assert_eq!(errors.len(), 1, "{errors:?}");
    let error = errors[0]["error"].as_str().unwrap();
    assert!(
        error.contains(&format!("backlog analyze {first}")),
        "{error}"
    );
    assert!(w.events("analysis-runner-ok").is_empty(), "still failing");
    w.move_as_user(first, Target::Cancelled);
    w.pump();
    assert_eq!(
        w.status(second),
        BacklogStatus::Backlog,
        "held whatever becomes of the first"
    );
    w.sql(
        "UPDATE events SET at = '2000-01-01T00:00:00.000Z' WHERE type = 'analysis-start-failed';",
    );
    w.pump();
    assert!(w.status(second).block().is_some(), "tried an hour later");
}

#[test]
fn a_failed_launch_holds_only_its_own_project() {
    let (mut w, _, second) = broken_demo();
    let rock = w.add(&draft("rock", "Rock idea"), &ItemShape::default());
    w.config.dispatch.max_analyzers = 2;
    w.pump();
    assert_eq!(w.status(rock), BacklogStatus::InProgress, "rock is sound");
    w.pump();
    assert_eq!(
        w.status(second),
        BacklogStatus::Backlog,
        "an analyzer of rock does not free demo"
    );
    assert!(
        w.store.analysis_retry_waiting().unwrap(),
        "demo's failure is still waited out"
    );
}

#[test]
fn an_analyzer_that_starts_ends_the_hold_and_one_that_fails_does_not() {
    let (mut w, first, second) = broken_demo();
    assert!(w.analyze_as_user(first).is_some(), "still broken");
    w.pump();
    assert_eq!(w.status(second), BacklogStatus::Backlog, "still held");
    w.worktree_command("demo", "builtin");
    assert_eq!(w.analyze_as_user(first), None, "repaired");
    w.config.dispatch.max_analyzers = 2;
    w.pump();
    assert_eq!(w.status(second), BacklogStatus::InProgress, "free again");
}
