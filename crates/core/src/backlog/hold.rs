//! Start holds (`docs/decisions/2026-12-07-start-holds.md`): a task that plans a store migration or works on a me-sim
//! scene does not start while another live task of its project does the same.
//!
//! Pure: the store gathers the facts of the candidate and of the live tasks, the start guard and the runners act on the
//! answer.

use std::fmt;

/// What a task plans that can collide with another task: a store migration, a me-sim scene.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskHolds {
    /// The task adds a numbered store migration.
    pub migration: bool,
    /// The me-sim scene the task works on.
    pub scene: Option<String>,
}

impl TaskHolds {
    /// The holds of a task that plans `migration` and names `scene`; a blank scene is none.
    #[must_use]
    pub fn new(migration: bool, scene: Option<&str>) -> Self {
        Self {
            migration,
            scene: scene
                .map(str::trim)
                .filter(|scene| !scene.is_empty())
                .map(str::to_owned),
        }
    }
}

/// A task's facts for [`start_hold`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoldFacts {
    /// The task's id; a candidate that is not a task yet (a planned item) uses `0`.
    pub id: i64,
    /// The lead the task is a part of.
    pub parent: Option<i64>,
    /// `<project>-<slug>`.
    pub name: String,
    /// The project.
    pub project: String,
    /// What it plans.
    pub holds: TaskHolds,
    /// The epic it is a child of while that epic runs on an integration branch.
    pub integration_epic: Option<i64>,
}

/// What a start is held for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HoldKind {
    /// Another task plans a store migration in the same project.
    Migration,
    /// Another task works on the same scene.
    Scene(String),
}

/// A start held by a live task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartHold {
    /// What the hold is for.
    pub kind: HoldKind,
    /// The live task that holds it, `<project>-<slug>`.
    pub holder: String,
    /// The project both belong to.
    pub project: String,
}

impl fmt::Display for StartHold {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            HoldKind::Migration => write!(
                f,
                "held: task {} holds a planned store migration in project {}; this task starts when it closes",
                self.holder, self.project
            ),
            HoldKind::Scene(scene) => write!(
                f,
                "held: task {} works on scene {scene} in project {}; this task starts when it closes",
                self.holder, self.project
            ),
        }
    }
}

/// The hold that keeps `candidate` from starting, if any: the first of `live` (the tasks neither queued nor closed) that
/// plans a store migration or works on a scene the candidate does too.
///
/// The candidate itself, its lead and its parts never hold it. Two tasks that are children of one integration epic do not
/// hold each other's migration: that epic keeps its one migration on its integration branch.
#[must_use]
pub fn start_hold(candidate: &HoldFacts, live: &[HoldFacts]) -> Option<StartHold> {
    live.iter()
        .filter(|other| other.id != candidate.id)
        .filter(|other| other.project == candidate.project)
        .filter(|other| other.parent != Some(candidate.id))
        .filter(|other| candidate.parent.is_none_or(|lead| other.id != lead))
        .find_map(|other| {
            let kind = hold_kind(candidate, other)?;
            Some(StartHold {
                kind,
                holder: other.name.clone(),
                project: other.project.clone(),
            })
        })
}

fn hold_kind(candidate: &HoldFacts, other: &HoldFacts) -> Option<HoldKind> {
    let same_epic = matches!(
        (candidate.integration_epic, other.integration_epic),
        (Some(a), Some(b)) if a == b
    );
    if candidate.holds.migration && other.holds.migration && !same_epic {
        return Some(HoldKind::Migration);
    }
    match (&candidate.holds.scene, &other.holds.scene) {
        (Some(a), Some(b)) if a.trim() == b.trim() => Some(HoldKind::Scene(a.trim().to_owned())),
        _ => None,
    }
}
