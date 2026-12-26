//! `headwork wait --checks --merge` over an in-memory or temporary store and a fake host: every case of the command.

use std::path::Path;
use std::process::Command;

use headwork_adapters::git::{CheckBucket, CheckInfo, FakeGit, PrInfo, PrState};

use headwork_core::config::LoopConfig;

use super::*;

const URL: &str = "https://github.com/o/r/pull/5";

fn check(name: &str, bucket: CheckBucket) -> CheckInfo {
    CheckInfo {
        name: name.to_owned(),
        bucket,
    }
}

fn open_pr(head: &str) -> PrInfo {
    PrInfo {
        repo: "o/r".to_owned(),
        number: 5,
        url: URL.to_owned(),
        state: PrState::Open,
        created_at: None,
        facts: headwork_core::PrFacts {
            branch: Some("topic".to_owned()),
            head_sha: Some(head.to_owned()),
            ..headwork_core::PrFacts::default()
        },
    }
}

fn host(checks: Vec<CheckInfo>) -> FakeGit {
    let git = FakeGit::new();
    git.set("topic", open_pr("c1"));
    git.set_checks(5, checks);
    git
}

fn green() -> FakeGit {
    host(vec![
        check("a", CheckBucket::Pass),
        check("b", CheckBucket::Skipped),
    ])
}

/// A clock that runs `between` at every sleep, so a test changes the world while the command waits.
struct Steps<'a> {
    now: Duration,
    sleeps: u32,
    between: Box<dyn FnMut(u32) + 'a>,
}

impl<'a> Steps<'a> {
    fn new(between: impl FnMut(u32) + 'a) -> Self {
        Self {
            now: Duration::ZERO,
            sleeps: 0,
            between: Box::new(between),
        }
    }
}

impl Clock for Steps<'_> {
    fn elapsed(&self) -> Duration {
        self.now
    }

    fn sleep(&mut self, delay: Duration) {
        self.now += delay;
        self.sleeps += 1;
        (self.between)(self.sleeps);
    }
}

fn options(caller: Caller) -> Options {
    Options {
        poll: Some(Duration::from_mins(1)),
        failure_window: Duration::from_mins(5),
        merge: Some(caller),
        ..Options::new(
            Target::Checks(PrRef::Url(URL.to_owned())),
            Duration::from_mins(60),
        )
    }
}

struct Ran {
    code: u8,
    out: String,
    err: String,
}

