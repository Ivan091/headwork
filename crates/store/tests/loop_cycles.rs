//! The cycles of an improvement loop: what a start and an end write, and each stop on the facts the store reads itself.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogOwner, BlockReason, ItemStatus, LoopSpec, MoveVia, Target,
    TaskHolds,
};
use headwork_core::lifecycle::{CleanupFacts, Trigger, WorktreeEnd};
use headwork_core::loop_cycle::{CycleOutcome, EndRefusal, LoopStop, StartRefusal};
use headwork_core::quiet::LoopTurn;
use headwork_core::{
    Actor, CloseMode, Config, LoopConfig, MachineMode, MergeMode, PermissionMode, ProjectName,
    PullState, Slug, TaskRequest, TaskShape,
};
use headwork_store::{
    BacklogMove, Continued, CycleEnd, CycleStart, EVENT_LOOP_CONTINUED, EVENT_LOOP_CYCLE,
    EVENT_LOOP_CYCLE_REFUSED, EVENT_LOOP_PR_CLOSED, EventFilter, ItemPlan, ItemShape, LoopCycle,
    NewTask, PrSeen, Settled, StandingStop, StartOutcome, StopBlock, Store, StoreError, TaskId,
};

const LIMITS: LoopConfig = LoopConfig {
    max_cycles_per_day: 12,
    max_failed: 3,
    plateau: 2,
    ask_paths: Vec::new(),
};

struct World {
    config: Config,
    store: Store,
    task: TaskId,
    item: i64,
}

fn world(max_cycles: Option<u32>, metric: Option<&str>) -> World {
    world_in(Store::open_in_memory().unwrap(), max_cycles, metric)
}

fn world_in(mut store: Store, max_cycles: Option<u32>, metric: Option<&str>) -> World {
    let config = Config::parse_tuned(
        "[machine]\n\n[project.me-sim]\nmain = \"S:/demo\"\nworktree_new = \"builtin\"\nworktree_remove = \"builtin\"\n\
         worktree_path = \"{main}-{slug}\"\ndeliver = \"pr\"\nmerge = \"deliver\"\nallowed_repos = [\"acme/demo\"]\n",
        "test",
    )
    .unwrap();
    store.sync_projects(&config).unwrap();
    let spec = LoopSpec::new("fewer spawns", max_cycles, metric.map(str::to_owned)).unwrap();
    let shape = ItemShape {
        plan: ItemPlan {
            loop_spec: Some(Box::new(spec.clone())),
            ..ItemPlan::default()
        },
        ..ItemShape::default()
    };
    let task = new_task(&mut store, &config, "loop", TaskShape::Lead, Some(spec));
    let draft = BacklogDraft {
        owner: BacklogOwner::Agent,
        ..BacklogDraft::from_line("me-sim", "Improve")
    };
    let item = store
        .add_backlog_item_shaped(&draft, Actor::User, BacklogActor::User, None, &shape)
        .unwrap()
        .id;
    link(&mut store, item, task);
    World {
        config,
        store,
        task,
        item,
    }
}

fn link(store: &mut Store, item: i64, task: TaskId) {
    let request = BacklogMove {
        link: Some(task),
        ..BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
            .with_via(MoveVia::Spawn)
    };
    store.move_backlog_item(item, &request).unwrap();
}

fn new_task(
    store: &mut Store,
    config: &Config,
    slug: &str,
    shape: TaskShape<TaskId>,
    loop_spec: Option<LoopSpec>,
) -> TaskId {
    let new = NewTask {
        loop_spec,
        request: TaskRequest {
            project: ProjectName::new("me-sim").unwrap(),
            slug: Slug::new(slug).unwrap(),
            kind: "code".to_owned(),
            model: None,
            effort: None,
            in_main: false,
            keep: false,
            close: CloseMode::Confirm,
            review: None,
            decision: None,
            merge: MergeMode::Ask,
        },
        brief_path: "brief.md".to_owned(),
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        shape,
        holds: TaskHolds::default(),
    };
    store.create_task(config, &new, Actor::User).unwrap().id
}

impl World {
    fn start_with(&mut self, limits: &LoopConfig) -> StartOutcome {
        let start = CycleStart {
            task: self.task,
            session: None,
            pick: "cache the build",
            why: "it is slow",
            skipped: Some("rewrite it"),
        };
        self.store
            .start_loop_cycle(&start, limits, Actor::Worker)
            .unwrap()
    }

