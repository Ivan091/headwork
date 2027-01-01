//! The analyzer's own tools (`docs/backlog.md`, section 15, idea flow F2).
//!
//! `analysis_brief` stores a plain item's plan, `analysis_split` makes it an epic, and `analysis_finish` writes the plan
//! file's fixed headings, blocks the item for the user's review and carries out the outcome: Go (the default) starts it
//! (backlog #387), Park moves it back to the backlog, Drop cancels it, and a `reject` with no pick and no park stays in
//! Review. Park comes from the user's pick, a park request, or the analyzer's `park` words; the answers and a pick come from
//! the user's own `AskUserQuestion` replies, which the `PostToolUse` hook records ([`record_grill`]).
//!
//! Each tool resolves the calling task as the analyzer of its item ([`Analyzer::of`]) and acts only while the item is under
//! analysis: in progress and linked to that task.

use anyhow::{Result, anyhow, bail};
use headwork_core::Actor;
use headwork_core::backlog::{
    AnalysisReport, BacklogActor, BacklogItem, BacklogStatus, BlockReason, Closing, GRILL_HEADER,
    GoQuestion, GrillAnswer, GrillPick, ItemKind, ItemStatus, MoveVia, OutputKind, Relation,
    Target, Verdict, VerdictFacts, check_verdict, disposition_pick, meta_digest, needs_number,
    number_of, plan_meta, previous_digest, ready_note, render_answers_decided, render_plan,
    verdict_line,
};
use headwork_core::guard::grants::brief_writes;
use headwork_core::proposals::is_proposals_header;
use headwork_store::{
    AnalysisFinish, BacklogEdit, BacklogFilter, BacklogMove, GoAnswer, GrillReply, Replaces, Store,
    Task, TaskId,
};
use serde::Serialize;
use serde_json::Value;

use super::Env;
use super::backlog::{Change, changed, edit_for, planned_item_project};
use super::epic::{BriefOf, DEFAULT_CHILD_KIND, PlanFields, analysis_file, epic_of, go_checked};
use super::outputs::ANALYSIS_PLAN_TITLE;

/// What the analyzer does once `analysis_finish` carried out the pick.
pub const NEXT_AFTER_FINISH: &str = "commit and push the plan file, send the finished plan file again with SendUserFile, send \
     `report` one line, then call `done`";

/// What the analyzer does once `analysis_finish` carried out the pick and the plan file is home-local: nothing is committed.
pub const NEXT_AFTER_FINISH_HOME: &str = "the plan file lies in headwork's home and is stored on the ticket: push nothing, send \
     the finished plan file again with SendUserFile, send `report` one line, then call `done`";

/// The title of the item's `decision` output that holds the grill's answers and pick, rebuilt from the events after each
/// answered ask, so it replaces its older copy ([`Replaces::SameTitle`]).
pub const ANSWERS_OUTPUT_TITLE: &str = "The user's answers";

/// The reason of the cancel a Drop at the grill makes.
pub const DROP_REASON: &str = "dropped at the grill";

/// The analyzer of a backlog item: its own task and the item recorded on it.
#[derive(Debug, Clone, Copy)]
pub struct Analyzer<'a> {
    /// The analyzer's own task.
    pub task: &'a Task,
    /// The item it analyzes.
    pub item: i64,
}

impl<'a> Analyzer<'a> {
    /// The analyzer `task` is: an explorer whose recorded item it was linked to by a move of kind `analyze`.
    ///
    /// # Errors
    ///
    /// Fails when the store does.
    pub fn of(store: &Store, task: &'a Task) -> Result<Option<Self>> {
        let Some(item) = epic_of(task) else {
            return Ok(None);
        };
        Ok(store
            .is_analyzer(item, task.id)?
            .then_some(Self { task, item }))
    }

    /// Whether its item is under analysis: in progress and linked to this task.
    ///
    /// # Errors
    ///
    /// Fails when the store does.
    pub fn analyzing(&self, store: &Store) -> Result<bool> {
        let item = store.backlog_item(self.item)?;
        Ok(self.under_analysis(&item))
    }

    fn under_analysis(&self, item: &BacklogItem) -> bool {
        item.draft.status == BacklogStatus::InProgress
            && item.task.as_ref().map(|task| task.id) == Some(self.task.id.0)
    }

    /// Its item, refused unless it is under analysis by this task, naming where it stands.
    fn item(&self, store: &Store) -> Result<BacklogItem> {
        let item = store.backlog_item(self.item)?;
        if self.under_analysis(&item) {
            return Ok(item);
        }
        let id = self.item;
        let status = &item.draft.status;
        if store.analysis_blocked(id)? {
            bail!(
                "#{id} is {status}: its analysis is already finished and waits for the user's review; nothing is left to do \
                 but `done`"
            );
        }
        bail!(
            "#{id} is {status}, not under analysis by your task: the analysis tools act only while it is"
        )
    }
}

