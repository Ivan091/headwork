//! The proposals flow (`docs/internals.md`, "Proposals"): a round to the user and the reading of the reply.
//!
//! The `proposals` tool puts a round to the user, the `PostToolUse` hook reads the reply to the `Proposals` ask against it,
//! and the analysis lists what was decided.
//!
//! The pure parts (the round, the reply grammar, the renderings) are [`headwork_core::proposals`]; the events and their
//! window are [`headwork_store`]'s. Only the hook records a reading, never the agent.

use std::collections::BTreeMap;

use anyhow::{Context as _, Result, anyhow};
use headwork_core::backlog::{GrillPick, OutputKind};
use headwork_core::proposals::{
    Decision, Draft, PROPOSALS_HEADER, Pick, Proposal, Reading, Reply, Round, ask_options,
    is_proposals_header, is_same_question, read_reply, render_decisions, render_markdown,
    render_question, render_report,
};
use headwork_store::{GoAnswer, ProposalsOwner, Replaces, Store, StoredRound, Task};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::Env;
use super::analysis::Analyzer;

/// The title of the item's `decision` output that holds the newest round and the decisions so far.
pub const OUTPUT_TITLE: &str = "Proposals";

/// The folder of the headwork home that holds the rounds' Markdown files, `<task>-r<N>.md`.
pub const PROPOSALS_DIR: &str = "proposals";

/// One new proposal as the `proposals` tool takes it.
#[derive(Debug, Clone, Deserialize)]
pub struct NewProposal {
    /// The part of the round's problem that this choice settles; a missing one is refused with what to write.
    #[serde(default)]
    pub problem: String,
    /// What is proposed.
    pub statement: String,
    /// The reasons for the recommendation, shown folded.
    pub background: String,
    /// The alternatives' texts, lettered A to D by position.
    #[serde(default)]
    pub alternatives: Vec<String>,
}

/// What the `proposals` tool stored and what the agent does next.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Submitted {
    /// The round's number.
    pub round: u32,
    /// The Markdown file of the round, for `SendUserFile`.
    pub path: String,
    /// The header of the ask.
    pub header: &'static str,
    /// The round in full, to print in the session.
    pub report: String,
    /// The one question of the ask, exactly.
    pub ask_question: String,
    /// The option labels of the question, in order.
    pub ask_options: Vec<String>,
    /// How many proposals the round holds, all open.
    pub open: usize,
    /// What the agent does next.
    pub next: String,
}

/// Every round of one owner, oldest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Flow {
    rounds: Vec<StoredRound>,
}

impl Flow {
    /// The rounds `owner` put and the replies they got.
    ///
    /// # Errors
    ///
    /// Fails when the store does.
    pub fn load(store: &Store, owner: ProposalsOwner<'_>) -> Result<Self> {
        Ok(Self {
            rounds: store.proposals_rounds(owner)?,
        })
    }

    /// The newest round.
    #[must_use]
    pub fn newest(&self) -> Option<&StoredRound> {
        self.rounds.last()
    }

    /// The newest round, when the user has not answered it yet.
    #[must_use]
    pub fn unanswered(&self) -> Option<&StoredRound> {
        self.newest().filter(|stored| stored.reading().is_none())
    }

    /// The highest proposal number any round used.
    #[must_use]
    pub fn highest_used(&self) -> u8 {
        self.rounds
            .iter()
            .map(|stored| stored.round.highest_number())
            .max()
            .unwrap_or(0)
    }

    /// The proposals still open: all of an unanswered newest round, else what its reading left open.
    #[must_use]
    pub fn open(&self) -> Vec<Proposal> {
        let Some(newest) = self.newest() else {
            return Vec::new();
        };
        newest.reading().map_or_else(
            || newest.round.proposals().to_vec(),
            |reading| reading.carried(&newest.round),
        )
    }

    /// The reading of the newest round, when it was answered.
    #[must_use]
    pub fn newest_reading(&self) -> Option<Reading> {
        self.newest().and_then(StoredRound::reading)
    }

