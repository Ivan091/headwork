# 2027-01-02: worker-backlog-cli enforced, plan tools take `not_before`

Backlog #1179 (#856, proposals round 1, point 8A), accepted by the user on 2027-01-02. The rule moves from `Log` to `Enforce`.

Opened first: `output show <id>`, `help`, and a command with `--help` or `-h` before any `--`. A `--help` that is the value of
an option (`--append --help`) or part of a quoted text is not help: the guard reads any `--opt` without `=` as taking a
value unless it is a known flag, so a flag missing from its list refuses rather than passes. The refusal names the tool to
use instead. The CLI has no `output show` command: the guard lets the words through, as accepted, and the refusal names
`item_output_show`, which reads one output. The console's own read check used the same function and an extra fallback that took a `--project` value of
`show` for the subcommand; the fallback is gone.

`plan_add` and `plan_edit` take `not_before` (blank on `plan_edit` clears it) and `plan_list` shows it: the one new field in
the frozen planning area, with the user's go. The column existed, so there is no store migration.

Evidence: 63 would-denies since 2026-12-01, mostly reads open since 2026-12-11. Of about 20 after that, half were `--help`
or `output show`. The real writes were `backlog edit --not-before` twice (#788, #982), which the plan tools could not do,
`backlog edit --append` on the own item, `backlog depend` before `plan_depend` was used, and `unblock` and `done` of other
items.

With this no rule is log-only, so no test drives the hooks' would-deny path; #1180 checks that none is left.