    fn start(&mut self) -> LoopCycle {
        match self.start_with(&LIMITS) {
            StartOutcome::Started(cycle) => *cycle,
            other @ (StartOutcome::Refused(_) | StartOutcome::Stopped { .. }) => {
                unreachable!("not started: {other:?}")
            }
        }
    }

    fn refusal(&mut self) -> StartRefusal {
        match self.start_with(&LIMITS) {
            StartOutcome::Refused(refusal) => refusal,
            other @ (StartOutcome::Started(_) | StartOutcome::Stopped { .. }) => {
                unreachable!("not refused: {other:?}")
            }
        }
    }

    fn stopped(&mut self) -> (LoopStop, StopBlock) {
        match self.start_with(&LIMITS) {
            StartOutcome::Stopped { stop, block, .. } => (stop, block),
            other @ (StartOutcome::Started(_) | StartOutcome::Refused(_)) => {
                unreachable!("not stopped: {other:?}")
            }
        }
    }

    fn end(
        &mut self,
        outcome: CycleOutcome,
        pr: Option<&str>,
        metric: Option<f64>,
    ) -> Result<LoopCycle, StoreError> {
        let end = CycleEnd {
            task: self.task,
            session: None,
            outcome,
            pr,
            pr_state: pr.map(|_| PullState::Merged),
            metric,
        };
        self.store.end_loop_cycle(&end, Actor::Worker)
    }

    fn fail(&mut self, times: u32) {
        for _ in 0..times {
            self.start();
            self.end(CycleOutcome::Failed, None, None).unwrap();
        }
    }

    fn see(&mut self, task: TaskId, number: i64, state: &str) -> String {
        let url = format!("https://github.com/acme/demo/pull/{number}");
        let pr = PrSeen {
            repo: "acme/demo",
            number,
            url: &url,
            state,
        };
        self.store.record_pr(task, &pr, Actor::Tick).unwrap();
        url
    }

    fn pr_id(&self, url: &str) -> i64 {
        let polled = self.store.prs_to_poll(30).unwrap();
        polled.iter().find(|pr| pr.url == url).unwrap().pr_id
    }

    fn block(&self) -> Option<(BlockReason, String)> {
        let status = self.store.backlog_item(self.item).unwrap().draft.status;
        status
            .block()
            .map(|block| (block.reason, block.note.clone().unwrap_or_default()))
    }

    fn respawn(&mut self) -> TaskId {
        self.respawn_with(LoopSpec::new("fewer spawns", None, None).unwrap())
    }

    fn respawn_with(&mut self, spec: LoopSpec) -> TaskId {
        let first = self.task;
        self.store.drop_task(first, Actor::User).unwrap();
        let slug = format!("loop-after-{}", first.0);
        self.task = new_task(
            &mut self.store,
            &self.config,
            &slug,
            TaskShape::Lead,
            Some(spec),
        );
        let status = self.store.backlog_item(self.item).unwrap().draft.status;
        if status.kind() == ItemStatus::Done {
            let reopen = BacklogMove::new(Target::Backlog, BacklogActor::User, Actor::User, true);
            self.store.move_backlog_item(self.item, &reopen).unwrap();
        }
        link(&mut self.store, self.item, self.task);
        first
    }

    fn events(&self, kind: &str) -> Vec<serde_json::Value> {
        self.store
            .events(EventFilter {
                task: Some(self.task),
                limit: 200,
            })
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == kind)
            .map(|event| event.data)
            .collect()
    }
}