/// Stores the plan of the analyzer's plain item for a single-task verdict, and exports.
///
/// The plan is its brief (required, under `plan_add`'s rules: no `Writes:` line), task kind (`code` when absent), model
/// and review level, and its `touches`: the path globs the task changes, checked by `parse_touches` and stored for the
/// shadow would-hold (nothing is refused for an overlap).
///
/// # Errors
///
/// Fails when the item is not under analysis, is an epic, the brief is empty or holds a `Writes:` line, a field is invalid,
/// the item's project is not one its start can spawn in (`planned_item_project`), or the store fails.
pub fn brief(
    store: &mut Store,
    env: &Env<'_>,
    analyzer: &Analyzer<'_>,
    brief: &str,
    fields: &PlanFields,
    touches: &[String],
) -> Result<Change> {
    let item = analyzer.item(store)?;
    if item.kind == ItemKind::Epic {
        bail!(
            "#{} is an epic: plan its children with `plan_add`; `analysis_brief` is for a plain item that one task does",
            item.id
        );
    }
    let touches = headwork_core::backlog::parse_touches(touches)?;
    let fields = PlanFields {
        brief: Some(brief.to_owned()),
        ..fields.clone()
    };
    let mut plan = fields.checked_as(BriefOf::Item)?;
    plan.task_kind = plan
        .task_kind
        .or_else(|| Some(DEFAULT_CHILD_KIND.to_owned()));
    planned_item_project(env.config, &item.draft.project)?;
    if let Some(brief) = plan.brief.as_deref() {
        go_checked(
            env,
            &item.draft.project,
            plan.task_kind.as_deref().unwrap_or(DEFAULT_CHILD_KIND),
            brief,
            BriefOf::Item,
        )?;
    }
    let edit = BacklogEdit {
        plan: headwork_store::ItemPlan {
            loop_spec: None,
            ..plan
        },
        loop_change: fields.loop_change,
        ..BacklogEdit::default()
    };
    let change = edit_for(store, env, item.id, &edit, Some(analyzer.task.id))?;
    store.set_item_touches(item.id, &touches)?;
    Ok(change)
}

/// What `analysis_split` did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Split {
    /// The item, now an epic.
    pub item: i64,
    /// The change and its export.
    #[serde(flatten)]
    pub change: Change,
    /// What the analyzer does next.
    pub next: &'static str,
}

/// Makes the analyzer's item an epic ([`Store::make_epic`]), once and never back, and exports.
///
/// The `plan_*` tools reach the analyzer from then on. A brief stored before stays.
///
/// # Errors
///
/// Fails when the item is not under analysis, the item-to-epic guard refuses (an epic already), or the store fails.
pub fn split(store: &mut Store, env: &Env<'_>, analyzer: &Analyzer<'_>) -> Result<Split> {
    let item = analyzer.item(store)?;
    let made = store.make_epic(item.id, analyzer.task.id, env.actor)?;
    Ok(Split {
        item: made.id,
        change: changed(&[made]),
        next: "the `plan_*` tools now reach it: add its children with `plan_add`, order them with `plan_depend`, check them \
               with `plan_list`, then call `analysis_finish` with verdict `epic`",
    })
}

/// What `analysis_finish` did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finished {
    /// The item.
    pub item: i64,
    /// The verdict line written under `## Verdict`.
    pub verdict: String,
    /// The plan file.
    pub plan_file: String,
    /// The user's pick at the grill, carried out.
    pub pick: Option<GrillPick>,
    /// How the outcome came about, when it was not a recorded answer.
    pub pick_how: Option<String>,
    /// Where the item stands now.
    #[serde(flatten)]
    pub status: BacklogStatus,
    /// The change and its export.
    #[serde(flatten)]
    pub change: Change,
    /// What the analyzer does next.
    pub next: String,
}

/// How `analysis_finish` came to its outcome: the pick (none: a `reject` left in Review) and how it came about.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Outcome {
    pick: Option<GrillPick>,
    how: Option<String>,
}

fn outcome(
    store: &mut Store,
    analyzer: &Analyzer<'_>,
    verdict: Verdict,
    park: Option<&str>,
) -> Result<Outcome> {
    let task = analyzer.task.id;
    let item = analyzer.item;
    let requested = store.park_requested(task, item)?;
    if let Some(pick) = store.grill_pick(task, item)?
        && !(pick == GrillPick::Go && requested)
    {
        let how = match (pick, store.analyzer_park_words(task, item)?) {
            (GrillPick::Park, Some(words)) => Some(format!("\"{words}\", the analyzer")),
            _ => None,
        };
        return Ok(Outcome {
            pick: Some(pick),
            how,
        });
    }
    if requested {
        return Ok(Outcome {
            pick: Some(GrillPick::Park),
            how: Some("requested by the user".to_owned()),
        });
    }
    if let Some(words) = park {
        let words = words.trim();
        if words.is_empty() {
            bail!(
                "`park` is the user's own words, quoted: from the item text, a note, the `analyze` note or what the user typed in \
                 your pane; leave it out when the user did not say to park the item"
            );
        }
        store.record_analyzer_park(task, item, words)?;
        return Ok(Outcome {
            pick: Some(GrillPick::Park),
            how: Some(format!("\"{words}\", the analyzer")),
        });
    }
    if verdict == Verdict::Reject {
        return Ok(Outcome {
            pick: None,
            how: None,
        });
    }
    Ok(Outcome {
        pick: Some(GrillPick::Go),
        how: Some("default".to_owned()),
    })
}

