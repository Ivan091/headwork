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
use headwork::ops::spawn::SpawnRequest;
use headwork::ops::spawn::{Outcome, Pumped, pump};
use headwork_adapters::git::{FakeGit, PrInfo, PrState};
use headwork_adapters::host::fake::FakeHost;
use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogOwner, BacklogStatus, BlockReason, ItemKind, MoveVia, Target,
};
use headwork_core::lifecycle::{MergePolicy, MergeSource, SessionFacts, Trigger};
use headwork_core::{Actor, Config, EXPLORE_KIND, Role, TaskState};
use headwork_store::{BacklogMove, ItemPlan, ItemShape, Store, Task, TaskId};

const EXE: &str = "S:/bin/headwork.exe";

struct World {
    dir: tempfile::TempDir,
    home: Home,
    config: Config,
    store: Store,
    host: FakeHost,
    integration: bool,
    git_host: FakeGit,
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
    let integration = epics.contains("integration = true");
    let epics = epics.replace("integration = true\n", "");
    let main_text = main.display().to_string().replace('\\', "/");
    let text = format!(
        "[machine]\nhost = \"wmux\"\n\n[hooks]\nbrief_writable = [\"{dir_text}/notes\"]\n\n\
         [epics]\n{epics}\n[project.demo]\nmain = \"{main_text}\"\n\
         worktree_new = \"builtin\"\nworktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\n\
         deliver = \"pr\"\nmerge = \"deliver\"\nallowed_repos = [\"acme/demo\"]\n\n{extra}"
    );
    let mut config = Config::parse_tuned(&text.replace("@DIR@", &dir_text), "test").unwrap();
    config.dispatch.max_analyzers = 0;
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
        integration,
        host: FakeHost::new(),
        git_host: FakeGit::new(),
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
        pump(&mut self.store, &env, &self.git_host).unwrap()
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