#[test]
fn a_cycle_is_a_row_two_events_and_one_ticket_output() {
    let mut w = world(None, None);
    let started = w.start();
    assert_eq!(
        (started.n, started.item_id, started.outcome),
        (1, w.item, None)
    );
    let outputs = w.store.item_outputs(w.item).unwrap();
    let [output] = outputs.current.as_slice() else {
        unreachable!("one output: {outputs:?}");
    };
    assert_eq!(output.kind, "decision");
    assert_eq!(output.title, "Cycle 1: cache the build");
    assert_eq!(
        output.body,
        "Cycle 1: cache the build because it is slow, skipped rewrite it; outcome open"
    );
    let url = w.see(w.task, 7, "merged");
    w.end(CycleOutcome::Merged, Some(&url), None).unwrap();
    let outputs = w.store.item_outputs(w.item).unwrap();
    assert_eq!(outputs.current.len(), 1, "the end replaces the start");
    let body = outputs.current.first().unwrap().body.clone();
    assert!(body.ends_with(&format!("; outcome merged {url}")), "{body}");
    let stored = w.store.loop_cycles(w.item).unwrap();
    let [cycle] = stored.as_slice() else {
        unreachable!("one row: {stored:?}");
    };
    assert_eq!(cycle.outcome, Some(CycleOutcome::Merged));
    assert_eq!(cycle.pr_url.as_deref(), Some(url.as_str()));
    assert!(cycle.ended_at.is_some(), "ended");
    let mut steps: Vec<String> = w
        .events(EVENT_LOOP_CYCLE)
        .iter()
        .map(|data| data["step"].as_str().unwrap().to_owned())
        .collect();
    steps.sort();
    assert_eq!(steps, ["end", "start"]);
    assert_eq!(w.start().n, 2, "the next cycle");
}

#[test]
fn a_start_is_refused_on_what_the_store_holds_and_writes_only_the_refusal() {
    let mut w = world(Some(4), None);
    w.start();
    assert_eq!(w.refusal(), StartRefusal::CycleOpen(1));
    w.end(CycleOutcome::Failed, None, None).unwrap();

    let url = w.see(w.task, 7, "open");
    assert_eq!(w.refusal(), StartRefusal::OpenPr(url));
    w.see(w.task, 7, "closed");

    w.store.pause_dispatch(None, Actor::User).unwrap();
    assert_eq!(w.refusal(), StartRefusal::DispatchPaused);
    w.store.resume_dispatch(Actor::User).unwrap();

    for mode in [
        MachineMode::Parking,
        MachineMode::Parked,
        MachineMode::Resuming,
    ] {
        w.store.set_machine_mode(mode, Actor::User).unwrap();
        assert_eq!(w.refusal(), StartRefusal::Machine(mode));
    }
    w.store
        .set_machine_mode(MachineMode::Normal, Actor::User)
        .unwrap();

    let daily = LoopConfig {
        max_cycles_per_day: 1,
        ..LIMITS
    };
    assert_eq!(
        w.start_with(&daily),
        StartOutcome::Refused(StartRefusal::DailyCap(1))
    );

    w.store.clear_task_keep(w.task, "tab", Actor::User).unwrap();
    assert_eq!(w.refusal(), StartRefusal::Released);
    assert_eq!(w.store.loop_cycles(w.item).unwrap().len(), 1, "no new row");
    assert_eq!(w.block(), None, "none of these blocks the item");
    assert_eq!(w.events(EVENT_LOOP_CYCLE_REFUSED).len(), 8, "each logged");
}

#[test]
fn a_loop_ends_at_its_cycle_limit() {
    let mut w = world(Some(2), None);
    w.fail(2);
    assert_eq!(w.refusal(), StartRefusal::MaxCycles(2));
}

#[test]
fn only_the_cycles_of_the_last_day_count_against_the_cap() {
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    let mut w = world_in(Store::open(&path).unwrap(), None, None);
    let daily = LoopConfig {
        max_cycles_per_day: 2,
        max_failed: 0,
        ..LIMITS
    };
    let capped = StartOutcome::Refused(StartRefusal::DailyCap(2));
    let backdate = |hours: &str| {
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute(
                "UPDATE loop_cycles SET started_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', ?1) WHERE n = 1",
                [hours],
            )
            .unwrap()
    };
    w.fail(2);
    assert_eq!(w.start_with(&daily), capped);
    assert_eq!(backdate("-23 hours"), 1);
    assert_eq!(w.start_with(&daily), capped, "23 hours ago counts");
    assert_eq!(backdate("-25 hours"), 1);
    assert!(
        matches!(w.start_with(&daily), StartOutcome::Started(_)),
        "25 hours ago does not"
    );
    drop(w);
}

#[test]
fn a_part_with_an_open_pull_request_holds_the_loop() {
    let mut w = world(None, None);
    let part = new_task(
        &mut w.store,
        &w.config,
        "loop-part",
        TaskShape::Part { parent: w.task },
        None,
    );
    w.see(part, 7, "open");
    assert!(matches!(w.refusal(), StartRefusal::OpenPr(_)), "the part's");
    assert_eq!(w.store.loop_tasks_with_prs(w.task).unwrap(), [part]);
    w.see(part, 7, "merged");
    assert_eq!(w.start().n, 1, "merged");
}