fn drive(
    clock: &mut Steps<'_>,
    store: &mut Store,
    git: &FakeGit,
    dir: &Path,
    options: &Options,
) -> Ran {
    let task = match &options.merge {
        Some(Caller::Task { task, .. }) => Some(*task),
        _ => None,
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = poll_with(clock, store, git, dir, options, task, &mut out, &mut err).unwrap();
    Ran {
        code,
        out: String::from_utf8(out).unwrap(),
        err: String::from_utf8(err).unwrap(),
    }
}

fn alone(git: &FakeGit) -> Ran {
    let mut store = Store::open_in_memory().unwrap();
    drive(
        &mut Steps::new(|_| {}),
        &mut store,
        git,
        Path::new("."),
        &options(Caller::Alone),
    )
}

#[test]
fn green_checks_merge_the_head_seen_at_the_start() {
    let git = green();
    let ran = alone(&git);
    assert_eq!(
        (ran.code, ran.out.trim()),
        (EXIT_HOLDS, "pull request 5 merged"),
        "{}",
        ran.err
    );
    assert_eq!(
        git.merges(),
        [(URL.to_owned(), "c1".to_owned())],
        "pinned merge"
    );
}

#[test]
fn a_failed_check_ends_the_wait_while_others_still_run() {
    let git = host(vec![
        check("a", CheckBucket::Fail),
        check("b", CheckBucket::Pending),
    ]);
    let ran = alone(&git);
    assert_eq!(ran.code, EXIT_FAILED, "{}", ran.err);
    assert!(
        ran.out.contains("checks failed: a")
            && ran.out.contains("--log-failed")
            && ran
                .out
                .contains("rebase only if its base already has the fix"),
        "{}",
        ran.out
    );
    assert!(git.merges().is_empty(), "no merge");
}

#[test]
fn no_check_merges_without_workflows_and_waits_then_stops_with_them() {
    let git = host(Vec::new());
    let ran = alone(&git);
    assert_eq!(ran.code, EXIT_HOLDS, "{}", ran.err);

    let git = host(Vec::new());
    git.set_workflows(true);
    let ran = alone(&git);
    assert_eq!(ran.code, EXIT_CANNOT_TELL, "{}", ran.out);
    assert!(
        ran.err.contains("no check registered") && ran.err.contains("600s"),
        "{}",
        ran.err
    );
    assert!(git.merges().is_empty(), "no merge");

    let git = host(Vec::new());
    git.set_workflows_down(true);
    let ran = alone(&git);
    assert_eq!(ran.code, EXIT_CANNOT_TELL, "{}", ran.out);
    assert!(ran.err.contains("workflows unavailable"), "{}", ran.err);
    assert!(git.merges().is_empty(), "a failed read is never none");
}

#[test]
fn a_late_summary_check_keeps_the_wait_going_until_the_host_lets_it_merge() {
    let git = green();
    git.refuse_merges(&[
        "GraphQL: Required status check \"gate\" is expected. (mergePullRequest)",
        "Pull request #5 is not mergeable: the base branch policy prohibits the merge.",
    ]);
    let ran = alone(&git);
    assert_eq!(ran.code, EXIT_HOLDS, "{}", ran.err);
    assert_eq!(git.merges().len(), 3, "two refusals, then the merge");
}

#[test]
fn a_refusal_for_a_conflict_or_anything_else_ends_the_wait() {
    let cases = [
        (
            "Pull request #5 is not mergeable: the merge commit cannot be cleanly created.",
            EXIT_FAILED,
            "rebase",
        ),
        (
            "HTTP 403: Resource not accessible",
            EXIT_CANNOT_TELL,
            "HTTP 403",
        ),
        (
            "GraphQL: Head branch was modified. Review and try the merge again.",
            EXIT_CANNOT_TELL,
            "head of pull request 5 moved",
        ),
    ];
    for (refusal, code, said) in cases {
        let git = green();
        git.refuse_merges(&[refusal]);
        let ran = alone(&git);
        assert_eq!(ran.code, code, "{refusal}");
        assert!(
            format!("{}{}", ran.out, ran.err).contains(said),
            "{refusal}: {} {}",
            ran.out,
            ran.err
        );
    }
}

#[test]
fn a_push_during_the_wait_stops_without_merging() {
    let git = host(vec![check("a", CheckBucket::Pending)]);
    let mut store = Store::open_in_memory().unwrap();
    let mut clock = Steps::new(|_| {
        git.set("topic", open_pr("c2"));
        git.set_checks(5, vec![check("a", CheckBucket::Pass)]);
    });
    let ran = drive(
        &mut clock,
        &mut store,
        &git,
        Path::new("."),
        &options(Caller::Alone),
    );
    assert_eq!(ran.code, EXIT_CANNOT_TELL, "{}", ran.out);
    assert!(ran.err.contains("moved"), "{}", ran.err);
    assert!(git.merges().is_empty(), "no merge");
}

#[test]
fn a_merged_pull_request_is_done_and_a_closed_one_cannot_be_told() {
    for (state, code) in [
        (PrState::Merged, EXIT_HOLDS),
        (PrState::Closed, EXIT_CANNOT_TELL),
    ] {
        let git = FakeGit::new();
        git.set(
            "topic",
            PrInfo {
                state,
                ..open_pr("c1")
            },
        );
        let ran = alone(&git);
        assert_eq!(ran.code, code, "{}{}", ran.out, ran.err);
        assert!(git.merges().is_empty(), "no merge");
    }
}

fn run_git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn a_folder_on_the_branch_with_an_unpushed_commit_is_refused_at_the_start() {
    let dir = crate::test_tmp::tempdir();
    run_git(dir.path(), &["init", "-q", "-b", "topic"]);
    run_git(
        dir.path(),
        &["remote", "add", "origin", "git@github.com:o/r.git"],
    );
    run_git(dir.path(), &["commit", "-q", "--allow-empty", "-m", "one"]);
    let head = run_git(dir.path(), &["rev-parse", "HEAD"]);
    run_git(dir.path(), &["tag", "topic"]);
    let below = dir.path().join("sub");
    std::fs::create_dir(&below).unwrap();
    for (pushed, code) in [(head.as_str(), EXIT_HOLDS), ("c1", EXIT_CANNOT_TELL)] {
        let git = green();
        git.set("topic", open_pr(pushed));
        let mut store = Store::open_in_memory().unwrap();
        let ran = drive(
            &mut Steps::new(|_| {}),
            &mut store,
            &git,
            &below,
            &options(Caller::Alone),
        );
        assert_eq!(ran.code, code, "{pushed}: {}", ran.err);
        assert_eq!(
            ran.err.contains("push first"),
            code != EXIT_HOLDS,
            "{}",
            ran.err
        );
    }
}

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn path(&self) -> std::path::PathBuf {
        self.dir.path().join("state.db")
    }

    fn store(&self) -> Store {
        Store::open(&self.path()).unwrap()
    }

    fn new(merge: MergeMode) -> (Self, TaskId) {
        let world = Self {
            dir: crate::test_tmp::tempdir(),
        };
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
        let config =
            Config::parse(&std::fs::read_to_string(fixture).unwrap(), "config.toml").unwrap();
        let mut store = world.store();
        store.sync_projects(&config).unwrap();
        let task = store
            .create_task(&config, &request(merge), Actor::User)
            .unwrap();
        let pr = headwork_store::NewPr {
            repo: "o/r".to_owned(),
            number: 5,
            url: URL.to_owned(),
        };
        store
            .record_report(task.id, "s", "review", "opened", &[], Some(&pr))
            .unwrap();
        (world, task.id)
    }
}

