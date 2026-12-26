//! The cycles of an improvement loop: what a start and an end write, and each stop on the facts the store reads itself.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogOwner, LoopSpec, MoveVia, Target, TaskHolds,
};
use headwork_core::loop_cycle::{CycleOutcome, EndRefusal, LoopStop, StartRefusal};
use headwork_core::{
    Actor, CloseMode, Config, LoopConfig, MachineMode, MergeMode, PermissionMode, ProjectName,
    Slug, TaskRequest, TaskShape,
};
use headwork_store::{
    BacklogMove, CycleEnd, CycleStart, EVENT_LOOP_CONTINUED, EVENT_LOOP_CYCLE,
    EVENT_LOOP_CYCLE_REFUSED, EventFilter, ItemPlan, ItemShape, LoopCycle, NewTask, PrSeen, Store,
    StoreError, TaskId,
};

const LIMITS: LoopConfig = LoopConfig {
    max_cycles_per_day: 12,
    max_failed: 3,
    plateau: 2,
};

struct World {
    config: Config,
    store: Store,
    task: TaskId,
    item: i64,
}

fn world(max_cycles: Option<u32>, metric: Option<&str>) -> World {
    let config = Config::parse_tuned(
        "[machine]\n\n[project.me-sim]\nmain = \"S:/demo\"\nworktree_new = \"builtin\"\nworktree_remove = \"builtin\"\n\
         worktree_path = \"{main}-{slug}\"\ndeliver = \"pr\"\nmerge = \"deliver\"\nallowed_repos = [\"acme/demo\"]\n",
        "test",
    )
    .unwrap();
    let mut store = Store::open_in_memory().unwrap();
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
    let start = BacklogMove {
        link: Some(task),
        ..BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
            .with_via(MoveVia::Spawn)
    };
    store.move_backlog_item(item, &start).unwrap();
    World {
        config,
        store,
        task,
        item,
    }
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
    fn start_with(&mut self, limits: LoopConfig) -> Result<LoopCycle, StoreError> {
        let start = CycleStart {
            task: self.task,
            session: None,
            pick: "cache the build",
            why: "it is slow",
            skipped: Some("rewrite it"),
        };
        self.store.start_loop_cycle(&start, limits, Actor::Worker)
    }

    fn start(&mut self) -> Result<LoopCycle, StoreError> {
        self.start_with(LIMITS)
    }

    fn refusal(&mut self) -> StartRefusal {
        match self.start() {
            Err(StoreError::LoopStart(refusal)) => refusal,
            other => unreachable!("not a refused start: {other:?}"),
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
            metric,
        };
        self.store.end_loop_cycle(&end, Actor::Worker)
    }

    fn fail(&mut self, times: u32) {
        for _ in 0..times {
            self.start().unwrap();
            self.end(CycleOutcome::Failed, None, None).unwrap();
        }
    }

    fn see_pr(&mut self, task: TaskId, state: &str) {
        let pr = PrSeen {
            repo: "acme/demo",
            number: 7,
            url: "https://github.com/acme/demo/pull/7",
            state,
        };
        self.store.record_pr(task, &pr, Actor::Tick).unwrap();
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
    let started = w.start().unwrap();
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
    let url = "https://github.com/acme/demo/pull/7";
    w.end(CycleOutcome::Merged, Some(url), None).unwrap();
    let outputs = w.store.item_outputs(w.item).unwrap();
    assert_eq!(outputs.current.len(), 1, "the end replaces the start");
    let body = outputs.current.first().unwrap().body.clone();
    assert!(body.ends_with(&format!("; outcome merged {url}")), "{body}");
    let stored = w.store.loop_cycles(w.item).unwrap();
    let [cycle] = stored.as_slice() else {
        unreachable!("one row: {stored:?}");
    };
    assert_eq!(cycle.outcome, Some(CycleOutcome::Merged));
    assert_eq!(cycle.pr_url.as_deref(), Some(url));
    assert!(cycle.ended_at.is_some(), "ended");
    let mut steps: Vec<String> = w
        .events(EVENT_LOOP_CYCLE)
        .iter()
        .map(|data| data["step"].as_str().unwrap().to_owned())
        .collect();
    steps.sort();
    assert_eq!(steps, ["end", "start"]);
    assert_eq!(w.start().unwrap().n, 2, "the next cycle");
}

#[test]
fn a_start_is_refused_on_what_the_store_holds_and_writes_only_the_refusal() {
    let mut w = world(Some(4), None);
    w.start().unwrap();
    assert_eq!(w.refusal(), StartRefusal::CycleOpen(1));
    w.end(CycleOutcome::Failed, None, None).unwrap();

    w.see_pr(w.task, "open");
    let url = "https://github.com/acme/demo/pull/7".to_owned();
    assert_eq!(w.refusal(), StartRefusal::OpenPr(url));
    w.see_pr(w.task, "closed");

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
    let refused = w.start_with(daily);
    assert!(
        matches!(
            refused,
            Err(StoreError::LoopStart(StartRefusal::DailyCap(1)))
        ),
        "{refused:?}"
    );

    w.store.clear_task_keep(w.task, "tab", Actor::User).unwrap();
    assert_eq!(w.refusal(), StartRefusal::Released);
    assert_eq!(w.store.loop_cycles(w.item).unwrap().len(), 1, "no new row");
    assert_eq!(w.events(EVENT_LOOP_CYCLE_REFUSED).len(), 8, "each logged");
}

#[test]
fn a_loop_ends_at_its_cycle_limit() {
    let mut w = world(Some(2), None);
    w.fail(2);
    assert_eq!(w.refusal(), StartRefusal::MaxCycles(2));
}

#[test]
fn a_part_with_an_open_pull_request_holds_the_loop() {
    let mut w = world(None, None);
    let config = w.config.clone();
    let part = new_task(
        &mut w.store,
        &config,
        "loop-part",
        TaskShape::Part { parent: w.task },
        None,
    );
    w.see_pr(part, "open");
    assert!(matches!(w.refusal(), StartRefusal::OpenPr(_)), "the part's");
    assert_eq!(w.store.loop_tasks_with_prs(w.task).unwrap(), [part]);
    w.see_pr(part, "merged");
    assert_eq!(w.start().unwrap().n, 1, "merged");
}

#[test]
fn a_fail_streak_stands_until_the_loop_goes_on() {
    let mut w = world(None, None);
    assert!(
        !w.store
            .continue_loop(w.task, Some("other"), LIMITS, Actor::User)
            .unwrap(),
        "nothing to clear"
    );
    w.fail(3);
    let StartRefusal::Stopped(stop) = w.refusal() else {
        unreachable!("not stopped");
    };
    assert!(matches!(&stop, LoopStop::Failed { cycles } if cycles.len() == 3));
    assert_eq!(w.store.loop_stop(w.task, LIMITS).unwrap(), Some(stop));
    assert!(
        w.store
            .continue_loop(w.task, Some("smaller binary"), LIMITS, Actor::User)
            .unwrap(),
        "cleared"
    );
    assert_eq!(w.store.loop_stop(w.task, LIMITS).unwrap(), None);
    assert_eq!(w.events(EVENT_LOOP_CONTINUED).len(), 1, "logged");
    let task = w.store.task(w.task).unwrap();
    let item = w.store.backlog_item(w.item).unwrap();
    for spec in [task.loop_spec, item.loop_spec] {
        assert_eq!(spec.unwrap().goal(), "smaller binary");
    }
    assert_eq!(w.start().unwrap().n, 4, "goes on");
}

#[test]
fn a_metric_that_does_not_fall_stops_a_measured_loop() {
    let mut w = world(None, Some("bash count.sh"));
    for (number, value) in [(1, 9.0), (2, 8.0), (3, 8.0), (4, 11.0)] {
        w.start().unwrap();
        let url = format!("https://github.com/acme/demo/pull/{number}");
        w.end(CycleOutcome::Merged, Some(&url), Some(value))
            .unwrap();
    }
    assert_eq!(
        w.refusal(),
        StartRefusal::Stopped(LoopStop::Plateau {
            cycles: 2,
            best: Some(8.0)
        })
    );
}

#[test]
fn an_end_is_refused_without_an_open_cycle_or_what_a_merge_needs() {
    let mut w = world(None, Some("bash count.sh"));
    let url = "https://github.com/acme/demo/pull/7";
    let refused = |result: Result<LoopCycle, StoreError>| match result {
        Err(StoreError::LoopEnd(refusal)) => refusal,
        other => unreachable!("not a refused end: {other:?}"),
    };
    assert_eq!(
        refused(w.end(CycleOutcome::Failed, None, None)),
        EndRefusal::NoneOpen
    );
    w.start().unwrap();
    assert_eq!(
        refused(w.end(CycleOutcome::Merged, None, Some(1.0))),
        EndRefusal::NoPr
    );
    assert_eq!(
        refused(w.end(CycleOutcome::Merged, Some(url), None)),
        EndRefusal::NoMetric("bash count.sh".to_owned())
    );
    w.end(CycleOutcome::Merged, Some(url), Some(1.0)).unwrap();
    w.start().unwrap();
    assert_eq!(
        refused(w.end(CycleOutcome::Merged, Some(url), Some(0.5))),
        EndRefusal::PrUsed {
            url: url.to_owned(),
            n: 1
        }
    );
    w.end(CycleOutcome::Abandoned, None, None).unwrap();
}

#[test]
fn a_task_without_a_loop_or_an_item_has_no_cycles() {
    let mut w = world(None, None);
    let config = w.config.clone();
    let plain = new_task(&mut w.store, &config, "plain", TaskShape::Lead, None);
    let spec = LoopSpec::new("alone", None, None).unwrap();
    let alone = new_task(&mut w.store, &config, "alone", TaskShape::Lead, Some(spec));
    for task in [plain, alone] {
        w.task = task;
        assert!(
            matches!(w.start(), Err(StoreError::NotALoop(_))),
            "{task:?}"
        );
    }
}