/// Finishes the analysis and carries out its outcome: the user's pick, else a park request, else the analyzer's `park`
/// words, else Go.
///
/// Checks, in order: the verdict against the item ([`check_verdict`]); the outcome, in that order: the pick of this analyzer
/// on its item since it was linked ([`Store::grill_pick`], from the hook, so an analyzer that still asks keeps working),
/// else a park request ([`Store::park_requested`]: `backlog later` during the analysis or `backlog analyze --park`), else
/// `park` (the user's words, quoted, logged as the analyzer's Park pick), else Go. A `reject` with none of them stays in
/// Review: the item is blocked `decision` with the note `analysis ready: reject` and nothing moves after the block. A
/// recorded Go does not come with the verdict `reject`. A `reject` with a [`Closing`] and no pick closes the item instead:
/// done when the work is there already, cancelled as a duplicate, which also links the two and leaves what this one
/// reported on the other while it is open. Then it rebuilds the answers output [`ANSWERS_OUTPUT_TITLE`] from
/// the events, writes the fixed headings into the plan file ([`render_plan`], keeping the analyzer's own sections;
/// `## Answers` holds the grill's answers but the `Go` question, then how the outcome came about) and stores it as the
/// `plan` output. Then, in one transaction ([`Store::finish_analysis`]), it blocks the item `decision` with the note
/// `analysis ready: <verdict>, <pick>` by a move of kind `analysis`; for Go it unblocks it back to in progress (the start,
/// which the guard allows the analyzer unless the user parked it); for a Drop of an epic it cancels each child that
/// [`drop_cancels_child`](headwork_core::backlog::drop_cancels_child) takes (open, in the backlog, in progress or
/// blocked, and no live task works on it) with the reason [`DROP_REASON`]; and for Park it moves the item back to the
/// backlog (a later) or for Drop cancels it with that reason, all `via grill`. Then it exports, and after a Go starts the
/// item as the user's start from Review does (`backlog::start_analyzed`), acting as headwork
/// ([`Actor::Hook`]), since a worker links no task but its own: a plain item spawns its task
/// from its stored plan. An epic is only moved: the epic runner holds it while the analyzer lives (a live task records
/// it), and the queue pump after the analyzer's close starts its children.
///
/// The file and the outputs are written before the moves, which are all or nothing, so a retry after a failure writes the
/// same text again. A spawn that fails after the commit is said in `spawn_failed`, never returned.
///
/// # Errors
///
/// Fails when the item is not under analysis, the verdict does not fit it, `park` is empty, the user picked Go
/// with the verdict `reject`, an output or the plan file cannot be read or written, the guard refuses a move, or the
/// store fails.
pub fn finish(
    store: &mut Store,
    env: &Env<'_>,
    analyzer: &Analyzer<'_>,
    report: &AnalysisReport,
    (verdict, park, title, closing): (Verdict, Option<&str>, Option<&str>, Option<&Closing>),
    follow_ups: &[FollowUp],
) -> Result<Finished> {
    let title = title.map(headwork_core::backlog::check_title).transpose()?;
    let item = analyzer.item(store)?;
    let (children, open_children) = checked_verdict(store, &item, verdict)?;
    let duplicate = duplicate_of(store, closing)?;
    let Outcome { pick, how } = outcome(store, analyzer, verdict, park)?;
    if pick == Some(GrillPick::Go) && verdict == Verdict::Reject {
        bail!(
            "the user picked Go but the verdict is `reject`: change the verdict to `single` or `epic`, or ask again \
             (on a reject, recommend Drop or Park)"
        );
    }
    let item = retitled(store, item, title)?;
    let line = verdict_line(verdict, open_children);
    refuse_open_proposals(store, analyzer, pick, report)?;
    let accepted = pick.is_none()
        && verdict == Verdict::Reject
        && super::proposals::accepted_go(store, analyzer.task, item.id)?;
    let closing = closing.filter(|_| pick.is_none());
    apply_follow_ups(store, env, analyzer, accepted, follow_ups)?;
    if let Some(other) = duplicate.filter(|_| pick.is_none()) {
        leave_on_other(store, env, analyzer, (&item, &other), report.summary())?;
    }
    let answers = store_answers(store, env, analyzer.task, item.id)?;
    let decisions = super::proposals::decisions_text(store, analyzer.task, item.id)?;
    let report = report
        .clone()
        .with_grill(answers, pick)
        .with_decisions(&decisions)
        .with_pick_how(how.clone());
    let (path, exported) = store_finished_plan(
        store,
        env,
        analyzer.task,
        &item,
        &children,
        (&report, &line),
    )?;
    let paused = pick == Some(GrillPick::Go) && !store.dispatch()?.is_running();
    let closes = closing
        .map(|closing| Closes::Reason(closing, closing.why()))
        .or_else(|| accepted.then_some(Closes::Accepted));
    let note = match (&closes, pick) {
        (Some(Closes::Accepted), _) => format!("{}, done", ready_note(&line)),
        (Some(Closes::Reason(_, why)), _) => format!("{}, {why}", ready_note(&line)),
        (None, None) => ready_note(&line),
        (None, Some(pick)) => format!("{}, {pick}", ready_note(&line)),
    };
    let finish = finish_moves(
        (analyzer, env),
        (pick, closes.as_ref(), paused),
        (note, item.kind == ItemKind::Epic),
    );
    let finished = store.finish_analysis(item.id, &finish)?;
    let status = finished.item.draft.status.clone();
    let cancelled = finished.cancelled.len();
    let left_open = finished.kept_open.len();
    let mut items = vec![finished.item];
    items.extend(finished.cancelled);
    let mut change = changed(&items);
    if paused {
        record_go(store, item.id)?;
    } else if pick == Some(GrillPick::Go) {
        start_on_go(store, env, item.id, &mut change)?;
    }
    let next = if let Some(closes) = &closes {
        closes.next(item.id)
    } else if paused {
        paused_next(exported)
    } else {
        next_after(
            pick,
            item.kind,
            (cancelled, left_open),
            change.spawn_failed.is_some(),
            exported,
        )
    };
    Ok(Finished {
        item: item.id,
        verdict: line,
        plan_file: path,
        pick,
        pick_how: how,
        status,
        change,
        next,
    })
}

