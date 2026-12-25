# Store migration numbers are checked, not renamed at merge (2026-11-30)

Replaced by `2026-12-26-store-migrations-by-name.md`: new migrations are named by time, the list in `migrate.rs` is
generated, and there is no number to take. Still true: the names are checked in `check.sh`, and nothing is renamed at the
merge.

Backlog #305, from `notes/stuck-agents-analysis-2026-11-30.md` (P9): two pull requests that each add the next store
migration clash, and the second one waited 8.1 h for the first to merge.

- Chosen: the check refuses the clash, a rename step at merge time is not built. `scripts/migration-numbers.sh` runs in
  `scripts/check.sh` (so `--quick`, the full gate and CI) and fails when a number is used twice, numbers skip, the
  `include_str!` list in `crates/store/src/migrate.rs` differs from the files in order, or a migration this branch adds
  takes a number `origin/master` already has. Its message names the number to renumber to.
- Why not renaming at merge: the number appears in the file name and in the hand-kept list in `migrate.rs`, which is
  also the line two branches both edit, so a rename after the gate would need a second commit on a green branch and
  would re-run the gate. The check is a script of the same kind as `migration-line.sh`, and costs nothing when there
  is no clash.
- The base comparison fetches `origin/master` first (quietly, best effort) and prints a note, without failing, when the
  ref is still missing or shares no history. It only sees migrations that already merged; in CI the merged tree holds
  both files, so the duplicate check catches the clash there. Until the first pull request merges nothing can tell, so
  only the renumber step becomes immediate; the one-migration-in-flight rule in grooming (`docs/backlog.md`, "One store
  migration per epic") still applies.
- Tests: `scripts/test-migration-numbers.sh` (duplicate, gap, unlisted file, bad name, number taken on the base).