fn settings() -> MergeSettings {
    MergeSettings {
        deliver: None,
        ask_paths: LoopConfig::default().ask_paths,
    }
}

fn request(merge: MergeMode) -> headwork_store::NewTask {
    headwork_store::NewTask {
        loop_spec: None,
        request: headwork_core::TaskRequest {
            project: ProjectName::new("me-sim").unwrap(),
            slug: headwork_core::Slug::new("sand").unwrap(),
            kind: "scene".to_owned(),
            model: None,
            effort: None,
            in_main: false,
            keep: false,
            close: headwork_core::CloseMode::Confirm,
            review: None,
            decision: None,
            merge,
        },
        brief_path: "briefs/me-sim-sand.md".to_owned(),
        depends_on: None,
        permission_mode: headwork_core::PermissionMode::Auto,
        shape: headwork_core::TaskShape::Plain,
        holds: headwork_core::backlog::TaskHolds::default(),
    }
}

fn comment(store: &mut Store) {
    let pr_id = store.prs_to_poll(36500).unwrap()[0].pr_id;
    let seen = headwork_store::SeenComment {
        gh_id: "IC_1",
        database_id: Some(1),
        kind: headwork_core::pr_comments::CommentKind::Issue,
        thread_id: None,
        resolved: false,
        author: "me",
        body: "please rename",
        path: None,
        line: None,
        created_at: "2026-12-01T10:00:00Z",
        edited_at: None,
        review_id: None,
        counting: headwork_core::pr_comments::Counting::Counts,
    };
    store.record_pr_comment(pr_id, &seen, Actor::Tick).unwrap();
}

fn of(task: TaskId) -> Caller {
    Caller::Task {
        task,
        deliver: None,
        ask_paths: LoopConfig::default().ask_paths,
    }
}

#[test]
fn a_task_merges_and_records_the_merge() {
    let (world, task) = World::new(MergeMode::Auto);
    let mut store = world.store();
    let ran = drive(
        &mut Steps::new(|_| {}),
        &mut store,
        &green(),
        Path::new("."),
        &options(of(task)),
    );
    assert_eq!(ran.code, EXIT_HOLDS, "{}", ran.err);
    assert_eq!(store.recorded_prs(task).unwrap()[0].state, "merged");
}

