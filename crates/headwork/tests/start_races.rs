//! A backlog item gets one task however many start it: the user, the analysis runner, a second window and a retry, each with a
//! store connection of its own.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::path::Path;
use std::sync::Barrier;

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::backlog::{analyze, start_now};
use headwork::ops::resume_backlog::retry;
use headwork::ops::spawn::pump;
use headwork_adapters::host::fake::FakeHost;
use headwork_core::backlog::{BacklogDraft, BacklogOwner, BacklogStatus, BlockReason};
use headwork_core::{Actor, Config, TaskState};
use headwork_store::{EventFilter, Store, TaskId};

const EXE: &str = "S:/bin/headwork.exe";

struct World {
    home: Home,
    config: Config,
    store: Store,
    /// Declared last so it drops last: the folder cannot be removed while the fields above still hold files open.
    _dir: common::TestDir,
}

fn world(worktree_new: &str) -> World {
    let dir = common::tempdir();
    let main = dir.path().join("demo");
    common::new_repo_with_origin(&main, &dir.path().join("origin.git"));
    let main_text = main.display().to_string().replace('\\', "/");
    let text = format!(
        "[machine]\n\n[project.demo]\nmain = \"{main_text}\"\nworktree_new = \"{worktree_new}\"\n\
         worktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\ndeliver = \"pr\"\nmerge = \"deliver\"\n\
         allowed_repos = [\"acme/demo\"]\n\n[dispatch]\nstart_now_kinds = [\"code\"]\n"
    );
    let config = Config::parse_tuned(&text, "test").unwrap();
    let home = Home::at(Some(dir.path().join("home")))
        .unwrap()
        .with_claude_json(dir.path().join(".claude.json"))
        .with_claude_dir(dir.path().join(".claude"));
    let mut store = home.open_store().unwrap();
    store.sync_projects(&config).unwrap();
    World {
        home,
        config,
        store,
        _dir: dir,
    }
}

/// One way to start an item; the answer is the refusal, if any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    Analyze,
    Runner,
    StartNow,
    Retry,
}

fn go(way: Way, store: &mut Store, home: &Home, config: &Config, id: i64) -> Option<String> {
    let host = FakeHost::new();
    let env = Env {
        home,
        config,
        host: &host,
        exe: Path::new(EXE),
        actor: if way == Way::Runner {
            Actor::Tick
        } else {
            Actor::User
        },
    };
    match way {
        Way::Analyze => {
            analyze(store, &env, &[id], (None, false))
                .unwrap()
                .remove(0)
                .refused
        }
        Way::Runner => {
            pump(store, &env).unwrap();
            None
        }
        Way::StartNow => start_now(store, &env, id)
            .err()
            .map(|error| format!("{error:#}")),
        Way::Retry => retry(store, &env, id)
            .err()
            .map(|error| format!("{error:#}")),
    }
}

impl World {
    fn idea(&mut self, text: &str) -> i64 {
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
        self.store.add_backlog_item(&draft, Actor::User).unwrap().id
    }

    /// An item whose started task was dropped, so only a retry starts it again.
    fn lost(&mut self, text: &str) -> i64 {
        let id = self.idea(text);
        assert_eq!(self.go(Way::StartNow, id), None, "started");
        let task = self.store.backlog_item(id).unwrap().task.unwrap().id;
        self.store.drop_task(TaskId(task), Actor::User).unwrap();
        id
    }

    fn go(&mut self, way: Way, id: i64) -> Option<String> {
        go(way, &mut self.store, &self.home, &self.config, id)
    }

    fn tasks_made(&self) -> usize {
        self.events("task-created")
    }

    fn events(&self, kind: &str) -> usize {
        self.store
            .events(EventFilter {
                task: None,
                limit: 1000,
            })
            .unwrap()
            .iter()
            .filter(|event| event.kind == kind)
            .count()
    }

