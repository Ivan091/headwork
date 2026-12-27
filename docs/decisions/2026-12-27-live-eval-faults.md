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
  live `headwork wait` passes the `Stop` gate, is in the wait group of the quiet table, and hands the comment over itself.
- **`[[item]]` takes a `brief`.** "Second stage" does not tell a real claude what to write. The `text` stays, since session
  names and the scripts' file names come from it.
- **`conflict` is reported, not required.** The forge records merges refused for a conflict and rewritten branches. A
  conflict a worker solves before its first push leaves no trace and shows as none.
