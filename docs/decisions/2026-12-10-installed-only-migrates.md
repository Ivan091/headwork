# 2026-12-10: only the installed headwork migrates the default home's store

On 2026-12-10 a worktree's debug build, run with no `HEADWORK_HOME`, migrated `~/.headwork/state.db` from schema 54 to 59
before refusing its command; the installed build then failed `SchemaTooNew` on every open, and the tick, hooks, MCP and
status were down until the backup was put back (backlog #578). The store now belongs to the installed program
(`~/.local/bin/headwork`, however it got there), the one the tick and hooks run, so it can never get ahead of them.

`Store::open_with(path, Migrate::Refuse)` refuses a store behind its schema with `StoreError::MigrationRefused` before any
backup, WAL switch or write; `Home::open_store` uses it for the default home when the running program is not the installed
one, and for no other home (sandbox, test scratch, a `HEADWORK_HOME` elsewhere). There is no override and no environment
variable that allows it; a dev build runs over a sandbox (`headwork dev init`) or is installed first. `doctor` no longer
migrates: it reads the schema with `Store::schema_of` and says which program can open the store, except in the smoke run
`headwork update` makes over a scratch copy, which must migrate the copy to test the new build. `HEADWORK_REFUSE_IN_SCRATCH`
only makes the refusal apply to a home under `target/tmp`, for tests, never the other way.