    fn merge_in_review(&mut self, task: &Task) {
        self.store
            .transition(
                task.id,
                &Trigger::Merged {
                    source: MergeSource::GitHost,
                    policy: MergePolicy::Deliver,
                },
                Actor::Tick,
            )
            .unwrap();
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
        if self.integration {
            self.store.set_epic_integration(epic, true).unwrap();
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
            format!("demo-e{epic}-{a}-a-piece"),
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
        base: None,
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
        allow_ask: &[],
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
fn a_child_whose_pane_cannot_open_is_blocked_as_failed_to_start() {
    let mut rig = world_with("max_parallel = 2\n", OTHER_PROJECTS);
    let epic = rig.epic_in("broken", "Broken epic");
    let piece = rig.child(epic, "Broken piece", &[]);
    rig.move_to(piece, "broken");
    let pumped = rig.pump();
    assert!(
        pumped
            .iter()
            .any(|line| matches!(line.outcome, Outcome::Failed { .. })),
        "{pumped:?}"
    );
    let block = rig.status(piece).block().cloned().unwrap();
    assert_eq!(block.reason, BlockReason::TaskLost);
    assert_eq!(
        block.note.as_deref(),
        Some(format!("task broken-e{epic}-{piece}-broken-piece failed to start").as_str())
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
fn reconcile_links_only_a_task_with_the_runner_s_own_name() {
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
        base: None,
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
        allow_ask: &[],
        epic: None,
    };
    headwork::ops::spawn::spawn(&mut rig.store, &env, &request).unwrap();
    rig.backdate_claim(piece);
    rig.pump();
    assert_eq!(
        rig.task_of(piece),
        None,
        "a hand-spawned task with a longer slug is not the runner's"
    );
    let block = rig.status(piece).block().cloned().unwrap();
    assert_eq!(block.note.as_deref(), Some("claimed but never linked"));
}

fn integration_world() -> World {
    world_with("max_parallel = 3\nintegration = true\n", "")
}

impl World {
    fn origin_has(&self, branch: &str) -> bool {
        Command::new("git")
            .args(["rev-parse", "--verify", "--quiet"])
            .arg(format!("refs/heads/{branch}"))
            .current_dir(self.dir.path().join("origin.git"))
            .output_logged()
            .unwrap()
            .status
            .success()
    }

    fn push_branch(&self, branch: &str) {
        git(
            &self.dir.path().join("demo"),
            &[
                "push",
                "-q",
                "origin",
                &format!("master:refs/heads/{branch}"),
            ],
        );
    }

    fn in_review_with_pr(&mut self, task: &Task, number: i64) {
        for trigger in [
            Trigger::SessionStarted(SessionFacts {
                session_matches: true,
                launcher_alive: true,
            }),
            Trigger::ReviewOpened { repo_allowed: true },
        ] {
            self.store
                .transition(task.id, &trigger, Actor::Tick)
                .unwrap();
        }
        self.record_pr(task, number, "open");
    }

    fn record_pr(&mut self, task: &Task, number: i64, state: &str) {
        self.store
            .record_pr(
                task.id,
                &headwork_store::PrSeen {
                    repo: "acme/demo",
                    number,
                    url: &format!("https://example.test/demo/pull/{number}"),
                    state,
                },
                Actor::Tick,
            )
            .unwrap();
    }

    fn brief_of(task: &Task) -> String {
        std::fs::read_to_string(&task.brief_path).unwrap()
    }

    fn moves_of(&self, id: i64) -> Vec<serde_json::Value> {
        self.events("backlog-moved")
            .into_iter()
            .filter(|data| data["item"] == serde_json::json!(id))
            .collect()
    }

    fn resume_backlog(&mut self) -> headwork::ops::resume_backlog::ResumeBacklog {
        let env = Env {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            exe: Path::new(EXE),
            actor: Actor::Tick,
        };
        headwork::ops::resume_backlog::settle(&mut self.store, &env, &self.git_host, 0, &[])
    }

    fn fail(&mut self, id: i64) {
        let task = self.task_of(id).unwrap();
        self.store
            .transition(task.id, &Trigger::LaunchFailed, Actor::Tick)
            .unwrap();
        assert_eq!(
            self.status(id).block().map(|block| block.reason),
            Some(BlockReason::TaskLost),
            "#{id}"
        );
    }
}

fn epic_branch_of(rig: &World, epic: i64) -> String {
    rig.store.epic_branch(epic).unwrap().unwrap().branch
}

#[test]
fn an_integration_epic_creates_its_branch_once_and_starts_parts_on_it() {
    let mut rig = integration_world();
    let epic = rig.epic("Sand epic");
    let a = rig.child(epic, "A piece", &[]);
    let b = rig.child(epic, "B piece", &[a]);
    assert!(rig.store.epic_branch(epic).unwrap().is_none());
    let pumped = rig.pump();
    assert_eq!(started(&pumped).len(), 1, "{pumped:?}");
    let name = headwork_core::backlog::epic_branch_name(epic, "Sand epic");
    assert_eq!(epic_branch_of(&rig, epic), name);
    assert!(rig.origin_has(&name), "pushed to origin");
    let first = rig.store.epic_branch(epic).unwrap().unwrap();
    let task = rig.task_of(a).unwrap();
    let base = rig.store.task_base(task.id).unwrap().unwrap();
    assert_eq!(
        (base.epic, base.base_branch.as_str(), base.dep_item),
        (epic, name.as_str(), None)
    );
    let brief = World::brief_of(&task);
    assert!(brief.contains("## Branch"), "{brief}");
    assert!(
        brief.contains(&format!("gh pr create --base {name}")),
        "{brief}"
    );
    let dir = rig
        .dir
        .path()
        .join(format!("demo-{}", task.slug().as_str()));
    assert!(dir.is_dir(), "worktree made");
    rig.merge(&task);
    rig.pump();
    assert_eq!(
        rig.store.epic_branch(epic).unwrap().unwrap(),
        first,
        "recorded once"
    );
    let second = rig.task_of(b).unwrap();
    assert_eq!(
        rig.store.task_base(second.id).unwrap().unwrap().base_branch,
        name
    );
}

#[test]
fn an_epic_with_a_part_done_by_hand_before_its_branch_still_gets_one() {
    let mut rig = integration_world();
    let epic = rig.epic("Old epic");
    let first = rig.child(epic, "First piece", &[]);
    let second = rig.child(epic, "Second piece", &[first]);
    let done = BacklogMove::new(Target::Done, BacklogActor::User, Actor::User, true);
    rig.store.move_backlog_item(first, &done).unwrap();
    let pumped = rig.pump();
    assert_eq!(started(&pumped).len(), 1, "{pumped:?}");
    assert!(rig.store.epic_branch(epic).unwrap().is_some());
    assert!(rig.origin_has(&headwork_core::backlog::epic_branch_name(epic, "Old epic")));
    let task = rig.task_of(second).unwrap();
    assert!(rig.store.task_base(task.id).unwrap().is_some());
}

#[test]
fn an_explore_child_gets_no_branch_and_no_base() {
    let mut rig = integration_world();
    let epic = rig.epic("Plan epic");
    let explore = rig.child_of_kind(epic, "Look around", EXPLORE_KIND, &[]);
    rig.pump();
    assert!(rig.store.epic_branch(epic).unwrap().is_none());
    let task = rig.task_of(explore).unwrap();
    assert!(rig.store.task_base(task.id).unwrap().is_none());
    assert!(!World::brief_of(&task).contains("## Branch"));
}

#[test]
fn a_child_starts_early_on_its_one_code_done_dependency_and_not_on_two() {
    let mut rig = integration_world();
    let epic = rig.epic("Early epic");
    let a = rig.child(epic, "A piece", &[]);
    let b = rig.child(epic, "B piece", &[]);
    let dependent = rig.child(epic, "Dependent piece", &[a]);
    let both = rig.child(epic, "Both piece", &[a, b]);
    rig.pump();
    let (task_a, task_b) = (rig.task_of(a).unwrap(), rig.task_of(b).unwrap());
    assert!(rig.status(dependent).block().is_some());
    rig.pump();
    assert!(
        rig.status(dependent).block().is_some(),
        "a is not in review"
    );
    rig.push_branch(task_a.slug().as_str());
    rig.in_review_with_pr(&task_a, 1);
    rig.in_review_with_pr(&task_b, 2);
    let pumped = rig.pump();
    assert_eq!(started(&pumped).len(), 1, "{pumped:?}");
    assert_eq!(rig.status(dependent), BacklogStatus::InProgress);
    assert!(
        rig.status(both).block().is_some(),
        "two dependencies are open"
    );
    let early = rig.task_of(dependent).unwrap();
    let base = rig.store.task_base(early.id).unwrap().unwrap();
    assert_eq!(base.base_branch, task_a.slug().as_str());
    assert_eq!(base.dep_item, Some(a));
    let name = epic_branch_of(&rig, epic);
    let brief = World::brief_of(&early);
    for part in [
        format!("starts from `origin/{}`", task_a.slug().as_str()),
        format!("gh pr create --base {name}"),
        format!("before #{a}'s review ended"),
    ] {
        assert!(brief.contains(&part), "{part}: {brief}");
    }
    let vias: Vec<_> = rig
        .moves_of(dependent)
        .into_iter()
        .map(|data| data["kind"].clone())
        .collect();
    assert!(vias.contains(&serde_json::json!("early_start")), "{vias:?}");
    assert_eq!(vias.last(), Some(&serde_json::json!("relink")), "{vias:?}");
}

#[test]
fn a_failed_branch_creation_starts_nothing_and_logs_the_epic_runner_error() {
    let mut rig = integration_world();
    git(
        &rig.dir.path().join("demo"),
        &["remote", "remove", "origin"],
    );
    let epic = rig.epic("Broken epic");
    let a = rig.child(epic, "A piece", &[]);
    let pumped = rig.pump();
    assert!(started(&pumped).is_empty(), "{pumped:?}");
    assert_eq!(rig.status(a), BacklogStatus::Backlog);
    assert_eq!(rig.tasks(), 0);
    assert!(rig.store.epic_branch(epic).unwrap().is_none());
    let errors = rig.events(headwork_store::EVENT_EPIC_RUNNER_ERROR);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0]["epic"], serde_json::json!(epic));
    assert!(
        errors[0]["error"]
            .as_str()
            .unwrap()
            .contains("integration branch"),
        "{errors:?}"
    );
}

#[test]
fn plan_finish_on_an_integration_epic_adds_the_integration_child_which_finishes_the_epic() {
    let mut rig = integration_world();
    let epic = rig.epic("Whole epic");
    let only = rig.child(epic, "Only piece", &[]);
    rig.pump();
    let early = rig
        .store
        .epic_branch(epic)
        .unwrap()
        .unwrap()
        .integration_item
        .unwrap();
    let task = rig.task_of(only).unwrap();
    rig.merge(&task);
    let pumped = rig.pump();
    assert_eq!(started(&pumped).len(), 1, "{pumped:?}");
    let replan = rig.children(epic).last().unwrap().clone();
    let explorer = rig.task_of(replan.id).unwrap();
    let (is_error, text) = rig.worker_tool(&explorer, "plan_finish", &serde_json::json!({}));
    assert!(!is_error, "{text}");
    assert!(
        text.contains("already merges into its default branch through child #"),
        "{text}"
    );
    assert_eq!(rig.status(epic), BacklogStatus::InProgress, "not finished");
    let row = rig.store.epic_branch(epic).unwrap().unwrap();
    let integration = row.integration_item.unwrap();
    assert_eq!(integration, early, "the child from the epic's first start");
    let item = rig.store.backlog_item(integration).unwrap();
    assert_eq!(
        item.draft.text,
        format!("Integrate epic #{epic} into master")
    );
    assert_eq!(item.parent, Some(epic));
    assert_eq!(rig.store.backlog_plan(integration).unwrap().review, Some(1));
    assert_eq!(rig.status(replan.id), BacklogStatus::Done, "own child done");
    rig.store.drop_task(explorer.id, Actor::User).unwrap();
    let pumped = rig.pump();
    assert_eq!(started(&pumped).len(), 1, "{pumped:?}");
    let task = rig.task_of(integration).unwrap();
    assert_eq!(
        task.review_plan.map(headwork_core::review::Level::number),
        Some(1)
    );
    let base = rig.store.task_base(task.id).unwrap().unwrap();
    assert_eq!(base.base_branch, row.branch);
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
        serde_json::json!(headwork_core::backlog::INTEGRATION_REVIEW_REASON)
    );
    rig.merge(&task);
    rig.pump();
    assert_eq!(
        rig.status(epic),
        BacklogStatus::Done,
        "finished by the runner"
    );
    assert_eq!(
        rig.store
            .backlog_item(epic)
            .unwrap()
            .draft
            .done_note
            .as_deref(),
        Some("merged into master")
    );
}

fn early_pair(rig: &mut World) -> (i64, i64, i64, Task) {
    let epic = rig.epic("Pair epic");
    let a = rig.child(epic, "A piece", &[]);
    let b = rig.child(epic, "B piece", &[a]);
    rig.pump();
    let task_a = rig.task_of(a).unwrap();
    rig.push_branch(task_a.slug().as_str());
    rig.in_review_with_pr(&task_a, 1);
    rig.pump();
    assert_eq!(rig.status(b), BacklogStatus::InProgress, "b starts early");
    (epic, a, b, task_a)
}

#[test]
fn a_lost_early_child_is_respawned_on_its_dependency_s_branch_while_it_is_code_done() {
    let mut rig = integration_world();
    let (_, a, b, task_a) = early_pair(&mut rig);
    rig.fail(b);
    let report = rig.resume_backlog();
    assert!(report.section.errors.is_empty(), "{:?}", report.section);
    assert_eq!(report.section.respawned.len(), 1, "{:?}", report.section);
    assert_eq!(rig.status(b), BacklogStatus::InProgress);
    let task = rig.task_of(b).unwrap();
    let base = rig.store.task_base(task.id).unwrap().unwrap();
    assert_eq!(base.base_branch, task_a.slug().as_str());
    assert_eq!(base.dep_item, Some(a));
}

#[test]
fn a_lost_early_child_is_respawned_on_the_epic_branch_once_its_dependency_is_done() {
    let mut rig = integration_world();
    let (epic, _, b, task_a) = early_pair(&mut rig);
    rig.fail(b);
    rig.merge_in_review(&task_a);
    let report = rig.resume_backlog();
    assert_eq!(report.section.respawned.len(), 1, "{:?}", report.section);
    let task = rig.task_of(b).unwrap();
    let base = rig.store.task_base(task.id).unwrap().unwrap();
    assert_eq!(base.base_branch, epic_branch_of(&rig, epic));
    assert_eq!(base.dep_item, None);
}

#[test]
fn a_lost_early_child_waits_when_its_dependency_is_no_longer_code_done() {
    let mut rig = integration_world();
    let (_, _, b, task_a) = early_pair(&mut rig);
    rig.fail(b);
    rig.record_pr(&task_a, 1, "closed");
    let report = rig.resume_backlog();
    assert!(report.section.respawned.is_empty(), "{:?}", report.section);
    assert_eq!(report.section.blocked.len(), 1, "{:?}", report.section);
    assert!(matches!(
        report.section.blocked[0].why,
        headwork_core::backlog::NotRespawned::WaitsOnDependency(_)
    ));
    assert_eq!(
        rig.status(b).block().map(|block| block.reason),
        Some(BlockReason::TaskLost)
    );
}

#[test]
fn a_re_planned_child_holds_the_integration_child_again_and_a_second_plan_finish_only_ends_its_own_child()
 {
    let mut rig = integration_world();
    let epic = rig.epic("Whole epic");
    let a = rig.child(epic, "A piece", &[]);
    let b = rig.child(epic, "B piece", &[]);
    rig.pump();
    rig.fail(b);
    rig.pump();
    let first = rig.children(epic).last().unwrap().clone();
    let first_explorer = rig.task_of(first.id).unwrap();
    let (is_error, text) = rig.worker_tool(&first_explorer, "plan_finish", &serde_json::json!({}));
    assert!(!is_error, "{text}");
    let integration = rig
        .store
        .epic_branch(epic)
        .unwrap()
        .unwrap()
        .integration_item
        .unwrap();
    assert_eq!(
        rig.status(integration).block().map(|block| block.reason),
        Some(BlockReason::Depends)
    );
    rig.store.drop_task(first_explorer.id, Actor::User).unwrap();
    rig.fail(a);
    rig.pump();
    let second = rig.children(epic).last().unwrap().clone();
    assert!(second.id > first.id, "a second re-plan child");
    assert!(
        rig.store
            .backlog_item(integration)
            .unwrap()
            .deps
            .contains(&second.id),
        "the re-plan child holds the integration child"
    );
    let explorer = rig.task_of(second.id).unwrap();
    let (is_error, text) = rig.worker_tool(
        &explorer,
        "plan_add",
        &serde_json::json!({ "text": "Late piece", "brief": "Goal: do the late piece." }),
    );
    assert!(!is_error, "{text}");
    let late = rig.children(epic).last().unwrap().clone();
    let item = rig.store.backlog_item(integration).unwrap();
    assert!(item.deps.contains(&late.id), "{:?}", item.deps);
    assert_eq!(
        item.draft.status.block().map(|block| block.reason),
        Some(BlockReason::Depends)
    );
    let (is_error, text) = rig.worker_tool(&explorer, "plan_finish", &serde_json::json!({}));
    assert!(!is_error, "{text}");
    assert!(text.contains("already merges"), "{text}");
    assert_eq!(rig.status(second.id), BacklogStatus::Done, "own child done");
    assert_eq!(rig.status(epic), BacklogStatus::InProgress);
    assert_eq!(
        rig.store
            .epic_branch(epic)
            .unwrap()
            .unwrap()
            .integration_item,
        Some(integration),
        "no second integration child"
    );
}

fn origin_git(rig: &World, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(rig.dir.path().join("origin.git"))
        .output_logged()
        .unwrap();
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn out_of(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output_logged()
        .unwrap();
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn master_commit(rig: &World, file: &str, text: &str) -> String {
    let main = rig.dir.path().join("demo");
    std::fs::write(main.join(file), text).unwrap();
    git(&main, &["add", "."]);
    git(&main, &["commit", "-q", "-m", text]);
    git(&main, &["push", "-q", "origin", "master"]);
    origin_git(rig, &["rev-parse", "refs/heads/master"])
}

fn outside_done_part(rig: &mut World, with_dependency: bool) -> (i64, i64, String) {
    let outside = rig.add("Outside work", &ItemShape::default());
    let finish = BacklogMove::new(Target::Done, BacklogActor::User, Actor::User, true);
    rig.store.move_backlog_item(outside, &finish).unwrap();
    let epic = rig.epic("Sand epic");
    let branch = headwork_core::backlog::epic_branch_name(epic, "Sand epic");
    rig.push_branch(&branch);
    let after = [outside];
    let part = rig.child(
        epic,
        "Dependent piece",
        if with_dependency { &after } else { &[] },
    );
    (epic, part, branch)
}

#[test]
fn a_part_with_a_done_dependency_outside_the_epic_starts_after_the_epic_branch_took_the_default_branch()
 {
    let mut rig = integration_world();
    let (epic, part, branch) = outside_done_part(&mut rig, true);
    let commit = master_commit(&rig, "from_master.txt", "master moved");
    rig.pump();
    assert_eq!(rig.status(part), BacklogStatus::InProgress);
    let contains = Command::new("git")
        .args([
            "merge-base",
            "--is-ancestor",
            &commit,
            &format!("refs/heads/{branch}"),
        ])
        .current_dir(rig.dir.path().join("origin.git"))
        .status()
        .unwrap();
    assert!(contains.success(), "the epic branch holds master's commit");
    let synced = rig.events("epic-branch-synced");
    assert_eq!(synced.len(), 1, "{synced:?}");
    assert_eq!(synced[0]["epic"], epic);
    assert_eq!(synced[0]["children"], serde_json::json!([part]));
    assert_eq!(synced[0]["branch"], branch);
    assert_eq!(
        synced[0]["head"],
        origin_git(&rig, &["rev-parse", &format!("refs/heads/{branch}")])
    );
    rig.pump();
    assert_eq!(rig.events("epic-branch-synced").len(), 1, "no second sync");
}

#[test]
fn a_conflicting_default_branch_blocks_the_part_and_leaves_the_epic_branch_alone() {
    let mut rig = integration_world();
    let (_, part, branch) = outside_done_part(&mut rig, true);
    let clone = rig.dir.path().join("scratch");
    let origin = rig.dir.path().join("origin.git").display().to_string();
    git(rig.dir.path(), &["clone", "-q", &origin, "scratch"]);
    git(&clone, &["checkout", "-q", &branch]);
    std::fs::write(clone.join("same.txt"), "epic side").unwrap();
    git(&clone, &["add", "."]);
    git(&clone, &["commit", "-q", "-m", "epic side"]);
    git(&clone, &["push", "-q", "origin", &branch]);
    master_commit(&rig, "same.txt", "master side");
    let before = origin_git(&rig, &["rev-parse", &format!("refs/heads/{branch}")]);
    rig.pump();
    let status = rig.status(part);
    assert_eq!(
        status.block().map(|block| block.reason),
        Some(BlockReason::Decision),
        "{status:?}"
    );
    assert_eq!(
        status
            .block()
            .and_then(|block| block.note.clone())
            .as_deref(),
        Some("epic branch could not take master: merge conflict")
    );
    assert!(rig.task_of(part).is_none(), "nothing started");
    assert_eq!(
        origin_git(&rig, &["rev-parse", &format!("refs/heads/{branch}")]),
        before
    );
    assert_eq!(rig.events("epic-branch-synced").len(), 0);
}

#[test]
fn a_part_without_an_outside_dependency_triggers_no_sync() {
    let mut rig = integration_world();
    let (_, part, branch) = outside_done_part(&mut rig, false);
    let before = origin_git(&rig, &["rev-parse", &format!("refs/heads/{branch}")]);
    master_commit(&rig, "from_master.txt", "master moved");
    rig.pump();
    assert_eq!(rig.status(part), BacklogStatus::InProgress);
    assert_eq!(rig.events("epic-branch-synced").len(), 0);
    assert_eq!(
        origin_git(&rig, &["rev-parse", &format!("refs/heads/{branch}")]),
        before
    );
}

#[test]
fn a_part_with_an_outside_dependency_never_starts_early_and_starts_with_the_sync_once_its_sibling_is_done()
 {
    let mut rig = integration_world();
    let outside = rig.add("Outside work", &ItemShape::default());
    let finish = BacklogMove::new(Target::Done, BacklogActor::User, Actor::User, true);
    rig.store.move_backlog_item(outside, &finish).unwrap();
    let epic = rig.epic("Outside epic");
    let a = rig.child(epic, "A piece", &[]);
    let b = rig.child(epic, "B piece", &[a, outside]);
    rig.pump();
    let task_a = rig.task_of(a).unwrap();
    rig.push_branch(task_a.slug().as_str());
    rig.in_review_with_pr(&task_a, 1);
    let commit = master_commit(&rig, "from_master.txt", "master moved");
    rig.pump();
    let status = rig.status(b);
    assert_eq!(
        status.block().map(|block| block.reason),
        Some(BlockReason::Depends),
        "{status:?}"
    );
    assert!(rig.task_of(b).is_none(), "no early start");
    assert!(
        rig.moves_of(b)
            .iter()
            .all(|data| data["kind"] != serde_json::json!("early_start")),
        "no early claim"
    );
    assert_eq!(rig.events("epic-branch-synced").len(), 0);
    rig.merge_in_review(&task_a);
    rig.pump();
    assert_eq!(rig.status(b), BacklogStatus::InProgress);
    assert_eq!(rig.events("epic-branch-synced").len(), 1);
    let branch = epic_branch_of(&rig, epic);
    let contains = Command::new("git")
        .args([
            "merge-base",
            "--is-ancestor",
            &commit,
            &format!("refs/heads/{branch}"),
        ])
        .current_dir(rig.dir.path().join("origin.git"))
        .status()
        .unwrap();
    assert!(contains.success(), "the epic branch holds master's commit");
    let base = rig
        .store
        .task_base(rig.task_of(b).unwrap().id)
        .unwrap()
        .unwrap();
    assert_eq!(base.base_branch, branch);
}

#[test]
fn a_sync_conflict_whose_block_is_refused_is_logged_and_lets_another_part_start() {
    let mut rig = integration_world();
    let (epic, part, branch) = outside_done_part(&mut rig, true);
    let free = rig.child(epic, "Free piece", &[]);
    let clone = rig.dir.path().join("scratch");
    let origin = rig.dir.path().join("origin.git").display().to_string();
    git(rig.dir.path(), &["clone", "-q", &origin, "scratch"]);
    git(&clone, &["checkout", "-q", &branch]);
    std::fs::write(clone.join("same.txt"), "epic side").unwrap();
    git(&clone, &["add", "."]);
    git(&clone, &["commit", "-q", "-m", "epic side"]);
    git(&clone, &["push", "-q", "origin", &branch]);
    master_commit(&rig, "same.txt", "master side");
    let db = rusqlite::Connection::open(rig.home.store_path()).unwrap();
    db.execute_batch(&format!(
        "CREATE TRIGGER refuse_block BEFORE UPDATE ON backlog_items WHEN NEW.id = {part} AND NEW.status = 'blocked' \
         BEGIN SELECT RAISE(ABORT, 'refused'); END;"
    ))
    .unwrap();
    rig.pump();
    assert_eq!(rig.status(part), BacklogStatus::Backlog);
    assert_eq!(rig.status(free), BacklogStatus::InProgress);
    let errors = rig.events("epic-runner-error");
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0]["child"], part);
    rig.pump();
    assert_eq!(rig.events("epic-runner-error").len(), 1, "logged once");
    db.execute_batch("DROP TRIGGER refuse_block;").unwrap();
    rig.pump();
    let status = rig.status(part);
    assert_eq!(
        status.block().map(|block| block.reason),
        Some(BlockReason::Decision),
        "the refused block is retried on the next pass: {status:?}"
    );
    assert_eq!(
        rig.events("epic-runner-error").len(),
        1,
        "still logged once"
    );
}

#[test]
fn a_failed_sync_logs_the_epic_error_once_holds_only_the_part_that_needs_it_and_starts_the_others()
{
    let mut rig = integration_world();
    let (epic, part, _) = outside_done_part(&mut rig, true);
    let free = rig.child(epic, "Free piece", &[]);
    master_commit(&rig, "from_master.txt", "master moved");
    let hook = rig.dir.path().join("origin.git/hooks/pre-receive");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(
        &hook,
        "#!/bin/sh
echo rejected >&2
exit 1
",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    rig.pump();
    assert_eq!(
        rig.status(part),
        BacklogStatus::Backlog,
        "held for the next pass"
    );
    assert_eq!(
        rig.status(free),
        BacklogStatus::InProgress,
        "the others start"
    );
    let errors = rig.events("epic-runner-error");
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0]["epic"], epic);
    assert!(errors[0]["child"].is_null(), "{errors:?}");
    assert_eq!(rig.events("epic-branch-synced").len(), 0);
    rig.pump();
    assert_eq!(rig.events("epic-runner-error").len(), 1, "logged once");
    assert_eq!(rig.status(part), BacklogStatus::Backlog);
    std::fs::remove_file(&hook).unwrap();
    rig.pump();
    assert_eq!(
        rig.status(part),
        BacklogStatus::InProgress,
        "retried once it works"
    );
    assert_eq!(rig.events("epic-branch-synced").len(), 1);
}

