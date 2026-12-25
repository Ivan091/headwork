//! Numbered schema migrations, tracked in SQLite's `user_version`.

use rusqlite::{Connection, TransactionBehavior};

use crate::error::StoreError;

/// Every migration in order; the schema version is the number applied.
pub const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/0001_initial.sql"),
    include_str!("../migrations/0002_queue_rank.sql"),
    include_str!("../migrations/0003_rules_hash.sql"),
    include_str!("../migrations/0004_tick.sql"),
    include_str!("../migrations/0005_park_recaps.sql"),
    include_str!("../migrations/0006_effort.sql"),
    include_str!("../migrations/0007_session_pane.sql"),
    include_str!("../migrations/0008_root_resume.sql"),
    include_str!("../migrations/0009_orchestrator.sql"),
    include_str!("../migrations/0010_closed_task_rows.sql"),
    include_str!("../migrations/0011_job_identity.sql"),
    include_str!("../migrations/0012_helper_worktrees.sql"),
    include_str!("../migrations/0013_leads.sql"),
    include_str!("../migrations/0014_session_mode.sql"),
    include_str!("../migrations/0015_session_identity.sql"),
    include_str!("../migrations/0016_session_waiting.sql"),
    include_str!("../migrations/0017_pr_rows_by_task.sql"),
    include_str!("../migrations/0018_usage.sql"),
    include_str!("../migrations/0019_reviews.sql"),
    include_str!("../migrations/0020_agents.sql"),
    include_str!("../migrations/0021_events_type.sql"),
    include_str!("../migrations/0022_task_flags.sql"),
    include_str!("../migrations/0023_migrations_applied.sql"),
    include_str!("../migrations/0024_worktree_removal.sql"),
    include_str!("../migrations/0025_session_idle.sql"),
    include_str!("../migrations/0026_todos.sql"),
    include_str!("../migrations/0027_backlog.sql"),
    include_str!("../migrations/0028_worktree_made_by.sql"),
    include_str!("../migrations/0029_review_round_scope.sql"),
    include_str!("../migrations/0030_review_late_commits.sql"),
    include_str!("../migrations/0031_backlog_statuses.sql"),
    include_str!("../migrations/0032_backlog_deps_epics.sql"),
    include_str!("../migrations/0033_task_epic.sql"),
    include_str!("../migrations/0034_epic_replans.sql"),
    include_str!("../migrations/0035_epic_integration.sql"),
    include_str!("../migrations/0036_review_failed.sql"),
    include_str!("../migrations/0037_night_list.sql"),
    include_str!("../migrations/0038_review_decided.sql"),
    include_str!("../migrations/0039_ask_batched.sql"),
    include_str!("../migrations/0040_item_tasks.sql"),
    include_str!("../migrations/0041_pr_facts.sql"),
    include_str!("../migrations/0042_decisions_reviews.sql"),
    include_str!("../migrations/0043_task_merge_mode.sql"),
    include_str!("../migrations/0044_ask_header.sql"),
    include_str!("../migrations/0045_item_title.sql"),
    include_str!("../migrations/0046_item_merge.sql"),
    include_str!("../migrations/0047_item_close_effort.sql"),
    include_str!("../migrations/0048_paused_items.sql"),
    include_str!("../migrations/0049_item_groomed.sql"),
    include_str!("../migrations/0050_item_results_read.sql"),
    include_str!("../migrations/0051_start_holds.sql"),
    include_str!("../migrations/0052_item_go.sql"),
    include_str!("../migrations/0053_drop_ask_batched.sql"),
    include_str!("../migrations/0054_item_touches.sql"),
    include_str!("../migrations/0055_drop_groomed.sql"),
    include_str!("../migrations/0056_console_role.sql"),
    include_str!("../migrations/0057_dispatch_pause.sql"),
    include_str!("../migrations/0058_epic_integration_flag.sql"),
    include_str!("../migrations/0059_column_limits.sql"),
    include_str!("../migrations/0060_pr_comments.sql"),
    include_str!("../migrations/0061_drop_epic_integration.sql"),
    include_str!("../migrations/0062_drop_unused.sql"),
    include_str!("../migrations/0063_desk_role.sql"),
    include_str!("../migrations/0064_session_conversation.sql"),
    include_str!("../migrations/0065_pr_comments_stamp.sql"),
    include_str!("../migrations/0066_wip_waiting.sql"),
    include_str!("../migrations/0067_events_session.sql"),
    include_str!("../migrations/0068_pr_comments_dismissed.sql"),
    include_str!("../migrations/0069_review_yield.sql"),
    include_str!("../migrations/0070_retired_spellings.sql"),
    include_str!("../migrations/0071_pr_listing_marks.sql"),
    include_str!("../migrations/0072_backlog_deps_needs.sql"),
    include_str!("../migrations/0073_backlog_deps_read_failure.sql"),
    include_str!("../migrations/0074_ask_kind_input.sql"),
    include_str!("../migrations/0075_migration_check_stamp.sql"),
    include_str!("../migrations/0076_tick_passes.sql"),
    include_str!("../migrations/0077_pr_comments_addressed.sql"),
    include_str!("../migrations/0078_runaway_sampled_at.sql"),
    include_str!("../migrations/0079_resolve_retired_findings.sql"),
    include_str!("../migrations/0080_standing_column_limit.sql"),
    include_str!("../migrations/0081_backlog_keep.sql"),
    include_str!("../migrations/0082_job_park_cause.sql"),
    include_str!("../migrations/0083_retire_runaway_and_reap.sql"),
];