/// How a finished `reject` with no pick closes its item.
enum Closes<'a> {
    /// The user accepted every proposal: the report is the outcome.
    Accepted,
    /// The analyzer gave a reason that leaves nothing to decide, with its line.
    Reason(&'a Closing, String),
}

impl Closes<'_> {
    fn next(&self, item: i64) -> String {
        let done = match self {
            Self::Accepted => {
                "the item is done, the report is its outcome, and the items that depend on it start"
                    .to_owned()
            }
            Self::Reason(_, why) => format!(
                "#{item} is closed ({why}; `backlog_reopen` undoes it): say that in one line in your `report`"
            ),
        };
        format!("{done}: {NEXT_AFTER_FINISH_HOME}")
    }
}

/// The item a duplicate names, refused when it is unknown or cancelled.
fn duplicate_of(store: &Store, closing: Option<&Closing>) -> Result<Option<BacklogItem>> {
    let Some(Closing::Duplicate(other)) = closing else {
        return Ok(None);
    };
    let other = store.backlog_item(*other)?;
    if other.draft.status.kind() == ItemStatus::Cancelled {
        bail!(
            "#{} is cancelled: a duplicate names an item that keeps the work",
            other.id
        );
    }
    Ok(Some(other))
}

/// Links `item` to the item it duplicates and, while that one is open, stores there what this one reported.
fn leave_on_other(
    store: &mut Store,
    env: &Env<'_>,
    analyzer: &Analyzer<'_>,
    (item, other): (&BacklogItem, &BacklogItem),
    summary: &str,
) -> Result<()> {
    store.relate_backlog_items(item.id, other.id, Relation::DuplicateOf, env.actor)?;
    if !other.draft.status.is_open() {
        return Ok(());
    }
    let title = format!("Duplicate #{}", item.id);
    let body = format!(
        "#{} was closed as a duplicate of this item. It reported:\n\n{}\n\nIts analysis:\n\n{summary}",
        item.id, item.draft.text
    );
    super::outputs::add(
        store,
        env,
        &super::outputs::OutputRequest {
            item_id: other.id,
            task_id: Some(analyzer.task.id.0),
            kind: OutputKind::Note,
            title: &title,
            body: Some(&body),
            path: None,
            url: None,
            meta: None,
            created_by: &analyzer.task.name.to_string(),
            replaces: Replaces::SameTitle,
        },
    )?;
    Ok(())
}

/// A note the analyzer leaves on another item, as an accepted proposal asks: a re-scope, a correction, a drop of a sibling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FollowUp {
    /// The item it is left on.
    pub item: i64,
    /// What the user accepted, for whoever works on that item.
    pub note: String,
}

/// The title of the `decision` output a follow-up is stored under on the other item.
pub const FOLLOW_UP_TITLE: &str = "Follow-up from an accepted analysis";

/// Stores each follow-up as a `decision` output on its item, headed by the analyzed item, replacing an earlier one from the
/// same analyzer (so a retry writes the same text again).
///
/// Refused unless the user accepted the proposals and the analysis closes the item (`closes`), so a follow-up always
/// stands for a decision the user made; the item must be another open item.
fn apply_follow_ups(
    store: &mut Store,
    env: &Env<'_>,
    analyzer: &Analyzer<'_>,
    closes: bool,
    follow_ups: &[FollowUp],
) -> Result<()> {
    if follow_ups.is_empty() {
        return Ok(());
    }
    if !closes && !super::proposals::accepted_go(store, analyzer.task, analyzer.item)? {
        bail!(
            "`follow_ups` carry out proposals the user accepted: no accepted round was found, so put them to the user first"
        );
    }
    for follow_up in follow_ups {
        if follow_up.item == analyzer.item {
            bail!(
                "a follow-up names another item than the analyzed #{}",
                analyzer.item
            );
        }
        if follow_up.note.trim().is_empty() {
            bail!("the follow-up for #{} has no note", follow_up.item);
        }
        let target = store.backlog_item(follow_up.item)?;
        if !target.draft.status.is_open() {
            bail!(
                "#{} is {}: a follow-up goes only to an open item",
                follow_up.item,
                target.draft.status
            );
        }
    }
    for follow_up in follow_ups {
        let body = format!(
            "From the accepted analysis of #{}:\n\n{}",
            analyzer.item,
            follow_up.note.trim()
        );
        let title = format!("{FOLLOW_UP_TITLE} (#{})", analyzer.item);
        super::outputs::add(
            store,
            env,
            &super::outputs::OutputRequest {
                item_id: follow_up.item,
                task_id: Some(analyzer.task.id.0),
                kind: OutputKind::Decision,
                title: &title,
                body: Some(&body),
                path: None,
                url: None,
                meta: None,
                created_by: &analyzer.task.name.to_string(),
                replaces: Replaces::SameTitle,
            },
        )?;
    }
    Ok(())
}

