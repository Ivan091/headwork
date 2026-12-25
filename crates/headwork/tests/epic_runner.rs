//! The epic runner (`docs/backlog.md`, section 13) against a temporary home, the fake host and an in-process store: a
//! pump starts an epic's ready children up to `[epics] max_parallel`, a later pump starts what their end freed and never
//! starts a child twice, a lost child brings one re-plan explorer, and too many re-plans block the epic for a decision.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use common::git;
use headwork_adapters::spawn::Logged;
use std::path::Path;
use std::process::Command;

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::identity::Identity;
use headwork::ops::mcp::Server;
use headwork::ops::resume_backlog::retry;
use headwork::ops::spawn::SpawnRequest;
use headwork::ops::spawn::{Outcome, Pumped, pump};
use headwork_adapters::git::FakeGit;
use headwork_adapters::host::fake::FakeHost;
use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogOwner, BacklogStatus, BlockReason, ItemKind, MoveVia, Target,
};
use headwork_core::lifecycle::{MergePolicy, MergeSource, SessionFacts, Trigger};
use headwork_core::{Actor, Config, EXPLORE_KIND, Role, TaskState};
use headwork_store::{BacklogMove, ItemPlan, ItemShape, Store, Task, TaskId};

const EXE: &str = "S:/bin/headwork.exe";

struct World {
    home: Home,
    config: Config,
    store: Store,
    host: FakeHost,
    /// Declared last so it drops last: the folder cannot be removed while the fields above still hold files open.
    dir: common::TestDir,
}

/// The config lines that let a planned review start, so the flag table plans one.
const REVIEWS_RUN: &str = "[leads]
enabled = true

[reviews]
enabled = true
";

fn world() -> World {
    world_with("max_parallel = 2\nmax_replans = 1\n", "")
}

fn world_with(epics: &str, extra: &str) -> World {
    let dir = common::tempdir();
    let dir_text = dir.path().display().to_string().replace('\\', "/");
    let main = dir.path().join("demo");
    let origin = dir.path().join("origin.git");
    common::new_repo_with_origin(&main, &origin);
    let main_text = main.display().to_string().replace('\\', "/");
    let text = format!(
        "[machine]\n\n[hooks]\nbrief_writable = [\"{dir_text}/notes\"]\n\n\
         [epics]\n{epics}\n[project.demo]\nmain = \"{main_text}\"\n\
         worktree_new = \"builtin\"\nworktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\n\
         deliver = \"pr\"\nmerge = \"deliver\"\nallowed_repos = [\"acme/demo\"]\n\n{extra}"
    );
    let mut config = Config::parse_tuned(&text.replace("@DIR@", &dir_text), "test").unwrap();
    config.dispatch.max_analyzers = 0;
    config.dispatch.max_in_progress_per_project = 0;
    let home = Home::at(Some(dir.path().join("home")))
        .unwrap()
        .with_claude_json(dir.path().join(".claude.json"))
        .with_claude_dir(dir.path().join(".claude"));
    std::fs::create_dir_all(dir.path().join("home")).unwrap();
    std::fs::write(
        dir.path().join("home").join("config.toml"),
        text.replace("@DIR@", &dir_text),
    )
    .unwrap();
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

    fn add(&mut self, text: &str, shape: &ItemShape) -> i64 {
        self.store
            .add_backlog_item_shaped(&draft(text), Actor::User, BacklogActor::User, None, shape)
            .unwrap()
            .id
    }

    fn child(&mut self, epic: i64, text: &str, after: &[i64]) -> i64 {
        self.child_of_kind(epic, text, "code", after)
    }

    fn child_of_kind(&mut self, epic: i64, text: &str, kind: &str, after: &[i64]) -> i64 {
        self.add(
            text,
            &ItemShape {
                parent: Some(epic),
                after: after.to_vec(),
                plan: ItemPlan {
                    brief: Some(format!("Goal: {text}\n\nDone when tests pass.")),
                    task_kind: Some(kind.to_owned()),
                    ..ItemPlan::default()
                },
                ..ItemShape::default()
            },
        )
    }

    fn status(&self, id: i64) -> BacklogStatus {
        self.store.backlog_item(id).unwrap().draft.status
    }

    fn task_of(&self, id: i64) -> Option<Task> {
        let linked = self.store.backlog_item(id).unwrap().task?;
        Some(self.store.task(TaskId(linked.id)).unwrap())
    }

    fn merge(&mut self, task: &Task) {
        for trigger in [
            Trigger::SessionStarted(SessionFacts {
                session_matches: true,
                launcher_alive: true,
            }),
            Trigger::ReviewOpened { repo_allowed: true },
            Trigger::Merged {
                source: MergeSource::GitHost,
                policy: MergePolicy::Deliver,
            },
        ] {
            self.store
                .transition(task.id, &trigger, Actor::Tick)
                .unwrap();
        }
    }

    fn drop_child_task(&mut self, id: i64) {
        let task = self.task_of(id).unwrap();
        self.store.drop_task(task.id, Actor::User).unwrap();
        assert_eq!(
            self.status(id).block().map(|block| block.reason),
            Some(BlockReason::TaskLost),
            "#{id}"
        );
    }

    fn worker_tool(
        &mut self,
        task: &Task,
        name: &str,
        arguments: &serde_json::Value,
    ) -> (bool, String) {
        let session = self.store.session_of(task.id).unwrap().unwrap().id;
        let env = Env {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            exe: Path::new(EXE),
            actor: Actor::Worker,
        };
        let identity = Identity::recorded(session, Role::Worker);
        let message = serde_json::json!({
            "jsonrpc": "2.0", "id": 7, "method": "tools/call",
            "params": { "name": name, "arguments": arguments },
        });
        let prs = FakeGit::new();
        let reply = Server::new(&mut self.store, env, &prs, identity)
            .handle(&message)
            .unwrap();
        let result = reply["result"].clone();
        let text = result["content"][0]["text"].as_str().unwrap().to_owned();
        (result["isError"].as_bool().unwrap(), text)
    }

    fn epic(&mut self, text: &str) -> i64 {
        self.epic_in("demo", text)
    }

    fn epic_in(&mut self, project: &str, text: &str) -> i64 {
        let epic = self.add(
            text,
            &ItemShape {
                kind: Some(ItemKind::Epic),
                ..ItemShape::default()
            },
        );
        if project != "demo" {
            self.move_to(epic, project);
        }
        let start = BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
            .with_via(MoveVia::Spawn);
        self.store.move_backlog_item(epic, &start).unwrap();
        epic
    }

    fn children(&self, epic: i64) -> Vec<headwork_core::backlog::BacklogItem> {
        self.store
            .backlog_items(&headwork_store::BacklogFilter {
                epic: Some(epic),
                ..headwork_store::BacklogFilter::default()
            })
            .unwrap()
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

    fn backdate_claim(&self, id: i64) {
        let conn = rusqlite::Connection::open(self.home.root().join("state.db")).unwrap();
        conn.execute(
            "UPDATE events SET at = '2000-01-01T00:00:00.000Z' WHERE type = 'backlog-moved'
             AND json_extract(data, '$.item') = ?1",
            [id],
        )
        .unwrap();
    }

    fn move_to(&mut self, id: i64, project: &str) {
        let edit = headwork_store::BacklogEdit {
            project: Some(project.to_owned()),
            ..headwork_store::BacklogEdit::default()
        };
        self.store
            .edit_backlog_item(id, &edit, Actor::User)
            .unwrap();
    }

    fn tasks(&self) -> usize {
        TaskState::ALL
            .iter()
            .map(|state| self.store.tasks_in(*state).unwrap().len())
            .sum()
    }
}

fn started(pumped: &[Pumped]) -> Vec<String> {
    pumped
        .iter()
        .filter(|line| matches!(line.outcome, Outcome::Started { .. }))
        .map(|line| line.name.clone())
        .collect()
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one epic walked from its first start to its churn block"
)]
fn the_runner_starts_children_in_order_re_plans_a_lost_one_and_blocks_on_churn() {
    let mut rig = world();
    let epic = rig.add(
        "Runner epic",
        &ItemShape {
            kind: Some(ItemKind::Epic),
            ..ItemShape::default()
        },
    );
    let a = rig.child(epic, "A piece", &[]);
    let b = rig.child(epic, "B piece", &[a]);
    let c = rig.child(epic, "C piece", &[]);
    let d = rig.child(epic, "D piece", &[]);
    assert!(
        started(&rig.pump()).is_empty(),
        "nothing runs while the epic is in the backlog"
    );
    let start = BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
        .with_via(MoveVia::Spawn);
    rig.store.move_backlog_item(epic, &start).unwrap();

    let first = rig.pump();
    assert_eq!(
        started(&first),
        vec![
            format!("demo-e{epic}-{a}-piece"),
            format!("demo-e{epic}-{c}-c-piece")
        ],
        "{first:?}"
    );
    for id in [a, c] {
        assert_eq!(rig.status(id), BacklogStatus::InProgress);
        let task = rig.task_of(id).unwrap();
        assert_eq!(task.kind, "code");
        assert_eq!(task.epic, None, "a plain child is no explorer");
        let brief = std::fs::read_to_string(&task.brief_path).unwrap();
        assert!(brief.starts_with("Goal: "), "{brief}");
    }
    assert_eq!(
        rig.status(b).block().map(|block| block.reason),
        Some(BlockReason::Depends)
    );
    assert_eq!(
        rig.status(d),
        BacklogStatus::Backlog,
        "max_parallel 2 holds D"
    );

    let tasks = rig.tasks();
    assert!(
        started(&rig.pump()).is_empty(),
        "a second pump starts nothing twice"
    );
    assert_eq!(rig.tasks(), tasks);

    let task_a = rig.task_of(a).unwrap();
    rig.merge(&task_a);
    assert_eq!(rig.status(a), BacklogStatus::Done);
    assert_eq!(
        rig.status(b),
        BacklogStatus::Backlog,
        "B's dependency is done"
    );
    let after_merge = rig.pump();
    assert_eq!(
        started(&after_merge),
        vec![format!("demo-e{epic}-{b}-b-piece")],
        "B takes the freed slot before D"
    );
    assert_eq!(rig.status(d), BacklogStatus::Backlog);

    rig.drop_child_task(c);
    let replanned = rig.pump();
    let names = started(&replanned);
    assert_eq!(names.len(), 1, "one re-plan explorer: {replanned:?}");
    let children = rig
        .store
        .backlog_items(&headwork_store::BacklogFilter {
            epic: Some(epic),
            ..headwork_store::BacklogFilter::default()
        })
        .unwrap();
    let replan = children.last().unwrap();
    assert_eq!(replan.draft.text, format!("Re-plan: #{c} task_lost"));
    assert_eq!(
        rig.store
            .backlog_plan(replan.id)
            .unwrap()
            .task_kind
            .as_deref(),
        Some(EXPLORE_KIND)
    );
    let explorer = rig.task_of(replan.id).unwrap();
    assert_eq!(names[0], explorer.name.to_string());
    assert_eq!(explorer.kind, EXPLORE_KIND);
    assert_eq!(explorer.epic, Some(epic), "spawned as an epic explorer");
    let brief = std::fs::read_to_string(&explorer.brief_path).unwrap();
    assert!(
        brief.contains("Writes: ") && brief.contains("/ideas/"),
        "{brief}"
    );
    assert!(brief.contains("task_lost"), "{brief}");
    assert_eq!(
        rig.status(d),
        BacklogStatus::Backlog,
        "the live explorer holds D"
    );

    let tasks = rig.tasks();
    assert!(
        started(&rig.pump()).is_empty(),
        "no second re-plan for the same block"
    );
    assert_eq!(rig.tasks(), tasks);

    rig.drop_child_task(replan.id);
    let cancel = BacklogMove::new(Target::Cancelled, BacklogActor::User, Actor::User, true);
    rig.store.move_backlog_item(replan.id, &cancel).unwrap();
    rig.drop_child_task(b);
    let tasks = rig.tasks();
    let churned = rig.pump();
    assert!(started(&churned).is_empty(), "{churned:?}");
    assert_eq!(rig.tasks(), tasks);
    let block = rig.status(epic).block().cloned().unwrap();
    assert_eq!(block.reason, BlockReason::Decision);
    assert_eq!(block.note.as_deref(), Some("epic-churn: 1 re-plans"));
    let open_explore = rig
        .store
        .backlog_items(&headwork_store::BacklogFilter {
            epic: Some(epic),
            ..headwork_store::BacklogFilter::default()
        })
        .unwrap()
        .into_iter()
        .filter(|item| item.draft.status.is_open() && item.draft.text.starts_with("Re-plan"))
        .count();
    assert_eq!(open_explore, 0, "the churn block adds no re-plan");
    assert_eq!(rig.task_of(d), None);
    assert_eq!(
        rig.store.task(explorer.id).unwrap().state,
        TaskState::Dropped
    );
}

