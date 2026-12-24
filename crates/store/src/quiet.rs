//! What a quiet session's stall is measured from: its last real move and the lines headwork typed since
//! (`headwork_core::quiet`).

use headwork_core::stuck::StuckVerdict;
use rusqlite::params;

use crate::{EVENT_PROMPT, EVENT_TOOL, EVENT_TOOL_PRE, Store, StoreError};

/// The event of the one line typed into a quiet session's pane, with its `cause` word, `text`, whether Enter went in
/// and `for_stall`, which older builds did not write.
pub const EVENT_NUDGE: &str = "nudge";

/// The word older builds logged some of those lines under.
const EVENT_NUDGE_OLD: &str = "quiet-nudge";

/// The key of the `stuck` finding of a session.
#[must_use]
pub fn stuck_key(session: &str) -> String {
    format!("stuck:{session}")
}

impl Store {
    /// The id of the event of the session's last real move, 0 when it never made one.
    ///
    /// A move is a prompt that is no line of headwork's own (those are `neutral`), a counted tool, or the first tool call
    /// of a stall ([`Store::stall_unmoved`]).
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn last_move(&self, session: &str) -> Result<i64, StoreError> {
        Ok(self.conn.query_row(
            "SELECT COALESCE(MAX(id), 0) FROM events WHERE session_id = ?1 AND (type IN (?2, ?3)
                 OR (type = ?4 AND NOT COALESCE(json_extract(data, '$.neutral'), 0)))",
            params![session, EVENT_TOOL, EVENT_TOOL_PRE, EVENT_PROMPT],
            |row| row.get(0),
        )?)
    }

    /// When a line that counts for a stall seen for the first time was last typed into the session after its event
    /// `last_move`, in seconds since the Unix epoch.
    ///
    /// Any line of an older build counts. One of this build, whose events carry `for_stall`, counts only when it is the
    /// same `line` again: a stall that was dropped and came back.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn line_typed_since(
        &self,
        session: &str,
        last_move: i64,
        line: Option<&str>,
    ) -> Result<Option<u64>, StoreError> {
        let at: Option<i64> = self.conn.query_row(
            "SELECT MAX(CAST(strftime('%s', at) AS INTEGER)) FROM events
             WHERE session_id = ?1 AND id > ?2 AND type IN (?3, ?4)
                 AND (json_type(data, '$.for_stall') IS NULL OR json_extract(data, '$.text') = ?5)",
            params![session, last_move, EVENT_NUDGE, EVENT_NUDGE_OLD, line],
            |row| row.get(0),
        )?;
        Ok(at.and_then(|at| u64::try_from(at).ok()))
    }

    /// Whether a stall of the session is on record and the session has made no move since: its next tool call ends it.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn stall_unmoved(&self, session: &str) -> Result<bool, StoreError> {
        let Some(stall) = self
            .finding_detail(&stuck_key(session))?
            .and_then(|detail| serde_json::from_str::<StuckVerdict>(&detail).ok())
            .and_then(|verdict| verdict.stall)
        else {
            return Ok(false);
        };
        Ok(self.last_move(session)? == stall.last_move)
    }
}