/// The migrations (by index in [`MIGRATIONS`]) that rebuild a table other tables reference. SQLite refuses to commit the
/// drop of such a table while foreign keys are on, deferred or not, so these run with foreign keys off, as SQLite's
/// "other kinds of table schema changes" procedure says, and check the rebuilt table's own references before the commit.
/// The value is the rebuilt table.
const REBUILDS: &[(usize, &str)] = &[
    (47, "backlog_items"),
    (55, "sessions"),
    (62, "sessions"),
    (73, "asks"),
];

/// Applies the migrations the database lacks, each in its own immediate transaction.
///
/// The version is read again inside each transaction, so two processes opening a new store at once never apply the
/// same migration twice: the second waits for the first and then finds the migration done.
///
/// # Errors
///
/// Returns [`StoreError::SchemaTooNew`] when the database is newer than [`MIGRATIONS`], or the SQLite error of a
/// failing migration, which is rolled back.
pub fn migrate(conn: &mut Connection) -> Result<i64, StoreError> {
    loop {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let found: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
        let applied = usize::try_from(found).map_err(|_| StoreError::OutOfRange(found))?;
        let Some(sql) = MIGRATIONS.get(applied) else {
            if applied > MIGRATIONS.len() {
                return Err(StoreError::SchemaTooNew {
                    found,
                    known: MIGRATIONS.len(),
                });
            }
            return Ok(found);
        };
        let rebuilt = REBUILDS
            .iter()
            .find(|(index, _)| *index == applied)
            .map(|(_, table)| *table);
        if let Some(table) = rebuilt {
            drop(tx);
            rebuild(conn, sql, table, found)?;
            continue;
        }
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", found + 1)?;
        tx.commit()?;
    }
}

/// Applies the rebuild `sql` of `table` with foreign keys off, refusing it when a row of the rebuilt table points at
/// nothing, and turns foreign keys back to what they were.
fn rebuild(
    conn: &mut Connection,
    sql: &str,
    table: &'static str,
    found: i64,
) -> Result<(), StoreError> {
    let keys_on: bool = conn.pragma_query_value(None, "foreign_keys", |row| row.get(0))?;
    conn.pragma_update(None, "foreign_keys", false)?;
    let applied = (|| {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version != found {
            return Ok(());
        }
        tx.execute_batch(sql)?;
        let dangling: i64 = tx.query_row(
            &format!("SELECT count(*) FROM pragma_foreign_key_check('{table}')"),
            [],
            |row| row.get(0),
        )?;
        if dangling > 0 {
            return Err(StoreError::DanglingRows {
                version: found + 1,
                table,
                dangling,
            });
        }
        tx.pragma_update(None, "user_version", found + 1)?;
        tx.commit()?;
        Ok(())
    })();
    conn.pragma_update(None, "foreign_keys", keys_on)?;
    applied
}