    fn briefs(&self) -> usize {
        std::fs::read_dir(self.home.root().join("briefs")).map_or(0, Iterator::count)
    }
}

#[test]
fn whoever_comes_second_starts_nothing_and_hears_which_task_works_on_the_item() {
    for (first, second) in [
        (Way::Analyze, Way::Runner),
        (Way::Runner, Way::Analyze),
        (Way::Analyze, Way::StartNow),
        (Way::StartNow, Way::Analyze),
        (Way::StartNow, Way::StartNow),
        (Way::StartNow, Way::Runner),
        (Way::Runner, Way::StartNow),
        (Way::Retry, Way::Retry),
    ] {
        let mut w = world("builtin");
        let id = if first == Way::Retry {
            w.lost("Sand dunes")
        } else {
            w.idea("Sand dunes")
        };
        let before = w.tasks_made();
        assert_eq!(w.go(first, id), None, "{first:?}");
        let task = w.store.backlog_item(id).unwrap().task.unwrap().name;
        let refused = w.go(second, id);
        if second != Way::Runner {
            let why = refused.unwrap();
            assert!(
                why.contains(&format!("{task} already works on it")),
                "{second:?} after {first:?}: {why}"
            );
        }
        assert_eq!(w.tasks_made(), before + 1, "{first:?}, {second:?}");
        assert_eq!(w.briefs(), before + 1, "{first:?}, {second:?}");
        assert_eq!(w.events("analysis-runner-error"), 0, "no false alarm");
    }
}

#[test]
fn two_starters_at_the_same_moment_make_one_task() {
    for (one, two) in [
        (Way::Analyze, Way::Runner),
        (Way::StartNow, Way::Runner),
        (Way::StartNow, Way::StartNow),
        (Way::Retry, Way::Retry),
    ] {
        for round in 0..3 {
            let mut w = world("builtin");
            let id = if one == Way::Retry {
                w.lost("Sand dunes")
            } else {
                w.idea("Sand dunes")
            };
            let before = w.tasks_made();
            let barrier = Barrier::new(2);
            let refusals: Vec<Option<String>> = std::thread::scope(|scope| {
                let racers = [one, two].map(|way| {
                    let (home, config, barrier) = (&w.home, &w.config, &barrier);
                    scope.spawn(move || {
                        let mut store = home.open_store().unwrap();
                        barrier.wait();
                        go(way, &mut store, home, config, id)
                    })
                });
                racers
                    .into_iter()
                    .map(|racer| racer.join().unwrap())
                    .collect()
            });
            let refused = refusals.iter().flatten().count();
            assert!(refused < 2, "{one:?}, {two:?}, {round}: {refusals:?}");
            for why in refusals.iter().flatten() {
                assert!(why.contains("already works on it"), "{why}");
            }
            assert_eq!(w.tasks_made(), before + 1, "{one:?}, {two:?}: {refusals:?}");
            assert_eq!(w.briefs(), before + 1, "{one:?}, {two:?}");
            assert_eq!(w.events("analysis-runner-error"), 0, "no false alarm");
            let item = w.store.backlog_item(id).unwrap();
            assert_eq!(item.draft.status, BacklogStatus::InProgress);
            assert!(item.task.is_some_and(|task| task.is_live()));
        }
    }
}

#[test]
fn a_task_whose_folder_cannot_be_made_leaves_its_item_blocked_and_says_so() {
    let mut w = world("exit 3");
    let id = w.idea("Sand dunes");
    let why = w.go(Way::StartNow, id).unwrap();
    assert!(
        why.contains("failed at launch") && why.contains(&format!("backlog retry {id}")),
        "{why}"
    );
    let item = w.store.backlog_item(id).unwrap();
    assert_eq!(
        item.draft.status.block().map(|block| block.reason),
        Some(BlockReason::TaskLost)
    );
    let lost = w.store.blocked_task(id).unwrap().unwrap();
    assert_eq!(w.store.task(lost).unwrap().state, TaskState::Failed);
}