#[test]
fn the_sync_scratch_worktree_sits_beside_the_main_checkout_and_is_removed() {
    let mut rig = integration_world();
    let (_, part, _) = outside_done_part(&mut rig, true);
    master_commit(&rig, "from_master.txt", "master moved");
    rig.pump();
    assert_eq!(rig.status(part), BacklogStatus::InProgress);
    let listed = out_of(
        &rig.dir.path().join("demo"),
        &["worktree", "list", "--porcelain"],
    );
    assert!(!listed.contains("epic-sync"), "{listed}");
    assert!(!rig.dir.path().join("demo-epic-sync-1").exists());
}

#[test]
fn a_part_whose_outside_dependency_waits_in_an_unmerged_epic_is_skipped_once_until_that_epic_is_done()
 {
    let mut rig = integration_world();
    let other = rig.epic("Other epic");
    let other_part = rig.child(other, "Other piece", &[]);
    rig.store
        .record_epic_branch(other, "demo", "epic-other")
        .unwrap();
    let finish = BacklogMove::new(Target::Done, BacklogActor::User, Actor::User, true);
    rig.store.move_backlog_item(other_part, &finish).unwrap();
    let epic = rig.epic("Sand epic");
    let part = rig.child(epic, "Dependent piece", &[other_part]);
    rig.pump();
    assert_eq!(rig.status(part), BacklogStatus::Backlog);
    let skipped = rig.events("epic-child-skipped");
    assert_eq!(skipped.len(), 1, "{skipped:?}");
    assert_eq!(skipped[0]["item"], part);
    assert_eq!(
        skipped[0]["reason"],
        format!("waits for #{other_part} to reach the default branch")
    );
    rig.pump();
    assert_eq!(rig.events("epic-child-skipped").len(), 1, "logged once");
    rig.store.move_backlog_item(other, &finish).unwrap();
    rig.pump();
    assert_eq!(rig.status(part), BacklogStatus::InProgress);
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
            base: None,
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
            allow_ask: &[],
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
            &self.git_host,
            &request,
            Some(item),
            MoveVia::Spawn,
        )
    }
}

