# 2026-12-26: store migrations are named by time and recorded by name

Backlog #1028. Two tasks that each added a store migration took the same number and edited the same end of the
`include_str!` list. The user chose names that cannot clash, with the applied names kept in the store, over keeping the
numbered list with a renumbering script. `docs/internals.md`, "Store migrations", describes the result.

- **Names.** 0001 to 0083 keep their numbers. A new migration is `<YYYYMMDD>t<HHMM>_<slug>.sql`, its UTC creation time.
  `build.rs` in `crates/store` lists the folder, so no shared line changes. A backlog id was not taken because machines
  number their items separately, a random one because its order means nothing.
- **`schema_migrations`** holds each applied name, written in the transaction that runs the migration. A store that has
  only the count N gets the first N numbered names, without a raised version, so the release before still opens it.
  `applied_at` stays empty for these: nobody recorded the time.
- **`user_version` stays, as a count.** Releases follow `master` and migrations are never removed, so a later release
  always knows more of them, and `--version`, `doctor`, update, rollback and the backup names go on comparing counts.
  Every read of a store's version (`schema_of` as well as an open) checks the names first, which catches two branch
  builds that know equally many different migrations. It comes before the copy a migration takes, so refused opens do
  not push out the older copies.
- **A store whose names and count do not fit** is refused: `SchemaTooNew` when the count is higher than the names and the
  numbered migrations explain (a branch build applied one without a name), `SchemaNamesDisagree` when it is lower.
- **Only the build a store belongs to records names.** Under `Migrate::Refuse` a store with only the count is used as it
  is (`2026-12-10-installed-only-migrates.md`).
- **A merged migration keeps its name.** A store that applied it is refused by a build without that name, so
  `scripts/migration-numbers.sh` refuses a branch that removes or renames one.
- **Late migrations are accepted.** One that reaches `master` after a later name runs after it in existing stores and
  before it in new ones. `scripts/migration-numbers.sh` asks for a rename while it can still see the problem; nothing is
  checked again at the merge.
- **A date in the future is refused** by the script (an hour of tolerance for clocks). Once merged a name cannot change, so
  one wrong year would make every later migration late for good. This check was not in the brief.
- **Tests build an old store by name** (`headwork_store::testing`). The tests that undid every later migration by hand
  were one more list each migration had to extend.

**Remaining risk.** Two migrations can still clash in meaning. The clashing number used to force a rebase; now both merge
cleanly. A migration that rebuilds a table with a fixed column list drops a column another task has just added. When the
rebuild lands late, existing stores run it after the column was added and lose it, while a new store, which is what the tests
build, runs it before and keeps it, so everything stays green. Both stores end with the same names and count. Read `master`'s
newest migrations before writing a rebuild. The start hold on two migration tasks of one project (`docs/backlog.md`, section
22) stays for this reason: it guards one machine only, and on that machine it still makes the second task wait, so the gain is
for tasks of several machines and for ones not planned as migrations.

This replaces `2026-11-30-migration-numbers-checked-not-renamed.md`, except its choice to check names in `check.sh` and
rename nothing at the merge.