#[test]
fn a_comment_during_the_wait_stops_the_merge_and_still_does_until_answered() {
    let (world, task) = World::new(MergeMode::Auto);
    let mut store = world.store();
    let git = host(vec![check("a", CheckBucket::Pending)]);
    let mut clock = Steps::new(|_| {
        comment(&mut world.store());
        git.set_checks(5, vec![check("a", CheckBucket::Pass)]);
    });
    for attempt in ["the comment arrives", "it was delivered and not answered"] {
        let ran = drive(
            &mut clock,
            &mut store,
            &git,
            Path::new("."),
            &options(of(task)),
        );
        assert_eq!(ran.code, EXIT_COMMENT, "{attempt}: {}", ran.err);
        assert!(ran.out.contains("please rename"), "{attempt}: {}", ran.out);
        assert!(git.merges().is_empty(), "{attempt}: no merge");
    }
}

#[test]
fn ask_mode_needs_an_answered_merge_ask() {
    let (world, task) = World::new(MergeMode::Ask);
    let mut store = world.store();
    let git = green();
    let ran = drive(
        &mut Steps::new(|_| {}),
        &mut store,
        &git,
        Path::new("."),
        &options(of(task)),
    );
    assert_eq!(ran.code, EXIT_CANNOT_TELL, "{}", ran.out);
    assert!(
        ran.err.contains("`Merge`") && ran.err.contains("headwork wait --checks"),
        "{}",
        ran.err
    );
    assert!(git.merges().is_empty(), "no merge");

    let ask = headwork_store::NewAsk {
        task_id: Some(task),
        session_id: None,
        kind: headwork_core::AskKind::Review,
        question: "Merge?".to_owned(),
        options: vec!["Good, merge".to_owned()],
        header: Some("Merge".to_owned()),
    };
    let id = store.open_ask(&ask, Actor::Hook).unwrap();
    store.answer_ask(id, "Good, merge", Actor::Hook).unwrap();
    let ran = drive(
        &mut Steps::new(|_| {}),
        &mut store,
        &git,
        Path::new("."),
        &options(of(task)),
    );
    assert_eq!(ran.code, EXIT_HOLDS, "{}", ran.err);
}

#[test]
fn a_delivery_script_and_an_unreadable_fact_refuse_the_merge() {
    let (world, task) = World::new(MergeMode::Auto);
    let mut store = world.store();
    let cases = [
        (
            Caller::Task {
                task,
                deliver: Some("scripts/ship.sh".to_owned()),
                ask_paths: LoopConfig::default().ask_paths,
            },
            "scripts/ship.sh",
        ),
        (
            Caller::Unreadable("the config does not read".to_owned()),
            "the config does not read",
        ),
    ];
    for (caller, said) in cases {
        let git = green();
        let ran = drive(
            &mut Steps::new(|_| {}),
            &mut store,
            &git,
            Path::new("."),
            &options(caller),
        );
        assert_eq!(ran.code, EXIT_CANNOT_TELL, "{said}: {}", ran.out);
        assert!(ran.err.contains(said), "{said}: {}", ran.err);
        assert!(git.merges().is_empty(), "{said}: no merge");
    }
}

#[test]
fn the_caller_comes_from_the_environment_and_refuses_what_it_cannot_read() {
    let (world, task) = World::new(MergeMode::Auto);
    let store = world.store();
    let deliver = |_: &ProjectName| Ok(settings());
    let id = task.0.to_string();
    assert_eq!(Caller::resolve(&store, None, None, deliver), Caller::Alone);
    assert_eq!(Caller::resolve(&store, Some(&id), None, deliver), of(task));
    for (task, session) in [
        (Some("x"), None),
        (Some("999"), None),
        (None, Some("unknown")),
    ] {
        assert!(
            matches!(
                Caller::resolve(&store, task, session, deliver),
                Caller::Unreadable(_)
            ),
            "{task:?} {session:?}"
        );
    }
}

