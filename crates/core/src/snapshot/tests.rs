use std::collections::BTreeMap;

use proptest::prelude::*;

use super::*;

fn date(text: &str) -> BacklogDate {
    BacklogDate::parse(text).unwrap()
}

fn item(id: i64) -> ItemLine {
    ItemLine {
        id,
        epic: false,
        parent: None,
        title: format!("item {id}"),
        project: "headwork".to_owned(),
        owner: BacklogOwner::Agent,
        not_before: None,
        due: None,
        waits: Vec::new(),
        blocked: None,
    }
}

fn task(name: &str, item: Option<i64>, state: &str, lead: Option<&str>) -> TaskLine {
    TaskLine {
        name: name.to_owned(),
        project: "headwork".to_owned(),
        lead: lead.map(str::to_owned),
        item,
        title: item.map(|id| format!("item {id}")),
        epic: None,
        state: state.to_owned(),
        pr: None,
    }
}

fn finished(id: i64, project: &str, day: &str) -> FinishedLine {
    FinishedLine {
        id,
        title: format!("done {id}"),
        project: project.to_owned(),
        finished: date(day),
        cancelled: false,
        prs: Vec::new(),
    }
}

fn empty() -> SnapshotInput {
    SnapshotInput {
        generated_at: "2027-01-01 04:29:00".to_owned(),
        today: date("2027-01-01"),
        version: "1.2.3".to_owned(),
        machine: "normal".to_owned(),
        dispatch: None,
        gates: None,
        asks: Vec::new(),
        waiting_prs: Vec::new(),
        lost: Vec::new(),
        comments: Vec::new(),
        notes: Vec::new(),
        findings: Vec::new(),
        unread: 0,
        tasks: Vec::new(),
        items: Vec::new(),
        epic_counts: BTreeMap::new(),
        finished: Vec::new(),
    }
}

fn finding(kind: &str) -> FindingFact {
    FindingFact {
        kind: kind.to_owned(),
        task: None,
        open_s: 43_200,
        why: None,
        item: None,
        reason: None,
    }
}

/// The text of one section, without its heading.
fn section<'a>(text: &'a str, heading: &str) -> &'a str {
    let start = text.find(&format!("## {heading}")).unwrap();
    let rest = &text[start + 3..];
    &rest[..rest.find("\n## ").unwrap_or(rest.len())]
}

fn rows(text: &str, heading: &str) -> usize {
    section(text, heading)
        .split("\n\n**")
        .next()
        .unwrap()
        .lines()
        .filter(|line| line.starts_with('|'))
        .count()
        .saturating_sub(2)
}

#[test]
fn every_empty_section_says_so_in_one_line() {
    let text = render(&empty());
    assert!(
        text.starts_with("# headwork, 1 Jan 2027, 04:29\n"),
        "{text}"
    );
    for part in [
        "🔴 **0 need you**",
        "**next:** nothing dated",
        "Nothing waits on you.",
        "Nothing runs.",
        "Nothing is waiting to start.",
        "No open epics.",
        "Nothing is parked.",
        "Nothing closed since yesterday.",
    ] {
        assert!(text.contains(part), "{part} missing in {text}");
    }
    assert!(!text.contains("Dispatch"), "{text}");
}

#[test]
fn the_pause_the_gates_and_the_machine_show_above_the_tables() {
    let mut input = empty();
    input.gates = Some("cpu 1/3".to_owned());
    input.dispatch = Some("dispatch paused since 03:00 by user".to_owned());
    let text = render(&input);
    assert!(
        text.contains("headwork 1.2.3 · machine normal · gates cpu 1/3"),
        "{text}"
    );
    assert!(
        text.contains("⏸️ **Dispatch is paused:** dispatch paused since 03:00 by user"),
        "{text}"
    );
}

#[test]
fn needs_you_is_never_cut_and_unknown_kinds_are_rows() {
    let mut input = empty();
    input.asks.push(AskLine {
        id: 9,
        task: Some("headwork-a".to_owned()),
        question: "merge it?".to_owned(),
        options: vec!["yes".to_owned(), "no".to_owned()],
    });
    input.waiting_prs.push(PrFact {
        task: "headwork-b".to_owned(),
        urls: vec!["https://github.com/o/r/pull/2".to_owned()],
    });
    input.items = (1..=12)
        .map(|id| {
            let mut line = item(id);
            line.owner = BacklogOwner::User;
            line
        })
        .collect();
    input.findings = vec![
        finding("no-such-kind"),
        finding("release-failed"),
        finding("worktree-refused"),
        finding("worktree-refused"),
        finding("auto-resume"),
    ];
    input.unread = 7;
    let text = render(&input);
    assert_eq!(rows(&text, "🔴 Needs you"), 16, "{text}");
    assert!(text.contains("🔴 **16 need you**"), "{text}");
    assert!(text.contains("merge it?<br>1. yes<br>2. no"), "{text}");
    assert!(
        text.contains("review and merge [PR 2](https://github.com/o/r/pull/2)"),
        "{text}"
    );
    assert!(text.contains("no-such-kind"), "{text}");
    assert!(
        text.contains("| **release** | The last release failed, 12h ago | look at the run |"),
        "{text}"
    );
    assert!(
        text.contains("Also: kept worktrees: 2, unread reports: 7"),
        "{text}"
    );
    assert!(!text.contains("auto-resume"), "{text}");
}