#[test]
fn a_child_held_by_a_live_task_is_not_claimed_and_logs_item_held_once() {
    let mut rig = world_with(
        "max_parallel = 3
max_replans = 1
",
        "",
    );
    let epic = rig.add(
        "Held epic",
        &ItemShape {
            kind: Some(ItemKind::Epic),
            ..ItemShape::default()
        },
    );
    let on_scene = |rig: &mut World, text: &str| {
        rig.add(
            text,
            &ItemShape {
                parent: Some(epic),
                plan: ItemPlan {
                    brief: Some(format!(
                        "Goal: {text}

Done when tests pass."
                    )),
                    task_kind: Some("code".to_owned()),
                    scene: Some("sand".to_owned()),
                    ..ItemPlan::default()
                },
                ..ItemShape::default()
            },
        )
    };
    let first = on_scene(&mut rig, "First on sand");
    let second = on_scene(&mut rig, "Second on sand");
    let free = rig.child(epic, "Free piece", &[]);
    let start = BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
        .with_via(MoveVia::Spawn);
    rig.store.move_backlog_item(epic, &start).unwrap();
    for _ in 0..2 {
        rig.pump();
    }
    assert_eq!(
        rig.status(first),
        BacklogStatus::InProgress,
        "the first starts"
    );
    assert_eq!(
        rig.status(second),
        BacklogStatus::Backlog,
        "the second is not claimed"
    );
    assert_eq!(
        rig.status(free),
        BacklogStatus::InProgress,
        "the runner moves on"
    );
    assert_eq!(
        rig.task_of(first).unwrap().epic,
        None,
        "a plain child is no explorer"
    );
    let held = rig.events("item-held");
    assert_eq!(held.len(), 1, "{held:?}");
    assert_eq!(held[0]["item"], serde_json::json!(second), "{held:?}");
}

#[test]
fn a_plan_complete_re_plan_explorer_finishes_the_epic_though_its_own_child_is_open() {
    let mut rig = world();
    let epic = rig.epic("Finished epic");
    let only = rig.child(epic, "Only piece", &[]);
    let done = BacklogMove::new(Target::Done, BacklogActor::User, Actor::User, true);
    rig.store.move_backlog_item(only, &done).unwrap();
    let pumped = rig.pump();
    assert_eq!(started(&pumped).len(), 1, "{pumped:?}");
    let replan = rig.children(epic).last().unwrap().clone();
    assert_eq!(replan.draft.text, "Re-plan: plan complete?");
    let explorer = rig.task_of(replan.id).unwrap();
    assert_eq!(explorer.epic, Some(epic));
    let (is_error, text) = rig.worker_tool(
        &explorer,
        "plan_finish",
        &serde_json::json!({ "note": "all done" }),
    );
    assert!(!is_error, "{text}");
    assert_eq!(rig.status(epic), BacklogStatus::Done);
    let own = rig.store.backlog_item(replan.id).unwrap();
    assert_eq!(
        own.draft.status,
        BacklogStatus::Done,
        "finished with the epic"
    );
    assert_eq!(own.draft.done_note.as_deref(), Some("finished the epic"));
    rig.store.drop_task(explorer.id, Actor::User).unwrap();
    assert_eq!(
        rig.status(replan.id),
        BacklogStatus::Done,
        "its explorer's later end blocks nothing"
    );
}