#[test]
fn a_comment_delivered_and_not_answered_during_the_wait_stops_the_merge_just_before_it() {
    let (world, task) = World::new(MergeMode::Auto);
    let mut store = world.store();
    let git = host(vec![check("a", CheckBucket::Pending)]);
    let mut clock = Steps::new(|sleeps| {
        if sleeps == 1 {
            let mut other = world.store();
            comment(&mut other);
            let fresh = other.new_pr_comments(task).unwrap();
            other
                .mark_pr_comments_delivered(&fresh, DeliveredVia::Wait, None, Actor::Worker)
                .unwrap();
            git.set_checks(5, vec![check("a", CheckBucket::Pass)]);
        }
    });
    let ran = drive(
        &mut clock,
        &mut store,
        &git,
        Path::new("."),
        &options(of(task)),
    );
    assert_eq!(ran.code, EXIT_COMMENT, "{}{}", ran.out, ran.err);
    assert!(git.merges().is_empty(), "no merge");
}

#[test]
fn refusals_over_a_check_to_come_give_up_with_the_host_s_words() {
    let git = green();
    let text = "Pull request #5 is not mergeable: the base branch policy prohibits the merge.";
    git.refuse_merges(&[text; 100]);
    let ran = alone(&git);
    assert_eq!(ran.code, EXIT_CANNOT_TELL, "{}", ran.out);
    assert!(
        ran.err.contains("still refused after 1800s") && ran.err.contains(text),
        "{}",
        ran.err
    );
    assert!(git.merges().len() < 40, "{}", git.merges().len());
}

#[test]
fn a_moved_base_is_tried_again() {
    let git = green();
    git.refuse_merges(&["GraphQL: Base branch was modified. Review and try the merge again."]);
    let ran = alone(&git);
    assert_eq!(ran.code, EXIT_HOLDS, "{}", ran.err);
    assert_eq!(git.merges().len(), 2);
}

#[test]
fn a_check_that_registers_after_the_others_passed_is_waited_for() {
    let git = host(vec![check("fast", CheckBucket::Pass)]);
    let mut store = Store::open_in_memory().unwrap();
    let mut clock = Steps::new(|_| {
        git.set_checks(
            5,
            vec![
                check("fast", CheckBucket::Pass),
                check("tests", CheckBucket::Fail),
            ],
        );
    });
    let ran = drive(
        &mut clock,
        &mut store,
        &git,
        Path::new("."),
        &options(Caller::Alone),
    );
    assert_eq!(ran.code, EXIT_FAILED, "{}", ran.err);
    assert!(git.merges().is_empty(), "no merge");
}

#[test]
fn the_session_s_task_holds_when_the_variable_is_gone_and_a_mismatch_refuses() {
    let (world, task) = World::new(MergeMode::Auto);
    let mut store = world.store();
    let session = headwork_store::NewSession {
        id: "s9".to_owned(),
        task_id: Some(task),
        role: headwork_core::Role::Worker,
        rc_name: "sand".to_owned(),
        host: "fake".to_owned(),
        host_workspace: None,
        host_surface: None,
    };
    store.record_session(&session, Actor::User).unwrap();
    let deliver = |_: &ProjectName| Ok(settings());
    assert_eq!(Caller::resolve(&store, None, Some("s9"), deliver), of(task));
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    let config = Config::parse(&std::fs::read_to_string(fixture).unwrap(), "config.toml").unwrap();
    let mut other = request(MergeMode::Auto);
    other.request.slug = headwork_core::Slug::new("other").unwrap();
    let other = store
        .create_task(&config, &other, Actor::User)
        .unwrap()
        .id
        .0
        .to_string();
    let Caller::Unreadable(why) = Caller::resolve(&store, Some(&other), Some("s9"), deliver) else {
        panic!("another task than the session's must refuse");
    };
    assert!(why.contains("is not the task of this session"), "{why}");
}

/// A loop's session: a lead task with a loop, linked to its item.
fn loop_world() -> (World, TaskId) {
    loop_world_on(MergeMode::Auto)
}