#[test]
fn a_skipped_epic_child_is_named_with_its_title() {
    let mut input = empty();
    input.items.push(item(379));
    let mut stalled = finding("epic-child-stalled");
    stalled.item = Some(379);
    stalled.reason = Some("kind".to_owned());
    stalled.why = Some("#379 waits for you".to_owned());
    input.findings.push(stalled);
    let text = render(&input);
    assert!(
        text.contains("| ▶️ | **#379** | item 379: the runner skipped it (kind), 12h ago | start it on its ticket |"),
        "{text}"
    );
    assert!(!section(&text, "📅 Next").contains("#379"), "{text}");
}

#[test]
fn running_shows_every_task_with_parts_under_their_lead() {
    let mut input = empty();
    let mut waiting = task("headwork-q", None, "queued", None);
    waiting.pr = Some(PrLink {
        url: "https://github.com/o/r/pull/3".to_owned(),
        checks: Some("passing".to_owned()),
    });
    let mut lead = task("headwork-a", Some(7), "working", None);
    lead.epic = Some((5, "big".to_owned()));
    input.tasks = vec![
        task("headwork-a-review", None, "working", Some("headwork-a")),
        lead,
        waiting,
    ];
    let text = render(&input);
    let running = section(&text, "🟢 Running now");
    assert!(
        running.contains(
            "| **#7** | item 7 | headwork | #5 big | working |  |\n| - | ↳ headwork-a-review |"
        ),
        "{text}"
    );
    assert!(
        running.contains("| queued | [PR 3](https://github.com/o/r/pull/3) checks passing |"),
        "{text}"
    );
    assert!(text.contains("🟢 **3 running**"), "{text}");
}

#[test]
fn next_is_dated_first_and_says_how_far() {
    let mut input = empty();
    let mut overdue = item(1);
    overdue.due = Some(date("2026-12-29"));
    let mut today = item(2);
    today.due = Some(date("2027-01-01"));
    let mut tomorrow = item(3);
    tomorrow.not_before = Some(date("2027-01-02"));
    tomorrow.due = Some(date("2027-01-08"));
    let mut later = item(4);
    later.not_before = Some(date("2027-03-19"));
    let undated = item(5);
    let mut waiting = item(6);
    waiting.waits = vec![5];
    waiting.blocked = Some((BlockReason::Depends, None));
    input.items = vec![undated, waiting, later, tomorrow, today, overdue];
    let text = render(&input);
    let next = section(&text, "📅 Next");
    let expected = [
        "| Tue 29 Dec · overdue 3 d | **#1** |",
        "| Fri 1 Jan · today | **#2** |",
        "| Sat 2 Jan · tomorrow | **#3** | item 3 (due Fri 8 Jan) |",
        "| Fri 19 Mar · in 77 d | **#4** |",
        "| no date | **#5** |",
        "| after #5 | **#6** |",
    ];
    let at: Vec<usize> = expected
        .iter()
        .map(|row| next.find(row).unwrap_or_else(|| panic!("{row} in {next}")))
        .collect();
    assert!(at.is_sorted(), "{next}");
    assert!(text.contains("**next:** #2 today"), "{text}");
}

#[test]
fn cells_keep_their_table_and_labels_keep_their_chart() {
    let mut input = empty();
    let mut epic = item(10);
    epic.epic = true;
    epic.title = "a | b\nc".to_owned();
    let children = (11..=14).map(|id| {
        let mut child = item(id);
        child.parent = Some(10);
        if id > 11 {
            child.waits = vec![id - 1];
        }
        child.title = "say \"x\" #[1] (y) &lt;z>".to_owned();
        child
    });
    input.items = std::iter::once(epic).chain(children).collect();
    let text = render(&input);
    assert!(text.contains("**#10** a \\| b c |"), "{text}");
    assert!(
        text.contains("n11[\"#35;11 say #quot;x#quot; #35;[1] (y) #lt;z#gt;\"]:::wait"),
        "{text}"
    );
}