#[test]
fn a_hand_spawn_of_an_epic_child_records_the_epic_branch_and_the_task_base() {
    let mut rig = integration_world();
    let epic = rig.epic("Hand epic");
    let a = rig.child(epic, "A piece", &[]);
    assert!(rig.store.epic_branch(epic).unwrap().is_none());
    let spawned = rig.hand_spawn(a, "hand-a", None).unwrap();
    assert!(spawned.unlinked.is_none(), "{:?}", spawned.unlinked);
    let name = headwork_core::backlog::epic_branch_name(epic, "Hand epic");
    assert_eq!(epic_branch_of(&rig, epic), name);
    assert!(rig.origin_has(&name));
    let base = rig.store.task_base(spawned.task.id).unwrap().unwrap();
    assert_eq!(
        (base.epic, base.base_branch.as_str(), base.dep_item),
        (epic, name.as_str(), None)
    );
    let brief = World::brief_of(&spawned.task);
    assert!(brief.contains("Goal: hand-a"), "{brief}");
    assert!(
        brief.contains(&format!("gh pr create --base {name}")),
        "{brief}"
    );
    assert_eq!(rig.status(a), BacklogStatus::InProgress);
    assert_eq!(spawned.task.epic, None, "a part is no explorer");
}

#[test]
fn a_hand_spawn_of_a_plain_item_or_of_a_child_of_a_legacy_epic_takes_no_base() {
    let mut rig = integration_world();
    let plain = rig.add("Loose", &ItemShape::default());
    let spawned = rig.hand_spawn(plain, "hand-plain", None).unwrap();
    assert!(rig.store.task_base(spawned.task.id).unwrap().is_none());
    assert!(!World::brief_of(&spawned.task).contains("## Branch"));
    let mut legacy = world();
    let epic = legacy.epic("Legacy epic");
    let child = legacy.child(epic, "A piece", &[]);
    let spawned = legacy.hand_spawn(child, "hand-legacy", None).unwrap();
    assert!(legacy.store.epic_branch(epic).unwrap().is_none());
    assert!(legacy.store.task_base(spawned.task.id).unwrap().is_none());
}