fn loop_world_on(merge: MergeMode) -> (World, TaskId) {
    use headwork_core::backlog::{
        BacklogActor, BacklogDraft, BacklogOwner, LoopSpec, MoveVia, Target as Column,
    };
    use headwork_store::{BacklogMove, ItemPlan, ItemShape};

    let (world, _) = World::new(MergeMode::Auto);
    let mut store = world.store();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    let config = Config::parse(&std::fs::read_to_string(fixture).unwrap(), "config.toml").unwrap();
    let spec = LoopSpec::new("fewer spawns", None, None).unwrap();
    let mut new = request(merge);
    new.loop_spec = Some(spec.clone());
    new.request.slug = headwork_core::Slug::new("loop").unwrap();
    new.request.kind = "code".to_owned();
    new.shape = headwork_core::TaskShape::Lead;
    let task = store.create_task(&config, &new, Actor::User).unwrap().id;
    let shape = ItemShape {
        plan: ItemPlan {
            loop_spec: Some(Box::new(spec)),
            ..ItemPlan::default()
        },
        ..ItemShape::default()
    };
    let draft = BacklogDraft {
        owner: BacklogOwner::Agent,
        ..BacklogDraft::from_line("me-sim", "Improve")
    };
    let item = store
        .add_backlog_item_shaped(&draft, Actor::User, BacklogActor::User, None, &shape)
        .unwrap()
        .id;
    let link = BacklogMove {
        link: Some(task),
        ..BacklogMove::new(Column::InProgress, BacklogActor::User, Actor::User, true)
            .with_via(MoveVia::Spawn)
    };
    store.move_backlog_item(item, &link).unwrap();
    (world, task)
}

fn merge_loop_pr(store: &mut Store, task: TaskId, files: &[&str]) -> (Ran, FakeGit) {
    let git = green();
    git.set_files(URL, files);
    let ran = drive(
        &mut Steps::new(|_| {}),
        store,
        &git,
        Path::new("."),
        &options(of(task)),
    );
    (ran, git)
}

fn answer_merge(store: &mut Store, task: TaskId, question: &str) {
    answer_merge_with(store, task, question, "Good, merge");
}

fn answer_merge_with(store: &mut Store, task: TaskId, question: &str, answer: &str) {
    let ask = headwork_store::NewAsk {
        task_id: Some(task),
        session_id: None,
        kind: headwork_core::AskKind::Review,
        question: question.to_owned(),
        options: vec!["Good, merge".to_owned()],
        header: Some("Merge".to_owned()),
    };
    let id = store.open_ask(&ask, Actor::Hook).unwrap();
    store.answer_ask(id, answer, Actor::Hook).unwrap();
}

#[test]
fn a_loop_pull_request_touching_a_migration_waits_and_one_touching_only_src_merges() {
    let (world, task) = loop_world();
    let mut store = world.store();
    let (ran, git) = merge_loop_pr(
        &mut store,
        task,
        &[
            "crates/store/src/queries.rs",
            "crates/store/migrations/20261227t0000_x.sql",
        ],
    );
    assert_eq!(ran.code, EXIT_CANNOT_TELL, "{}", ran.out);
    assert!(
        ran.err
            .contains("crates/store/migrations/20261227t0000_x.sql")
            && ran.err.contains("`Merge`"),
        "{}",
        ran.err
    );
    assert!(git.merges().is_empty(), "no merge");

    let (ran, git) = merge_loop_pr(&mut store, task, &["crates/store/src/queries.rs"]);
    assert_eq!(ran.code, EXIT_HOLDS, "{}", ran.err);
    assert_eq!(git.merges().len(), 1, "src alone merges");
}

#[test]
fn a_merge_answer_releases_only_the_loop_pull_request_its_question_names() {
    let (world, task) = loop_world();
    let mut store = world.store();
    answer_merge(&mut store, task, &format!("Merge {URL}0?"));
    answer_merge(&mut store, task, "Merge?");
    let (ran, git) = merge_loop_pr(&mut store, task, &["plugin/hooks.json"]);
    assert_eq!(ran.code, EXIT_CANNOT_TELL, "{}", ran.out);
    assert!(ran.err.contains(URL), "{}", ran.err);
    assert!(git.merges().is_empty(), "other answers do not count");

    answer_merge(&mut store, task, &format!("Merge {URL}?"));
    let (ran, git) = merge_loop_pr(&mut store, task, &["plugin/hooks.json"]);
    assert_eq!(ran.code, EXIT_HOLDS, "{}", ran.err);
    assert_eq!(git.merges().len(), 1, "answered");
}