#[test]
fn a_chart_needs_three_links_in_an_epic_that_is_not_parked() {
    let build = |children: i64, parked: bool| {
        let mut input = empty();
        let mut epic = item(10);
        epic.epic = true;
        if parked {
            epic.blocked = Some((BlockReason::Event, Some("later".to_owned())));
        }
        input.items.push(epic);
        for id in 11..11 + children {
            let mut child = item(id);
            child.parent = Some(10);
            if id > 11 {
                child.waits = vec![id - 1];
            }
            input.items.push(child);
        }
        render(&input)
    };
    assert!(!build(3, false).contains("```mermaid"));
    assert!(build(4, false).contains("```mermaid"));
    let parked = build(4, true);
    assert!(!parked.contains("```mermaid"), "{parked}");
    assert!(
        parked.contains("| **#10** | item 10 (with #11 #12 #13 #14) | later |"),
        "{parked}"
    );
}

#[test]
fn finished_items_of_two_days_are_listed_and_all_older_ones_counted() {
    let mut input = empty();
    input.finished = vec![
        finished(1, "me-sim", "2027-01-01"),
        finished(2, "me-sim", "2026-12-31"),
    ];
    input.finished[1].cancelled = true;
    input
        .finished
        .extend((3..=253).map(|id| finished(id, "headwork", "2026-12-30")));
    input.finished.push(finished(999, "study", "2026-12-20"));
    let text = render(&input);
    assert_eq!(rows(&text, "✅ Closed since yesterday"), 2, "{text}");
    assert!(text.contains("**2 closed since yesterday**"), "{text}");
    assert!(text.contains("| 12-31 | #2 | 🚫 done 2 |"), "{text}");
    assert!(
        text.contains("by project: headwork 251 · study 1"),
        "{text}"
    );
}

/// Whether the item has an entry of its own: a row, an "after" note, or a place in a parked epic's "with" list.
fn has_own_entry(text: &str, id: i64) -> bool {
    let number = format!("#{id}");
    text.contains(&format!("| **{number}**"))
        || text.contains(&format!("{number} after #"))
        || text
            .split("(with ")
            .skip(1)
            .filter_map(|rest| rest.split_once(')'))
            .any(|(folded, _)| folded.split(' ').any(|word| word == number))
}

#[test]
fn an_item_listed_only_as_parked_after_a_chart_has_its_own_entry() {
    let mut input = empty();
    input.items = (100..=104).map(item).collect();
    input.items[2].epic = true;
    input.items[1].parent = Some(102);
    input.items[1].waits = vec![100];
    input.items[4].parent = Some(102);
    input.items[4].waits = vec![100, 100];
    input.items[3].blocked = Some((BlockReason::Decision, None));
    let text = render(&input);
    assert!(text.contains("```mermaid"), "{text}");
    assert!(
        section(&text, "⏸️ Parked").contains("| **#103** | item 103 | your decision |"),
        "{text}"
    );
    for line in &input.items {
        assert!(
            has_own_entry(&text, line.id),
            "#{} missing in {text}",
            line.id
        );
    }
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "independent random facts of one item"
)]
#[derive(Debug, Clone)]
struct Seed {
    epic: bool,
    parent: Option<usize>,
    user: bool,
    not_before: bool,
    due: bool,
    waits: Vec<usize>,
    blocked: Option<usize>,
    running: bool,
}

fn seed() -> impl Strategy<Value = Seed> {
    (
        any::<bool>(),
        proptest::option::of(0..8_usize),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        proptest::collection::vec(0..8_usize, 0..3),
        proptest::option::of(0..8_usize),
        any::<bool>(),
    )
        .prop_map(
            |(epic, parent, user, not_before, due, waits, blocked, running)| Seed {
                epic,
                parent,
                user,
                not_before,
                due,
                waits,
                blocked,
                running,
            },
        )
}

fn built(seeds: &[Seed]) -> SnapshotInput {
    let reasons = [
        BlockReason::Depends,
        BlockReason::TaskLost,
        BlockReason::Partial,
        BlockReason::Decision,
        BlockReason::Event,
        BlockReason::DepCancelled,
        BlockReason::Paused,
        BlockReason::DepPaused,
    ];
    let id = |at: usize| 100 + i64::try_from(at).unwrap();
    let mut input = empty();
    for (at, seed) in seeds.iter().enumerate() {
        let mut line = item(id(at));
        line.epic = seed.epic;
        line.parent = seed.parent.filter(|_| !seed.epic).map(id);
        if seed.user {
            line.owner = BacklogOwner::User;
        }
        line.not_before = seed.not_before.then(|| date("2027-02-01"));
        line.due = seed.due.then(|| date("2026-12-01"));
        line.waits = seed.waits.iter().map(|&at| id(at)).collect();
        line.blocked = seed.blocked.map(|at| (reasons[at], None));
        if seed.running {
            input
                .tasks
                .push(task(&format!("t{at}"), Some(id(at)), "working", None));
        }
        input.items.push(line);
    }
    input
}

