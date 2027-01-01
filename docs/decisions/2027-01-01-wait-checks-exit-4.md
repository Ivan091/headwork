# `headwork wait --checks` exits 4 on a failed check

Replaces the line "`--checks` exits 0 when the checks settled, passed or failed" of `2026-11-30-headwork-wait.md` (#1157).

- Plain `--checks` exits 4 when a check failed or was cancelled, and 0 when every check passed or was skipped.
- A pull request already merged whose settled checks include a failure exits 4 too; `--merge` still exits 0 once merged.
- Both commands print the same line, with the commands that link each run and read its log.
- `--job` is unchanged: a failed job exits 0.

Why: `--merge` (2026-12-22) gave the same failure exit 4, so one failure had two codes, and a background run or
`wait --checks <url> && next` read a red check as success.
