//! The proposals flow in the store (`docs/internals.md`, "Proposals"): the rounds an agent put to the user and the readings of
//! the user's replies, kept as events.
//!
//! No table of its own. A round is an event [`EVENT_PROPOSALS_ROUND`] on its owner and a reading is an event
//! [`EVENT_PROPOSALS_DECIDED`] that names the round it answers. A reading is stored with its reply, and read back by reading
//! the reply against the stored round again, so the pure parser stays the only reader. A task owns its events from the
//! newest move of kind `analyze` that linked it to its item on, else from its start; a session without a task (the desk)
//! owns the events it logged.

use headwork_core::Actor;
use headwork_core::proposals::{
    Alternative, Decision, PieceReply, Proposal, Reading, Reply, Round, read_pieces,
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};

use crate::grill::analysis_start;
use crate::queries::insert_event;
use crate::{Store, StoreError, TaskId};

/// The event of a round put to the user.
///
/// `{"task", "item"?, "round", "problem"?, "proposals": [{"number", "problem"?, "statement", "background",
/// "alternatives": [text]}], "question"}`. A round stored before the problem texts has neither.
pub const EVENT_PROPOSALS_ROUND: &str = "proposals-round";

/// The event of the user's reply to a round, as the hook read it: `{"task", "item"?, "round", "reply": {"kind", "text"},
/// "decisions": [{"number", "decision"}], "go", "pick", "unread"}`.
pub const EVENT_PROPOSALS_DECIDED: &str = "proposals-decided";

/// Who a flow of rounds belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProposalsOwner<'a> {
    /// A task, with the item it works on when it has one.
    Task(TaskId, Option<i64>),
    /// A session that has no task.
    Session(&'a str),
}

/// One stored round and the user's answers to its questions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredRound {
    /// The round.
    pub round: Round,
    /// The question the round was to be asked with; `None` for a round stored before it was kept.
    pub question: Option<String>,
    /// The answers the hook recorded, oldest first, each with the proposals its question showed.
    pub replies: Vec<PieceReply>,
}

impl StoredRound {
    /// How the answers read against the round; `None` while a proposal of it is unanswered.
    #[must_use]
    pub fn reading(&self) -> Option<Reading> {
        read_pieces(&self.round, &self.replies)
    }
}

fn round_json(round: &Round) -> Value {
    let proposals: Vec<Value> = round
        .proposals()
        .iter()
        .map(|proposal| {
            json!({
                "number": proposal.number,
                "problem": proposal.problem,
                "statement": proposal.statement,
                "background": proposal.background,
                "alternatives": proposal.alternatives.iter().map(|alt| alt.text.clone()).collect::<Vec<_>>(),
            })
        })
        .collect();
    json!(proposals)
}