proptest! {
    #[test]
    fn every_open_item_appears_and_the_counts_match(seeds in proptest::collection::vec(seed(), 0..8)) {
        let input = built(&seeds);
        let text = render(&input);
        for line in &input.items {
            prop_assert!(has_own_entry(&text, line.id), "#{} missing in {}", line.id, text);
        }
        for (heading, word) in [
            ("🔴 Needs you", "need you"),
            ("🟢 Running now", "running"),
            ("⏸️ Parked", "parked"),
        ] {
            let count = rows(&text, heading);
            prop_assert!(text.contains(&format!("**{count} {word}**")), "{} {} in {}", count, word, text);
        }
    }
}

#[test]
fn lost_asks_held_comments_and_migration_notes_need_you() {
    let mut input = empty();
    input.lost.push(LostFact {
        id: 4,
        task: Some("headwork-a".to_owned()),
        question: "merge it?".to_owned(),
        waited_s: 60,
        reason: "the session ended".to_owned(),
    });
    input.comments.push(CommentFact {
        task: "headwork-b".to_owned(),
        count: 2,
        waiting_s: 600,
        reason: Some("parked".to_owned()),
    });
    input.notes.push(NoteFact {
        address: "headwork/2027-01-01-x".to_owned(),
        title: "Set a key".to_owned(),
    });
    let text = render(&input);
    let needs = section(&text, "🔴 Needs you");
    for row in [
        "Unanswered review ask 4: merge it? (ended: the session ended) | look at the result |",
        "| headwork-b | Pull request comments not delivered: 2, held: parked | resume the task |",
        "| migration | Set a key | ask the desk to run `headwork migrate apply headwork/2027-01-01-x` |",
    ] {
        assert!(needs.contains(row), "{row} missing in {needs}");
    }
    assert_eq!(rows(&text, "🔴 Needs you"), 3, "{text}");
    assert!(text.contains("🔴 **3 need you**"), "{text}");
}

#[test]
fn the_epic_bar_shows_done_of_total_and_is_full_only_when_all_are_done() {
    for (counts, shown) in [
        ((5, 2), "| ████░░░░░░ 2/5 |"),
        ((20, 19), "| █████████░ 19/20 |"),
        ((5, 5), "| ██████████ 5/5 |"),
    ] {
        let mut input = empty();
        let mut epic = item(10);
        epic.epic = true;
        input.items.push(epic);
        input.epic_counts.insert(10, counts);
        let text = render(&input);
        assert!(text.contains(shown), "{shown} missing in {text}");
    }
}

#[test]
fn an_item_blocked_on_a_decision_is_parked_and_does_not_need_you() {
    let mut input = empty();
    let mut noted = item(1);
    noted.blocked = Some((BlockReason::Decision, Some("which way".to_owned())));
    let mut bare = item(2);
    bare.blocked = Some((BlockReason::Decision, None));
    input.items = vec![noted, bare];
    let text = render(&input);
    let parked = section(&text, "⏸️ Parked");
    assert!(parked.contains("| **#1** | item 1 | which way |"), "{text}");
    assert!(
        parked.contains("| **#2** | item 2 | your decision |"),
        "{text}"
    );
    assert!(text.contains("🔴 **0 need you**"), "{text}");
    assert!(text.contains("Nothing waits on you."), "{text}");
}

#[test]
fn a_decision_blocked_epic_folds_its_children_and_draws_no_chart() {
    let mut input = empty();
    let mut epic = item(10);
    epic.epic = true;
    epic.blocked = Some((BlockReason::Decision, None));
    input.items.push(epic);
    for id in 11..=14 {
        let mut child = item(id);
        child.parent = Some(10);
        if id > 11 {
            child.waits = vec![id - 1];
        }
        input.items.push(child);
    }
    let text = render(&input);
    assert!(!text.contains("```mermaid"), "{text}");
    assert!(
        section(&text, "⏸️ Parked")
            .contains("| **#10** | item 10 (with #11 #12 #13 #14) | your decision |"),
        "{text}"
    );
    assert!(!section(&text, "📅 Next").contains("#11"), "{text}");
}

#[test]
fn a_passed_start_without_a_due_day_is_ready_not_overdue() {
    let mut input = empty();
    let mut started = item(1);
    started.not_before = Some(date("2026-12-29"));
    input.items.push(started);
    let text = render(&input);
    assert!(
        section(&text, "📅 Next").contains("| Tue 29 Dec · ready | **#1** |"),
        "{text}"
    );
    assert!(text.contains("**next:** #1 ready"), "{text}");
    assert!(!text.contains("overdue"), "{text}");
}