/// The block and the follow-up moves `analysis_finish` makes for its outcome.
fn finish_moves<'a>(
    (analyzer, env): (&Analyzer<'_>, &Env<'_>),
    (pick, closes, paused): (Option<GrillPick>, Option<&'a Closes<'a>>, bool),
    (note, is_epic): (String, bool),
) -> AnalysisFinish<'a> {
    let block = BacklogMove {
        actor_task: Some(analyzer.task.id),
        ..BacklogMove::new(
            Target::Blocked {
                reason: BlockReason::Decision,
                note: Some(note),
            },
            BacklogActor::Worker,
            env.actor,
            true,
        )
        .with_via(MoveVia::Analysis)
    };
    let grill = |target: Target| BacklogMove {
        actor_task: Some(analyzer.task.id),
        ..BacklogMove::new(target, BacklogActor::Worker, env.actor, true).with_via(MoveVia::Grill)
    };
    AnalysisFinish {
        block,
        then: match pick {
            None => closes.map(|closes| match closes {
                Closes::Accepted => grill(Target::Done),
                Closes::Reason(Closing::Done(_), why) => grill(Target::Done).with_reason(Some(why)),
                Closes::Reason(Closing::Duplicate(_), why) => {
                    grill(Target::Cancelled).with_reason(Some(why))
                }
            }),
            Some(GrillPick::Go) if paused => None,
            Some(GrillPick::Go) => Some(grill(Target::Unblock)),
            Some(GrillPick::Park) => Some(grill(Target::Backlog)),
            Some(GrillPick::Drop) => Some(grill(Target::Cancelled).with_reason(Some(DROP_REASON))),
        },
        cancel_children: match closes {
            Some(Closes::Reason(_, why)) => Some(why.as_str()),
            Some(Closes::Accepted) | None => (pick == Some(GrillPick::Drop)).then_some(DROP_REASON),
        }
        .filter(|_| is_epic)
        .map(|why| grill(Target::Cancelled).with_reason(Some(why))),
        closing: match closes {
            Some(Closes::Reason(closing, _)) => Some(closing),
            Some(Closes::Accepted) | None => None,
        },
    }
}

/// `item` with `title` as its title, written to the store when it differs.
fn retitled(store: &mut Store, item: BacklogItem, title: Option<String>) -> Result<BacklogItem> {
    let Some(title) = title.filter(|title| *title != item.title) else {
        return Ok(item);
    };
    Ok(store.edit_backlog_item(
        item.id,
        &BacklogEdit {
            title: Some(title),
            ..BacklogEdit::default()
        },
        Actor::Hook,
    )?)
}

/// Records the user's go on item `id` while dispatch is paused, as headwork, so the item runner starts it after the resume.
fn record_go(store: &mut Store, id: i64) -> Result<()> {
    store.edit_backlog_item(
        id,
        &BacklogEdit {
            go: Some(true),
            ..BacklogEdit::default()
        },
        Actor::Hook,
    )?;
    Ok(())
}

/// What the analyzer does after a Go recorded under a dispatch pause.
fn paused_next(exported: bool) -> String {
    let after = if exported {
        NEXT_AFTER_FINISH
    } else {
        NEXT_AFTER_FINISH_HOME
    };
    format!(
        "dispatch is paused: the go is recorded and nothing was spawned; the item starts when `headwork dispatch resume` runs: {after}"
    )
}

/// The item's children and how many are not cancelled, after `verdict` is checked against the item ([`check_verdict`]).
fn checked_verdict(
    store: &Store,
    item: &BacklogItem,
    verdict: Verdict,
) -> Result<(Vec<BacklogItem>, usize)> {
    let has_brief = store
        .backlog_plan(item.id)?
        .brief
        .is_some_and(|brief| !brief.trim().is_empty());
    let children = store.backlog_items(&BacklogFilter {
        epic: Some(item.id),
        ..BacklogFilter::default()
    })?;
    let open_children = children
        .iter()
        .filter(|child| child.draft.status.kind() != ItemStatus::Cancelled)
        .count();
    check_verdict(
        verdict,
        VerdictFacts {
            kind: item.kind,
            has_brief,
            open_children,
        },
    )
    .map_err(|refusal| anyhow!("{refusal}"))?;
    match verdict {
        Verdict::Single => require_number(store, item)?,
        Verdict::Epic => {
            for child in children
                .iter()
                .filter(|child| child.draft.status.kind() != ItemStatus::Cancelled)
            {
                require_number(store, child)?;
            }
        }
        Verdict::Reject => {}
    }
    Ok((children, open_children))
}