#[test]
fn a_loop_started_again_on_the_item_keeps_its_cycles() {
    let mut w = world(None, None);
    w.fail(2);
    w.start();
    let first = w.respawn();
    assert_eq!(w.refusal(), StartRefusal::CycleOpen(3), "the lost task's");
    w.end(CycleOutcome::Abandoned, None, None).unwrap();
    let daily = LoopConfig {
        max_cycles_per_day: 3,
        max_failed: 0,
        ..LIMITS
    };
    assert_eq!(
        w.start_with(&daily),
        StartOutcome::Refused(StartRefusal::DailyCap(3)),
        "the day's cap"
    );
    assert_eq!(w.stopped().0.n, 3, "the streak");
    w.store.continue_loop(w.item, Actor::User).unwrap();
    assert!(
        w.store.loop_tasks_with_prs(w.task).unwrap().is_empty(),
        "a dropped task with no open pull request is not asked about"
    );
    w.see(first, 7, "open");
    assert_eq!(w.store.loop_tasks_with_prs(w.task).unwrap(), [first]);
    assert!(
        matches!(w.refusal(), StartRefusal::OpenPr(_)),
        "the first's"
    );
    w.see(first, 7, "merged");
    assert_eq!(w.start().n, 4, "numbered on");
}

fn spec_of(goal: &str, max_cycles: u32, metric: Option<&str>) -> LoopSpec {
    LoopSpec::new(goal, Some(max_cycles), metric.map(str::to_owned)).unwrap()
}

impl World {
    fn merge(&mut self, number: i64, metric: f64) -> u32 {
        let n = self.start().n;
        let url = self.see(self.task, number, "merged");
        self.end(CycleOutcome::Merged, Some(&url), Some(metric))
            .unwrap();
        n
    }
}

#[test]
fn a_replaced_loop_has_its_own_limit_stops_and_best_metric() {
    let mut w = world(Some(5), Some("bash count.sh"));
    assert_eq!(w.merge(1, 1.0), 1);
    w.fail(2);
    w.stopped();
    let unblock = BacklogMove::new(Target::Unblock, BacklogActor::User, Actor::User, true);
    w.store.move_backlog_item(w.item, &unblock).unwrap();
    w.respawn_with(spec_of("smaller binary", 3, Some("bash size.sh")));
    assert_eq!(w.store.standing_loop_stop(w.task).unwrap(), None);
    assert_eq!(
        w.store.loop_turn(w.task, &LIMITS).unwrap(),
        Some(LoopTurn::Next)
    );
    for (number, metric, n) in [(2, 9.0, 4), (3, 8.0, 5), (4, 7.0, 6)] {
        assert_eq!(w.merge(number, metric), n, "numbered on");
    }
    assert_eq!(w.refusal(), StartRefusal::MaxCycles(3));
}

#[test]
fn the_same_loop_with_a_higher_limit_counts_on() {
    let mut w = world(Some(2), None);
    w.fail(2);
    assert_eq!(w.refusal(), StartRefusal::MaxCycles(2));
    w.respawn_with(spec_of("fewer spawns", 3, None));
    w.fail(1);
    assert_eq!(w.refusal(), StartRefusal::MaxCycles(3));
}

#[test]
fn another_goal_at_a_stop_keeps_the_count_across_tasks() {
    let mut w = world(Some(4), Some("bash count.sh"));
    w.fail(1);
    let first = w.task;
    w.respawn_with(spec_of("fewer spawns", 4, Some("bash count.sh")));
    w.fail(1);
    w.stopped();
    w.store
        .continue_loop_with_goal(w.task, "smaller binary", Actor::User)
        .unwrap();
    let earlier = w.store.task(first).unwrap().loop_spec;
    assert_eq!(earlier, Some(spec_of("smaller binary", 4, None)));
    w.respawn_with(spec_of("smaller binary", 4, None));
    assert_eq!(w.start().n, 3);
    w.end(CycleOutcome::Failed, None, None).unwrap();
    w.fail(1);
    assert_eq!(w.refusal(), StartRefusal::MaxCycles(4));
}