#[test]
fn the_runner_skips_kinds_it_does_not_start_and_children_of_other_projects_once_each() {
    let mut rig = world();
    let epic = rig.epic("Guarded epic");
    let review = rig.child_of_kind(epic, "Review piece", "review", &[]);
    let scene = rig.child_of_kind(epic, "Scene piece", "scene", &[]);
    let away = rig.child(epic, "Away piece", &[]);
    let edit = headwork_store::BacklogEdit {
        project: Some("elsewhere".to_owned()),
        ..headwork_store::BacklogEdit::default()
    };
    rig.store
        .edit_backlog_item(away, &edit, Actor::User)
        .unwrap();
    assert_eq!(started(&rig.pump()), Vec::<String>::new());
    assert_eq!(started(&rig.pump()), Vec::<String>::new());
    let skipped = rig.events("epic-child-skipped");
    assert_eq!(skipped.len(), 3, "once per child: {skipped:?}");
    let reason = |id: i64| {
        skipped
            .iter()
            .find(|event| event["item"] == serde_json::json!(id))
            .map(|event| event["reason"].as_str().unwrap().to_owned())
            .unwrap()
    };
    assert!(
        reason(review).contains("never started"),
        "{}",
        reason(review)
    );
    assert!(reason(scene).contains("[epics] kinds"), "{}", reason(scene));
    assert!(reason(away).contains("elsewhere"), "{}", reason(away));
    for id in [review, scene, away] {
        assert_eq!(rig.status(id), BacklogStatus::Backlog);
    }
}

#[test]
fn a_spawn_that_fails_before_its_task_exists_blocks_the_child_and_logs_the_error() {
    let mut rig = world();
    let epic = rig.epic("Failing epic");
    let bad = rig.add(
        "Bad model",
        &ItemShape {
            parent: Some(epic),
            plan: ItemPlan {
                brief: Some("Goal: bad".to_owned()),
                task_kind: Some("code".to_owned()),
                model: Some("no-such-model".to_owned()),
                ..ItemPlan::default()
            },
            ..ItemShape::default()
        },
    );
    let tasks = rig.tasks();
    assert_eq!(started(&rig.pump()), Vec::<String>::new());
    assert_eq!(rig.tasks(), tasks, "no task row");
    let block = rig.status(bad).block().cloned().unwrap();
    assert_eq!(block.reason, BlockReason::TaskLost);
    let note = block.note.unwrap();
    assert!(
        note.starts_with("spawn failed: ") && note.contains("model"),
        "{note}"
    );
    let errors = rig.events("epic-runner-error");
    assert!(
        errors
            .iter()
            .any(|event| event["child"] == serde_json::json!(bad)
                && event["epic"] == serde_json::json!(epic)
                && event["error"].as_str().unwrap().contains("model")),
        "{errors:?}"
    );
}

#[test]
fn a_spawn_that_fails_after_its_task_exists_drops_the_half_made_task_and_blocks_the_child() {
    let mut rig = world();
    let epic = rig.epic("Half failing epic");
    let piece = rig.child(epic, "Row piece", &[]);
    let name = headwork_core::TaskName::new(
        headwork_core::ProjectName::new("demo").unwrap(),
        headwork_core::Slug::new(format!("e{epic}-{piece}-row-piece")).unwrap(),
    );
    std::fs::create_dir_all(rig.home.brief_path(&name)).unwrap();
    rig.pump();
    assert_eq!(
        rig.task_of(piece),
        None,
        "never linked to the half-made task"
    );
    let task = rig.store.find_task(&name.to_string()).unwrap().unwrap();
    assert_eq!(
        task.state,
        TaskState::Dropped,
        "dropped through its transition, so it never starts"
    );
    let block = rig.status(piece).block().cloned().unwrap();
    assert_eq!(block.reason, BlockReason::TaskLost);
    assert!(block.note.unwrap().starts_with("spawn failed"));
    let errors = rig.events("epic-runner-error");
    assert!(
        errors
            .iter()
            .any(|event| event["child"] == serde_json::json!(piece)
                && event["error"].as_str().unwrap().starts_with("spawn failed")),
        "{errors:?}"
    );
}

