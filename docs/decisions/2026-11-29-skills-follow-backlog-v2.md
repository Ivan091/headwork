# 2026-11-29: the orchestrator's skills and rules follow backlog workflow v2

Phase P8 of the workflow proposal. `headwork:grooming` sorted open items into classes A to D and wrote a class and a wave
into item text; the stored statuses (P1), item dependencies and epics (P3), the epic explorer and runner (P4, P5), park
and resume on statuses (P6) and the idea flow (F1) made that table redundant. Grooming now reads the stored status, the
block reason and the owner, orders with `backlog_depend` and epics (item dependencies have no fan-in limit; the task
`depends_on` still does), and lists the user's own items as the user's. Planning checks an item's stored status before a
spawn and leaves epics to the runner.

The idea flow reaches the skills and `rules/orchestrator.md`: ideas are added, analyzed first, and analyzed or started only on
the user's word; the orchestrator never does either on its own. The orchestrator-rule part of idea-flow F6 (#253) is folded
in; its instruction to push on "analysis ready" is marked pending F2, until which the `decision` block in the digest is the
signal. `docs/backlog.md` also records that an explorer asks its open questions before its `Backlog` ask. No code, no
migration.
