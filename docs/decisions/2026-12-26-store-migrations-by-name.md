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
  Only opening a store compares names, which catches two branch builds that know equally many different migrations. That
  check runs before the copy a migration takes, so refused opens do not push out the older copies.
- **A count and names that do not fit** are refused: as too new when the count is higher than the names and the numbered
  migrations explain (a branch build applied one without a name), as `SchemaNamesDisagree` when it is lower.
- **Late migrations are accepted.** One that reaches `master` after a later name runs after it in existing stores and
  before it in new ones. `scripts/migration-numbers.sh` asks for a rename while it can still see the problem; nothing is
  checked again at the merge. The script also refuses a date in the future, which would make every later one late.
- **Tests build an old store by name** (`headwork_store::testing`). The tests that undid every later migration by hand
  were one more list each migration had to extend.

**Remaining risk.** Two migrations can still clash in meaning with no text conflict: one that rebuilds a table with a
fixed column list drops a column another task has just added. The start hold on two migration tasks of one project
(`docs/backlog.md`, section 22) guards against it, on one machine only, so read `master`'s newest migrations before
writing a rebuild.

This replaces `2026-11-30-migration-numbers-checked-not-renamed.md`, except its choice to check names in `check.sh` and
rename nothing at the merge.

The same item settled when a worker rebases: once before its first local checks, then only for a conflict or for a
failure `master` has already fixed. After the first push 47 of 70 rebases followed a real conflict; the avoidable ones
came after a green local check, which then ran again.
