# 2026-11-29: an explorer asks its open questions; a multi-select answer may be an array

## Open questions

An explorer's report ends with `Open questions for the user`, but its rules only made it ask the `Backlog` question, so the
questions sat unanswered in the file. `rules/explorer.md` now has the explorer ask them first (at most four per ask,
recommended option first), write a `User's answers` section and only then ask `Backlog`.

The guard rule `explore-questions-unasked` (`core/src/guard/ask.rs`, facts from `ops/explore.rs`
`open_questions_precondition`) refuses a `Backlog` or `Close` ask of an explorer while its report (the brief's `Writes:`
path) has a heading containing "open question" and the task has no `ask-answered` event. It is shadow unless listed in
`[hooks] enforce_rules`. It does not check which questions were asked; it only makes sure the user was asked something.

## backlog-picked count 0

Asks 530 and 531 of `me-sim-explore-screenshot-ideas` (2026-11-28) were answered with the four option labels as a JSON
array (`{"<question>": ["Chaos glass porthole", ...]}`), whereas the idea-flow explorer's answer was one string joined with
`, `. `picked_labels` read only strings, so the array recorded `backlog-picked {"count":0,"picks":[]}` and every
`backlog_add` was refused as `backlog-unasked`. It now takes both shapes (an array is joined with `, `). The tests use the
screenshot-ideas question and answers as fixtures. The refusal now says the header must be exactly `Backlog`.
