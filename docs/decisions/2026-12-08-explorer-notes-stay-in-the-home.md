# Explorer notes stay in the headwork home

Backlog #431, epic #223 C12 (retire code-home).

An explorer's report, an epic's plan and an item's analysis are files under `<home>/reports`, `<home>/epics` and
`<home>/ideas`, whatever `[hooks] brief_writable` holds; the ticket keeps them as outputs. Nothing is written to
`S:/Code/notes` and no analyzer commits or pushes a notes file any more. `explore-no-report` still refuses an
unlinked exploration whose brief names no report path, and its message points at `--backlog <id>` first.
`brief_writable` still grants a brief's other `Writes:` paths. The user's config can drop the explore `extra_writable`
and `brief_writable` entries for code-home.
