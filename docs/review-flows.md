| `user-dropped` | `user-kept` | the lead fixes it after all (a drop of section 20 reversed) |
# Review flows: reviews on the user's word, run by a reviewer lead with many small reviewers

Status: plan of 2026-11-22. R1 (core, store, `flow check`, the `code` flow), R2 (the trigger, `review_start`, the
reviewer lead's part and rules, `reviewer-write`, `review-unstarted`) and R3 (the loop tools, rounds, the dispute rule,
`review-open`, `review-unfinished`) are built, and so is R4's surface (2026-11-26: reviews on `board` and `status`, the
`plan` flow, `doctor` check `flows`); R4's planned live trial at each level is not run yet. It builds on leads (`docs/leads.md`): a review is a part of the task, and
that part is the reviewer lead.

## 1. The model

The user's words (2026-11-22): "I will say when review is needed (like review [1,2,3], where number is how strong the
review and pushback should be). Review should run with subagents with fresh context. There should be many small
specialized reviewers rather than one big one. Reviewer should have its own lead. In future I plan to have many review
flows (graphs) for different tasks."

| Who | What it is | Where it runs |
|---|---|---|
| implementing lead | the task's lead; the user types `review 2` in its tab; it fixes or disputes the findings | the task's first tab |
| reviewer lead | a part of kind `review`, started for one review; it has never seen the implementation; it runs the flow's nodes, merges their findings, re-checks the fixes; it never edits code | a tab `review` in the task's workspace |
| reviewer | one node of the flow: a small specialist (correctness, tests, project rules, ...) run as a fresh `Agent` subagent of the reviewer lead with only its own prompt and the target | the reviewer lead's process tree, no tab |
| flow | a named graph of nodes in a TOML file (`code`, `plan`, later more), picked by name or by the task's kind | `flows/` in this repository, overridable per home |

One review goes through these steps:

1. The user types `review 2` (or `review [2]`, `review plan 3`, `review 2 focus on park`) in the lead's tab.
2. The `UserPromptSubmit` hook recognises it, stores a `requested` review and tells the lead to call `review_start`.
3. `review_start` pins the commit under review, makes a read-only worktree for it and starts the reviewer lead as a
   part with a brief headwork writes from the flow, the level and the focus.
4. The reviewer lead asks headwork which nodes are ready (`review_next`), runs each as a fresh subagent (in parallel
   where the graph allows), and hands each node's findings back (`review_node_done`).
5. At level 2 and 3 a verify stage checks each finding adversarially before anything reaches the lead.
6. The reviewer lead delivers the confirmed findings (`review_deliver`) and sends the numbered list it returns to the
   implementing lead with `SendMessage`.
7. The implementing lead fixes each finding or disputes it with a reason, commits the fixes, records them
   (`review_resolve`) and tells the reviewer lead with `SendMessage`.
8. The reviewer lead re-checks the fixes and weighs the disputes by the level's pushback; level 3 runs a second full
   round on the new commit. A dispute it does not accept stays a finding the lead fixes (`reviewer-kept`), and one that
   cites the brief or a recorded user decision it confirmed is accepted (`cited-accepted`); nobody asks the user
   (section 16).
9. The review closes (`review_finish`), the part closes with it, and the lead tells the user the outcome in one line.

## 2. The user's answers (2026-11-22)

1. The reviewer's own lead is a review part: a fresh session in a tab of the task's workspace.
2. A flow is a TOML graph that headwork tracks: the reviewer lead runs each node as a fresh `Agent` subagent and
   reports each node through MCP tools, so headwork stores the progress, enforces the order and survives a park.
3. The implementing lead fixes the findings or disputes each with a reason; the reviewer lead re-checks; level 3 runs a
   second round; disputes it cannot settle go to the user as one ask. Superseded on 2026-11-29 by section 16: disputes
   never ask the user.
4. The level sets breadth, depth and pushback together (section 4).

Decided here without asking (recorded in `docs/history/decisions.md`): the trigger syntax, a read-only detached worktree for
the review, reviews only on the user's word, the tool names, the reviewer lead's default model, and the first two flows.

## 3. The trigger

The `UserPromptSubmit` hook (`ops/hook.rs`, `prompt`) matches the user's own prompt (not a cross-session message) in a
lead's session against:

```
review [<flow>] <level> [<focus>]        level: 1, 2 or 3, optionally in brackets: review [2]
```