    /// Whether the newest reading asked to start the work.
    #[must_use]
    pub fn go(&self) -> bool {
        self.newest_reading().is_some_and(|reading| reading.go())
    }

    /// Whether the reading of any round asked to start the work.
    #[must_use]
    pub fn ever_go(&self) -> bool {
        self.rounds
            .iter()
            .any(|stored| stored.reading().is_some_and(|reading| reading.go()))
    }

    /// The proposals decided so far, across rounds, by number; a later reading of a number replaces an earlier one.
    #[must_use]
    pub fn settled(&self) -> Vec<(Proposal, Decision)> {
        let mut by_number: BTreeMap<u8, (Proposal, Decision)> = BTreeMap::new();
        for stored in &self.rounds {
            if let Some(reading) = stored.reading() {
                for (proposal, decision) in reading.settled(&stored.round) {
                    by_number.insert(proposal.number, (proposal, decision));
                }
            }
        }
        by_number.into_values().collect()
    }

    fn previous_reading(&self) -> Option<Reading> {
        self.rounds.iter().rev().find_map(StoredRound::reading)
    }
}

/// The item `task` works on: its item as an analyzer, else its single linked item.
///
/// # Errors
///
/// Fails when the store does.
pub fn item_of(store: &Store, task: &Task) -> Result<Option<i64>> {
    if let Some(analyzer) = Analyzer::of(store, task)? {
        return Ok(Some(analyzer.item));
    }
    Ok(store.task_items(task.id.0)?.single())
}

/// The flow's owner: the task and its item, else the task-less session.
///
/// # Errors
///
/// Fails when the store does.
pub fn owner<'a>(
    store: &Store,
    task: Option<&Task>,
    session: &'a str,
) -> Result<ProposalsOwner<'a>> {
    match task {
        Some(task) => Ok(ProposalsOwner::Task(task.id, item_of(store, task)?)),
        None => Ok(ProposalsOwner::Session(session)),
    }
}

/// The decided proposals of `task`'s flow as [`render_decisions`] writes them, `none` when nothing is decided.
///
/// # Errors
///
/// Fails when the store does.
pub fn decisions_text(store: &Store, task: &Task, item: i64) -> Result<String> {
    let flow = Flow::load(store, ProposalsOwner::Task(task.id, Some(item)))?;
    Ok(render_decisions(&flow.settled()))
}

/// The numbers of the open proposals of analyzer `task`'s flow on `item`, unless the newest reading asked to go.
///
/// # Errors
///
/// Fails when the store does.
pub fn open_numbers(store: &Store, task: &Task, item: i64) -> Result<Vec<u8>> {
    let flow = Flow::load(store, ProposalsOwner::Task(task.id, Some(item)))?;
    if flow.go() {
        return Ok(Vec::new());
    }
    Ok(flow.open().iter().map(|proposal| proposal.number).collect())
}

/// Whether the user's newest reading on `task`'s flow (on `item`, when it works on one) accepted the proposals and asked to
/// go.
///
/// # Errors
///
/// Fails when the store does.
pub fn accepted_go(store: &Store, task: &Task, item: Option<i64>) -> Result<bool> {
    let flow = Flow::load(store, ProposalsOwner::Task(task.id, item))?;
    Ok(flow.go() && flow.open().is_empty())
}

fn file_name(task: Option<&Task>, session: &str, round: u32) -> String {
    let stem = task.map_or_else(
        || format!("desk-{}", session.chars().take(8).collect::<String>()),
        |task| task.name.to_string(),
    );
    format!("{stem}-r{round}.md")
}

fn file_path(env: &Env<'_>, task: Option<&Task>, session: &str, round: u32) -> String {
    env.home
        .root()
        .join(PROPOSALS_DIR)
        .join(file_name(task, session, round))
        .to_string_lossy()
        .replace('\\', "/")
}