#[test]
fn only_a_good_answer_releases_a_loop_pull_request() {
    let (world, task) = loop_world();
    let mut store = world.store();
    for answer in ["Leave it open", "no"] {
        answer_merge_with(&mut store, task, &format!("Merge {URL}?"), answer);
    }
    let (ran, git) = merge_loop_pr(&mut store, task, &["plugin/hooks.json"]);
    assert_eq!(ran.code, EXIT_CANNOT_TELL, "{}", ran.out);
    assert!(git.merges().is_empty(), "a refusal is no consent");
}

#[test]
fn a_loop_on_merge_ask_waits_for_each_pull_request_whatever_it_changes() {
    let (world, task) = loop_world_on(MergeMode::Ask);
    let mut store = world.store();
    answer_merge(&mut store, task, &format!("Merge {URL}0?"));
    let (ran, git) = merge_loop_pr(&mut store, task, &["README.md"]);
    assert_eq!(ran.code, EXIT_CANNOT_TELL, "{}", ran.out);
    assert!(ran.err.contains("merge mode is `ask`"), "{}", ran.err);
    assert!(git.merges().is_empty(), "another pull request's answer");

    answer_merge(&mut store, task, &format!("Merge {URL}?"));
    let (ran, _) = merge_loop_pr(&mut store, task, &["README.md"]);
    assert_eq!(ran.code, EXIT_HOLDS, "{}", ran.err);
}

#[test]
fn a_loop_whose_file_list_cannot_be_read_does_not_merge() {
    let (world, task) = loop_world();
    let mut store = world.store();
    let git = green();
    git.set_files_down(true);
    let ran = drive(
        &mut Steps::new(|_| {}),
        &mut store,
        &git,
        Path::new("."),
        &options(of(task)),
    );
    assert_eq!(ran.code, EXIT_CANNOT_TELL, "{}", ran.out);
    assert!(ran.err.contains("files unavailable"), "{}", ran.err);
    assert!(git.merges().is_empty(), "a failed read is never safe");
}

#[test]
fn a_part_of_a_loop_is_held_too_and_the_loop_s_answer_releases_it() {
    let (world, lead) = loop_world();
    let mut store = world.store();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    let config = Config::parse(&std::fs::read_to_string(fixture).unwrap(), "config.toml").unwrap();
    let mut new = request(MergeMode::Auto);
    new.request.slug = headwork_core::Slug::new("part").unwrap();
    new.shape = headwork_core::TaskShape::Part { parent: lead };
    let part = store.create_task(&config, &new, Actor::User).unwrap().id;
    let (ran, _) = merge_loop_pr(&mut store, part, &["plugin/hooks.json"]);
    assert_eq!(ran.code, EXIT_CANNOT_TELL, "{}", ran.out);

    answer_merge(&mut store, lead, &format!("Merge {URL}?"));
    let (ran, _) = merge_loop_pr(&mut store, part, &["plugin/hooks.json"]);
    assert_eq!(ran.code, EXIT_HOLDS, "{}", ran.err);
}

#[test]
fn a_loop_merges_here_in_a_delivery_project_with_the_configured_paths() {
    let (world, task) = loop_world();
    let mut store = world.store();
    let config = Config::parse_tuned(
        "[machine]\n\n[loop]\nask_paths = [\"secret/\"]\n\n[project.me-sim]\nmain = \"S:/demo\"\n\
         worktree_new = \"builtin\"\nworktree_remove = \"builtin\"\nworktree_path = \"{main}-{slug}\"\n\
         deliver = \"scripts/ship.sh\"\nmerge = \"deliver\"\nallowed_repos = [\"o/r\"]\n",
        "test",
    )
    .unwrap();
    let settings = settings_of(&config, &ProjectName::new("me-sim").unwrap()).unwrap();
    let caller = Caller::Task {
        task,
        deliver: settings.deliver,
        ask_paths: settings.ask_paths,
    };
    for (file, code) in [
        ("secret/key.rs", EXIT_CANNOT_TELL),
        ("plugin/x", EXIT_HOLDS),
    ] {
        let git = green();
        git.set_files(URL, &[file]);
        let ran = drive(
            &mut Steps::new(|_| {}),
            &mut store,
            &git,
            Path::new("."),
            &options(caller.clone()),
        );
        assert_eq!(ran.code, code, "{file}: {}", ran.err);
    }
}
