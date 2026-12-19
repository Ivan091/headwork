# Dead words out of the code (#851, epic #842)

The code stops naming things that no longer exist.

- Worker slots: `TaskState::takes_slot` is `has_session`, `holds_slot` is `holds_session`, `SlotClaim` and `StartFacts.slot` are gone
  (the claim was read in one place, to note a queued review part, which the store now asks of the task itself), and the
  display texts no longer say "waits for a slot". The CPU and GPU gate slots stay.
- Parse aliases: `root`, `orchestrator` and `child` no longer parse as a role, actor or usage role, and the `child-*` rule ids
  no longer parse. `parks.orchestrator_session` was already dropped by migration 0062. This machine's `state.db` held
  `orchestrator` in `events.actor` (4926 rows), `migrations_applied.actor`, `sessions.role`, `usage.role` and the `role` of
  event data, so migration 0070 rewrites those rows (`orchestrator` and `root` actors to `user`, sessions to `worker`, usage to
  `unmanaged`); it runs on every machine, so the Mac needs nothing by hand.
- `{base}`: the placeholder is removed from `PLACEHOLDERS`; `TaskVars.base` and the worktree-with-a-base code were already gone.
- `backlog import` and `backlog export`: the commands, `ops::backlog::{import, export}`, the export lock and backups, the store's
  import and export records, `core::backlog::{parse, render, plan_export}` and the table `backlog_files` (dropped by migration
  0070) are removed, with `docs/backlog.md` sections 2 to 4 (section 21 is the groom ticket, which stays). `normalize`
  keeps reading date groups and a `For you:` prefix of an added item; it no longer reads status tags.

Not done: the retired-key lists in the config (`hooks.orchestrator_repos`, ...) and the `slots` module of the idle-session
rule still carry the old words; they name keys and a mechanism that are live, and are a separate cleanup.

Migration 0070 is one way: it folds old `orchestrator` usage rows into `unmanaged` and old actors and roles into `user` and
`worker`, so the old spellings are not recoverable, and it is the first schema that refuses them on read.