/// The number line of `item` when its project needs one: in its text, its notes or its stored brief.
///
/// # Errors
///
/// Fails naming the item when a headwork item carries no usable `Number:` line, or the store fails.
pub(super) fn require_number(store: &Store, item: &BacklogItem) -> Result<()> {
    if !needs_number(&item.draft.project) {
        return Ok(());
    }
    let brief = store.backlog_plan(item.id)?.brief.unwrap_or_default();
    let notes = item.draft.notes.join("\n");
    number_of([item.draft.text.as_str(), notes.as_str(), brief.as_str()])
        .map(drop)
        .map_err(|refusal| anyhow!("#{} carries no number: {refusal}", item.id))
}

/// Writes the plan file of `item` and stores it as its `plan` output with the fixed fields in `meta`; returns the file and
/// whether it lies under a notes root (exported, so the analyzer commits and pushes it).
fn store_finished_plan(
    store: &mut Store,
    env: &Env<'_>,
    task: &Task,
    item: &BacklogItem,
    children: &[BacklogItem],
    (report, line): (&AnalysisReport, &str),
) -> Result<(String, bool)> {
    let path = plan_file(env, task, item);
    let text = write_plan(&path, report, line)?;
    let exported = super::outputs::exportable(env, &path);
    let listed: Vec<(i64, &str)> = children
        .iter()
        .filter(|child| child.draft.status.kind() != ItemStatus::Cancelled)
        .map(|child| (child.id, child.draft.text.as_str()))
        .collect();
    let meta = plan_meta(report, line, &listed);
    super::outputs::store_plan(
        store,
        env,
        task,
        item.id,
        &super::outputs::PlanText {
            body: &text,
            path: exported.then_some(path.as_str()),
            meta: &meta,
        },
    )?;
    Ok((path, exported))
}

/// The start after a Go, as headwork ([`Actor::Hook`]) on the Go the hook recorded: [`super::backlog::start_analyzed`].
fn start_on_go(store: &mut Store, env: &Env<'_>, id: i64, change: &mut Change) -> Result<()> {
    let headwork = Env {
        actor: Actor::Hook,
        ..*env
    };
    super::backlog::start_analyzed(store, &headwork, id, change)
}

/// What the analyzer does after `analysis_finish` carried out `pick` (none: a `reject` left in Review), saying where the
/// item went; `children` counts an epic's children a Drop cancelled and left open, `spawn_failed` says the spawn after a Go
/// failed.
fn next_after(
    pick: Option<GrillPick>,
    kind: ItemKind,
    children: (usize, usize),
    spawn_failed: bool,
    exported: bool,
) -> String {
    let (cancelled, left_open) = children;
    let done = match pick {
        None => {
            "the verdict is `reject`: the item waits in Review for the user (`backlog later` parks it, `backlog cancel` drops it)"
                .to_owned()
        }
        Some(GrillPick::Go) if spawn_failed => {
            "the go is recorded, but its task was not spawned (`spawn_failed`): the item is blocked `task_lost` with \
             the refusal; tell the user; once it is fixed, `backlog unblock` and `backlog start` it"
                .to_owned()
        }
        Some(GrillPick::Go) if kind == ItemKind::Epic => {
            "the epic is started: its runner starts its ready children once your session closes".to_owned()
        }
        Some(GrillPick::Go) => "the item is started: its task is spawned from the stored plan (`spawned`)".to_owned(),
        Some(GrillPick::Park) => "the item is back in the backlog, analyzed".to_owned(),
        Some(GrillPick::Drop) if kind == ItemKind::Epic => format!(
            "the epic is cancelled ({DROP_REASON}) with {cancelled} of its children; {left_open} children a live task \
             works on stay open"
        ),
        Some(GrillPick::Drop) => format!("the item is cancelled ({DROP_REASON})"),
    };
    let after = if exported {
        NEXT_AFTER_FINISH
    } else {
        NEXT_AFTER_FINISH_HOME
    };
    format!("{done}: {after}")
}

/// Refuses the finish while the newest proposals round has open proposals, unless the user asked to go (an Implement reading),
/// the outcome is a Park or a Drop, or the analyzer passes each open number in `questions` as `Proposal N: ...`.
fn refuse_open_proposals(
    store: &Store,
    analyzer: &Analyzer<'_>,
    pick: Option<GrillPick>,
    report: &AnalysisReport,
) -> Result<()> {
    if matches!(pick, Some(GrillPick::Park | GrillPick::Drop)) {
        return Ok(());
    }
    let open = super::proposals::open_numbers(store, analyzer.task, analyzer.item)?;
    let unlisted: Vec<String> = open
        .iter()
        .filter(|number| {
            !report
                .questions()
                .iter()
                .any(|question| names_proposal(question, **number))
        })
        .map(ToString::to_string)
        .collect();
    if unlisted.is_empty() {
        return Ok(());
    }
    bail!(
        "proposals {} are still open: put the next round to the user with `proposals`, or pass each open one in `questions` \
         for later as `Proposal N: <what is open>` (the user's `Accept all and implement` pick finishes without that)",
        unlisted.join(", ")
    )
}

/// Whether `question` starts with `Proposal <number>`, as an open proposal passed on for later is written.
fn names_proposal(question: &str, number: u8) -> bool {
    let lower = question.trim().to_lowercase();
    lower
        .strip_prefix("proposal ")
        .and_then(|rest| rest.strip_prefix(&number.to_string()))
        .is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_digit()))
}