/// Stores a new round, introduced by `problem`, for the calling session and writes its Markdown file.
///
/// Refused while the newest round is unanswered. The new proposals are numbered after the
/// highest used, the open ones are carried when `keep_open`, and the item's output is rebuilt.
///
/// # Errors
///
/// Fails when the previous round is unanswered, the core refuses the round, or a file or the store fails.
pub fn submit(
    store: &mut Store,
    env: &Env<'_>,
    (task, session): (Option<&Task>, &str),
    (problem, new): (&str, &[NewProposal]),
    keep_open: bool,
) -> Result<Submitted> {
    let owner = owner(store, task, session)?;
    let flow = Flow::load(store, owner)?;
    if let Some((round, question)) = waiting_ask(&flow, task, session) {
        let previous = flow.previous_reading();
        return Err(anyhow!(
            "round {number} is still unanswered; the next round starts from the user's reply. Print the report below in the session \
             as it is, send `{path}` with SendUserFile, push, then ask this `{PROPOSALS_HEADER}` question:\n{question}\n\n{report}",
            number = round.number(),
            path = file_path(env, task, session, round.number()),
            report = render_report(round, previous.as_ref()),
        ));
    }
    let previous = flow.previous_reading();
    let carried = match (keep_open, flow.newest()) {
        (true, Some(newest)) => newest
            .reading()
            .map(|reading| reading.carried(&newest.round))
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    let drafts = new
        .iter()
        .map(|proposal| Draft {
            problem: proposal.problem.clone(),
            statement: proposal.statement.clone(),
            background: proposal.background.clone(),
            alternatives: proposal.alternatives.clone(),
        })
        .collect();
    let number = flow.newest().map_or(1, |newest| newest.round.number() + 1);
    let round = Round::next(number, problem, carried, flow.highest_used(), drafts)?;
    let dir = env.home.root().join(PROPOSALS_DIR);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let path = file_path(env, task, session, number);
    std::fs::write(&path, render_markdown(&round, previous.as_ref()))
        .with_context(|| format!("writing {path}"))?;
    let question = render_question(&round, previous.as_ref(), &file_name(task, session, number));
    store.record_proposals_round(owner, session, (&round, &question))?;
    if let Some(task) = task {
        rebuild_output(store, env, task)?;
    }
    Ok(Submitted {
        round: number,
        path,
        header: PROPOSALS_HEADER,
        report: render_report(&round, previous.as_ref()),
        ask_question: question,
        ask_options: ask_options(),
        open: round.proposals().len(),
        next: format!(
            "print `report` in the session as it is, send `path` with SendUserFile, push, then ask `ask_question` unchanged, \
             headed `{PROPOSALS_HEADER}`, with `ask_options`; headwork reads the reply"
        ),
    })
}

/// Rebuilds the item's `decision` output [`OUTPUT_TITLE`] from `task`'s flow: the newest round's Markdown, then the decisions
/// so far. Nothing when the task has no item or no round.
///
/// # Errors
///
/// Fails when the store does.
pub fn rebuild_output(store: &mut Store, env: &Env<'_>, task: &Task) -> Result<()> {
    let Some(item) = item_of(store, task)? else {
        return Ok(());
    };
    let flow = Flow::load(store, ProposalsOwner::Task(task.id, Some(item)))?;
    let Some(newest) = flow.newest() else {
        return Ok(());
    };
    let earlier = flow
        .rounds
        .iter()
        .rev()
        .skip(1)
        .find_map(StoredRound::reading);
    let mut body = render_markdown(&newest.round, earlier.as_ref());
    if let Some(reading) = newest.reading() {
        body = format!("Reply: {}\n\n{body}", reading.summary_line());
    }
    body.push_str("\n## Decisions so far\n\n");
    body.push_str(&render_decisions(&flow.settled()));
    body.push('\n');
    let meta = serde_json::json!({
        "round": newest.round.number(),
        "open": flow.open().len(),
    });
    super::outputs::add(
        store,
        env,
        &super::outputs::OutputRequest {
            item_id: item,
            task_id: Some(task.id.0),
            kind: OutputKind::Decision,
            title: OUTPUT_TITLE,
            body: Some(&body),
            path: None,
            url: None,
            meta: Some(&meta),
            created_by: &task.name.to_string(),
            replaces: Replaces::SameTitle,
        },
    )?;
    Ok(())
}

/// The questions headed `Proposals` of an asked `AskUserQuestion` that got an answer, each with it.
fn proposals_answers(asked: &Value, response: &Value) -> Vec<(String, String)> {
    let Some(answers) = response.get("answers") else {
        return Vec::new();
    };
    super::explore::questions(asked)
        .into_iter()
        .filter(|(_, header, _)| is_proposals_header(header))
        .filter_map(|(question, _, _)| {
            answers
                .get(&question)
                .and_then(super::explore::answer_text)
                .filter(|answer| !answer.trim().is_empty())
                .map(|answer| (question, answer))
        })
        .collect()
}

/// Whether a question of an asked `AskUserQuestion` is headed `Proposals`.
#[must_use]
pub fn is_proposals_ask(asked: &Value) -> bool {
    super::explore::questions(asked)
        .iter()
        .any(|(_, header, _)| is_proposals_header(header))
}

/// Records the user's replies to a `Proposals` ask, from the `PostToolUse` hook of an `AskUserQuestion`.
///
/// The answer (an option's label, else the typed text) to the waiting round's question is read against the whole round, logged
/// as `proposals-decided`, and the item's `Proposals` output is rebuilt. For an analyzer of an item under analysis a Park or
/// Drop reading is logged as `analysis-picked` (an `Accept all and implement` reading clears an earlier pick) and the answers
/// output is rebuilt. Nothing for an ask with another header or question, an unanswered ask or a task with no unanswered round.
///
/// # Errors
///
/// Fails when the store does.
pub fn record(
    store: &mut Store,
    env: &Env<'_>,
    (task, session): (Option<&Task>, &str),
    asked: &Value,
    response: &Value,
) -> Result<()> {
    let answers = proposals_answers(asked, response);
    if answers.is_empty() {
        return Ok(());
    }
    let owner = owner(store, task, session)?;
    let flow = Flow::load(store, owner)?;
    let Some((round, expected)) = waiting_ask(&flow, task, session) else {
        return Ok(());
    };
    let Some((_, answer)) = answers
        .iter()
        .find(|(question, _)| is_same_question(question, &expected))
    else {
        return Ok(());
    };
    let reply = Reply::from_answer(answer);
    let reading = read_reply(round, &reply);
    store.record_proposals_decided(owner, session, round.number(), (&reply, &reading))?;
    let Some(task) = task else {
        return Ok(());
    };
    rebuild_output(store, env, task)?;
    let Some(reading) = Flow::load(store, owner)?.newest_reading() else {
        return Ok(());
    };
    if let Some(analyzer) = Analyzer::of(store, task)?
        && analyzer.analyzing(store)?
    {
        let pick = reading.pick().map(|pick| match pick {
            Pick::Park => GrillPick::Park,
            Pick::Drop => GrillPick::Drop,
        });
        let clears =
            pick.is_none() && reading.go() && store.grill_pick(task.id, analyzer.item)?.is_some();
        if pick.is_some() || clears {
            store.record_grill_ask(
                task.id,
                Some(session),
                analyzer.item,
                &[],
                GoAnswer::Answered(pick),
            )?;
        }
        super::analysis::store_answers(store, env, task, analyzer.item)?;
    }
    Ok(())
}

fn waiting_ask<'a>(
    flow: &'a Flow,
    task: Option<&Task>,
    session: &str,
) -> Option<(&'a Round, String)> {
    let stored = flow.unanswered()?;
    let round = &stored.round;
    let question = stored.question.clone().unwrap_or_else(|| {
        render_question(
            round,
            flow.previous_reading().as_ref(),
            &file_name(task, session, round.number()),
        )
    });
    Some((round, question))
}

/// The question of the round waiting for the owner's answer: the `Proposals` ask is refused without one.
///
/// # Errors
///
/// Fails when the store does.
pub fn waiting_question(
    store: &Store,
    task: Option<&Task>,
    session: &str,
) -> Result<Option<String>> {
    let flow = Flow::load(store, owner(store, task, session)?)?;
    Ok(waiting_ask(&flow, task, session).map(|(_, question)| question))
}