#[test]
fn a_stop_is_recorded_blocks_the_item_and_stands_whatever_the_limits_become() {
    let mut w = world(None, None);
    assert_eq!(
        w.store.continue_loop(w.item, Actor::User).unwrap(),
        Continued::default(),
        "nothing to clear"
    );
    w.fail(3);
    assert_eq!(w.store.standing_loop_stop(w.task).unwrap(), None);
    let (stop, block) = w.stopped();
    assert_eq!(block, StopBlock::Blocked);
    assert_eq!(w.block(), Some((BlockReason::Decision, stop.note.clone())));
    let standing = StandingStop {
        item: w.item,
        stop: stop.clone(),
        goal_wanted: false,
    };
    assert_eq!(w.store.standing_loop_stop(w.task).unwrap(), Some(standing));
    let raised = LoopConfig {
        max_failed: 9,
        ..LIMITS
    };
    assert!(
        matches!(w.start_with(&raised), StartOutcome::Stopped { stop: now, .. } if now == stop),
        "still stopped"
    );
    let done = w.store.continue_loop(w.item, Actor::User).unwrap();
    assert!(done.cleared && done.unblocked, "{done:?}");
    assert_eq!(w.block(), None);
    assert_eq!(w.events(EVENT_LOOP_CONTINUED).len(), 1, "logged");
    let question = stop.question(w.item);
    assert!(
        w.store.asks_a_loop_stop(w.task, &question).unwrap(),
        "an answered stop is still known"
    );
    assert_eq!(w.start().n, 4, "goes on");
}

#[test]
fn a_block_of_something_else_stays_and_is_not_the_stops() {
    let mut w = world(None, None);
    w.fail(3);
    let target = Target::Blocked {
        reason: BlockReason::Decision,
        note: Some("which colour?".to_owned()),
    };
    let request = BacklogMove::new(target, BacklogActor::User, Actor::User, true);
    w.store.move_backlog_item(w.item, &request).unwrap();
    let (_, block) = w.stopped();
    assert_eq!(block, StopBlock::Other(BlockReason::Decision));
    assert!(
        !w.store.answer_loop_by_unblock(w.item, Actor::User).unwrap(),
        "not the loop's"
    );
    assert!(
        w.store.standing_loop_stop(w.task).unwrap().is_some(),
        "the stop stands"
    );
    let done = w.store.continue_loop(w.item, Actor::User).unwrap();
    assert!(done.cleared && !done.unblocked, "{done:?}");
    assert!(
        matches!(w.block(), Some((_, note)) if note == "which colour?"),
        "kept"
    );
}

#[test]
fn another_goal_takes_the_old_metric_with_it() {
    let mut w = world(Some(9), Some("bash count.sh"));
    w.fail(2);
    w.stopped();
    assert!(
        w.store.want_loop_goal(w.task, Actor::User).unwrap(),
        "wanted"
    );
    let blank = w.store.continue_loop_with_goal(w.task, " ", Actor::User);
    assert!(
        matches!(blank, Err(StoreError::BadLoopSpec(_))),
        "{blank:?}"
    );
    assert!(w.block().is_some(), "a refused goal changes nothing");
    let done = w
        .store
        .continue_loop_with_goal(w.task, "smaller binary", Actor::User)
        .unwrap();
    assert!(done.cleared && done.unblocked, "{done:?}");
    let expected = LoopSpec::new("smaller binary", Some(9), None).unwrap();
    let task = w.store.task(w.task).unwrap();
    let item = w.store.backlog_item(w.item).unwrap();
    assert_eq!(task.loop_spec.as_ref(), Some(&expected), "the task");
    assert_eq!(item.loop_spec.as_ref(), Some(&expected), "the item");
    let last = w.store.loop_cycles(w.item).unwrap().pop().unwrap();
    assert_eq!(last.new_goal.as_deref(), Some("smaller binary"));
}

#[test]
fn a_release_takes_the_stops_block_off_the_item() {
    let mut w = world(None, None);
    w.fail(3);
    w.stopped();
    assert!(
        w.store.clear_task_keep(w.task, "tab", Actor::User).unwrap(),
        "was kept"
    );
    assert!(!w.store.task(w.task).unwrap().keep, "released");
    assert_eq!(w.block(), None, "for `done` to finish");
    assert_eq!(w.refusal(), StartRefusal::Released);
}

