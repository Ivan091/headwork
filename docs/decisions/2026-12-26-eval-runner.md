# 2026-12-26: the eval runner and its scoring

Item #904, the fifth child of the evaluation suite (#899). `headwork eval run` plays the checkout's cases in eval homes and
scores them. Use: `docs/operations.md`, "Eval runner".

## Choices

- **`case.toml` is part of a case.** The hidden test is a command, and it and the time limits need a place; unknown fields
  are refused.
- **A case names its review level, 0 by default.** A started code item plans a level-1 review, whose reviewer plays the
  same `script.toml` and cannot run a review flow as the fake. The runner sets the level with `backlog edit --review`
  before `backlog start --now`.
- **A dialog is answered through `<home>/answers/<session name>`.** `headwork answer` refuses the ask of a session's own
  dialog and the runner never types into a pane, so the fake claude also reads a file. The real claude reads no such file:
  the live tier (#906) has to solve this.
- **Only the worse side of a range counts,** and wall time, quiet hours and cost never do: they flap between identical runs.
- **The baseline is explicit:** `--save-baseline` and `--baseline`. A default taken from the releases is #906's.
- **Unexpected means marked in the sheet.** An ask the sheet does not list gets the recommended option, else the first, and
  is no mark by itself.
- **Restarts are counted from the sessions** of the item's tasks in `headwork log`: the item's `respawns` counts only the
  respawns of a resume, not the tick's resume of a lost session.
- **Results are in `target/headwork-eval-results/`,** not in `target/headwork-eval/results/` as the item's brief said:
  `results` is a valid eval home name, so a case's home or an `eval init results` would share the folder.
- **The hygiene check asks `reap` without its settle window** (`--just-ended`, hidden, dry run only), since what a run
  left is at most seconds old, and waiting 60 s would slow every run. Of what `reap` spares it counts only the
  out-of-reach leftovers of the home's sessions: protected processes are headwork's own, `claude` and jobs (the recorded
  ones are checked apart), and busy or out-of-reach orphaned shells belong to the machine.
- **The default case timeout is 1200 s,** twice the ask timeout, so an ignored ask is marked before the run gives up.