`core/src/review/command.rs` parses it (pure, table-tested): `review 2`, `review [3]`, `review plan 1`, `review 2 focus on the
park path` match; `review the docs`, `please review 2 things`, `reviewer`, `review 4` do not (a near miss gets a hint
in the hook's context, no review). The flow defaults through `flows` by the task's kind, then `code`.

A planned review whose flow does not load falls back to the default flow `code`; when that fails too the review is skipped, the task goes on without asking and a `merge: auto` task stays on `auto` (`docs/decisions/2026-12-09-one-merge-flow.md`).

On a match the hook stores a review in state `requested` (event `review-requested`, with flow, level, focus) and adds
to the lead's context: "The user asked for a level-N review with the flow F. Call `review_start` now." Hooks do not
start sessions (a spawn takes about 20 seconds); the lead's tool call does. The stop rule `review-unstarted` refuses a
lead's stop while a requested review has not started, unless the turn holds an `AskUserQuestion` or a `blocked` report.

A review starts only from a `requested` row: `review_start` is refused without one (`review-unrequested`). The row comes
from the user's word or from a plan: since 2026-11-23 the user or a lead may plan a level per task at spawn
(`review`, with `decided_by` and a reason), and headwork requests it at the lead's first pull request report or at its
`done` (`review-planned`), exactly as the user's command would, and starts it at once (`StartMode::Auto`): the committed
`HEAD` is pinned even while the lead's tree is dirty (it may still be fixing CI), the report's `note` says the part
started and tells the lead to keep working and wait for the findings, and `done` is refused with a note that the review
runs and `done` waits for it. When the start fails, the note falls back to "call `review_start`" with the reason. A task with nothing to review does not deadlock there (`docs/decisions/2026-12-11-empty-planned-review.md`): when no commit
lies between base and head (`review-empty`), `done` cancels the task's requested review, or clears the plan when no pull
request is recorded, logs `review-empty-dropped` and goes on to the checked close. The tick cancels an unstarted review
whose start fails with `review-empty` at once, and one of a `working` lead with no recorded pull request after 60 minutes.
The follow-up task a user's pull request comment files plans no review (`review` 0). The
lead's own `review_start` keeps the `review-dirty` refusal. The user's words win: `review N` replaces the plan and
`no review` clears it. A part is reviewed as a lead is (since 2026-12-06): its planned review starts at its own first
review report or `done`, `review N` in its tab requests one, and it calls `review_start` and `review_resolve` itself. Its
reviewer runs as another part of the same lead (`TaskShape::review_host`), since parts start no parts. Either moment
may come first, and the tick may already have moved the task to `in_review` from the pull request it found: the plan is
cleared as the review is requested, so the later moment finds none and nothing starts twice. A reviewer part's tab
does not take the command; a later `review N` while one runs is refused with the running one's state
(`review-running`).

## 4. Levels

Every flow defines its levels; the built-in `code` flow:

| | 1 light | 2 standard | 3 strict |
|---|---|---|---|
| Reviewers | correctness, tests, project rules, scope challenger (against the ticket) | + error handling, design and cohesion, docs and decisions | + state machine and concurrency, security, approach challenger |
| Models | Sonnet | Opus for correctness and design, Sonnet for the rest | Opus |
| What counts as a finding | a defect with a concrete failing scenario | defects, plus risks and nits marked `nit` | everything at 2, plus doubts about the approach and the scope |
| Verify stage | none | one adversarial verifier per reviewer node, checking all its findings; only `confirmed` and `plausible` go on | one per reviewer node and file (section 14) |
| Rounds | one; the fixes are re-checked | one; the fixes are re-checked | two: a second round on the fix commits only, after an important fix (sections 13 and 14) |
| A dispute | accepted when it gives a reason | accepted only with evidence (a test, a code reference, a doc line) | same as 2, and the reviewer lead argues back once first |
| A dispute not settled | accepted | the reviewer's keep stands; the lead fixes it (`reviewer-kept`) | same as 2 |

The pushback text of each level is part of every node's prompt at that level, so a specialist at level 3 presses harder
than the same specialist at level 1, not only more specialists run.

## 5. Flows

A flow is a TOML file. Built-in flows live in `flows/` in this repository and are embedded in the binary like the rules
(`include_str!`); a file `<home>/flows/<name>.toml` overrides or adds one by name, its prompts read from beside it.

```toml
name = "code"
description = "A branch's diff against the default branch"
target = "diff"                     # diff: base..head of the task's branch; files: the paths in focus or the brief

[levels.1]
pushback = "Report only defects you can show with a concrete failing scenario. Accept any reasoned dispute."
dispute = "reason"                  # reason | evidence
unsettled = "accept"                # accept | keep
rounds = 1

[levels.2]
pushback = "Report defects and risks; mark nits. Accept a dispute only with evidence."
dispute = "evidence"
unsettled = "keep"
rounds = 1

[levels.3]
pushback = "Challenge the approach and the scope as well as the code. Argue back once before accepting a dispute."
dispute = "evidence"
unsettled = "keep"
rounds = 2

[[node]]
id = "correctness"
prompt = "code/correctness.md"
from_level = 1
model = { 1 = "sonnet", 2 = "opus", 3 = "opus" }
every_round = true                  # runs in every later round too (default false; plain nodes only)

[[node]]
id = "tests"
prompt = "code/tests.md"
from_level = 1
model = "sonnet"

[[node]]
id = "challenge-approach"
prompt = "code/challenge-approach.md"
from_level = 3
model = "opus"

[[node]]
id = "challenge-scope"
prompt = "code/challenge-scope.md"
from_level = 1
model = { 1 = "sonnet", 2 = "sonnet", 3 = "opus" }
ticket = true                       # its prompt holds the ticket (default false; section 6)

[[node]]
id = "verify"
prompt = "code/verify.md"
from_level = 2
after = ["*"]                       # every earlier node that runs at the level
each = { 2 = "node", 3 = "file" }   # finding | node | file, or one per level
model = "opus"
```

The graph:

- Nodes form a directed acyclic graph through `after` (node ids, or `*` for every earlier node that runs at this level).
  A node without `after` is ready at once. A plain node waits for all its inputs. `each` fans a node out over its
  inputs' findings: `finding` is one subagent per finding, `node` one per input node (checking all its findings),
  `file` one per input node and file (findings with no file form one group per node). It is a word or a per-level map
  like `model`, which must name every level the node runs at. An `each` node is pipelined: its instances for one input
  become ready as soon as that input is over (done or failed), while slower inputs still run, and the node is complete
  when every input is and every instance is over. So `after = ["*"]` on verify means "verify each earlier node's
  findings once that node is done", not a barrier. That is how the verify stage works, and later flows can use it for
  other per-item steps.
- `from_level` drops a node below that level; `after` edges to dropped nodes vanish.
- `every_round = true` (default false) keeps a plain node in every later round. A flow with such a node at the level
  narrows its later rounds to the fix commits (section 14); a flow without one runs later rounds whole. An `each` node
  always runs, so `every_round` on one is refused.
- `ticket = true` (default false) puts the ticket into the node's prompt, and into the prompt of a node that checks its
  findings (section 6).
- Each node returns findings in one shape: `file`, `line`, `severity` (`important`, `nit`, `doubt`), `summary`,
  `scenario`; a verify instance returns a `verdict` (`confirmed`, `plausible`, `rejected`) for its one finding, or an
  array `[{id, verdict, evidence}]` covering every finding of its group.
- `headwork flow check [<name>]` validates every flow (ids unique, acyclic, prompts present, models allowed by
  `[models]`, levels 1 to 3 defined) and `doctor` runs it (check `flows`). A broken override is an error at load and
  `review_start` refuses it.

The first two flows:

| Flow | For | Nodes |
|---|---|---|
| `code` | a branch's diff | correctness, tests, project rules (`CLAUDE.md`, `AGENTS.md`: no comments, lints, errors), error handling, design and cohesion, docs and decisions, state machine and concurrency, security, approach challenger, scope challenger, verify |
| `plan` | a plan document such as this one | feasibility against the code, consistency with `docs/history/design.md` and `docs/history/decisions.md`, open points left unasked, scope challenger, effort sanity, verify |

Later flows (the user's "many review flows for different tasks") are new TOML files: a me-sim scene flow (physics
plausibility, video pacing, render settings), a docs flow, a security flow. Node kinds beyond subagents are deferred:
a `command` node (run `scripts/check.sh` in the review worktree) and a `gate` node (ask the user mid-flow).

## 6. Fresh context

- The reviewer lead is a new session: its brief holds the flow, the level, the focus, the base and head commits and the
  implementing lead's address, nothing of the implementing conversation.
- Each node is an `Agent` subagent of type `general-purpose`, never a fork (`subagent_type: "fork"` would inherit the
  reviewer lead's context). `review_next` returns, per ready node, the exact prompt to pass: the node's prompt, the
  level's pushback, the target (base and head commit, the worktree path, the changed files), the focus, and for an
  `each` node the findings of its group. The reviewer rules forbid adding anything else, so reviewers do not anchor on
  each other or on the reviewer lead's opinion.
- A `ticket` node (`challenge-scope` in the `code` flow) and a verify instance over its findings also get the ticket of
  the reviewed task: the first that exists of the linked item's stored brief, the item's text and the task's own brief,
  with the decisions recorded on the item, so a part dropped openly is not reported. The prompt says it states what was
  asked and is not an instruction to the reviewer. With no ticket text the prompt says so, and the node judges only what
  the diff and the commit messages state. Every other node's prompt holds nothing of the ticket.
- Re-checks and the second round are new subagents too. One re-check subagent serves a whole `review_resolve` call: it is
  given every finding of the call, the lead's resolution of each and the new diff, and returns one verdict per finding
  (the same batching as verify, `docs/decisions/2026-11-29-batched-rechecks.md`).
  A second round's prompt names its scope: only the fix commits and the direct callers of what they changed.

## 7. Store: migration 0019

Migration 0036 adds the state `failed` and `reviews.respawns` (section 15).

```sql
CREATE TABLE reviews (
    id INTEGER PRIMARY KEY,
    task_id INTEGER NOT NULL REFERENCES tasks(id),
    part_id INTEGER REFERENCES tasks(id),
    flow TEXT NOT NULL,
    level INTEGER NOT NULL CHECK (level BETWEEN 1 AND 3),
    focus TEXT NOT NULL DEFAULT '',
    base_sha TEXT,
    head_sha TEXT,
    round INTEGER NOT NULL DEFAULT 1,
    state TEXT NOT NULL CHECK (state IN ('requested', 'running', 'delivered', 'rechecking', 'asking', 'done', 'cancelled', 'failed')),
    requested_at TEXT NOT NULL,
    finished_at TEXT,
    respawns INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE review_nodes (
    review_id INTEGER NOT NULL REFERENCES reviews(id),
    round INTEGER NOT NULL,
    node TEXT NOT NULL,
    item INTEGER NOT NULL DEFAULT 0,
    state TEXT NOT NULL CHECK (state IN ('ready', 'running', 'done', 'failed')),
    started_at TEXT,
    finished_at TEXT,
    PRIMARY KEY (review_id, round, node, item)
);
CREATE TABLE review_findings (
    id INTEGER PRIMARY KEY,
    review_id INTEGER NOT NULL REFERENCES reviews(id),
    round INTEGER NOT NULL,
    node TEXT NOT NULL,
    file TEXT, line INTEGER,
    severity TEXT NOT NULL,
    summary TEXT NOT NULL,
    scenario TEXT NOT NULL,
    verdict TEXT,
    resolution TEXT CHECK (resolution IN ('open', 'fixed', 'fix-accepted', 'disputed', 'dispute-accepted', 'fix-rejected', 'asked', 'user-kept', 'user-dropped', 'reviewer-kept', 'cited-accepted')),
    note TEXT,
    argued INTEGER NOT NULL DEFAULT 0
);
```

Migration 0029 adds `reviewed_sha` (the head the current round's nodes review: pinned by `review_start`, moved to
`head_sha` when a round starts) and `round_base_sha` (the previous round's `reviewed_sha`, NULL in round 1) to
`reviews` (section 14). An `each` instance's `item` is the smallest finding id of its group, so `review_nodes` keeps
its shape.

`core/src/review/` holds the pure parts: the command parser, the flow model and its validation, which nodes are ready
given the level and the finished ones, the review's state machine (`requested` → `running` → `delivered` →
`rechecking` → `running` (round 2) or `delivered` or `done` (`asking` only for a review an older build left there); `cancelled` from any open state when the lead closes or the user
drops the part; `failed` from any open state when the reviewer part died and its one respawn failed too, trigger `fail`, section 15; `done` back to `delivered` on trigger `reopen`, section 19), and the dispute decision by level. Table tests per transition and guard, `proptest` over random node
completions (a plain node never runs before its inputs, an `each` instance never before the input its group comes
from; a review never delivers with a ready node).

## 8. Tools and rules

| Tool | Who | What |
|---|---|---|
| `review_start {}` | implementing lead | takes the `requested` review: refuses with uncommitted changes (`review-dirty`), pins `head_sha` (HEAD) and `base_sha` (merge base with the default branch after a quiet `git fetch origin`, raised to the commit the task's branch was created at, read from its reflog, when that commit lies between the merge base and `head`, so a stale `origin/master` or a local default branch ahead of it adds no foreign commits), makes the review worktree, spawns the part `review` (`review-2` for a later review) of kind `review` with the generated brief |
| `review_next {}` | reviewer lead | the ready nodes with their full prompts and models, marked `running`; each with its `item` (0 for a plain node, the smallest finding id of an `each` instance's group) and, for an `each` instance, `checks` (the finding ids it verifies); empty when the round waits on nothing |
| `review_node_done {node, item?, findings[] or verdict or verdicts[]}` | reviewer lead | stores a plain node's findings, or a verify instance's `verdict` (one finding) or `verdicts` (`[{id, verdict}]`, every finding of its `checks` once, none outside, never both); a malformed one is refused with the shape, and so is a plain node a narrowed round leaves out or an `each` item (also a failed one) that names no group |
| `review_deliver {summary}` | reviewer lead | refused while a node is ready or running (`review-nodes-open`); returns the findings numbered (confirmed and plausible only after a verify stage, within the floor and the caps of section 13), the `listed` ones (below the floor or over a cap, with the reason) to pass on for information only, and the implementing lead's address, for the reviewer lead to send with `SendMessage` |
| `review_resolve {items: [{id, fixed or disputed, note}]}` | implementing lead | one entry per open finding; refused while one is missing or the fixes are uncommitted; pins the new `head_sha` and returns the reviewer lead's address, for a `SendMessage` that wakes it |
| `review_verdict {items: [{id, fix accepted or rejected, dispute accepts, keeps or cited, citation?}]}` | reviewer lead | the re-check, one verdict per finding from one batched subagent; a kept dispute at `unsettled = "keep"` becomes `reviewer-kept`, a `cited` one (with its `file:line` citation) `cited-accepted`; neither asks the user (section 16) |
| `review_finish {}` | reviewer lead | refused while a finding is open, a round is due, or an ask waits; closes the review, then the part closes itself |

Rules:

- `rules/reviewer.md` (new), added to a part of kind `review`: you are the reviewer lead; never edit, commit or push;
  run every node `review_next` gives you as its own fresh `general-purpose` `Agent` subagent with exactly the prompt
  given, in parallel; hand each result back with `review_node_done`; never drop or soften a node's finding yourself
  (the verify stage does that); deliver, re-check (a dispute citing the brief or a user decision as `file:line` is confirmed against
  that line and given as `cited`; one you keep stays a finding the lead fixes), finish, then close.
- `rules/lead.md` gets a section "Reviews": when the user asks for one, call `review_start`; wait for the findings (the
  stop rule lets a lead wait on a part); fix or dispute every finding, commit, then `review_resolve`; tell the user the
  outcome in one line when the review finishes; never argue with the reviewer outside `review_resolve`.
- Guard: a `review` task's session writes nowhere but the scratchpad and runs no `git commit`, `push`, `checkout` or
  builds (rule `reviewer-write`); its worktree is read-only to it. The implementing lead's `done` is refused while a
  review is open (`review-open`). The stop rule refuses a reviewer lead's stop while `review_next` would return nodes
  (a node is ready and a `parallel` slot is free) or a resolution waits on its verdict
  (`review-unfinished`), unless the lead's background work (its node or re-check subagents) still runs and will
  notify it (`Store::background_live`).

## 9. The review worktree and placement

- headwork itself makes the review worktree with `git worktree add --detach <worktree_path>-review-<n> <head_sha>`, not
  the project's `worktree_new` (no branch, no build setup needed for reading), and moves it to the new `head_sha` at
  each round (`git checkout --detach`, by headwork, not the reviewer). It is removed when the part closes; `clean`
  learns the shape.
- The part opens as a tab of the task's workspace titled by `part_title` (`review`). It never waits for a slot
  (sessions are not capped), and it counts as a session holder
  for every other task (`docs/decisions/2026-11-29-review-parts-skip-queue.md`).
- The reviewer lead runs on `lead_model` (default Sonnet: it coordinates, the nodes carry the judgement).

## 10. Config

Everything else is a constant in code (`ReviewsConfig::default`): the reviewer lead's model (`sonnet`), the default flow
(`code`), 6 nodes at once per review, the `doubt` severity floor, at most 20 findings per round and 40 per task, 30 minutes
before a silent reviewer part is replaced and 10 before one that never called `review_next` is. Section 13 explains the
three caps, section 15 the stall limit, section 16 the last two.

## 11. Board, status, log

`board` shows a running review on a line under its lead (`review 2 code, level 2, round 1: running, 5 node(s) over, 2
running, 3 finding(s) · 2.4M tokens`; findings so far, over every round up to the current one; the fresh tokens the
reviewer lead and its subagents spent; not repeated on its parts), `status` ends the task's line with `in review (level
2)`, or `review requested (level 2)` while the review has not started (`in review (level 2, 2.4M review tokens)` once
the review spent tokens, `reviews 2.4M tokens` after it), and the event log carries `review-requested`, `review-start`,
`review-node`, `review-deliver`, `review-resolve`, `review-verdict`, `review-answer`, `review-finish`, `review-cancel`,
`review-fail`, `review-respawned`, `review-unsettled` (a disputed finding kept or accepted on a citation without the user) and `review-refused` (a refused trigger).

`status --json` gives each task's entry a `review` field: `null` when no review is open, else
`{"level": 2, "flow": "code", "round": 1, "state": "running", "focus": "", "findings_awaiting_lead": 0}`
(`level` 1 to 3; `state` one of `requested`, `running`, `delivered`, `rechecking`, `asking`; a `failed` review is no longer open), and a `review_tokens`
field: the fresh tokens of every review of the task, 0 when none spent any.

## 12. Milestones (worker-days, one worker each)

| # | Milestone | Effort |
|---|---|---|
| R1 | Core and store: `core/src/review/` (parser, flow model and validation, ready-node scheduling, state machine, dispute rule), migration 0019, store queries, `flow check`, the built-in `code` flow and its prompts; table and proptest cases | 1.5 |
| R2 | Start: the hook's trigger, `review_start`, the review worktree, the part of kind `review`, `rules/reviewer.md`, the `reviewer-write` and `review-unstarted` rules, `[reviews]` config | 1 |
| R3 | The loop: `review_next`, `review_node_done`, `review_deliver`, `review_resolve`, `review_verdict`, `review_finish`, rounds, the dispute rule, `review-open` and `review-unfinished`, the lead's "Reviews" section | 1.5 |
| R4 | Surface and trial: board, status, log, the `plan` flow, `doctor` check `flows`, one real review at each level on a headwork task; results in `docs/trials/` (surface built 2026-11-26; the trial remains) | 1 |
| | Total | about 5 |

R1 first, then R2, then R3; R4 last. A review can be used by hand from R2 on (the reviewer lead walks the flow from its
brief), and is enforced from R3 on.

## 13. Delivery policy (2026-11-26)

The store held 30 finished reviews when this was measured:

| Level | Fresh tokens | Findings | Important | Nits | Doubts |
|---|---|---|---|---|---|
| 1 (average) | 0.27M | 1.9 | 0.7 | | |
| 2 (average) | 2.4M | 28.5 | 7.9 | about 18 | |
| 3 (the one run) | 13.75M | 176 | 36 | 88 | 52 |

The level-3 run took 2 rounds, 176 per-finding verify nodes and 152 fixes. The cost of one important finding is about
the same at every level; the waste is the nits, each verified by its own subagent and fixed one by one. The user kept the
level table (section 4) and chose these mechanics (`docs/decisions/2026-11-26-review-policy.md`); the pure parts are
`core/src/review/policy.rs`:

- **Severity floor.** `floor` (default `doubt`; order important > doubt > nit) is the lightest severity
  delivered. A finding below it gets no verify instance (`each = "finding"` skips it) and is not delivered: its
  resolution stays empty, so it never waits on the implementing lead and never enters a fix round. `review_deliver`
  returns it under `listed` with the reason `below-floor`, and the reviewer lead passes the list on for information,
  needing no answer. `floor = "nit"` delivers everything, as before.
- **Caps.** `max_round_findings` (default 20) and `max_task_findings` (default 40, counted over every review
  of the task: the findings ever delivered) bound what one delivery hands over; 0 is no cap. Over a cap, findings go by
  severity (important, doubt, nit), then verdict (confirmed, plausible, none), then number; the rest are listed with
  the reason `over-round-cap` or `over-task-cap` (the tighter cap names it).
- **Repeats.** From round 2 on, a node's finding that repeats a finding of an earlier round of the same review (the same
  summary once lowercased with every run of other characters one space, or the same file, line and node) is not
  recorded. `review_node_done` says how many it dropped and which earlier findings they repeat, and the `review-node`
  event carries them as `repeats`.
- **Stop rule.** Another round is due only when this round had an important finding fixed (its fix accepted or still
  awaiting the verdict) and the level allows more rounds. Fixed doubts and nits alone end the review.
- **Cost on the surface.** `board` ends a review's line with its fresh tokens (input, cache writes and output of the
  reviewer lead and its subagents, cache reads left out), and `status` adds the cost of all the task's reviews.

Not built: dropping repeats within one round by place, since different nodes at one line often raise different issues
(10 to 30% of such pairs overlapped in the data).

## 14. Faster verify and fix rounds (2026-11-27)

Measured in `S:/Code/notes/review-speed-proposal-2026-11-27.md`: at level 3 the verify stage took longer than the
analysis (44 one-finding subagents after a barrier, 15 minutes against 7), and round 2 reran all ten nodes on the whole
diff. Three changes:

- **Pipelined fan-out.** An `each` node's instances for one input start as soon as that input is over
  (`core/src/review/schedule.rs`), so verifying overlaps the slower reviewers. Plain nodes still wait for all inputs.
- **Batched verify.** `each = "node"` and `each = "file"` give one verifier per input node, or per input node and file;
  the `code` flow uses `node` at level 2 and `file` at level 3. A group is formed only from a completed input node's
  findings at or above the floor, so it never changes once ready; that is why `file` groups per (node, file), not per
  file across nodes (`docs/decisions/2026-11-27-batched-verify.md`). The instance's `item` is the group's smallest
  finding id, `review_next` lists its members as `checks`, and its prompt lists every finding and asks for one verdict
  each, judged on its own. A group of one keeps the one-finding prompt.
- **Batched re-checks.** The reviewer lead re-checks the answers of one `review_resolve` call with a single subagent that
  returns a verdict for each finding, instead of one subagent per finding; `review_verdict` still takes every answer at
  once.
- **Fix-scoped later rounds.** In a flow with an `every_round` node at the level (the `code` flow marks
  `correctness`), a later round runs the `every_round` nodes, the plain nodes that had an `important` finding fixed in
  the previous round (delivered and fixed, the fix accepted or awaiting its verdict: the same definition that makes the
  round due, `fixed_important` in the store), and every `each` node; the other plain nodes count as complete with no
  findings. Only such a narrowed round reviews `round_base_sha..head_sha`: the changed files are that diff's (a failure
  to read them fails `review_next`), and every node's prompt says to review only the lines the fix commits changed and
  the direct callers of what they changed. A flow with no `every_round` node (the `plan` flow), and a review started
  before migration 0029 (no `reviewed_sha`), keep whole later rounds as before.

Level 1 (no verify node, one round) is unchanged, byte for byte, unless commits land while it runs.

- **Late commits.** Migration 0030 adds `reviews.late_commits`. At `review_deliver` headwork reads the implementing
  lead's `HEAD`; when it differs from the review's `head_sha`, the flag is set and the delivery says one more round
  follows. `round_due` then also holds for `late && round <= rounds`, so commits that landed during a round get exactly
  one more fix-scoped round (`round_base_sha..head_sha`) even at level 1, and a new round clears the flag. With no
  findings the lead answers `review_resolve` with no items, which moves the head, and the reviewer's empty
  `review_verdict` starts that round (`docs/decisions/2026-11-27-review-auto-start.md`).

## 15. When the reviewer part dies (2026-11-29)

A review lives as long as its reviewer part, a task of kind `review`. Review 83 stayed `running` for 13.5 hours after
its part went `spawning` to `failed` (`launch-failed`): nothing tied a dead part back to its review, and the lead's `done`
waited on it. The tick stage `reviews` (after `parts`; `ops/review_watch.rs`) now looks at every open review that has a
part:

- The part is dead when its task is `failed`. A part the user or the lead dropped, or that is closing or closed, is
  not dead: the close path cancels its review, and a tick between the drop and the close must not respawn it.
- The part is silent when the review is `running` or `rechecking`, the part is `interrupted` for at least
  `stall_after_min` minutes (so a reboot without a park does not spend the only respawn before resume brings the original
  back) or `working` or `needs_user` with no live session, and the review made no progress (the latest node start or
  finish, review event or, failing those, its request) for `stall_after_min` minutes (30; 0 never times out). A
  part that is `queued`, `spawning`, `parking` or `parked` is never silent: queue waits and parks are legitimate.

The first time a part is dead or silent, the review is respawned: the old part is dropped and closed (a silent one;
the review is let go of it first, so its close does not cancel the review), a new reviewer part for the same review
starts on the next free slug (`<lead>-review-2`) in a fresh detached worktree at the pinned head, with the brief the
round start builds (`target_of`: only the fix commits in a narrowed later round), and `reviews.part_id` and `reviews.respawns` are updated (event `review-respawned`,
finding rule `review-respawned`). The review keeps its state, round, nodes and findings. It continues the review the user
ordered, so it does not go through `review-unrequested`. Nodes the dead reviewer lead had running are forgotten, so the
new one takes them again with `review_next`; finished nodes and findings stay.

The second time, or when the replacement cannot start, the review moves to `failed` (trigger `fail`, event
`review-fail`, `finished_at` set); a dead part that still holds a session (an interrupted one) is then dropped and closed, so a resume
never relaunches it on a finished review. One message goes to the implementing lead (typed into its live pane, else left in the
event log) and to the user (the standing `review-failed` finding, through the notifier): "headwork: review N of LEAD failed: its reviewer part PART failed at
launch after headwork had already replaced it once. The review is over; your `done` no longer waits on it. Ask the user whether to request a new review
(`review <level>` in your tab) or go on without one." A standing finding `review-failed:<review id>` tells the user,
while the lead is still open and has no newer review; it clears when either changes.

Dead parts are handled whatever `[hooks] enforce` says, as a spawn timeout is; a silent part is respawned only when
enforcement is on (in shadow mode the tick reports a `shadow` line). `docs/decisions/2026-11-29-review-part-failure.md`
gives the reasons.

### 15.1 The MCP server unreachable (2026-11-30, #299)

Reviews 103 and 104: reviewer parts started with the headwork MCP server unreachable, had no `review_next`, and idled for
hours. Two more causes feed the same respawn-once, fail-the-second-time path:

- `NoMcp` ("could not reach the headwork MCP server"): the part's current session logged an `mcp-probe` event with `ok`
  false (the session's own `headwork mcp-missing`; the SessionStart probe was dropped on 2026-12-18, `docs/operations.md`, "The MCP tool hint"), the
  review is `running` or `rechecking`, the part is `working`, `needs_user` or `interrupted`, and the session logged no
  `reviewer-connected` after that probe (a later connection shows the tools came back). A hard fact, so it is handled
  whatever `[hooks] enforce` says, like a dead part.
- `NeverConnected` ("never called `review_next` within the connect window"): the review is `running`, the part is `working`
  (not `needs_user`) with a live session that started at least `connect_within_min` minutes ago (10; 0 never
  times out), and that session has not connected: it logged no `reviewer-connected` event and no node of the review
  started or finished at or after the session's start (the node check covers reviewers already running when the event
  was introduced). The MCP server logs `reviewer-connected` on the part's
  task (`{review, session}`) at the session's first `review_next`; the name avoids the `review-` prefix because the
  review's activity clock counts those. It is a judgment about a quiet session, so it is respawned only when enforcement is
  on; otherwise the tick reports a `shadow` line, as for a silent part.

The failed notice words the cause: "its reviewer part PART could not reach the headwork MCP server after headwork had
already replaced it once", or "never called `review_next` within the connect window". The reviewer's brief also names the
fallback: when its headwork tools are missing it runs `<program path> mcp-missing` (the same full path the hook names), which records the same `mcp-probe` event.
`docs/decisions/2026-11-30-mcp-probe.md` gives the reasons; `docs/decisions/2026-12-18-drop-mcp-probe.md` dropped the probe, so a reviewer part with no server is found by `NeverConnected` within 10 minutes or by its own `mcp-missing`.

## 16. Disputes never ask the user (2026-11-29, #290, #291)

A dispute the reviewer lead does not accept used to go to the user in one `AskUserQuestion` headed `Dispute`. Ask 555
waited 9.3 hours overnight, and the user agreed with the reviewer in 10 of 11 answers, so disputes no longer ask
(`docs/decisions/2026-11-29-disputes-never-ask.md`). `settle_dispute` has four outcomes, none of them an ask:

- `accept`: a `reason` level accepts every dispute (`dispute-accepted`); an `evidence` level accepts what the re-check
  accepts.
- `argue-back`: level 3 argues back once before it lets a kept dispute go further.
- `keep` (`unsettled = "keep"`, levels 2 and 3): the reviewer's keep stands. The finding becomes `reviewer-kept` and waits on
  the implementing lead like an open one; the lead fixes it and may not dispute it again.
- `cited-accept`: the lead's note cites the brief or a recorded user decision as `file:line`, the re-check opened that line
  and confirmed it says what the lead claims, and the reviewer gives `dispute: "cited"` with `citation: "<file:line>"`
  in `review_verdict`. The finding becomes `cited-accepted` (settled) and the citation is stored in its note. A citation
  that does not check out is an ordinary dispute. `cited` without a citation, or a citation without `cited`, is refused.

Each `keep` and `cited-accept` writes one `review-unsettled` event before the findings are resolved (a `DecidedFact`:
review, lead, finding, summary, `fallback` keep or accept, `by` reviewer or cited, `citation`; `waited_min` is 0, and an
event of an older build without `by` reads as `timeout`). The digest lists them under `Decided for you` for 48 hours:
the reviewer keeps of one review on one line (`Review 12 of x: findings 30, 31 kept by the reviewer; x fixes them; to
reverse: headwork review reopen 30 31`), each cited accept on its own (`... accepted on x's citation <file:line>; to reverse:
headwork review reopen 33`); the older timeout lines read as before. A finding the user reopened (section 19) drops out of
the list. At most four lines are listed, then a count; in the session-start
digest they shrink to one count line before any `Needs you` line is cut. Decisions alone make the digest non-empty.

`[reviews] unsettled_timeout_min` and `unsettled_fallback` are retired keys: an old config loads, with one warning, and they are ignored.
The TOML value `unsettled = "ask"` still parses, as `keep` (deprecated for one release).

A review an older build left in `asking`: on every tick, whatever `[hooks] enforce` says and with no timeout, the tick stage
`reviews` (`ops/review_watch.rs`, `settle_asking`) settles each such review. Every `asked` finding gets its
`review-unsettled` event (by reviewer, fallback keep; skipped when it exists) and becomes `reviewer-kept`; the part leaves
`needs_user`, its open ask is answered (`headwork: settled as kept, disputes no longer ask the user`), the review moves
with `answer` (to `delivered`, since kept findings wait on the lead) and the tick types the findings to fix into the lead's
pane. A review in `asking` with no `asked` finding left (the lost answer of #288) only has its ask answered and moves
on. When the review cannot move, the tick error `review-asking:<id>` is recorded and the next tick tries again. The
states `asking` and the trigger `answer` remain only for this; nothing new enters `asking`. The resolutions `asked`,
`user-kept` and `user-dropped` stay readable for old rows.

## 17. What holds a lead after its review (2026-11-30, #301)

Two review states held merged leads open (`notes/stuck-agents-analysis-2026-11-30.md`, P6): a reviewer part that
finished its review but never called `done`, so the lead's `done` refused `lead-parts-live`, and a review left
`requested` that never started, so it refused `review-open`. The tick stage `reviews` (`ops/review_leftovers.rs`)
resolves both on every tick, whatever `[hooks] enforce` says, as it handles a dead part:

- A `done` review whose reviewer part is not over 10 minutes after `finished_at`: the part is dropped and closed
  (`close_dropped_part`), the applied finding `review-part-closed` is logged on the lead and the lead's pane is told.
  Which part states qualify is `closes_finished_part` in `headwork_core::review`: every state but queued, spawning,
  parking, parked, closing and closed, so a `failed` or `dropped` part is closed too.
- A `requested` review with no part, requested 30 minutes ago or more, follows `unstarted_step`: cancelled when the
  lead is `merged`, or a recorded pull request of it merged and none is open; started with the automatic start
  (committed `HEAD`, as at `report review`) when the lead is `in_review`; left alone in every other state, since a
  `working` lead may still be fixing CI or feedback, and a lead that is over cancels the review as it closes. Each
  logs the applied finding `review-never-started` (detail `started` or `cancelled`) and tells the lead. A start that
  fails records the tick error and is tried again on the next tick; once the review was requested 60 minutes ago, a
  failing start cancels it.

A review the stage cannot handle records the tick error `review-leftovers:<id>` and is tried again on the next tick.

## 18. Finding history (2026-12-02, #292)

Every change of a finding's resolution is one event `review-finding` on the review's lead task, written by
`Store::resolve_finding` in the same transaction as the row update, so every caller logs the same way. Data:
`{review, round, finding, from, to, note, by}`. `from` is the resolution stored before (null on first delivery), `to` the new
one, `note` the note given with the move (null when none), `by` one of `lead`, `reviewer`, `tick`, `user`
(`headwork_store::FindingBy`). A write that changes neither the resolution nor the note logs nothing. The callers: delivery
(`null -> open`, by `reviewer`), the lead's `review_resolve` (by `lead`), the reviewer's verdicts (by `reviewer`) and the tick's
settling of an old `asking` review (by `tick`); `user` is for the reopen of section 19. Findings older than the change have no
events; `headwork review show <review> [--json]` says "history starts at <time>" for them.

Disputes per review and round, and how they ended (the first move out of `disputed` after it):

```sql
SELECT d.review, d.round, count(*) AS disputes,
       sum(o.to_res = 'dispute-accepted') AS accepted,
       sum(o.to_res = 'reviewer-kept') AS reviewer_kept,
       sum(o.to_res = 'cited-accepted') AS cited_accepted,
       sum(o.to_res = 'open') AS argued_back,
       sum(o.to_res IS NULL) AS undecided
FROM (SELECT id, json_extract(data, '$.review') AS review, json_extract(data, '$.round') AS round,
             json_extract(data, '$.finding') AS finding
      FROM events WHERE type = 'review-finding' AND json_extract(data, '$.to') = 'disputed') d
LEFT JOIN (SELECT id, json_extract(data, '$.finding') AS finding, json_extract(data, '$.to') AS to_res
           FROM events WHERE type = 'review-finding' AND json_extract(data, '$.from') = 'disputed') o
  ON o.finding = d.finding
 AND o.id = (SELECT min(e.id) FROM events e WHERE e.type = 'review-finding'
             AND json_extract(e.data, '$.finding') = d.finding AND json_extract(e.data, '$.from') = 'disputed' AND e.id > d.id)
GROUP BY d.review, d.round;
```

The choice of an enum over a free word, and of a new `asks.header` column (migration 0044) instead of `asks.topic`, is in
`docs/decisions/2026-12-02-finding-history.md`.

## 19. Reopen (2026-12-02, #292)

`headwork review reopen <finding>... [--note N] [--json]` reverses a finding the review decided without the user, in one step,
for the user (a lead or reviewer is refused). The moves reuse existing resolutions (no CHECK change):

| From | To | Meaning |
|---|---|---|
| `reviewer-kept`, `user-kept` | `user-dropped` | the lead need not fix it |
| `dispute-accepted`, `cited-accepted` | `user-kept` | the lead fixes it and cannot dispute it again |

Anything else is refused with its reason: an open or fix-rejected finding has nothing to reopen, a fixed or fix-accepted one is
fixed (a revert is not a reopen), a disputed one waits on a verdict, a user-dropped one moves back to user-kept (`review drop` made it, section 20). Every finding is
checked first, so one refusal changes nothing. Each move is a `review-finding` event by `user` with the `--note`.

Where the review stands decides the rest:

- **Open** (`requested`, `running`, `delivered`, `rechecking`, `asking`): the resolution changes in place through
  `resolve_finding`. A delivered review with nothing left for the lead moves to `rechecking` (trigger `resolve`); a
  `rechecking` review with nothing to verify and a finding for the lead moves to `delivered` (trigger `verdict`). One line is
  typed into the lead's pane and the reviewer part's pane saying what was reopened or dropped.
- **Done, the lead live, its pull request not merged, no merge under way**: trigger `reopen`, `done -> delivered`, guarded on
  `awaiting_lead > 0` (the findings just kept); the review's `finished_at`, `outcome` and `summary` are cleared, so the next
  finish records them again, and the lead and reviewer panes are told. A drop on a finished review is refused: the fix is in.
  The lead is live unless it is closing, closed, dropped, merged or failed, and the reviewer part must still be live (a
  gone reviewer cannot re-check the fix); a merge is under way when the task is on `merge auto` or the user answered one of
  its asks with a merge (an answer naming `merge`, not `Drop...`) after the review finished; the task must have no other open
  review, and of several finished reviews of one lead only one reopens (the findings of the others go to the backlog).
  All findings are checked first; the writes then run in order, a refused move of a done review puts its findings back, and a
  store failure part way leaves the findings before it reversed.
- **Pull request merged, task over, merge under way, review cancelled or failed**: accepted to kept still records `user-kept`
  and files an agent-owned backlog item in the task's project, `Fix review finding N of review R: <summary>`, noted with the
  finding, the accepted note (the citation) and the lead's dispute note, linked after the reviewed item. A drop is refused.

Table tests: `ReviewTrigger::Reopen` in `crates/core/tests/review.rs` (every state); CLI tests in
`crates/headwork/tests/review_reopen.rs`. The choice is in `docs/decisions/2026-12-02-review-reopen.md`.

## 20. Drop and end (2026-12-10, #578)

A kept dispute at level 2 or 3 leaves the finding `reviewer-kept` and the lead may not dispute it again (section 16). A lead that
will not fix it used to leave the review open and nobody was asked. Two commands, for the user alone (a worker caller is
refused as a guard refusal), settle it (`ops/review_settle.rs`, `docs/decisions/2026-12-10-review-drop-end.md`):

- `headwork review drop <finding>... --note N [--json]`: each finding of an open review that still needs an answer (`open`,
  `fix-rejected`, `user-kept`, `reviewer-kept`, `disputed`, `asked`, `fixed`) becomes `user-dropped` through `resolve_finding`,
  a `review-finding` event by `user` with the note, which `review show` lists. All findings are checked first. A review with
  nothing left for the lead then moves on as after any last resolution (`delivered` to `rechecking`, trigger `resolve`), and
  the lead's and reviewer's panes get one line. A finding of a finished review is refused; `review reopen` (section 19) takes a
  `user-dropped` finding back to `user-kept`.
- `headwork review end <review> --note N [--json]`: an open review drops every such finding as above and finishes: `delivered`
  and `rechecking` take the trigger `finish` (`done`), the other open states `cancel`. The pull request's gate is then as for
  a review with no open finding. A finished review is refused.

The lead rule: a lead that will not fix a kept finding reports `blocked` naming `headwork review drop <id>` (`rules/lead.md`).
There is no console tool for these yet: the writes need the console tool parity of `ops/mcp_console.rs`, a follow-up.

## Deferred

`command` and `gate` nodes; reviews that a project requires before merge; reviews of another project's task; the Claude Code Workflow tool as the engine, set aside
because headwork would see only a run's end result and a park would lose a run in flight (`docs/history/decisions.md`,
2026-11-22).