#[test]
fn lost_pull_requests_are_known_by_their_rows_and_closed_together() {
    let mut w = world(None, None);
    let urls = vec![w.see(w.task, 7, "open"), w.see(w.task, 8, "open")];
    let held = w
        .store
        .hold_loop_on_lost_prs(w.task, &urls, Actor::Worker)
        .unwrap();
    assert_eq!(held.block, StopBlock::Blocked);
    assert!(
        w.store.asks_about_lost_prs(w.task, &held.question).unwrap(),
        "stored with the rows"
    );
    let done = w
        .store
        .answer_lost_prs(w.task, &held.question, None, Actor::User)
        .unwrap();
    assert!(done.cleared && done.unblocked, "{done:?}");
    let rows = w.store.recorded_prs(w.task).unwrap();
    assert!(
        rows.iter()
            .all(|row| row.written_off && row.state == "closed"),
        "{rows:?}"
    );
    let [event] = w.events(EVENT_LOOP_PR_CLOSED).try_into().unwrap();
    assert_eq!(event["urls"], serde_json::json!(urls));
    assert_eq!(w.start().n, 1, "goes on");
}

#[test]
fn a_block_of_the_loop_goes_when_its_task_closes_so_the_item_finishes() {
    for partial in [false, true] {
        let mut w = world(None, None);
        w.store.start_task(w.task, Actor::User).unwrap();
        w.store.clear_task_keep(w.task, "tab", Actor::User).unwrap();
        let url = w.see(w.task, 7, "open");
        w.store
            .hold_loop_on_lost_prs(w.task, &[url], Actor::Worker)
            .unwrap();
        assert!(w.block().is_some(), "a failed `done` asked");
        w.see(w.task, 7, "merged");
        w.store
            .record_report(w.task, "s", "done", "finished", &[], None)
            .unwrap();
        w.store
            .transition(w.task, &Trigger::ForceClose, Actor::User)
            .unwrap();
        assert_eq!(w.block(), None, "lifted as the close begins");
        if partial {
            let task = w.store.task(w.task).unwrap();
            w.store
                .record_partial_outcome(&task, "s", Some("half"), Actor::Worker)
                .unwrap();
        }
        let cleaned = Trigger::Cleaned(CleanupFacts {
            pane_gone: true,
            processes_gone: true,
            worktree: WorktreeEnd::Removed,
        });
        w.store.transition(w.task, &cleaned, Actor::Tick).unwrap();
        let status = w.store.backlog_item(w.item).unwrap().draft.status.kind();
        let reason = w.block().map(|(reason, _)| reason);
        if partial {
            assert_eq!(reason, Some(BlockReason::Partial), "as the worker said");
        } else {
            assert_eq!((status, reason), (ItemStatus::Done, None), "finished");
        }
    }
}

#[test]
fn what_the_host_says_ends_a_write_off() {
    let mut w = world(None, None);
    let url = w.see(w.task, 7, "open");
    let held = w
        .store
        .hold_loop_on_lost_prs(w.task, std::slice::from_ref(&url), Actor::Worker)
        .unwrap();
    w.store
        .answer_lost_prs(w.task, &held.question, None, Actor::User)
        .unwrap();
    let first = w.respawn();
    assert_eq!(
        w.store.loop_tasks_with_prs(w.task).unwrap(),
        [first],
        "a written-off one is still asked about"
    );
    let settle = |w: &mut World, state: &str| {
        let host = Settled {
            state,
            merged_at: None,
            closed_at: None,
        };
        let id = w.pr_id(&url);
        w.store.settle_pr(id, first, &host, Actor::Tick).unwrap()
    };
    assert!(settle(&mut w, "closed"), "the same state, now the host's");
    let rows = w.store.recorded_prs(first).unwrap();
    assert!(
        rows.iter().all(|row| !row.written_off && !row.lost),
        "{rows:?}"
    );
    assert!(settle(&mut w, "open"), "open again");
    assert!(matches!(w.refusal(), StartRefusal::OpenPr(_)), "it holds");
}

#[test]
fn a_metric_that_does_not_fall_stops_a_measured_loop() {
    let mut w = world(None, Some("bash count.sh"));
    for (number, value) in [(1, 9.0), (2, 8.0), (3, 8.0), (4, 11.0)] {
        w.start();
        let url = w.see(w.task, number, "merged");
        w.end(CycleOutcome::Merged, Some(&url), Some(value))
            .unwrap();
    }
    let (stop, block) = w.stopped();
    assert_eq!(block, StopBlock::Blocked);
    assert!(stop.reason.contains("best 8,"), "{stop:?}");
}

