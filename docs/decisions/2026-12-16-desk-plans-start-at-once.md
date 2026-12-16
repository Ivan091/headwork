# 2026-12-16: items the user plans at the desk or a console start at once

Backlog #797 (an exploration, no code). The user wants an item they plan by talking to the desk or a console to start
right away, without the analysis runner and its grill in between. Today the console's `backlog_add` makes an idea; the
analysis runner (`[dispatch] max_analyzers`, section 17a of `docs/backlog.md`) takes it on its next pass, and only a
`backlog_start` with `now` that the desk calls when the user says go skips that.

## Decision

The console and desk `backlog_add` gets a `start` argument, `now` or `analyze`, whose default is a new config key
`[dispatch] planned_start` (`"now"` by default; `"analyze"` restores today's behaviour). With `now`, one operation adds the
item and starts it through the existing `ops::backlog::start_now`, so the analysis runner never sees it as an idea. Where
Start now would refuse, the item is added as an idea, the answer names why, and the analysis takes it as today.

### Options weighed

| Option | For | Against |
|---|---|---|
| A. Rules only: the desk and console rules say "after an add the user asked for, call `backlog_start` with `now`" | no code | two calls with a pump between them: the analysis runner can claim the idea first (it reads `status = backlog`, never linked), so Start now and an analyzer race; the default lives in prose a model may skip |
| B. A `start` flag on `backlog_add`, the rules set it | one call, atomic | the default still lives in each session's prose |
| **C. B plus `[dispatch] planned_start`, default `now`** (chosen) | one call, atomic; the default is one config line the user owns; `analyze` turns it off | one more config key |
| D. Store the go at add time and let the item runner start it | respects every hold for free | the go is refused before an analysis by design (section 17), and the item runner starts only analyzed items from their plan; both would change |

## (a) Where the default lives

In config, `[dispatch] planned_start = "now" | "analyze"` beside `start_now_kinds`, read by the add op; the tool's
`start` argument overrides it per call. The desk and console rules change from "`backlog_add`, then `backlog_start` or
`backlog_analyze`" to "`backlog_add` starts the item at once by default; pass `start: "analyze"` when the user asks for an
analysis or only notes an idea for later". The guard hints in `core/src/guard/desk.rs` and `console.rs` name the same.

## (b) Telling that the user asked

- The server already tells the callers apart: the session's recorded role gives `Actor::Desk` or `Actor::Console`
  (`ops/identity.rs`), and only those two roles are offered the console `backlog_add`. A worker's `backlog_add` is a
  different tool (an explorer's pick, or a lead's proposal added blocked for the user's go) and is not touched, so no
  worker, lead, explorer or analyzer can reach the start.
- The residual risk is the desk acting on a ticket's or a worker's text instead of the user's. The trust is the same as
  today's `backlog_start` with `now` from the desk, under the rule "act only on the user's words". One cheap check makes it
  harder to slip: the add op starts only when the calling session's newest `prompt` hook event (`ops/hook.rs`) is a typed
  prompt, not a cross-session message, a notification or a pull request comment; otherwise it adds an idea and says why.
- The move stays `MoveVia::StartNow`; its reason becomes `start now: planned with the <desk|console>` so the log tells a
  planned start from a typed go. The stored go (`go_at`) stays the user's terminal-only word and is not set.

## (c) Kinds, epics and items that need an analysis

Start now's refusals stay, and each one turns into "added as an idea" instead of a failed call:

- a kind outside `[dispatch] start_now_kinds` (default `code`, `explore`): operational and main-only kinds (car training,
  publish, review) keep the analysis. Start now does not refuse a main-only kind by itself today; it passes it as
  `in_main`. Only the kind list keeps them out, so the follow-up also refuses a main-only kind unless the list names it;
- an epic (`epic: true`) and an epic's child: the epic explorer and runner own them;
- a `For you` item: never started by an agent;
- an item with a hold: open `after` dependencies or a future `not_before`. Start now ignores holds today; the add-and-start
  must not, so such an item is added as an idea and the analysis runner takes it once ready.

## (d) Runner, WIP limits, the dispatch pause, start holds

- **Analysis runner**: unchanged. A started item is linked to a task, so `Store::analysis_candidates` never lists it; the
  analyzer slot stays free for the agents' ideas. The atomic op is what removes the race of option A.
- **WIP limits**: a typed Start now only warns over the limit (`Overshoot::check`, logged `wip-over`); the planned start
  does the same. The user is planning that item now, so holding it back would surprise them; the warning goes into the
  answer so the desk can say the column is full.
- **Dispatch pause**: `refuse_while_paused` refuses Start now. The planned start honours the pause: the item is added as
  an idea, the answer says dispatch is paused, and the desk says the user can start it with `--despite-pause` from their
  terminal. After a resume the analysis runner would then analyze it rather than start it; that is accepted (the pause
  is the user's opt-out of new work).
- **Start holds** (per-project migration hold, worker caps, gates): they apply to the spawn as to any; a spawn over a cap
  is queued, not refused.

## (e) The planning conversation as the analysis

Yes, as the brief, not as an analysis. The add takes a `brief` argument (the console `backlog_edit` already has one) that
the desk fills with the plan the conversation reached: goal, scope, the choices the user made, what is out. Start now
already uses a stored brief before `item_brief`. The add also stores that text as a `plan` output with
`meta.source = "desk"` (or `"console"`), so the ticket shows the plan. It does not log an `analysis` move: "analyzed"
stays the fact that an analyzer judged the item, and a later `backlog analyze` still works.

## Follow-up

1. headwork: `backlog_add` with `start` and `brief`, and `[dispatch] planned_start`: one op that adds and starts
   (fallbacks of (c) and (d)), the typed-prompt check of (b), the new move reason, the plan output, the rule and guard-hint
   text, the config reference, and tests. Kind `code`, one pull request.
2. headwork: Start now refuses a main-only kind unless `start_now_kinds` lists it, and honours `after` and `not_before`
   holds. A small fix on its own; item 1 depends on it.