fn is_go_header(header: &str) -> bool {
    header.trim().eq_ignore_ascii_case(GRILL_HEADER)
}

/// The grill's answers as the plan's `## Answers` and the answers output list them: every reply but the `Go` question's.
fn grill_answers(replies: &[GrillReply]) -> Vec<GrillAnswer> {
    replies
        .iter()
        .filter(|reply| !is_go_header(&reply.header) && !is_proposals_header(&reply.header))
        .map(|reply| GrillAnswer::new(&reply.question, &reply.answer))
        .collect()
}

/// What the hook found in an analyzer's answered ask: one reply per question that got an answer, and what the question
/// headed `Go` said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrillAsk {
    /// The answered questions, in the ask's order.
    pub replies: Vec<GrillReply>,
    /// The `Go` question's answer: its pick, none, or not asked.
    pub go: GoAnswer,
}

/// Reads an answered `AskUserQuestion` of the analyzer of `item`: `asked` is its input, `answers` maps each question's
/// text to the answer.
///
/// An answered question headed `Go` picks only when it is the grill's ([`GoQuestion::pick`]: single-select, options
/// exactly Go, Park and Drop, one of them picked); typed text, two picks or other options answer it with no pick.
/// Without that question, one about the item itself picks Park or Drop ([`disposition_pick`]).
#[must_use]
pub fn grill_ask(asked: &Value, answers: Option<&Value>, item: i64) -> GrillAsk {
    let mut found = GrillAsk {
        replies: Vec::new(),
        go: GoAnswer::NotAsked,
    };
    let multi = |index: usize| {
        asked
            .get("questions")
            .and_then(|list| list.get(index))
            .and_then(|question| question.get("multiSelect"))
            .and_then(Value::as_bool)
            .unwrap_or_default()
    };
    for (index, (question, header, options)) in
        super::explore::questions(asked).into_iter().enumerate()
    {
        if is_proposals_header(&header) {
            continue;
        }
        let Some(answer) = answers
            .and_then(|answers| answers.get(&question))
            .and_then(super::explore::answer_text)
            .filter(|answer| !answer.trim().is_empty())
        else {
            continue;
        };
        if is_go_header(&header) {
            let picked = super::explore::named_options(&answer, options.clone());
            let go = GoQuestion {
                multi_select: multi(index),
                options: &options,
                picked: &picked,
            };
            found.go = GoAnswer::Answered(go.pick());
        } else if found.go == GoAnswer::NotAsked {
            let asked = GoQuestion {
                multi_select: multi(index),
                options: &options,
                picked: &[],
            };
            if let Some(pick) = disposition_pick(&asked, (&question, &answer), item) {
                found.go = GoAnswer::Answered(pick);
            }
        }
        found.replies.push(GrillReply {
            header,
            question,
            answer,
        });
    }
    found
}

/// Records the user's answers to an analyzer of an item under analysis.
///
/// From the `PostToolUse` hook of an `AskUserQuestion`: the events `analysis-answered` and, for an answered `Go`
/// question, `analysis-picked` (its pick, or null), in one transaction; then the item's `decision` output
/// [`ANSWERS_OUTPUT_TITLE`] is rebuilt from the events. Nothing for any other task, or once the item left its analysis.
/// The events are the source of truth: when the output fails, the next answered ask or `analysis_finish` rebuilds it.
///
/// # Errors
///
/// Fails when the store does.
pub fn record_grill(
    store: &mut Store,
    env: &Env<'_>,
    task: &Task,
    session: &str,
    asked: &Value,
    response: &Value,
) -> Result<()> {
    let Some(analyzer) = Analyzer::of(store, task)? else {
        return Ok(());
    };
    if !analyzer.analyzing(store)? {
        return Ok(());
    }
    let ask = grill_ask(asked, response.get("answers"), analyzer.item);
    if ask.replies.is_empty() {
        return Ok(());
    }
    store.record_grill_ask(task.id, Some(session), analyzer.item, &ask.replies, ask.go)?;
    store_answers(store, env, task, analyzer.item)?;
    Ok(())
}

/// Rebuilds the item's `decision` output [`ANSWERS_OUTPUT_TITLE`] from the grill's events of `task` on `item`, replacing
/// its older copy, and returns the answers it lists.
pub(super) fn store_answers(
    store: &mut Store,
    env: &Env<'_>,
    task: &Task,
    item: i64,
) -> Result<Vec<GrillAnswer>> {
    let answers = grill_answers(&store.grill_replies(task.id, item)?);
    let decisions = super::proposals::decisions_text(store, task, item)?;
    let body = render_answers_decided(&decisions, &answers, store.grill_pick(task.id, item)?, None);
    super::outputs::add(
        store,
        env,
        &super::outputs::OutputRequest {
            item_id: item,
            task_id: Some(task.id.0),
            kind: OutputKind::Decision,
            title: ANSWERS_OUTPUT_TITLE,
            body: Some(&body),
            path: None,
            url: None,
            meta: None,
            created_by: &task.name.to_string(),
            replaces: Replaces::SameTitle,
        },
    )?;
    Ok(answers)
}