#[test]
fn an_end_reads_the_open_cycle_the_loops_pull_requests_and_the_used_ones() {
    let mut w = world(None, None);
    let refused = |result: Result<LoopCycle, StoreError>| match result {
        Err(StoreError::LoopEnd(refusal)) => refusal,
        other => unreachable!("not a refused end: {other:?}"),
    };
    assert_eq!(
        refused(w.end(CycleOutcome::Failed, None, None)),
        EndRefusal::NoneOpen
    );
    w.start();
    let url = "https://github.com/acme/demo/pull/7";
    assert_eq!(
        refused(w.end(CycleOutcome::Merged, Some(url), None)),
        EndRefusal::NotOfLoop(url.to_owned())
    );
    w.see(w.task, 7, "merged");
    w.end(CycleOutcome::Merged, Some(url), None).unwrap();
    w.start();
    for spelling in [url, "https://github.com/Acme/demo/pull/7/"] {
        assert_eq!(
            refused(w.end(CycleOutcome::Merged, Some(spelling), None)),
            EndRefusal::PrUsed {
                url: spelling.to_owned(),
                n: 1
            }
        );
    }
    w.end(CycleOutcome::Abandoned, None, None).unwrap();
}

#[test]
fn a_task_without_a_loop_or_an_item_has_no_cycles() {
    let mut w = world(None, None);
    let plain = new_task(&mut w.store, &w.config, "plain", TaskShape::Lead, None);
    let spec = LoopSpec::new("alone", None, None).unwrap();
    let alone = new_task(
        &mut w.store,
        &w.config,
        "alone",
        TaskShape::Lead,
        Some(spec),
    );
    for task in [plain, alone] {
        let item = w.store.loop_item(task);
        assert!(matches!(item, Err(StoreError::NotALoop(_))), "{item:?}");
    }
}

#[test]
fn the_loop_turn_says_whether_the_next_cycle_may_start() {
    let mut w = world(None, None);
    let turn = |w: &World| w.store.loop_turn(w.task, &LIMITS).unwrap();
    assert_eq!(turn(&w), Some(LoopTurn::Next));
    w.start();
    assert_eq!(turn(&w), Some(LoopTurn::Open(1)));
    w.end(CycleOutcome::Failed, None, None).unwrap();
    w.store.pause_dispatch(None, Actor::User).unwrap();
    assert_eq!(turn(&w), Some(LoopTurn::Held), "paused");
    w.store.resume_dispatch(Actor::User).unwrap();
    w.fail(2);
    assert_eq!(turn(&w), Some(LoopTurn::Next), "a stop no start recorded");
    w.stopped();
    assert_eq!(turn(&w), Some(LoopTurn::Held), "a recorded stop");
}

#[test]
fn a_block_of_somebody_elses_holds_the_loop_turn() {
    let mut w = world(None, None);
    let target = Target::Blocked {
        reason: BlockReason::Event,
        note: Some("the release".to_owned()),
    };
    let block = BacklogMove::new(target, BacklogActor::User, Actor::User, true);
    w.store.move_backlog_item(w.item, &block).unwrap();
    let turn = |w: &World| w.store.loop_turn(w.task, &LIMITS).unwrap();
    assert_eq!(turn(&w), Some(LoopTurn::Held), "no cycle open");
    w.start();
    assert_eq!(turn(&w), Some(LoopTurn::Held), "a cycle open");
}

#[test]
fn a_recorded_stop_holds_the_loop_turn_on_an_unblocked_item_too() {
    let mut w = world(None, None);
    w.fail(3);
    w.stopped();
    let unblock = BacklogMove::new(Target::Unblock, BacklogActor::User, Actor::User, true);
    w.store.move_backlog_item(w.item, &unblock).unwrap();
    assert_eq!(w.block(), None, "unblocked");
    assert_eq!(
        w.store.loop_turn(w.task, &LIMITS).unwrap(),
        Some(LoopTurn::Held)
    );
}

#[test]
fn a_task_that_is_not_a_kept_loop_has_no_loop_turn() {
    let mut w = world(None, None);
    let other = new_task(&mut w.store, &w.config, "plain", TaskShape::Lead, None);
    assert_eq!(w.store.loop_turn(other, &LIMITS).unwrap(), None, "no loop");
    w.store.clear_task_keep(w.task, "tab", Actor::User).unwrap();
    assert_eq!(
        w.store.loop_turn(w.task, &LIMITS).unwrap(),
        None,
        "released"
    );
}

