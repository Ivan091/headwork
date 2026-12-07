//! The start hold rule: a store migration and a me-sim scene, per project, with the lead and integration epic exemptions.

#![expect(clippy::expect_used, reason = "tests fail loudly")]

use headwork_core::backlog::{HoldCandidate, HoldFacts, HoldKind, TaskHolds, start_hold};

fn facts(id: i64, project: &str, migration: bool, scene: Option<&str>) -> HoldFacts {
    HoldFacts {
        id,
        parent: None,
        name: format!("{project}-t{id}"),
        project: project.to_owned(),
        holds: TaskHolds::new(migration, scene),
        integration_epic: None,
    }
}

fn kind(candidate: &HoldFacts, live: &[HoldFacts]) -> Option<HoldKind> {
    start_hold(&HoldCandidate::from(candidate), live).map(|hold| hold.kind)
}

#[test]
fn migrations_hold_within_a_project_only() {
    let candidate = facts(1, "p", true, None);
    assert_eq!(
        kind(&candidate, &[facts(2, "p", true, None)]),
        Some(HoldKind::Migration),
        "both plan one"
    );
    assert_eq!(
        kind(&candidate, &[facts(2, "q", true, None)]),
        None,
        "other project"
    );
    assert_eq!(
        kind(&candidate, &[facts(2, "p", false, None)]),
        None,
        "holder plans none"
    );
    assert_eq!(
        kind(&facts(1, "p", false, None), &[facts(2, "p", true, None)]),
        None,
        "candidate plans none"
    );
}

#[test]
fn children_of_one_integration_epic_do_not_hold_each_other() {
    let mut candidate = facts(1, "p", true, None);
    candidate.integration_epic = Some(7);
    let mut same = facts(2, "p", true, None);
    same.integration_epic = Some(7);
    let mut other = facts(3, "p", true, None);
    other.integration_epic = Some(8);
    assert_eq!(kind(&candidate, &[same]), None, "same epic");
    assert_eq!(
        kind(&candidate, &[other]),
        Some(HoldKind::Migration),
        "other epic"
    );
    assert_eq!(
        kind(&candidate, &[facts(4, "p", true, None)]),
        Some(HoldKind::Migration),
        "holder outside an epic"
    );
    assert_eq!(
        kind(
            &facts(1, "p", true, None),
            &[{
                let mut inside = facts(2, "p", true, None);
                inside.integration_epic = Some(7);
                inside
            }]
        ),
        Some(HoldKind::Migration),
        "candidate outside an epic"
    );
}

#[test]
fn scenes_hold_when_equal() {
    let candidate = facts(1, "p", false, Some("sand"));
    assert_eq!(
        kind(&candidate, &[facts(2, "p", false, Some(" sand "))]),
        Some(HoldKind::Scene("sand".to_owned())),
        "same scene, trimmed"
    );
    assert_eq!(
        kind(&candidate, &[facts(2, "p", false, Some("water"))]),
        None,
        "other scene"
    );
    assert_eq!(
        kind(&candidate, &[facts(2, "p", false, None)]),
        None,
        "holder names none"
    );
    assert_eq!(
        kind(
            &facts(1, "p", false, None),
            &[facts(2, "p", false, Some("sand"))]
        ),
        None,
        "candidate names none"
    );
    assert_eq!(
        kind(&candidate, &[facts(2, "q", false, Some("sand"))]),
        None,
        "other project"
    );
}

#[test]
fn a_lead_and_its_parts_do_not_hold_each_other() {
    let lead = facts(1, "p", true, Some("sand"));
    let mut part = facts(2, "p", true, Some("sand"));
    part.parent = Some(1);
    assert_eq!(
        kind(&part, std::slice::from_ref(&lead)),
        None,
        "part vs lead"
    );
    assert_eq!(
        kind(&lead, std::slice::from_ref(&part)),
        None,
        "lead vs part"
    );
    let mut sibling = facts(3, "p", false, Some("sand"));
    sibling.parent = Some(1);
    assert_eq!(
        kind(&sibling, &[lead, part]),
        Some(HoldKind::Scene("sand".to_owned())),
        "two parts of one lead on one scene"
    );
}

#[test]
fn the_candidate_itself_is_ignored_and_the_text_names_the_holder() {
    let candidate = facts(1, "p", true, Some("sand"));
    assert_eq!(
        start_hold(
            &HoldCandidate::from(&candidate),
            std::slice::from_ref(&candidate)
        ),
        None
    );
    let hold = start_hold(
        &HoldCandidate::from(&candidate),
        &[facts(2, "p", true, None)],
    )
    .expect("held");
    assert_eq!(
        hold.to_string(),
        "held: task p-t2 holds a planned store migration in project p; this task starts when it closes"
    );
    let hold = start_hold(
        &HoldCandidate::from(&facts(1, "p", false, Some("sand"))),
        &[facts(2, "p", false, Some("sand"))],
    )
    .expect("held");
    assert_eq!(
        hold.to_string(),
        "held: task p-t2 works on scene sand in project p; this task starts when it closes"
    );
}

#[test]
fn a_planned_item_is_held_by_a_live_task_and_never_confused_with_task_zero() {
    let item = HoldCandidate {
        task: None,
        parent: None,
        project: "p".to_owned(),
        holds: TaskHolds::new(true, None),
        integration_epic: None,
    };
    let mut zero = facts(0, "p", true, None);
    assert_eq!(
        start_hold(&item, std::slice::from_ref(&zero)).map(|hold| hold.kind),
        Some(HoldKind::Migration),
        "a task with id 0 still holds an item"
    );
    zero.parent = Some(0);
    let mut child = facts(5, "p", true, None);
    child.parent = Some(0);
    assert_eq!(
        start_hold(&item, &[zero, child]).map(|hold| hold.kind),
        Some(HoldKind::Migration),
        "a task whose parent is 0 holds an item"
    );
}