/// The plan file of the analyzer: the last path on a `Writes:` line of its own brief, the one headwork appended at the
/// spawn (an item note quoted above it may start with `writes:` too), else the item's analysis file ([`analysis_file`]).
fn plan_file(env: &Env<'_>, task: &Task, item: &BacklogItem) -> String {
    std::fs::read_to_string(&task.brief_path)
        .ok()
        .and_then(|brief| brief_writes(&brief).last().map(|path| (*path).to_owned()))
        .unwrap_or_else(|| analysis_file(env, item))
}

/// The fixed sections of the earlier analysis of item `id`, for a re-analysis brief: its `plan` output's `meta`, else that
/// output's text, else the plan file at `file`; `None` when there is no earlier analysis.
///
/// # Errors
///
/// Fails when the store does.
pub fn previous_analysis(store: &Store, id: i64, file: &str) -> Result<Option<String>> {
    let outputs = store.item_outputs(id)?;
    let stored = outputs.current.iter().find(|output| {
        output.kind == OutputKind::Plan.as_str() && output.title == ANALYSIS_PLAN_TITLE
    });
    if let Some(output) = stored
        && let Some(digest) = meta_digest(&output.meta).or_else(|| previous_digest(&output.body))
    {
        return Ok(Some(digest));
    }
    Ok(std::fs::read_to_string(file)
        .ok()
        .and_then(|text| previous_digest(&text)))
}

fn write_plan(path: &str, report: &AnalysisReport, line: &str) -> Result<String> {
    use anyhow::Context as _;
    let file = std::path::Path::new(path);
    let existing = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error).with_context(|| format!("reading the plan file {path}")),
    };
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating the folder of the plan file {path}"))?;
    }
    let text = render_plan(&existing, report, line);
    std::fs::write(file, &text).with_context(|| format!("writing the plan file {path}"))?;
    Ok(text)
}

/// The fact the lifecycle guard `analysis-unfinished` reads for task `id`.
///
/// It holds when the task is the analyzer of an item still under analysis ([`Store::analysis_unfinished`]).
///
/// # Errors
///
/// Fails when the store does.
pub fn unfinished(store: &Store, id: TaskId) -> Result<bool> {
    Ok(store.analysis_unfinished(id)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ask(multi_select: bool, options: &[&str]) -> Value {
        let options: Vec<Value> = options
            .iter()
            .map(|label| json!({ "label": label }))
            .collect();
        json!({ "questions": [
            { "question": "Scope?", "header": "Scope", "options": [{ "label": "Small" }, { "label": "Large" }] },
            { "question": "Go on?", "header": " go ", "multiSelect": multi_select, "options": options }
        ] })
    }

    fn grill() -> Value {
        ask(false, &["Go (Recommended)", "Park", "Drop"])
    }

    #[test]
    fn the_go_question_picks_only_one_named_option_and_an_answer_without_one_clears() {
        let table: &[(&str, GoAnswer)] = &[
            ("Go (Recommended)", GoAnswer::Answered(Some(GrillPick::Go))),
            ("Park", GoAnswer::Answered(Some(GrillPick::Park))),
            ("Drop", GoAnswer::Answered(Some(GrillPick::Drop))),
            ("Park, Drop", GoAnswer::Answered(None)),
            ("Go", GoAnswer::Answered(None)),
            ("park it", GoAnswer::Answered(None)),
            ("", GoAnswer::NotAsked),
        ];
        for (answer, want) in table {
            let found = grill_ask(&grill(), Some(&json!({ "Go on?": answer })), 1);
            assert_eq!(found.go, *want, "{answer:?}");
        }
    }

    #[test]
    fn only_a_single_select_go_park_drop_question_picks() {
        let bare = ask(false, &["Go", "Park", "Drop"]);
        assert_eq!(
            grill_ask(&bare, Some(&json!({ "Go on?": "Go" })), 1).go,
            GoAnswer::Answered(Some(GrillPick::Go))
        );
        for (asked, answer) in [
            (ask(true, &["Go", "Park", "Drop"]), "Park"),
            (ask(false, &["Go", "Park", "Drop later"]), "Drop later"),
            (ask(false, &["Go", "Park"]), "Go"),
        ] {
            assert_eq!(
                grill_ask(&asked, Some(&json!({ "Go on?": answer })), 1).go,
                GoAnswer::Answered(None),
                "{asked} {answer}"
            );
        }
    }

    #[test]
    fn every_answered_question_is_a_reply_in_order() {
        let found = grill_ask(
            &grill(),
            Some(&json!({ "Scope?": "medium, really", "Go on?": ["Park"] })),
            1,
        );
        let replies: Vec<(&str, &str)> = found
            .replies
            .iter()
            .map(|reply| (reply.question.as_str(), reply.answer.as_str()))
            .collect();
        assert_eq!(replies, [("Scope?", "medium, really"), ("Go on?", "Park")]);
        assert_eq!(found.go, GoAnswer::Answered(Some(GrillPick::Park)));
        let none = grill_ask(&grill(), None, 1);
        assert!(none.replies.is_empty(), "no answers, no replies");
        assert_eq!(none.go, GoAnswer::NotAsked);
        assert_eq!(
            render_answers_decided(
                "",
                &grill_answers(&found.replies),
                Some(GrillPick::Park),
                None
            ),
            "1. Scope? \u{2014} medium, really\n\nPick: park"
        );
    }
}
