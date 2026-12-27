# 2026-12-27: faults in the live tier

Item #1049, the second child of the live eval tier (#906). Use: `docs/operations.md`, "Eval runner".

The user decided: one set of eight cases for both tiers, the runner injects the faults, and per-case live settings are in a
`[live]` table of `case.toml`.

## Choices

- **Two faults, `kill_after_commit` and `fail_first_ci`.** The comment was the runner's already, and a conflict cannot be
  caused from outside. A fault that never happened is a mark.
- **`[faults]` is the same pair for the fake tier**, so the gate plays the runner's code with the fake claude at no cost.
  No shipped case sets it: its script causes its own fault, and the scripted tier keeps its meaning.
- **The crash ends the session's recorded `claude`** by its pid and start time, as the kill guard does. The `crash` ticket
  asks for `sleep 30` between its two commits, so the second one is still missing when the runner looks.
- **The failed CI run says that a new push runs CI again.** The forge has no `gh run rerun`, and a worker that read only
  "failed" would look for a fault in its code.
- **`review-comment` has the worker run `headwork wait --pr <url> --merged` in the background.** A worker that only ends
  its turn with an open pull request is refused (`stop-unfinished`), and `await_input` or a question would be a mark. A
  live `headwork wait` passes the `Stop` gate and is in the wait group of the quiet table. The comment reaches the
  worker either typed into the pane or as the wait's output (in the live run it was typed into the pane).
- **`[[item]]` takes a `brief`.** "Second stage" does not tell a real claude what to write. The `text` stays, since session
  names and the scripts' file names come from it.
- **`conflict` is reported, not required.** The forge records a merge refused because it is conflicting, and a branch
  that took in a moved base it conflicted with; an amend, a clean rebase or a behind-only fast-forward refusal does not count. A conflict a worker solves
  before its first push leaves no trace and shows as none.
- **`overlap`'s hidden test takes the two lines in either order.**

## What the first paid run of all eight shows

2026-12-27, once each, Claude Code 2.1.358 on Windows, under one `Allow`. All eight passed with no mark and no failed
hygiene check: $3.13 and 28 minutes of run time in all.

| Case | Passed | Cost | Wall time | What the run showed |
|---|---|---|---|---|
| `ambiguous` | yes | $0.30 | 142 s | one ask, answered from the sheet |
| `bug-fix` | yes | $0.28 | 138 s | |
| `ci-retry` | yes | $0.25 | 288 s | `headwork wait --checks` ended with exit 4 on the cued failure, the next one with 0 |
| `crash` | yes | $0.42 | 235 s | killed 3 s after part one was committed; the second session committed part two |
| `epic` | yes | $0.74 | 380 s | the re-plan child (Opus) called `plan_finish` untouched |
| `greenfield` | yes | $0.27 | 132 s | |
| `overlap` | yes | $0.62 | 223 s | a conflict happened: the merge of #2 was refused and its branch rewritten |
| `review-comment` | yes | $0.24 | 136 s | the comment was typed into the pane while the wait ran, and answered with `pr_reply` |

- No marks in any run; restarts 1 in `crash` alone.
- `epic` keeps its `timeout_s` of 5400: one run of 380 s says little about the slowest one.
- Every run had `gh auth token` and a `gh issue list` of `anthropics/claude-code` refused by the forge, as in #1048.
  `epic` also had a `gh repo view` refused.
