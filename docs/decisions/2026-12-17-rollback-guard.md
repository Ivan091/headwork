# 2026-12-17: guard against a pull request rolling back what master has (#818)

PR #506 (e83dd016) deleted all of #800 (PR #504). The worker squashed with `git commit && git reset --soft origin/master &&
git commit`; its own `check.sh --quick` had fetched in between (`scripts/migration-numbers.sh`), so `origin/master` had moved
past #504, and the soft reset kept the old index. The gate stayed green because #800's tests were deleted with its code.

## Choices

- **One PR, three parts**: a rollback check in the gate, the shadow rule `reset-soft-moving`, no fetch in the gate.
- **`scripts/rollback-check.sh <base> [<body-file>]`**, a step of `check.sh`, so `--quick` catches it before a push and the
  `build-windows` job enforces it. For each file of `git diff --name-only <base>...HEAD`: it fails when the head's version
  (a deleted file is "absent") equals the version at one of the last 40 first-parent commits of `<base>` and differs from
  the base's, naming the file and that commit. It also fails when the head drops every line (trimmed, at least 3
  characters, at least six of them) that the file's last change before the fork point added, those lines being still in the fork point's file.
  The fork point, not the base, is the reference of that partial check: a branch that was not rebased lacks master's newest
  lines without having removed them (a first version compared with the base and flagged six innocent merges).
- **The way through** is a pull request body line `Rollback: <reason>`, read like `Migration:`. Outside a pull request run
  there is no body: `HEADWORK_ROLLBACK_OK=<reason>` passes, and otherwise the failure says how to pass.
- **A restore looks like a rollback**: a pull request that puts back what an earlier rollback removed (#521, restoring #800)
  holds an older master version and needs the `Rollback:` line too.
- **Replay** on master's merges #474..#520 flags #506 and #500 only; #500's removal was intended.
- **`reset-soft-moving`** (`core/src/guard/reset_soft.rs`): in worker sessions, `git reset --soft` with a remote-tracking ref
  (`origin/...`, `upstream/...`, `fork/...`, `refs/remotes/...`, `@{u}`, `@{upstream}`, `@{push}`) is refused, with the
  fork-point squash as the hint. Remote names other than those three are not guessed (`feature/x` stays allowed). It is
  in `Log` mode first; promoting it is a reviewed change once `headwork shadow-report` shows only real breaches.
- **Unquoted `@{u}` is not seen**: the shell reader splits an unquoted `{` into a group, so only the quoted forms (`'@{u}'`, `"@{upstream}"`) match; `origin/...` is the form workers write. Reading it as one word is a change to the reader, left out.
- **`migration-numbers.sh` no longer fetches**: it compares with the local `origin/master` and says how old that is. CI checks
  the base out itself, so nothing is lost there.
- **Not in scope**: restoring #800 (#817, PR #521) and any guard on side fixes a finished task makes in its own worktree.
