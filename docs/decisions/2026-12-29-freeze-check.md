# Freeze check: a feature in a frozen area needs the user's go

Item #1091; decided by the user on 2026-12-29 (#1074 proposal 5, then the proposals round of #1091).

The charter froze review, planning, surfaces and release machinery to fixes and deletions but named no paths, and nothing
checked it: at least 15 features in frozen areas merged from 2026-12-19 to 2026-12-28 (#1068, finding F4).

## Choices

- A script step, `scripts/freeze-check.sh` in `scripts/check.sh`, reads the paths from the charter's "Frozen paths" table at the
  base ref. Headwork checking the recorded answer at merge time was rejected: medium work in the merge code, and a merge
  outside headwork passes.
- The table lists only files that serve a frozen area alone. Files shared with allowed work are left out, so a feature
  inside the item store passes.
- A branch is stopped when its `feat` commits add more than 20 lines net to the listed files.
- The way through is the body line `Freeze: go by the user, <YYYY-MM-DD> (#<item>)`; the item is where the word is recorded.
- The go is an accepted proposal, an answered question or a typed order that names the frozen area. An item that started
  by default is no go.
- Commits of other types never fail. Above 100 net lines in the listed paths they print a note.

## Limits

- The check reads the form of the line only. CI cannot read headwork's store, so it cannot prove the user's word.
- A local run has no pull request body and reads `HEADWORK_FREEZE_OK`. A CI run that is not a pull request run (`full.yml`
  started by hand, a release) skips the check: the pull request gate has already applied it.
- The type of a commit is taken from its subject: a feature committed as `fix` passes.

## Replay

Over the merged pull requests of 2026-12-19 to 2026-12-28 that hold a `feat` commit (62; base the first parent of the merge,
head the second), the check with the new table stops 15: #558, #565, #569, #577, #597, #604, #607, #615, #629, #632, #642,
#662, #673, #680 and #703. It passes #668 (a deletion), #638 and #694.

## End

Delete the check, its test and the table's use of it when the user declares version 1.