#[test]
fn the_board_the_digest_and_the_numbers_read_a_loops_cycles() {
    let mut w = world(None, None);
    let row = |w: &World| {
        let board = w.store.board(false).unwrap();
        let entry = board.tasks.iter().find(|entry| entry.task.id == w.task);
        entry.unwrap().loop_row.clone().unwrap()
    };
    assert_eq!((row(&w).cycle, row(&w).pick), (0, None));
    assert!(w.store.digest_loops().unwrap().is_empty(), "no cycle");

    w.fail(1);
    w.start();
    let url = w.see(w.task, 7, "open");
    let open = row(&w);
    assert_eq!(open.cycle, 2);
    assert_eq!(open.pick.as_deref(), Some("cache the build"));
    assert_eq!(open.open_pr.as_deref(), Some(url.as_str()));

    w.see(w.task, 7, "merged");
    w.end(CycleOutcome::Merged, Some(&url), None).unwrap();
    assert_eq!(row(&w).open_pr, None);
    let facts = w.store.digest_loops().unwrap();
    let [fact] = facts.as_slice() else {
        unreachable!("one loop: {facts:?}");
    };
    assert_eq!(
        (fact.item, fact.cycles, fact.merged, fact.failed),
        (w.item, 2, 1, 1)
    );

    let ended = w.store.ended_loop_cycles().unwrap();
    let outcomes: Vec<(&str, bool)> = ended
        .iter()
        .map(|cycle| (cycle.outcome.as_str(), cycle.touched))
        .collect();
    assert_eq!(outcomes, [("failed", false), ("merged", false)]);
    assert_eq!(ended.last().unwrap().pr_url.as_deref(), Some(url.as_str()));
}

#[derive(Debug, Clone, Copy)]
enum Touch {
    TypedPrompt,
    ManualMove,
    FirstPrompt,
    CrossSessionPrompt,
    NotificationPrompt,
}

impl World {
    fn touch(&self, touch: Touch) {
        let prompt = |session: &str, flag: &str| {
            let mut data = serde_json::json!({ "cross_session": false, "notification": false });
            if !flag.is_empty() {
                data[flag] = true.into();
            }
            self.store
                .append_event(Actor::Hook, Some(self.task), Some(session), "prompt", &data)
                .unwrap();
        };
        match touch {
            Touch::TypedPrompt => prompt("launched", ""),
            Touch::FirstPrompt => prompt("fresh", ""),
            Touch::CrossSessionPrompt => prompt("launched", "cross_session"),
            Touch::NotificationPrompt => prompt("launched", "notification"),
            Touch::ManualMove => self
                .store
                .append_event(
                    Actor::User,
                    Some(self.task),
                    None,
                    "transition",
                    &serde_json::json!({ "trigger": "resume" }),
                )
                .unwrap(),
        }
    }
}

#[test]
fn a_cycle_is_touched_by_what_the_user_did_while_it_ran() {
    use Touch::{CrossSessionPrompt, FirstPrompt, ManualMove, NotificationPrompt, TypedPrompt};
    for (touch, expected) in [
        (TypedPrompt, true),
        (ManualMove, true),
        (FirstPrompt, false),
        (CrossSessionPrompt, false),
        (NotificationPrompt, false),
    ] {
        let mut w = world(None, None);
        w.touch(TypedPrompt);
        w.start();
        w.touch(touch);
        w.end(CycleOutcome::Failed, None, None).unwrap();
        let ended = w.store.ended_loop_cycles().unwrap();
        assert_eq!(ended.last().unwrap().touched, expected, "{touch:?}");
    }
}

#[test]
fn a_touch_outside_the_cycle_does_not_count() {
    let apart = || std::thread::sleep(std::time::Duration::from_millis(20));
    for touch in [Touch::TypedPrompt, Touch::ManualMove] {
        let mut w = world(None, None);
        w.touch(Touch::TypedPrompt);
        w.touch(touch);
        apart();
        w.start();
        w.end(CycleOutcome::Failed, None, None).unwrap();
        apart();
        w.touch(touch);
        let ended = w.store.ended_loop_cycles().unwrap();
        assert!(!ended.last().unwrap().touched, "{touch:?}");
    }
}