#[test]
fn a_hand_spawn_of_a_child_with_an_open_dependency_is_refused_and_starts_early_on_a_code_done_one()
{
    let mut rig = integration_world();
    let epic = rig.epic("Order epic");
    let a = rig.child(epic, "A piece", &[]);
    let b = rig.child(epic, "B piece", &[a]);
    let refusal = rig.hand_spawn(b, "hand-b", None).unwrap_err();
    assert!(
        format!("{refusal:#}").contains("blocked to in_progress"),
        "{refusal:#}"
    );
    assert!(
        rig.store.epic_branch(epic).unwrap().is_none(),
        "nothing was made"
    );
    let first = rig.hand_spawn(a, "hand-a", None).unwrap();
    let refusal = rig.hand_spawn(b, "hand-b", None).unwrap_err();
    assert!(
        format!("{refusal:#}").contains("blocked to in_progress"),
        "a is not in review: {refusal:#}"
    );
    rig.push_branch(first.task.slug().as_str());
    rig.in_review_with_pr(&first.task, 1);
    let early = rig.hand_spawn(b, "hand-b", None).unwrap();
    let base = rig.store.task_base(early.task.id).unwrap().unwrap();
    assert_eq!(base.base_branch, first.task.slug().as_str());
    assert_eq!(base.dep_item, Some(a));
    assert!(World::brief_of(&early.task).contains(&format!("before #{a}'s review ended")));
    assert_eq!(rig.status(b), BacklogStatus::InProgress);
}