fn text_at(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn round_from(number: u32, data: &Value) -> Option<Round> {
    let list = data.get("proposals")?.as_array()?;
    let mut parsed = Vec::with_capacity(list.len());
    for entry in list {
        let alternatives = entry
            .get("alternatives")?
            .as_array()?
            .iter()
            .zip(['A', 'B', 'C', 'D'])
            .map(|(text, letter)| {
                text.as_str().map(|text| Alternative {
                    letter,
                    text: text.to_owned(),
                })
            })
            .collect::<Option<Vec<_>>>()?;
        parsed.push(Proposal {
            number: u8::try_from(entry.get("number")?.as_u64()?).ok()?,
            problem: text_at(entry, "problem"),
            statement: entry.get("statement")?.as_str()?.to_owned(),
            background: entry.get("background")?.as_str()?.to_owned(),
            alternatives,
        });
    }
    let round = Round::new(number, parsed).ok()?;
    Some(round.with_problem(text_at(data, "problem")))
}

fn reply_json(reply: &Reply) -> Value {
    match reply {
        Reply::AcceptAll => json!({ "kind": "accept", "text": "" }),
        Reply::Implement => json!({ "kind": "implement", "text": "" }),
        Reply::Text(text) => json!({ "kind": "text", "text": text }),
    }
}

fn reply_from(value: &Value) -> Option<Reply> {
    let text = value
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match value.get("kind")?.as_str()? {
        "accept" => Some(Reply::AcceptAll),
        "implement" => Some(Reply::Implement),
        "text" => Some(Reply::Text(text.to_owned())),
        _ => None,
    }
}

fn piece_from(value: &Value) -> Option<PieceReply> {
    let numbers = value
        .get("decisions")?
        .as_array()?
        .iter()
        .filter_map(|entry| u8::try_from(entry.get("number")?.as_u64()?).ok())
        .collect();
    Some(PieceReply {
        numbers,
        reply: reply_from(value.get("reply")?)?,
    })
}

fn decision_word(decision: Decision) -> String {
    match decision {
        Decision::Accepted => "accepted".to_owned(),
        Decision::Open => "open".to_owned(),
        Decision::Alternative(letter) => letter.to_string(),
    }
}

fn events_of(
    conn: &Connection,
    owner: ProposalsOwner<'_>,
    kind: &str,
) -> Result<Vec<Value>, StoreError> {
    let rows = match owner {
        ProposalsOwner::Task(task, item) => {
            let start = match item {
                Some(item) => analysis_start(conn, task, item)?,
                None => 0,
            };
            conn.prepare(
                "SELECT data FROM events WHERE task_id = ?1 AND type = ?2 AND id > ?3 AND json_valid(data) ORDER BY id",
            )?
            .query_map(params![task.0, kind, start], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?
        }
        ProposalsOwner::Session(session) => conn
            .prepare(
                "SELECT data FROM events WHERE task_id IS NULL AND session_id = ?1 AND type = ?2 AND json_valid(data) ORDER BY id",
            )?
            .query_map(params![session, kind], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?,
    };
    Ok(rows
        .iter()
        .filter_map(|data| serde_json::from_str(data).ok())
        .collect())
}

impl Store {
    /// Logs the round `round` the owner put to the user with its `question`, as the hook actor, with the item the task works on.
    ///
    /// # Errors
    ///
    /// Returns a write error.
    pub fn record_proposals_round(
        &mut self,
        owner: ProposalsOwner<'_>,
        session: &str,
        (round, question): (&Round, &str),
    ) -> Result<(), StoreError> {
        let (task, item) = split(owner);
        insert_event(
            &self.conn,
            Actor::Hook,
            task,
            Some(session),
            EVENT_PROPOSALS_ROUND,
            &json!({
                "task": task.map(|task| task.0),
                "item": item,
                "round": round.number(),
                "problem": round.problem(),
                "proposals": round_json(round),
                "question": question,
            }),
        )?;
        Ok(())
    }

    /// Logs the user's `reply` to round `round` and how `reading` took it.
    ///
    /// # Errors
    ///
    /// Returns a write error.
    pub fn record_proposals_decided(
        &mut self,
        owner: ProposalsOwner<'_>,
        session: &str,
        round: u32,
        (reply, reading): (&Reply, &Reading),
    ) -> Result<(), StoreError> {
        let (task, item) = split(owner);
        let decisions: Vec<Value> = reading
            .decisions()
            .iter()
            .map(|(number, decision)| json!({ "number": number, "decision": decision_word(*decision) }))
            .collect();
        insert_event(
            &self.conn,
            Actor::Hook,
            task,
            Some(session),
            EVENT_PROPOSALS_DECIDED,
            &json!({
                "task": task.map(|task| task.0),
                "item": item,
                "round": round,
                "reply": reply_json(reply),
                "decisions": decisions,
                "go": reading.go(),
                "pick": reading.pick().map(|pick| format!("{pick:?}").to_lowercase()),
                "unread": reading.unread(),
            }),
        )?;
        Ok(())
    }

    /// The owner's rounds in the order they were put, each with the answers recorded for it.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn proposals_rounds(
        &self,
        owner: ProposalsOwner<'_>,
    ) -> Result<Vec<StoredRound>, StoreError> {
        let decided = events_of(&self.conn, owner, EVENT_PROPOSALS_DECIDED)?;
        Ok(events_of(&self.conn, owner, EVENT_PROPOSALS_ROUND)?
            .into_iter()
            .filter_map(|data| {
                let number = u32::try_from(data.get("round")?.as_u64()?).ok()?;
                let round = round_from(number, &data)?;
                let replies = decided
                    .iter()
                    .filter(|reading| {
                        reading.get("round").and_then(Value::as_u64) == Some(u64::from(number))
                    })
                    .filter_map(piece_from)
                    .collect();
                let question = text_at(&data, "question");
                Some(StoredRound {
                    round,
                    question,
                    replies,
                })
            })
            .collect())
    }
}

const fn split(owner: ProposalsOwner<'_>) -> (Option<TaskId>, Option<i64>) {
    match owner {
        ProposalsOwner::Task(task, item) => (Some(task), item),
        ProposalsOwner::Session(_) => (None, None),
    }
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]
mod tests {
    use super::*;

    #[test]
    fn a_round_stored_without_the_problem_keys_reads_and_is_answered() {
        let stored = json!({ "round": 1, "proposals": [
            { "number": 1, "statement": "S", "background": "B", "alternatives": ["a"] },
        ] });
        let round = round_from(1, &stored).unwrap();
        assert_eq!(round.problem(), None);
        assert_eq!(round.proposals()[0].problem, None);
        let answered = PieceReply {
            numbers: vec![1],
            reply: Reply::Text("1a".to_owned()),
        };
        let reading = read_pieces(&round, &[answered]).unwrap();
        assert_eq!(reading.decisions(), [(1, Decision::Alternative('A'))]);
    }
}