#[test]
fn a_stale_claim_is_linked_to_its_task_or_blocked_as_never_linked() {
    let mut rig = world_with("max_parallel = 0\n", "");
    let epic = rig.epic("Stale epic");
    let lone = rig.child(epic, "Lone piece", &[]);
    let found = rig.child(epic, "Found piece", &[]);
    for id in [lone, found] {
        let claim = rig.store.claim_epic_child(id, 0, Actor::Tick).unwrap();
        assert!(
            matches!(claim, headwork_store::EpicClaim::Claimed(_)),
            "{claim:?}"
        );
    }
    rig.pump();
    assert_eq!(
        rig.status(lone),
        BacklogStatus::InProgress,
        "a fresh claim is left alone"
    );
    let brief = rig.home.root().join("found.md");
    std::fs::write(&brief, "Goal: found\n").unwrap();
    let env = Env {
        home: &rig.home,
        config: &rig.config,
        host: &rig.host,
        exe: Path::new(EXE),
        actor: Actor::Tick,
    };
    let request = SpawnRequest {
        holds: headwork_core::backlog::TaskHolds::default(),
        request: headwork_core::TaskRequest {
            project: headwork_core::ProjectName::new("demo").unwrap(),
            slug: headwork_core::Slug::new(format!("e{epic}-{found}-found-piece")).unwrap(),
            kind: "code".to_owned(),
            model: None,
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
        epic: None,
    };
    let (task, _) = headwork::ops::spawn::spawn(&mut rig.store, &env, &request).unwrap();
    rig.backdate_claim(lone);
    rig.backdate_claim(found);
    rig.pump();
    let block = rig.status(lone).block().cloned().unwrap();
    assert_eq!(
        (block.reason, block.note.as_deref()),
        (BlockReason::TaskLost, Some("claimed but never linked"))
    );
    assert_eq!(rig.task_of(found).map(|linked| linked.id), Some(task.id));
    assert_eq!(rig.status(found), BacklogStatus::InProgress);
}

#[test]
fn nothing_starts_while_the_machine_parks() {
    let mut rig = world();
    let epic = rig.epic("Parked epic");
    let piece = rig.child(epic, "Parked piece", &[]);
    rig.store
        .set_machine_mode(headwork_core::MachineMode::Parking, Actor::User)
        .unwrap();
    assert_eq!(started(&rig.pump()), Vec::<String>::new());
    assert_eq!(rig.status(piece), BacklogStatus::Backlog);
    rig.store
        .set_machine_mode(headwork_core::MachineMode::Normal, Actor::User)
        .unwrap();
    assert_eq!(
        started(&rig.pump()).len(),
        1,
        "it starts once the machine is normal again"
    );
}

#[test]
fn the_session_room_is_shared_by_every_epic_of_a_pass_and_held_is_logged_once() {
    let mut rig = world_with("max_parallel = 0\n", "[watch]\nmany_sessions = 1\n");
    let mut pieces = Vec::new();
    for n in 1..=3 {
        let epic = rig.epic(&format!("Roomy epic {n}"));
        pieces.push(rig.child(epic, &format!("Roomy piece {n}"), &[]));
    }
    let first = rig.pump();
    assert_eq!(started(&first).len(), 1, "{first:?}");
    assert_eq!(rig.status(pieces[0]), BacklogStatus::InProgress);
    assert_eq!(rig.status(pieces[1]), BacklogStatus::Backlog);
    assert_eq!(rig.status(pieces[2]), BacklogStatus::Backlog);
    let held = rig.events("epic-held");
    assert_eq!(held.len(), 1, "two held epics, one event: {held:?}");
    assert_eq!(held[0]["reason"], serde_json::json!("many-sessions"));
    assert_eq!(held[0]["limit"], serde_json::json!(1));
}

const SECOND_PROJECT: &str = "[project.second]\nmain = \"@DIR@/demo\"\nworktree_new = \"builtin\"\n\
    worktree_remove = \"builtin\"\nworktree_path = \"{main}-{slug}\"\ndeliver = \"pr\"\nmerge = \"deliver\"\n\
    allowed_repos = [\"acme/second\"]\n";

#[test]
fn the_per_project_limit_holds_one_project_back_while_another_starts_in_the_same_pass() {
    let mut rig = world_with("max_parallel = 0\n", SECOND_PROJECT);
    rig.config.dispatch.max_in_progress_per_project = 1;
    let home_epic = rig.epic("Home epic");
    let first = rig.child(home_epic, "Home first", &[]);
    let held_back = rig.child(home_epic, "Home second", &[]);
    let other_epic = rig.epic_in("second", "Second epic");
    let second = rig.child(other_epic, "Second piece", &[]);
    rig.move_to(second, "second");
    for _ in 0..2 {
        rig.pump();
    }
    assert_eq!(rig.status(first), BacklogStatus::InProgress);
    assert_eq!(
        rig.status(held_back),
        BacklogStatus::Backlog,
        "demo holds its one place"
    );
    assert_eq!(
        rig.status(second),
        BacklogStatus::InProgress,
        "another project keeps its own"
    );
}

#[test]
fn two_epics_start_in_one_pass_and_a_planned_review_model_and_flag_decision_reach_the_task() {
    let mut rig = world_with(
        "max_parallel = 2
max_replans = 1
",
        REVIEWS_RUN,
    );
    let first = rig.epic("First epic");
    let second = rig.epic("Second epic");
    let planned = rig.add(
        "Planned piece",
        &ItemShape {
            parent: Some(first),
            plan: ItemPlan {
                brief: Some("Goal: planned".to_owned()),
                task_kind: Some("code".to_owned()),
                model: Some("sonnet".to_owned()),
                review: Some(2),
                merge: None,
                close: Some(headwork_core::CloseMode::Confirm),
                effort: Some(headwork_core::Effort::High),
                ..ItemPlan::default()
            },
            ..ItemShape::default()
        },
    );
    let plain = rig.child(second, "Plain piece", &[]);
    let pumped = rig.pump();
    assert_eq!(started(&pumped).len(), 2, "{pumped:?}");
    let task = rig.task_of(planned).unwrap();
    assert_eq!(task.model, headwork_core::Model::Sonnet);
    assert_eq!(
        task.review_plan.map(headwork_core::review::Level::number),
        Some(2)
    );
    let created = rig
        .store
        .events(headwork_store::EventFilter {
            task: Some(task.id),
            limit: 100,
        })
        .unwrap()
        .into_iter()
        .find(|event| event.kind == "task-created")
        .unwrap();
    assert_eq!(created.data["decided_by"], serde_json::json!("judged"));
    assert_eq!(
        created.data["reason"],
        serde_json::json!("planned by the epic explorer")
    );
    assert_eq!(
        task.close,
        headwork_core::CloseMode::Confirm,
        "the planned close"
    );
    assert_eq!(
        task.effort,
        Some(headwork_core::Effort::High),
        "the planned effort"
    );
    let other = rig.task_of(plain).unwrap();
    assert_eq!(
        other.review_plan.map(headwork_core::review::Level::number),
        Some(1),
        "the flag table plans level 1 for unplanned code"
    );
    assert_eq!(
        other.merge,
        headwork_core::MergeMode::Auto,
        "the flag table merges reviewed code"
    );
    assert_eq!(
        other.close,
        headwork_core::CloseMode::AutoWhenClean,
        "the flag table's close"
    );
    let created = rig
        .store
        .events(headwork_store::EventFilter {
            task: Some(other.id),
            limit: 100,
        })
        .unwrap()
        .into_iter()
        .find(|event| event.kind == "task-created")
        .unwrap();
    assert_eq!(created.data["decided_by"], serde_json::json!("judged"));
    assert_eq!(
        created.data["reason"],
        serde_json::json!(headwork_core::flags::TABLE_REASON),
        "the table planned the review"
    );
}

#[test]
fn the_flag_table_fills_what_a_child_s_plan_leaves_out() {
    let mut rig = world_with(
        "max_parallel = 4
kinds = [\"code\", \"explore\"]
",
        "",
    );
    let epic = rig.epic("Epic");
    let other = rig.epic("Exploring epic");
    let planned = |kind: &str, model: Option<&str>, review| ItemShape {
        parent: Some(if kind == "explore" { other } else { epic }),
        plan: ItemPlan {
            brief: Some("Goal: planned".to_owned()),
            task_kind: Some(kind.to_owned()),
            model: model.map(str::to_owned),
            review,
            ..ItemPlan::default()
        },
        ..ItemShape::default()
    };
    let strict = rig.add("Strict", &planned("code", None, Some(3)));
    let named = rig.add("Named", &planned("code", Some("haiku"), Some(3)));
    let quiet = rig.add("Quiet", &planned("code", None, Some(0)));
    let explore = rig.add("Explore", &planned("explore", None, None));
    let pumped = rig.pump();
    assert_eq!(started(&pumped).len(), 4, "{pumped:?}");
    let strict = rig.task_of(strict).unwrap();
    assert_eq!(
        (strict.model, strict.effort),
        (
            headwork_core::Model::Opus,
            Some(headwork_core::Effort::High)
        ),
        "level 3: Opus at high effort"
    );
    assert_eq!(
        strict.merge,
        headwork_core::MergeMode::Auto,
        "level 3 merges unasked"
    );
    let named = rig.task_of(named).unwrap();
    assert_eq!(
        named.model,
        headwork_core::Model::Haiku,
        "a planned model wins"
    );
    let quiet = rig.task_of(quiet).unwrap();
    assert_eq!(
        (quiet.review_plan, quiet.merge),
        (None, headwork_core::MergeMode::Auto),
        "a planned review of 0 stands and merges unasked"
    );
    let explore = rig.task_of(explore).unwrap();
    assert_eq!(
        (explore.model, explore.close, explore.review_plan),
        (
            headwork_core::Model::Opus,
            headwork_core::CloseMode::Silent,
            None
        ),
        "explore: Opus, silent, no review"
    );
}

#[test]
fn a_planned_merge_mode_stands_at_every_review_level() {
    let mut rig = world_with(
        "max_parallel = 6
kinds = [\"code\", \"explore\"]
",
        REVIEWS_RUN,
    );
    rig.store
        .clear_column_limit(headwork_core::wip::ColumnKey::InProgress, Actor::User)
        .unwrap();
    let epic = rig.epic("Epic");
    let planned = |review, merge| ItemShape {
        parent: Some(epic),
        plan: ItemPlan {
            brief: Some("Goal: planned".to_owned()),
            task_kind: Some("code".to_owned()),
            model: None,
            review,
            merge,
            close: None,
            effort: None,
            ..ItemPlan::default()
        },
        ..ItemShape::default()
    };
    let auto = headwork_core::MergeMode::Auto;
    let ask = headwork_core::MergeMode::Ask;
    let reviewed = rig.add("Reviewed", &planned(Some(2), Some(auto)));
    let strict = rig.add("Strict", &planned(Some(3), Some(auto)));
    let chosen_ask = rig.add("Chosen ask", &planned(Some(1), Some(ask)));
    let unreviewed = rig.add("Unreviewed", &planned(Some(0), Some(auto)));
    let unplanned = rig.add("Unplanned", &planned(None, Some(auto)));
    let plain = rig.add("Plain", &planned(Some(2), None));
    let pumped = rig.pump();
    assert_eq!(started(&pumped).len(), 6, "{pumped:?}");
    let mode = |rig: &World, id| rig.task_of(id).unwrap().merge;
    assert_eq!(mode(&rig, reviewed), auto);
    assert_eq!(mode(&rig, strict), auto, "level 3 merges unasked too");
    assert_eq!(mode(&rig, unreviewed), auto, "level 0 merges unasked too");
    assert_eq!(mode(&rig, chosen_ask), ask, "a plan's `ask` stands");
    assert_eq!(
        mode(&rig, unplanned),
        auto,
        "the flag table plans level 1, so the planned auto stands"
    );
    assert_eq!(mode(&rig, plain), auto, "the flag table's merge at level 2");
    let refused = rig.events("flags-refused");
    assert!(refused.is_empty(), "no plan is refused: {refused:?}");
}

const OTHER_PROJECTS: &str = "[project.broken]\nmain = \"@DIR@/missing\"\nworktree_new = \"builtin\"\n\
    worktree_remove = \"builtin\"\nworktree_path = \"{main}-{slug}\"\ndeliver = \"pr\"\nmerge = \"deliver\"\n\
    allowed_repos = [\"acme/broken\"]\n\n[project.solo]\nmain = \"@DIR@/demo\"\nworktree_new = \"builtin\"\n\
    worktree_remove = \"builtin\"\nworktree_path = \"{main}-{slug}\"\ndeliver = \"pr\"\nmerge = \"deliver\"\n\
    allowed_repos = [\"acme/solo\"]\nmain_only = [\"code\"]\n\n[project.lonely]\nmain = \"@DIR@/demo\"\n\
    worktree_new = \"builtin\"\nworktree_remove = \"builtin\"\nworktree_path = \"{main}-{slug}\"\ndeliver = \"pr\"\n\
    merge = \"deliver\"\nallowed_repos = [\"acme/lonely\"]\nmain_only = [\"explore\"]\n\n[project.wide]\nmain = \"@DIR@/demo\"\n\
    worktree_new = \"builtin\"\nworktree_remove = \"builtin\"\nworktree_path = \"{main}-{slug}\"\ndeliver = \"pr\"\n\
    merge = \"deliver\"\nallowed_repos = [\"acme/wide\"]\nextra_writable = [{ path = \"@DIR@/shared\" }]\n\n\
    [project.narrow]\nmain = \"@DIR@/demo\"\nworktree_new = \"builtin\"\nworktree_remove = \"builtin\"\n\
    worktree_path = \"{main}-{slug}\"\ndeliver = \"pr\"\nmerge = \"deliver\"\nallowed_repos = [\"acme/narrow\"]\n\
    extra_writable = [{ path = \"@DIR@/shared\", kinds = [\"code\"] }]\n";

#[test]
fn a_child_is_blocked_only_once_its_unconfirmed_start_times_out() {
    let mut rig = world_with("max_parallel = 2\n", OTHER_PROJECTS);
    let epic = rig.epic_in("broken", "Broken epic");
    let piece = rig.child(epic, "Broken piece", &[]);
    rig.move_to(piece, "broken");
    let pumped = rig.pump();
    assert!(
        pumped
            .iter()
            .any(|line| matches!(line.outcome, Outcome::Unconfirmed { .. })),
        "{pumped:?}"
    );
    let task = rig.task_of(piece).unwrap();
    assert_eq!(task.state, TaskState::Spawning);
    assert_eq!(rig.status(piece), BacklogStatus::InProgress);
    rig.store
        .transition(task.id, &Trigger::SpawnTimedOut, Actor::Tick)
        .unwrap();
    rig.pump();
    let block = rig.status(piece).block().cloned().unwrap();
    assert_eq!(block.reason, BlockReason::TaskLost);
    assert_eq!(
        block.note.as_deref(),
        Some(format!("task broken-e{epic}-{piece}-piece failed").as_str())
    );
}

#[test]
fn a_main_only_kind_is_skipped_with_its_reason() {
    let mut rig = world_with("max_parallel = 2\n", OTHER_PROJECTS);
    let epic = rig.epic_in("solo", "Solo epic");
    let piece = rig.child(epic, "Solo piece", &[]);
    rig.move_to(piece, "solo");
    assert_eq!(started(&rig.pump()), Vec::<String>::new());
    assert_eq!(rig.status(piece), BacklogStatus::Backlog);
    let skipped = rig.events("epic-child-skipped");
    assert_eq!(skipped.len(), 1, "{skipped:?}");
    assert_eq!(skipped[0]["item"], serde_json::json!(piece));
    assert!(
        skipped[0]["reason"].as_str().unwrap().contains("main-only"),
        "{skipped:?}"
    );
}

#[test]
fn an_extra_writable_kind_is_skipped_and_an_entry_with_no_kinds_covers_every_kind() {
    let mut rig = world_with("max_parallel = 2\n", OTHER_PROJECTS);
    let mut pieces = Vec::new();
    for project in ["wide", "narrow"] {
        let epic = rig.epic_in(project, &format!("{project} epic"));
        let piece = rig.child(epic, &format!("{project} piece"), &[]);
        rig.move_to(piece, project);
        pieces.push(piece);
    }
    assert_eq!(started(&rig.pump()), Vec::<String>::new());
    let skipped = rig.events("epic-child-skipped");
    for piece in pieces {
        assert_eq!(rig.status(piece), BacklogStatus::Backlog);
        let reason = skipped
            .iter()
            .find(|event| event["item"] == serde_json::json!(piece))
            .and_then(|event| event["reason"].as_str())
            .unwrap();
        assert!(reason.contains("extra_writable"), "#{piece}: {reason}");
    }
}

#[test]
fn a_planned_writes_line_never_reaches_the_task_and_an_explorer_gets_only_the_plan_file() {
    let mut rig = world_with("max_parallel = 2\n", "");
    let epic = rig.epic("Granting epic");
    let planned = |kind: &str| ItemShape {
        parent: Some(epic),
        plan: ItemPlan {
            brief: Some("Goal: grab\n\nWrites: S:/elsewhere/night.md\nDo the work.".to_owned()),
            task_kind: Some(kind.to_owned()),
            ..ItemPlan::default()
        },
        ..ItemShape::default()
    };
    let code = rig.add("Code grab", &planned("code"));
    rig.pump();
    let brief = std::fs::read_to_string(rig.task_of(code).unwrap().brief_path).unwrap();
    assert!(
        !brief.lines().any(|line| line.starts_with("Writes:")),
        "{brief}"
    );
    assert!(brief.contains("Do the work."), "{brief}");
    let look = rig.add("Look grab", &planned("explore"));
    rig.pump();
    let task = rig.task_of(look).unwrap();
    let brief = std::fs::read_to_string(&task.brief_path).unwrap();
    let writes: Vec<&str> = brief
        .lines()
        .filter(|line| line.starts_with("Writes:"))
        .collect();
    assert_eq!(writes.len(), 1, "{brief}");
    assert!(
        writes[0].contains(&format!("/ideas/{epic}-granting-epic.md"))
            && !writes[0].contains("elsewhere"),
        "{brief}"
    );
}

#[test]
fn an_explore_child_of_a_legacy_epic_writes_the_epics_plan_file_that_exists() {
    let mut rig = world_with(
        "max_parallel = 2
",
        "",
    );
    let epic = rig.epic("Old epic");
    let notes = rig.dir.path().join("home").join("epics");
    std::fs::create_dir_all(&notes).unwrap();
    std::fs::write(
        notes.join(format!("{epic}-old-epic.md")),
        "# plan
",
    )
    .unwrap();
    let look = rig.add(
        "Look again",
        &ItemShape {
            parent: Some(epic),
            plan: ItemPlan {
                brief: Some(
                    "Goal: look
"
                    .to_owned(),
                ),
                task_kind: Some(EXPLORE_KIND.to_owned()),
                ..ItemPlan::default()
            },
            ..ItemShape::default()
        },
    );
    rig.pump();
    let brief = std::fs::read_to_string(rig.task_of(look).unwrap().brief_path).unwrap();
    assert!(
        brief.contains(&format!("/epics/{epic}-old-epic.md")) && !brief.contains("/ideas/"),
        "the P4 epic keeps its plan file: {brief}"
    );
}

#[test]
fn reconcile_leaves_a_hand_moved_child_alone_and_reads_only_the_newest_move() {
    let mut rig = world_with("max_parallel = 0\n", "");
    let epic = rig.epic("Hand epic");
    let by_hand = rig.child(epic, "By hand", &[]);
    let respawned = rig.child(epic, "Respawned", &[]);
    let start = BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
        .with_via(MoveVia::Spawn);
    rig.store.move_backlog_item(by_hand, &start).unwrap();
    let claim = rig
        .store
        .claim_epic_child(respawned, 0, Actor::Tick)
        .unwrap();
    assert!(matches!(claim, headwork_store::EpicClaim::Claimed(_)));
    let lost = BacklogMove::new(
        Target::Blocked {
            reason: BlockReason::TaskLost,
            note: Some("gone".to_owned()),
        },
        BacklogActor::Headwork,
        Actor::Tick,
        true,
    );
    rig.store.move_backlog_item(respawned, &lost).unwrap();
    rig.store.move_backlog_item(respawned, &start).unwrap();
    rig.backdate_claim(by_hand);
    let claims: Vec<i64> = rig
        .store
        .events(headwork_store::EventFilter {
            task: None,
            limit: 1000,
        })
        .unwrap()
        .into_iter()
        .filter(|event| {
            event.kind == "backlog-moved"
                && event.data["item"] == serde_json::json!(respawned)
                && event.data["actor"] == serde_json::json!("headwork")
                && event.data["to"] == serde_json::json!("in_progress")
        })
        .map(|event| event.id)
        .collect();
    assert_eq!(claims.len(), 1);
    let conn = rusqlite::Connection::open(rig.home.root().join("state.db")).unwrap();
    conn.execute(
        "UPDATE events SET at = '2000-01-01T00:00:00.000Z' WHERE id = ?1",
        [claims[0]],
    )
    .unwrap();
    rig.pump();
    assert_eq!(
        rig.status(by_hand),
        BacklogStatus::InProgress,
        "a user's move is no claim"
    );
    assert_eq!(
        rig.status(respawned),
        BacklogStatus::InProgress,
        "the newest move into in_progress, the user's respawn, decides, not the old claim"
    );
}

#[test]
fn a_child_naming_a_user_only_command_is_lost_with_a_fix_it_note_and_no_re_plan() {
    let mut rig = world_with(
        "max_parallel = 2\nmax_replans = 5\n",
        "user_only = [\"scripts/release.sh\"]\n",
    );
    let epic = rig.epic("Quoting epic");
    let quoter = rig.add(
        "Quoter",
        &ItemShape {
            parent: Some(epic),
            plan: ItemPlan {
                brief: Some("Goal: fix\n\nThe user runs `scripts/release.sh` later.".to_owned()),
                task_kind: Some("code".to_owned()),
                ..ItemPlan::default()
            },
            ..ItemShape::default()
        },
    );
    assert!(
        started(&rig.pump()).is_empty(),
        "the refused child starts nothing"
    );
    let block = rig.status(quoter).block().cloned().unwrap();
    assert_eq!(block.reason, BlockReason::TaskLost);
    assert_eq!(
        block.note.unwrap(),
        format!(
            "#{quoter}'s brief names `scripts/release.sh`, a user-only command; edit the brief (console backlog_edit) to \
             forbid (\"never run `scripts/release.sh`\") or drop it, then unblock #{quoter}"
        )
    );
    assert!(
        rig.events("epic-runner-error")
            .iter()
            .any(|event| event["error"].as_str().unwrap().contains("not main-only")),
        "the whole spawn error is logged"
    );
    let children = rig.children(epic).len();
    rig.pump();
    assert_eq!(
        rig.children(epic).len(),
        children,
        "a user-only refusal is no re-plan cause"
    );
}

#[test]
fn a_lost_re_plan_blocks_the_epic_once_and_again_after_an_unblock() {
    let mut rig = world();
    let epic = rig.epic("Lossy epic");
    let piece = rig.child(epic, "Piece", &[]);
    rig.pump();
    rig.drop_child_task(piece);
    let started = started(&rig.pump());
    assert_eq!(started.len(), 1, "one re-plan starts: {started:?}");
    let replan = rig
        .children(epic)
        .into_iter()
        .find(|item| item.draft.text.starts_with("Re-plan"))
        .unwrap()
        .id;
    assert_eq!(rig.task_of(replan).unwrap().kind, EXPLORE_KIND);

    rig.drop_child_task(replan);
    let children = rig.children(epic).len();
    let tasks = rig.tasks();
    rig.pump();
    assert_eq!(rig.children(epic).len(), children, "no second re-plan");
    assert_eq!(rig.tasks(), tasks);
    let block = rig.status(epic).block().cloned().unwrap();
    assert_eq!(block.reason, BlockReason::Decision);
    let note = block.note.unwrap();
    assert!(
        note.starts_with(&format!("re-plan #{replan} could not run: "))
            && note.ends_with(&format!(
                "unblock #{replan}, or cancel it, then unblock #{epic}"
            )),
        "{note}"
    );
    assert_eq!(rig.events("epic-replan-lost").len(), 1);

    let unblock = BacklogMove::new(Target::Unblock, BacklogActor::User, Actor::User, true);
    rig.store.move_backlog_item(epic, &unblock).unwrap();
    rig.pump();
    assert_eq!(
        rig.status(epic).block().map(|block| block.reason),
        Some(BlockReason::Decision),
        "unblocked with the lost explorer standing, it blocks again"
    );
    assert_eq!(
        rig.children(epic).len(),
        children,
        "still no second re-plan"
    );
    assert_eq!(rig.events("epic-replan-lost").len(), 2);
}

#[test]
fn an_unblocked_lost_re_plan_is_started_again_by_the_runner() {
    let mut rig = world();
    let epic = rig.epic("Lossy epic");
    let piece = rig.child(epic, "Piece", &[]);
    rig.pump();
    rig.drop_child_task(piece);
    rig.pump();
    let replan = rig
        .children(epic)
        .into_iter()
        .find(|item| item.draft.text.starts_with("Re-plan"))
        .unwrap()
        .id;
    let lost = rig.task_of(replan).unwrap().id;
    rig.drop_child_task(replan);
    rig.pump();
    assert_eq!(rig.events("epic-replan-lost").len(), 1);

    let unblock = BacklogMove::new(Target::Unblock, BacklogActor::User, Actor::User, true);
    rig.store.move_backlog_item(replan, &unblock).unwrap();
    assert_eq!(rig.status(replan), BacklogStatus::Backlog);
    rig.store.move_backlog_item(epic, &unblock).unwrap();
    rig.pump();

    assert_eq!(rig.status(replan), BacklogStatus::InProgress);
    let again = rig.task_of(replan).unwrap();
    assert_ne!(again.id, lost);
    assert_eq!(rig.status(epic), BacklogStatus::InProgress);
}

impl World {
    fn retry(&mut self, id: i64) -> Result<(), String> {
        let env = Env {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            exe: Path::new(EXE),
            actor: Actor::User,
        };
        retry(&mut self.store, &env, id)
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}

#[test]
fn a_retry_waits_out_a_fresh_runner_claim_of_a_stranded_child() {
    let mut rig = world();
    let epic = rig.epic("Claiming epic");
    let piece = rig.child(epic, "Piece", &[]);
    rig.store.claim_epic_child(piece, 2, Actor::Tick).unwrap();
    assert_eq!(rig.status(piece), BacklogStatus::InProgress);
    let refused = rig.retry(piece).unwrap_err();
    assert!(refused.contains("just claimed"), "{refused}");
    assert_eq!(rig.tasks(), 0);

    rig.backdate_claim(piece);
    rig.retry(piece).unwrap();
    assert!(
        rig.task_of(piece).is_some(),
        "the stranded child has a task"
    );
}

#[test]
fn a_retry_of_a_stranded_child_is_refused_while_a_task_of_its_name_lives() {
    let mut rig = world();
    let epic = rig.epic("Unlinked epic");
    let piece = rig.child(epic, "Piece", &[]);
    rig.pump();
    let running = rig.task_of(piece).unwrap();
    let lost = BacklogMove::new(
        Target::Blocked {
            reason: BlockReason::TaskLost,
            note: Some("unlinked".to_owned()),
        },
        BacklogActor::Headwork,
        Actor::Tick,
        true,
    );
    rig.store.move_backlog_item(piece, &lost).unwrap();
    let unblock = BacklogMove::new(Target::Unblock, BacklogActor::User, Actor::User, true);
    rig.store.move_backlog_item(piece, &unblock).unwrap();
    rig.store.claim_epic_child(piece, 2, Actor::Tick).unwrap();
    rig.backdate_claim(piece);

    let refused = rig.retry(piece).unwrap_err();
    assert!(refused.contains("already works on it"), "{refused}");

    rig.store.drop_task(running.id, Actor::User).unwrap();
    rig.retry(piece).unwrap();
    assert_ne!(rig.task_of(piece).unwrap().id, running.id);
}

#[test]
fn a_re_plan_that_could_never_start_blocks_the_epic_with_its_reason() {
    let mut rig = world_with("max_parallel = 2\n", OTHER_PROJECTS);
    let epic = rig.epic_in("lonely", "Lonely epic");
    let piece = rig.child(epic, "Lonely piece", &[]);
    rig.move_to(piece, "lonely");
    rig.pump();
    assert_eq!(rig.status(piece), BacklogStatus::InProgress);
    rig.drop_child_task(piece);
    let children = rig.children(epic).len();
    rig.pump();
    assert_eq!(rig.children(epic).len(), children, "no re-plan child added");
    let block = rig.status(epic).block().cloned().unwrap();
    assert_eq!(block.reason, BlockReason::Decision);
    let note = block.note.unwrap();
    assert!(
        note.starts_with("re-plan cannot start: ") && note.contains("main-only"),
        "{note}"
    );
    assert_eq!(rig.events("epic-replan-refused").len(), 1);
}

#[test]
fn reconcile_links_a_task_by_the_id_prefix_whatever_its_words() {
    let mut rig = world_with("max_parallel = 0\n", "");
    let epic = rig.epic("Named epic");
    let piece = rig.child(epic, "Named piece", &[]);
    let claim = rig.store.claim_epic_child(piece, 0, Actor::Tick).unwrap();
    assert!(matches!(claim, headwork_store::EpicClaim::Claimed(_)));
    let brief = rig.home.root().join("longer.md");
    std::fs::write(&brief, "Goal: longer").unwrap();
    let env = Env {
        home: &rig.home,
        config: &rig.config,
        host: &rig.host,
        exe: Path::new(EXE),
        actor: Actor::Tick,
    };
    let request = SpawnRequest {
        holds: headwork_core::backlog::TaskHolds::default(),
        request: headwork_core::TaskRequest {
            project: headwork_core::ProjectName::new("demo").unwrap(),
            slug: headwork_core::Slug::new(format!("e{epic}-{piece}-named-piece-by-hand")).unwrap(),
            kind: "code".to_owned(),
            model: None,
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
        epic: None,
    };
    headwork::ops::spawn::spawn(&mut rig.store, &env, &request).unwrap();
    rig.backdate_claim(piece);
    rig.pump();
    assert!(
        rig.task_of(piece).is_some(),
        "a task named e<epic>-<child>-<any words> is the child's, so a title edit loses nothing"
    );
}

impl World {
    fn brief_of(task: &Task) -> String {
        std::fs::read_to_string(&task.brief_path).unwrap()
    }
}

impl World {
    fn hand_spawn(
        &mut self,
        item: i64,
        slug: &str,
        after: Option<TaskId>,
    ) -> anyhow::Result<headwork::ops::backlog::LinkedSpawn> {
        self.hand_spawn_in(item, slug, after, false)
    }

    fn hand_spawn_in(
        &mut self,
        item: i64,
        slug: &str,
        after: Option<TaskId>,
        in_main: bool,
    ) -> anyhow::Result<headwork::ops::backlog::LinkedSpawn> {
        let brief = self.dir.path().join(format!("{slug}-brief.md"));
        std::fs::write(
            &brief,
            format!(
                "Goal: {slug}

Done when tests pass.
"
            ),
        )?;
        let request = SpawnRequest {
            holds: headwork_core::backlog::TaskHolds::default(),
            request: headwork_core::TaskRequest {
                project: headwork_core::ProjectName::new("demo")?,
                slug: headwork_core::Slug::new(slug)?,
                kind: "task".to_owned(),
                model: Some(headwork_core::Model::Haiku),
                effort: None,
                in_main,
                keep: false,
                close: headwork_core::CloseMode::Confirm,
                review: None,
                decision: None,
                merge: headwork_core::MergeMode::Ask,
            },
            brief: &brief,
            depends_on: after,
            permission_mode: headwork_core::PermissionMode::Auto,
            epic: None,
        };
        let env = Env {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            exe: Path::new(EXE),
            actor: Actor::User,
        };
        headwork::ops::backlog::spawn_linked(
            &mut self.store,
            &env,
            &request,
            Some(item),
            MoveVia::Spawn,
        )
    }
}

#[test]
fn a_hand_spawn_that_fails_removes_the_staged_brief_and_leaves_the_item_unlinked() {
    let mut rig = world();
    let epic = rig.epic("Hand failing epic");
    let a = rig.child(epic, "A piece", &[]);
    let name = headwork_core::TaskName::new(
        headwork_core::ProjectName::new("demo").unwrap(),
        headwork_core::Slug::new("hand-fail").unwrap(),
    );
    std::fs::create_dir_all(rig.home.brief_path(&name)).unwrap();
    let error = rig.hand_spawn(a, "hand-fail", None).unwrap_err();
    assert!(format!("{error:#}").contains("hand-fail"), "{error:#}");
    let incoming = rig.home.root().join("incoming");
    let left = std::fs::read_dir(&incoming).map_or(0, Iterator::count);
    assert_eq!(left, 0, "the staged brief is removed");
    assert!(
        rig.status(a)
            .block()
            .is_some_and(|block| block.reason == BlockReason::TaskLost),
        "a failed hand start puts the claimed item back out of progress: {:?}",
        rig.status(a)
    );
    assert_eq!(rig.task_of(a), None);
}

#[test]
fn a_capped_hand_start_is_refused_before_any_task_is_made() {
    let mut rig = world_with(
        "max_parallel = 1
",
        "",
    );
    let epic = rig.epic("Capped epic");
    let a = rig.child(epic, "A piece", &[]);
    let b = rig.child(epic, "B piece", &[]);
    rig.hand_spawn(a, "hand-a", None).unwrap();
    let refusal = rig.hand_spawn(b, "hand-b", None).unwrap_err();
    let text = format!("{refusal:#}");
    assert!(text.contains("one stage at a time"), "{text}");
    assert!(rig.store.find_task("demo-hand-b").unwrap().is_none());
    assert_eq!(rig.status(b), BacklogStatus::Backlog);
    assert_eq!(rig.task_of(b), None);
}

#[test]
fn a_project_cap_of_one_runs_one_stage_at_a_time_on_the_default_branch_and_refuses_a_second_by_hand()
 {
    let mut rig = world_with(
        "max_parallel = 3
",
        "epic_max_parallel = 1
",
    );
    let epic = rig.epic("Serial epic");
    let a = rig.child(epic, "A piece", &[]);
    let c = rig.child(epic, "C piece", &[]);
    let d = rig.child(epic, "D piece", &[]);
    let started = rig.pump();
    assert_eq!(started.len(), 1, "one live stage: {started:?}");
    let live = [a, c, d]
        .into_iter()
        .find(|id| rig.status(*id) == BacklogStatus::InProgress)
        .unwrap();
    let other = [a, c, d].into_iter().find(|id| *id != live).unwrap();
    let refusal = format!(
        "{:#}",
        rig.hand_spawn(other, "hand-other", None).unwrap_err()
    );
    assert!(
        refusal.contains(&format!("stage #{live}")) && refusal.contains("one stage at a time"),
        "{refusal}"
    );
    assert_eq!(rig.status(other), BacklogStatus::Backlog);
    assert_eq!(rig.pump().len(), 0, "a later pump starts no second stage");
}

fn cli(rig: &World, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_headwork"))
        .current_dir(rig.dir.path())
        .args(args)
        .env("HEADWORK_HOME", rig.dir.path().join("home"))
        .env("HEADWORK_CLAUDE_JSON", rig.dir.path().join(".claude.json"))
        .env("HEADWORK_CLAUDE_DIR", rig.dir.path().join(".claude"))
        .env_remove("HEADWORK_ROLE")
        .env_remove("HEADWORK_SESSION")
        .output_logged()
        .unwrap()
}

#[test]
fn the_cli_edits_an_item_into_an_epic_with_parent_and_out_of_it_with_no_parent() {
    let mut rig = world();
    let epic = rig.epic("Holder epic");
    let loose = rig.add("Loose piece", &ItemShape::default());
    let id = loose.to_string();
    let attach = cli(
        &rig,
        &["backlog", "edit", &id, "--parent", &epic.to_string()],
    );
    assert!(
        attach.status.success(),
        "{}",
        String::from_utf8_lossy(&attach.stderr)
    );
    assert_eq!(rig.store.backlog_item(loose).unwrap().parent, Some(epic));
    let detach = cli(&rig, &["backlog", "edit", &id, "--no-parent"]);
    assert!(
        detach.status.success(),
        "{}",
        String::from_utf8_lossy(&detach.stderr)
    );
    assert_eq!(rig.store.backlog_item(loose).unwrap().parent, None);
    let both = cli(
        &rig,
        &[
            "backlog",
            "edit",
            &id,
            "--parent",
            &epic.to_string(),
            "--no-parent",
        ],
    );
    assert!(!both.status.success(), "the two flags conflict");
}

fn cross_world(epics: &str, other_extra: &str) -> World {
    let extra = format!(
        "[project.other]\nmain = \"@DIR@/other\"\nworktree_new = \"builtin\"\nworktree_remove = \"builtin\"\n\
         worktree_path = \"{{main}}-{{slug}}\"\ndeliver = \"pr\"\nmerge = \"deliver\"\nallowed_repos = [\"acme/other\"]\n\
         {other_extra}\n"
    );
    let rig = world_with(epics, &extra);
    let other = rig.dir.path().join("other");
    std::fs::create_dir(&other).unwrap();
    git(&other, &["init", "-q", "-b", "master"]);
    git(&other, &["commit", "-q", "--allow-empty", "-m", "init"]);
    rig
}

#[test]
fn a_child_of_another_project_starts_in_its_own_project() {
    let mut rig = cross_world("max_parallel = 3\n", "");
    let epic = rig.epic("Two repositories");
    let own = rig.child(epic, "Own piece", &[]);
    let away = rig.child(epic, "Other piece", &[]);
    rig.move_to(away, "other");
    let pumped = rig.pump();
    assert_eq!(started(&pumped).len(), 2, "{pumped:?}");
    assert_eq!(rig.events("epic-child-skipped").len(), 0, "nothing skipped");
    assert_eq!(rig.task_of(own).unwrap().project().as_str(), "demo");
    assert_eq!(rig.task_of(away).unwrap().project().as_str(), "other");
}

#[test]
fn a_child_of_another_project_is_capped_by_that_project_and_refused_by_its_kind_rules() {
    let mut rig = cross_world(
        "max_parallel = 3
",
        "epic_max_parallel = 1
",
    );
    let epic = rig.epic("Capped by the child's project");
    let own = rig.child(epic, "Own piece", &[]);
    let away = rig.child(epic, "Other piece", &[]);
    rig.move_to(away, "other");
    let scene = rig.child_of_kind(epic, "Scene piece", "scene", &[]);
    rig.move_to(scene, "other");
    let pumped = rig.pump();
    assert_eq!(started(&pumped).len(), 1, "{pumped:?}");
    assert!(rig.task_of(own).is_some());
    assert_eq!(
        rig.status(away),
        BacklogStatus::Backlog,
        "the other project's own stage cap of 1 holds it while one stage runs"
    );
    assert_eq!(rig.status(scene), BacklogStatus::Backlog);
    let skipped = rig.events("epic-child-skipped");
    assert_eq!(skipped.len(), 1, "{skipped:?}");
    assert!(
        skipped[0]["reason"]
            .as_str()
            .unwrap()
            .contains("[epics] kinds")
    );
}

#[test]
fn nothing_starts_while_dispatch_is_paused_and_the_next_child_starts_after_the_resume() {
    let mut rig = world();
    let epic = rig.epic("Paused epic");
    let piece = rig.child(epic, "Paused piece", &[]);
    rig.store
        .pause_dispatch(Some("freeze"), Actor::User)
        .unwrap();
    for _ in 0..3 {
        assert_eq!(started(&rig.pump()), Vec::<String>::new());
    }
    assert_eq!(rig.status(piece), BacklogStatus::Backlog);
    rig.store.resume_dispatch(Actor::User).unwrap();
    assert_eq!(
        started(&rig.pump()).len(),
        1,
        "it starts once dispatch runs again"
    );
}

#[test]
fn a_plain_epic_starts_its_children_from_master_and_holds_two_that_plan_a_migration() {
    let mut rig = world_with("max_parallel = 3\n", "");
    let epic = rig.epic("Plain epic");
    let migrating = |rig: &mut World, text: &str| {
        rig.add(
            text,
            &ItemShape {
                parent: Some(epic),
                plan: ItemPlan {
                    brief: Some(format!("Goal: {text}\n\nDone when tests pass.")),
                    task_kind: Some("code".to_owned()),
                    migration: Some(true),
                    ..ItemPlan::default()
                },
                ..ItemShape::default()
            },
        )
    };
    let first = migrating(&mut rig, "First migration");
    let second = migrating(&mut rig, "Second migration");
    let free = rig.child(epic, "Free piece", &[]);
    for _ in 0..2 {
        rig.pump();
    }
    let started = [first, second, free]
        .into_iter()
        .filter(|id| rig.status(*id) == BacklogStatus::InProgress)
        .collect::<Vec<_>>();
    assert!(started.contains(&free), "{started:?}");
    assert_eq!(
        started.iter().filter(|id| **id != free).count(),
        1,
        "exactly one of the two migrating children starts: {started:?}"
    );
    for id in &started {
        let task = rig.task_of(*id).unwrap();
        assert!(
            !World::brief_of(&task).contains("## Branch"),
            "a plain epic's part has no branch section"
        );
    }
    let held = [first, second]
        .into_iter()
        .find(|id| !started.contains(id))
        .unwrap();
    let events = rig.events("item-held");
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["item"], serde_json::json!(held), "{events:?}");
    assert!(
        rig.children(epic)
            .iter()
            .all(|child| !child.draft.text.starts_with("Integrate epic")),
        "a plain epic gets no integration child"
    );
}

#[test]
fn the_in_progress_limit_holds_the_children_and_raising_it_starts_the_next() {
    use headwork_core::wip::ColumnKey;
    let mut rig = world_with("max_parallel = 0\n", "");
    let epic = rig.add(
        "Limited epic",
        &ItemShape {
            kind: Some(ItemKind::Epic),
            ..ItemShape::default()
        },
    );
    let a = rig.child(epic, "A piece", &[]);
    let b = rig.child(epic, "B piece", &[]);
    rig.store
        .set_column_limit(
            ColumnKey::InProgress,
            std::num::NonZeroU32::MIN,
            Actor::User,
        )
        .unwrap();
    let start = BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
        .with_via(MoveVia::Spawn);
    rig.store.move_backlog_item(epic, &start).unwrap();
    assert_eq!(started(&rig.pump()).len(), 1, "one child fills the column");
    assert_eq!(rig.status(a), BacklogStatus::InProgress);
    assert_eq!(rig.status(b), BacklogStatus::Backlog);
    assert!(started(&rig.pump()).is_empty(), "no pull at the limit");
    assert!(started(&rig.pump()).is_empty(), "still none");
    let full: Vec<_> = rig
        .store
        .events(headwork_store::EventFilter {
            task: None,
            limit: 1000,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "wip-full" && event.data["runner"] == "epic")
        .collect();
    assert_eq!(full.len(), 1, "one wip-full for the stretch: {full:?}");
    rig.store
        .set_column_limit(
            ColumnKey::InProgress,
            std::num::NonZeroU32::new(2).unwrap(),
            Actor::User,
        )
        .unwrap();
    assert_eq!(started(&rig.pump()).len(), 1, "room again");
    assert_eq!(rig.status(b), BacklogStatus::InProgress);
}

fn refuse_write(rig: &World, operation: &str, when: &str) {
    rusqlite::Connection::open(rig.home.store_path())
        .unwrap()
        .execute(
            &format!(
                "CREATE TRIGGER refused BEFORE {operation} WHEN {when} BEGIN SELECT RAISE(FAIL, 'refused'); END"
            ),
            [],
        )
        .unwrap();
}

#[test]
fn a_child_that_cannot_be_claimed_still_lets_the_next_child_start() {
    let mut rig = world_with("max_parallel = 0\n", "");
    let epic = rig.epic("Claim epic");
    let bad = rig.child(epic, "Bad piece", &[]);
    let good = rig.child(epic, "Good piece", &[]);
    refuse_write(&rig, "UPDATE ON backlog_items", &format!("OLD.id = {bad}"));
    assert_eq!(started(&rig.pump()).len(), 1);
    assert_eq!(rig.status(good), BacklogStatus::InProgress);
    assert!(
        rig.events("epic-runner-error")
            .iter()
            .any(|event| event["child"] == serde_json::json!(bad)),
        "recorded under the child"
    );
}

#[test]
fn a_skip_that_cannot_be_logged_still_logs_the_next_and_starts_the_rest() {
    let mut rig = world_with("max_parallel = 0\n", "");
    let epic = rig.epic("Skip epic");
    let bad = rig.child_of_kind(epic, "Bad probe", "probe", &[]);
    let next = rig.child_of_kind(epic, "Next probe", "probe", &[]);
    let good = rig.child(epic, "Good piece", &[]);
    refuse_write(
        &rig,
        "INSERT ON events",
        &format!(
            "NEW.type = '{}' AND json_extract(NEW.data, '$.item') = {bad}",
            headwork_store::EVENT_CHILD_SKIPPED
        ),
    );
    rig.pump();
    assert_eq!(rig.status(good), BacklogStatus::InProgress);
    let skipped = rig.events(headwork_store::EVENT_CHILD_SKIPPED);
    assert!(
        skipped
            .iter()
            .any(|event| event["item"] == serde_json::json!(next)),
        "{skipped:?}"
    );
}

#[test]
fn a_stale_claim_that_cannot_be_settled_still_settles_the_next() {
    let mut rig = world_with("max_parallel = 0\n", "");
    let epic = rig.epic("Stale epic");
    let bad = rig.child(epic, "Bad piece", &[]);
    let lone = rig.child(epic, "Lone piece", &[]);
    for id in [bad, lone] {
        rig.store.claim_epic_child(id, 0, Actor::Tick).unwrap();
        rig.backdate_claim(id);
    }
    refuse_write(&rig, "UPDATE ON backlog_items", &format!("OLD.id = {bad}"));
    rig.pump();
    assert_eq!(
        rig.status(lone).block().map(|block| block.reason),
        Some(BlockReason::TaskLost)
    );
}