#[test]
fn a_hand_spawn_that_fails_removes_the_staged_brief_and_leaves_the_item_unlinked() {
    let mut rig = integration_world();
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
fn a_hand_start_of_the_integration_child_in_main_is_refused_while_a_task_works_on_the_branch() {
    let mut rig = integration_world();
    let epic = rig.epic("Second integrator epic");
    let a = rig.child(epic, "A piece", &[]);
    let first = rig.hand_spawn(a, "hand-a", None).unwrap();
    let integration = rig
        .store
        .epic_branch(epic)
        .unwrap()
        .and_then(|row| row.integration_item)
        .unwrap();
    let refusal = rig
        .hand_spawn_in(integration, "hand-integrate", None, true)
        .unwrap_err();
    let text = format!("{refusal:#}");
    assert!(
        text.contains("integration child")
            && text.contains(&format!("{}-{}", "demo", first.task.slug().as_str())),
        "{text}"
    );
    assert_eq!(rig.task_of(integration), None);
    assert!(
        rig.store
            .find_task("demo-hand-integrate")
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_capped_hand_start_is_refused_before_any_task_is_made() {
    let mut rig = world_with(
        "max_parallel = 1
integration = true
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
fn a_hand_spawn_of_a_part_whose_outside_dependency_is_done_but_unmerged_is_refused_naming_it() {
    let mut rig = integration_world();
    let other = rig.epic("Other epic");
    let other_part = rig.child(other, "Other piece", &[]);
    rig.store
        .record_epic_branch(other, "demo", "epic-other")
        .unwrap();
    let finish = BacklogMove::new(Target::Done, BacklogActor::User, Actor::User, true);
    rig.store.move_backlog_item(other_part, &finish).unwrap();
    let epic = rig.epic("Dependent epic");
    let part = rig.child(epic, "Dependent piece", &[other_part]);
    let refusal = rig.hand_spawn(part, "hand-dep", None).unwrap_err();
    let text = format!("{refusal:#}");
    assert!(
        text.contains(&format!("#{other_part}")) && text.contains("default branch"),
        "{text}"
    );
    assert_eq!(rig.status(part), BacklogStatus::Backlog);
    assert!(rig.store.epic_branch(epic).unwrap().is_none());
    rig.store.move_backlog_item(other, &finish).unwrap();
    assert!(rig.hand_spawn(part, "hand-dep", None).is_ok());
}

#[test]
fn spawn_after_a_task_of_the_same_integration_epic_is_refused_with_a_hint() {
    let mut rig = integration_world();
    let epic = rig.epic("After epic");
    let a = rig.child(epic, "A piece", &[]);
    let c = rig.child(epic, "C piece", &[]);
    let first = rig.hand_spawn(a, "hand-a", None).unwrap();
    let refusal = rig
        .hand_spawn(c, "hand-c", Some(first.task.id))
        .unwrap_err();
    let text = format!("{refusal:#}");
    assert!(
        text.contains("backlog depend") && text.contains(&format!("#{epic}")),
        "{text}"
    );
    assert_eq!(rig.status(c), BacklogStatus::Backlog);
    let loose = rig.add("Loose", &ItemShape::default());
    assert!(
        rig.hand_spawn(loose, "hand-loose", Some(first.task.id))
            .is_ok()
    );
}

#[test]
fn a_hand_spawn_takes_no_base_in_a_done_epic() {
    let mut rig = integration_world();
    let epic = rig.epic("Edge epic");
    let a = rig.child(epic, "A piece", &[]);
    let spawned = rig.hand_spawn(a, "hand-a", None).unwrap();
    assert!(rig.store.task_base(spawned.task.id).unwrap().is_some());
    let mut done = integration_world();
    let epic = done.epic("Done epic");
    let child = done.child(epic, "A piece", &[]);
    let finish = BacklogMove::new(Target::Done, BacklogActor::User, Actor::User, true);
    done.store.move_backlog_item(epic, &finish).unwrap();
    let spawned = done.hand_spawn(child, "hand-late", None).unwrap();
    assert!(done.store.task_base(spawned.task.id).unwrap().is_none());
    assert!(done.store.epic_branch(epic).unwrap().is_none());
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
    assert!(
        rig.store.epic_branch(epic).unwrap().is_none(),
        "stages go to the default branch"
    );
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
fn the_cli_integrates_an_epic_now_and_moves_its_open_children_to_a_follow_up_epic() {
    let mut rig = integration_world();
    let epic = rig.epic("Shipped in parts");
    let a = rig.child(epic, "A piece", &[]);
    let b = rig.child(epic, "B piece", &[a]);
    let refused = cli(&rig, &["backlog", "integrate", &epic.to_string()]);
    assert!(!refused.status.success(), "no branch yet");
    assert!(String::from_utf8_lossy(&refused.stderr).contains("no integration branch"));
    rig.store
        .record_epic_branch(epic, "demo", "epic-1-shipped-in-parts")
        .unwrap();
    let finish = BacklogMove::new(Target::Done, BacklogActor::Headwork, Actor::Tick, true);
    let running = BacklogMove::new(
        Target::InProgress,
        BacklogActor::Headwork,
        Actor::Tick,
        true,
    );
    rig.store.move_backlog_item(a, &running).unwrap();
    rig.store.move_backlog_item(a, &finish).unwrap();
    let out = cli(&rig, &["backlog", "integrate", &epic.to_string(), "--json"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("follow-up epic"), "{text}");
    let moved = rig.store.backlog_item(b).unwrap();
    let follow = rig.store.backlog_item(moved.parent.unwrap()).unwrap();
    assert_ne!(follow.id, epic);
    assert_eq!(follow.kind, ItemKind::Epic);
    assert_eq!(moved.deps, vec![a], "dependencies kept");
    let integration = rig
        .store
        .epic_branch(epic)
        .unwrap()
        .unwrap()
        .integration_item
        .unwrap();
    assert_eq!(
        rig.store.backlog_item(integration).unwrap().draft.text,
        "Integrate epic #".to_owned() + &epic.to_string() + " into master"
    );
}

#[test]
fn the_cli_edits_an_item_into_an_epic_with_parent_and_out_of_it_with_no_parent() {
    let mut rig = integration_world();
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

#[test]
fn the_first_part_start_of_an_integration_epic_adds_its_integration_child_once() {
    let mut rig = integration_world();
    let epic = rig.epic("Early child epic");
    let a = rig.child(epic, "A piece", &[]);
    let b = rig.child(epic, "B piece", &[a]);
    assert!(rig.store.epic_branch(epic).unwrap().is_none());
    rig.pump();
    let row = rig.store.epic_branch(epic).unwrap().unwrap();
    let integration = row.integration_item.unwrap();
    let item = rig.store.backlog_item(integration).unwrap();
    assert_eq!(
        item.draft.text,
        format!("Integrate epic #{epic} into master")
    );
    assert_eq!(item.parent, Some(epic));
    let mut deps = item.deps;
    deps.sort_unstable();
    assert_eq!(deps, vec![a, b]);
    assert!(rig.status(integration).block().is_some());
    assert!(rig.task_of(integration).is_none());
    assert_eq!(rig.store.backlog_plan(integration).unwrap().review, Some(1));
    rig.pump();
    assert_eq!(rig.children(epic).len(), 3, "no second integration child");
    assert_eq!(
        rig.store
            .epic_branch(epic)
            .unwrap()
            .unwrap()
            .integration_item,
        Some(integration)
    );
}

#[test]
fn an_epic_whose_branch_has_no_integration_child_gets_one_at_its_next_part_start() {
    let mut rig = integration_world();
    let epic = rig.epic("In flight epic");
    let a = rig.child(epic, "A piece", &[]);
    let name = headwork_core::backlog::epic_branch_name(epic, "In flight epic");
    rig.push_branch(&name);
    rig.store.record_epic_branch(epic, "demo", &name).unwrap();
    assert!(
        rig.store
            .epic_branch(epic)
            .unwrap()
            .unwrap()
            .integration_item
            .is_none()
    );
    rig.pump();
    let integration = rig
        .store
        .epic_branch(epic)
        .unwrap()
        .unwrap()
        .integration_item
        .unwrap();
    assert_eq!(
        rig.store.backlog_item(integration).unwrap().deps,
        vec![a],
        "it waits for the part that started"
    );
}

fn integration_startable(rig: &mut World) -> (i64, i64, Task) {
    let epic = rig.epic("Rogue epic");
    let only = rig.child(epic, "Only piece", &[]);
    rig.pump();
    let row = rig.store.epic_branch(epic).unwrap().unwrap();
    let integration = row.integration_item.unwrap();
    let plain = rig.add("A plain item", &ItemShape::default());
    let rogue = rig.hand_spawn(plain, "rogue", None).unwrap().task;
    rig.store
        .record_task_base(rogue.id, epic, &row.branch, None)
        .unwrap();
    let task = rig.task_of(only).unwrap();
    rig.merge(&task);
    let pumped = rig.pump();
    assert_eq!(started(&pumped).len(), 1, "the plan complete re-plan");
    let replan = rig.children(epic).last().unwrap().clone();
    let explorer = rig.task_of(replan.id).unwrap();
    let (is_error, text) = rig.worker_tool(&explorer, "plan_finish", &serde_json::json!({}));
    assert!(!is_error, "{text}");
    rig.store.drop_task(explorer.id, Actor::User).unwrap();
    (epic, integration, rogue)
}

#[test]
fn the_runner_skips_the_integration_child_while_another_task_works_on_the_epic_branch() {
    let mut rig = integration_world();
    let (_, integration, rogue) = integration_startable(&mut rig);
    for _ in 0..2 {
        let pumped = rig.pump();
        assert!(started(&pumped).is_empty(), "{pumped:?}");
        assert_eq!(rig.status(integration), BacklogStatus::Backlog);
    }
    let skips: Vec<_> = rig
        .events(headwork::ops::epic::EVENT_CHILD_SKIPPED)
        .into_iter()
        .filter(|data| data["item"] == serde_json::json!(integration))
        .collect();
    assert_eq!(skips.len(), 1, "logged once: {skips:?}");
    let reason = skips[0]["reason"].as_str().unwrap();
    assert!(reason.contains(rogue.slug().as_str()), "{reason}");
    rig.store.drop_task(rogue.id, Actor::User).unwrap();
    let pumped = rig.pump();
    assert_eq!(started(&pumped).len(), 1, "{pumped:?}");
    assert!(rig.task_of(integration).is_some());
}

#[test]
fn a_hand_start_of_the_integration_child_is_refused_while_another_task_works_on_the_epic_branch() {
    let mut rig = integration_world();
    let (_, integration, rogue) = integration_startable(&mut rig);
    let refused = rig
        .hand_spawn(integration, "integrate-by-hand", None)
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("integration child") && refused.contains(rogue.slug().as_str()),
        "{refused}"
    );
    assert_eq!(rig.status(integration), BacklogStatus::Backlog);
    rig.store.drop_task(rogue.id, Actor::User).unwrap();
    let spawned = rig
        .hand_spawn(integration, "integrate-by-hand", None)
        .unwrap();
    assert!(spawned.unlinked.is_none(), "{:?}", spawned.unlinked);
    assert_eq!(rig.status(integration), BacklogStatus::InProgress);
}

fn epic_pr(state: PrState) -> PrInfo {
    PrInfo {
        repo: "acme/demo".to_owned(),
        number: 41,
        url: "https://github.com/acme/demo/pull/41".to_owned(),
        state,
        created_at: None,
        facts: headwork_core::PrFacts::default(),
    }
}

#[test]
fn the_runner_skips_the_integration_child_while_the_host_reports_an_open_pull_request_from_the_epic_branch()
 {
    let mut rig = integration_world();
    let (epic, integration, rogue) = integration_startable(&mut rig);
    rig.store.drop_task(rogue.id, Actor::User).unwrap();
    let branch = rig.store.epic_branch(epic).unwrap().unwrap().branch;
    rig.git_host.set(&branch, epic_pr(PrState::Open));
    let pumped = rig.pump();
    assert!(started(&pumped).is_empty(), "{pumped:?}");
    assert_eq!(rig.status(integration), BacklogStatus::Backlog);
    let skips = rig
        .events(headwork::ops::epic::EVENT_CHILD_SKIPPED)
        .into_iter()
        .filter(|data| data["item"] == serde_json::json!(integration))
        .collect::<Vec<_>>();
    assert_eq!(skips.len(), 1, "{skips:?}");
    let reason = skips[0]["reason"].as_str().unwrap();
    assert!(reason.contains("pull/41"), "{reason}");
    rig.git_host.set(&branch, epic_pr(PrState::Closed));
    let pumped = rig.pump();
    assert_eq!(started(&pumped).len(), 1, "{pumped:?}");
    assert!(rig.task_of(integration).is_some());
}

#[test]
fn a_hand_start_of_the_integration_child_is_refused_while_the_host_reports_an_open_pull_request_from_the_epic_branch()
 {
    let mut rig = integration_world();
    let (epic, integration, rogue) = integration_startable(&mut rig);
    rig.store.drop_task(rogue.id, Actor::User).unwrap();
    let branch = rig.store.epic_branch(epic).unwrap().unwrap().branch;
    rig.git_host.set(&branch, epic_pr(PrState::Open));
    let refused = rig
        .hand_spawn(integration, "integrate-by-hand", None)
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("integration child") && refused.contains("pull/41"),
        "{refused}"
    );
    assert_eq!(rig.status(integration), BacklogStatus::Backlog);
    rig.git_host.set(&branch, epic_pr(PrState::Closed));
    let spawned = rig
        .hand_spawn(integration, "integrate-by-hand", None)
        .unwrap();
    assert!(spawned.unlinked.is_none(), "{:?}", spawned.unlinked);
    assert_eq!(rig.status(integration), BacklogStatus::InProgress);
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
fn a_child_of_another_project_in_an_integration_epic_runs_outside_the_epic_branch() {
    let mut rig = cross_world("max_parallel = 3\nintegration = true\n", "");
    let epic = rig.epic("Branch epic");
    let away = rig.child(epic, "Other piece", &[]);
    rig.move_to(away, "other");
    let pumped = rig.pump();
    assert_eq!(started(&pumped).len(), 1, "{pumped:?}");
    assert!(
        rig.store.epic_branch(epic).unwrap().is_none(),
        "no part of the epic's own project started, so no branch"
    );
    let task = rig.task_of(away).unwrap();
    assert_eq!(task.project().as_str(), "other");
    assert!(rig.store.task_base(task.id).unwrap().is_none());
    assert!(!World::brief_of(&task).contains("## Branch"));
}

#[test]
fn an_integration_epic_gives_its_own_part_the_branch_and_its_foreign_child_none_in_one_batch() {
    let mut rig = cross_world("max_parallel = 3\nintegration = true\n", "");
    let epic = rig.epic("Mixed epic");
    let own = rig.child(epic, "Own piece", &[]);
    let away = rig.child(epic, "Other piece", &[]);
    rig.move_to(away, "other");
    let pumped = rig.pump();
    assert_eq!(started(&pumped).len(), 2, "{pumped:?}");
    let name = epic_branch_of(&rig, epic);
    let own_task = rig.task_of(own).unwrap();
    assert_eq!(
        rig.store
            .task_base(own_task.id)
            .unwrap()
            .unwrap()
            .base_branch,
        name
    );
    assert!(World::brief_of(&own_task).contains("## Branch"));
    let away_task = rig.task_of(away).unwrap();
    assert!(rig.store.task_base(away_task.id).unwrap().is_none());
    assert!(!World::brief_of(&away_task).contains("## Branch"));
    assert_eq!(rig.events("epic-branch-synced").len(), 0, "no sync");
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
    assert!(
        !rig.store.epic_integration(epic).unwrap(),
        "plain by default"
    );
    assert!(
        rig.store.epic_branch(epic).unwrap().is_none(),
        "no epic branch"
    );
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
        assert!(
            rig.store.task_base(task.id).unwrap().is_none(),
            "no task_bases row: it starts from the default branch"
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
fn the_cli_opts_an_epic_into_an_integration_branch_until_its_first_part_starts() {
    let mut rig = world();
    let epic = rig.add(
        "Opt-in epic",
        &ItemShape {
            kind: Some(ItemKind::Epic),
            ..ItemShape::default()
        },
    );
    let id = epic.to_string();
    let on = cli(&rig, &["backlog", "edit", &id, "--integration", "on"]);
    assert!(
        on.status.success(),
        "{}",
        String::from_utf8_lossy(&on.stderr)
    );
    rig.store = rig.home.open_store().unwrap();
    assert!(rig.store.epic_integration(epic).unwrap());
    let shown = cli(&rig, &["backlog", "show", &id]);
    assert!(
        String::from_utf8_lossy(&shown.stdout).contains("integration branch"),
        "{}",
        String::from_utf8_lossy(&shown.stdout)
    );
    let off = cli(&rig, &["backlog", "edit", &id, "--integration", "off"]);
    assert!(off.status.success());
    rig.store = rig.home.open_store().unwrap();
    assert!(!rig.store.epic_integration(epic).unwrap());
    let item = rig.add("A plain item", &ItemShape::default());
    let refused = cli(
        &rig,
        &["backlog", "edit", &item.to_string(), "--integration", "on"],
    );
    assert!(
        !refused.status.success(),
        "an item has no integration branch"
    );
    assert!(String::from_utf8_lossy(&refused.stderr).contains("not an epic"));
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
