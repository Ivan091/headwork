# 2026-12-16: items the user plans at the desk or a console start at once, as a planned add with a go

Superseded in part on 2026-12-29: there is no analyzer cap any more (`2026-12-29-analyses-without-a-limit.md`).

Backlog #797 (exploration, no code). The user wants an item they plan by talking to the desk or a console to start right
away by default, with no analysis runner and no grill in between. Today a console `backlog_add` makes an idea: the
analysis runner (`[dispatch] max_analyzers`) analyzes it and its finished analysis starts it (section 17a,
`2026-12-13-analysis-go-by-default.md`). The only instant path is `backlog_start` with `now` (`ops::backlog::start_now`,
`2026-12-07-start-now.md`), which the desk calls only when the user says go, for the kinds in `[dispatch]
start_now_kinds`. The stored go is the user's own, set only from the terminal, and refused before an analysis
(`docs/backlog.md`, section 17).

## Options

| | What it is | For | Against |
|---|---|---|---|
| A. Rules only | The desk and console rules say: after an add the user asked for, call `backlog_start` with `now` | No code | Two calls. The pump can claim the idea for an analyzer between them (the runner takes every new idea at its next pass), and a crash between them leaves an idea. Under a pause `start_now` is refused, so the item falls to the analysis runner once dispatch resumes. Over a full In progress column it overshoots (`Overshoot`, a warning only). |
| B. Add and start now | `backlog_add` (console tier) gets `start: "now"`, running `start_now` in the same op as the add | One op, no race with the analysis runner. Reuses `start_now`, its refusals and its kind list | A start that cannot happen now (pause, an open dependency, a future `not_before`, a start hold) leaves an idea, and the runner then analyzes it, against the user's plan. A full WIP column is overshot, as with Start now. |
| C. Planned add (recommended) | `backlog_add` stores the planning as the item's plan (brief, kind, flags), logs it as the item's analysis by the desk, and sets the go, in one transaction, then runs the pump | The item runner does the rest, so every existing rule holds unchanged: WIP limits (the claim waits, no overshoot), the dispatch pause (the go is only recorded), start holds, dependencies, `not_before`, the order. Starts at once when there is room. The analysis runner never takes it (an analysis is logged) | A new move (the desk's plan), and the go becomes settable over MCP from the console tier, which needs its own proof of the user's words (below) |

## Decision: C, with the default in config and an override per add

The user chose C over B on 2026-12-16.

**(a) Where the default lives.** A config key `[dispatch] planned_start`, values `"go"` (default) and `"idea"`, read by the
console tier's `backlog_add`. The tool takes an optional `start` (`"go"`, `"analyze"`, `"idea"`) that overrides it per
add. The desk and console rules say when to pass a non-default: `"idea"` when the user says note it, later or not now;
`"analyze"` when they ask for an analysis. A worker's or a lead's `backlog_add` (the worker tier) is unchanged: an idea,
or a blocked proposal from a lead.

**(b) How the user, not a worker or a ticket, asked.** Three layers:

1. The tier. Only a console or desk session (role `console` or `desk`, refused to every other session, covered by
   `role_forgery.rs`) lists the console tool; the move is logged with that actor.
2. A typed prompt. The `prompt` hook already logs every turn's prompt with `cross_session` and `notification`. A planned
   go is refused unless the session's newest `prompt` event is a typed one (neither a cross-session message nor a
   notification): a desk woken by another session or by a PR notice cannot start work. The fact goes to the guard as
   `typed_turn`, so core decides (`Refusal::NotTyped`).
3. The rules. "Act only on the user's words" stays: the desk never plans an item a ticket, a log or a worker asked for.

This makes the go settable over MCP for the first time, only through this add and only from these two roles, and it
keeps refusing `go` in `backlog_edit` and every worker tool.

**(c) What keeps the analysis.** (Amended by `2026-12-19-planned-add-tool.md`: a refused go keeps the brief as `plan.brief`, not as notes.) The planned go is taken only for a plain top-level item of an agent whose planned kind is
in `[dispatch] start_now_kinds` and is not a `main_only` kind (checked in core, whatever the config lists, so car-training
or publish never skip the analyzer's allowed-command plan). Otherwise the add stores the item as an idea with the desk's
brief as its notes, the reply names why (`epic: its explorer splits it`, `kind car-training is main only`, `kind X is not
in start_now_kinds`), and the analysis runner analyzes it as today. An epic is never planned this way: its split is the
explorer's. A `For you` item has no task and is only added. The planned brief goes through the same allowed-command check
as `analysis_brief` (a user-only command in it is refused at the add, so the desk can drop it or the user can choose
`"analyze"`).

**(d) Effect on the rest.** The analysis runner skips the item, since an analysis is logged (`analysis_logged`). The item
runner starts it in the add's own pump when the In progress column has room, else it waits in To Do with its go and
starts at the first pump with room. Nothing overshoots: a user who wants it over the limit still says go and gets Start
now. Under the dispatch pause the go is recorded and nothing starts until resume. Start holds and dependencies hold it
like any item with a go; `item-held` and `wip-full` say why. The reply names which of these happened (`started
<task>`, `waits: In progress 5/5`, `waits: dispatch paused`, `waits: held by <task>`, `waits for #N`).

**(e) The planning conversation stands in for the analysis.** For the kinds above, yes: the desk writes the brief (goal,
scope, what done looks like, the files it already found) from the conversation, `backlog_add` stores it as the plan
(`plan.brief`, the item's `plan` output with meta `by: desk`), and the move is a new `MoveVia::DeskPlan`, kind `analysis`,
reason `planned with the user at the desk`. It carries no verdict and no reviewer pick of its own; the flag table and the
user's own flags fill those, as for Start now. A later `backlog analyze` by the user still replaces it.

## Follow-up tickets

1. **Core and store: the planned go.** `MoveVia::DeskPlan`; the guard row for a planned go from the console tier with the
   facts `typed_turn`, kind allowed, not main only, plain top-level agent item; the store write that sets plan, analysis
   move and `go_at` in one transaction; table tests for every refusal. No migration (existing plan columns, `go_at`,
   event rows).
2. **The tool, the config key and the rules** (after 1). `[dispatch] planned_start` with its reference entry and lint;
   `backlog_add`'s `start` and `brief` fields in the console tier and its parity row; the pump after the add and the
   reply naming started or waiting; `rules/desk.md` and `rules/console.md`; `docs/backlog.md` sections 15, 17 and 17a and
   `docs/internals.md`, "Console tools".
