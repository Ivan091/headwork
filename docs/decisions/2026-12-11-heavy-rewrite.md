# Rewrite heavy lines into the cpu gate

Done in backlog #616 (analysis of #602).

## Decision

`heavy-ungated` had 42 denies, all correct, each costing a retried call. A worker's Bash line that holds a bare heavy
command (`cargo build|test|clippy|bench`, `check.sh`) now runs as `headwork gate run cpu -- bash -c '<line>'`, the whole
line, with every single quote written `'\''`.

- The guard gets a decision kind, `Decision::Rewrite { rule, command }`, produced by `check_bash` when every refusal of
  the line is `heavy-ungated` and the rule is enforced. In shadow mode, and for the console, PowerShell and reviewers,
  nothing changes.
- The hook answers `hookSpecificOutput.updatedInput` (the original tool input with only `command` replaced) and never a
  `permissionDecision`, so Claude Code checks the rewritten command against the permission rules and the auto-mode
  classifier: a rule that would ask still asks. The hook logs a `heavy-rewritten` event with `old` and `new`.
- If another rule denies the same line, that deny is the answer and nothing is rewritten.
- A line already under `headwork gate run` or `heavy.sh` is not heavy and stays as it is. `headwork gate run` run where
  `HEADWORK_GATE_HELD` already covers `cpu` runs its command directly, so a rewritten line inside a held gate takes no
  second slot.
- `check.sh --help` and `-h` are not heavy.
- A line that mixes a gated and a bare heavy command is wrapped whole; the inner gate then runs directly under the held
  slot.

## Check by hand

Recorded in the pull request: a rewritten command ran in a real session, and a line a permission rule asks about still
asked.
