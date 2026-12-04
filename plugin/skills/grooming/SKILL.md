---
name: grooming
description: The orchestrator's backlog grooming, as in scrum. It sorts the open backlog items by their stored status, owner and dependencies, proposes drops, orders the work in waves (a table with project, model, effort, review, merge, close, dependencies, touches and why per item), puts the user's decisions and the night picks in one batched ask, writes the plan note, and hands the approved waves to headwork:planning. Use it in the orchestrator session when the user asks for a plan or what to do next, when the "Needs you" digest shows backlog items no task owns, at the first grooming within three hours of night, or before the user goes to bed.
---

# Grooming the backlog

Grooming decides what is done and in which order. `headwork:planning` then gets each approved wave implemented, reading
the wave table this skill writes. headwork's orchestrator rules own the tools and the flag vocabulary. This skill owns the
order of the steps, the decision tables below and the plan note's format. Paths come from the machine profile. Its notes
folder (a repository in `[hooks] orchestrator_repos`) holds the audits and plan notes. Its newest `plan-*.md` is the
previous run.

A run is done when:

- the plan note is written, committed and pushed;
- the user's picks are applied in the store;
- the approved wave is handed to planning;
- the night flags are set, when night is near.

Nothing else is asked.

## 0. Refine

Before anything else, run `headwork backlog refine --json`. The read is logged, and the digest's `backlog refine due`
line clears for `[backlog] refine_days` (7). The tick has already applied the safe kinds. The rest are proposals. For
each one, oldest item first, check the evidence against the code and the merged pull requests of the item's project,
read only, and drop a finding the code does not bear out. Put the rest into the one batched ask of step 5 with the other
decisions, within its four questions: group findings of one kind in one question, one option per item.

| Kind | Option | After the user's answer |
|---|---|---|
| `delivered-unlinked` | close as delivered, or keep | `backlog_done` with the evidence as note |
| `superseded-by-text`, `stale-age` | cancel, or keep (stale: or give a date) | `backlog_cancel` with the reason; `backlog_edit` with `not_before` |
| `dep-done-with-condition` | block as proposed, or keep | `backlog_block` `event` with the condition |
| `shared-source-group` | group under an epic | `backlog_add` an epic, then `backlog_edit` with `parent` on each |
| `project-mismatch` | move to the project | `backlog_edit` with `project` |
| a duplicate or a rewrite of the scope | link or rewrite | `backlog_relate`; `backlog_edit` with the new text |

Apply only what the user picked. The weekly judgement pass runs the same step as an explorer
(`refine-explorer-brief.md`, next to this file).

## 1. Read

Goal: one picture of what is open, what runs and what changed since the last plan note. Read; do not ask.

| Read | Command or tool | Take from it |
|---|---|---|
| Open items | `backlog_list` (open by default); `backlog_list` `status: all` only to look up a done or cancelled id | id, project, status and block reason, owner, `not_before`, dependencies, epic, `night` |
| One item in doubt | `item_show` `id` | its plan or analysis output, the tasks and pull requests on it, notes |
| What runs | `status`, then `board` | live tasks per project, the item each works on, what waits on the user |
| What waits on the user | `headwork digest` | Review items, `For you` items due, migration notes, waiting pull requests |
| The previous plan | the newest `plan-*.md` in the notes folder | its waves (done, running, not started) and the user's decisions, which stand unless the user changes them |
| Notes since then | audits, explorations and ideas in the notes folder newer than that plan note | items they confirm, settle or make stale; new findings not yet on the backlog |
| Reverts | per project, `git -C <main checkout> log --oneline --since=<previous plan date> --grep=Revert origin/master` | a done item whose pull request was reverted gets `backlog_reopen` proposed (step 5) |

Output: a short scratch list per project with ready items, Review items, items waiting and on what, running items, and
candidates for a drop. This list is not written anywhere.

## 2. Sort

The stored status and the owner already say who can act. Read them; never write your own class table, in the note or
in an item's text.

| Stored fact | Meaning | Grooming does |
|---|---|---|
| `backlog`, owner agent, analyzed | ready | goes into a wave (step 3) |
| `backlog`, owner agent, never analyzed | an idea | proposes an analysis in the ask (step 5); never in a wave |
| `backlog`, owner user (`For you`) | only the user can do it (a login, an upload, a release, a physical step) | listed in the note under "For you"; never spawned, never asked about |
| `blocked` `decision`, note `analysis ready: ...` | Review: an analysis waits for the user | one question in the ask: Start, Later, Re-analyze (with the user's words), Cancel |
| `blocked` `decision`, any other note | a worker's or the runner's question | named in the note; the user answers in that task's tab, not in grooming's ask |
| `blocked` `event`, or `not_before` in the future | waits for a date or an event | listed under "Waiting" with what it waits for; nothing asked |
| `blocked` `depends` | waits on other items | listed with its dependencies; those go first in the waves |
| `blocked` `dep_cancelled` | its dependency was cancelled | one question: re-point it (`backlog_undepend`, `backlog_depend`) or drop it |
| `blocked` `task_lost` or `partial` | its task ended without finishing | one question: Retry (`backlog_retry`), re-analyze, or drop |
| `in_progress` | a task, an analyzer or an epic runs | leave it alone; listed under "Running" |

A drop is proposed only on evidence, named in the option. Any of these counts:

- step 0 found it;
- a merged pull request or a done item delivers it (number given);
- a newer item or note supersedes it (id or path given);
- the user said so in a note or a decision.

Age alone is step 0's `stale-age`, not a drop.

### Ideas are analyzed first

An item in `backlog` that was never analyzed cannot be started: a bare `backlog_start` is refused. The analyzer
(`backlog_analyze`, an `explore` session) writes the plan and asks the user itself at its grill (`Go`, `Park` or `Drop`):
a Go item waits blocked `decision` in Review for the user's start (or `backlog_later` to park it), a Park item is back in
the backlog, analyzed, and a Drop item is cancelled. The orchestrator pushes nothing when an analysis lands. Grooming never
analyzes, starts or unblocks an item on its own. Those are the user's word, given by a pick in step 5's ask. One question
can cover several ideas, with one option per idea, multiSelect. A task spawned with `backlog: <id>` from a plan step stands
in for the analysis.

## 3. Order in waves

Goal: an ordered list of waves, each a set of items that can run at the same time without colliding. Input: the ready
items from step 2, and the Review items whose Start the user is likely to pick (put in the wave as "if started").

Order by value tier first, then by the tie-breaks:

| Tier | What | Example |
|---|---|---|
| 1 | it loses published work, approvals or data, or a merged change was reverted | a ledger bug, a reverted re-land |
| 2 | it removes a stop where the user must click or wait (hands-off flow) | merge by default, auto-close, fewer asks |
| 3 | it leaves the user uninformed or the board wrong | digest lines, notices, stuck causes |
| 4 | the rest: features, ideas, cleanup | |

Tie-breaks inside a tier: dependencies first, then items that unblock others (most dependents first), then the oldest id.

Two items share a wave only when all of these hold:

| Check | Rule |
|---|---|
| Dependencies | neither depends on the other, directly or through others. Order between items is `backlog_depend` (any number, fan-in), never a wave label |
| Touches | their touches (step 4) do not overlap, unless both are docs only. Unknown touches: read the item's plan output (`item_show`); still unknown → a Haiku subagent greps for the named function or file |
| Store migration | at most one item adding a `crates/store/migrations/` file per project in flight, outside an integration epic, which holds one for the whole epic (docs/backlog.md, section 16) |
| Gates | CPU work (builds, tests) and GPU work (renders, training) in one wave fit `[gates]` (`cpu` 3, `gpu` 2); count what already runs on `headwork gate status` |
| Sessions | live sessions plus the wave stay well under `[watch] many_sessions` (20), and under any cap key (`[machine] max_workers`, a project's own) |
| Deploy window | a deploy only in the window its project allows (its notes say when) |
| Running work | no overlap in touches with a live task on `board`; otherwise the item waits a wave, or its task gets `depends_on` on that task |

Epics: a multi-stage feature is one epic whose children carry `parent_id` (`backlog_add` with `parent`, or `backlog_edit`
with `parent`). "Epic #N" in an item's text links nothing. The epic runner starts the children as their dependencies
finish, so an epic is one row in the wave (its first ready children named in touches), never one row per child. The order
between stages is item dependencies, never the task `depends_on` (`spawn --after` between two children of one
integration epic is refused). The task-level `depends_on` is one task, merged, no fan-in: use it only between two rows of
one wave that are not linked by items.

Output: wave 1 is complete. Later waves are sketched (ids only) and redone after wave 1's results.

## 4. The wave table

Goal: one row per item in wave 1, with every field decided, so planning reads it and spawns without asking. Planning
checks each field against the code and may change one, writing the change back to the note.

| Column | How to fill it |
|---|---|
| item | `#<id>`, and `epic` for an epic |
| project | the item's project |
| slug | kebab-case, at most 5 words, from the item's text |
| model | the table below |
| effort | `medium`; `high` for review 3, concurrency, or the state machine |
| review | the table below |
| merge | the table below |
| close | the table below |
| depends on | `#<id>` per open item dependency (`backlog_depend` it in step 6 if not stored); `after <slug>` for a task `depends_on` inside the wave; `-` for none |
| touches | crates, modules or files, from the item's plan output or the item's text (`ops/hook.rs`, `crates/store/migrations`, `plugin/skills/grooming`); `docs only`; `notes only` |
| why | one line: the tier and what it buys the user, in plain words ("2: no Review ask after a passed review") |

| Model | When |
|---|---|
| Haiku | a lookup, status check, cleanup, watch or poll loop |
| Sonnet (default) | routine features, UI, docs, config, ordinary fixes, a new piece that follows a pattern |
| Opus | new architecture, publishing or ledger code, security, concurrency, audits, plans; also the retry of a Sonnet task that failed twice |
| Fable | only when the user allowed it for this item |
| `[models.by_kind]` | a kind with its own default (an `explore` item) keeps it unless the item needs more |

| Review | When |
|---|---|
| the user's words | "review 2", "no review" |
| 0 | no code change (notes, audits, explorations, lookups, cleanup), or a small mechanical or docs-only change |
| 1 | an ordinary feature or fix, moderate diff |
| 2 | a new subsystem, a store migration or schema, hooks, guards, the MCP surface |
| 3 | security, concurrency, publishing or ledger code, data-loss risk, the state machine |
| unsure between two | the lower one |

| Merge | When |
|---|---|
| `auto` (default) | review 1 or 2, and no publishing, ledger, release, deletion or `allow_ask` command. Passed with `decided_by: user` and the reason `standing words 2026-12-02: merge by default` |
| `ask` | review 0 or 3, publishing, ledger, release or deletion work, an `allow_ask` command, or the user said "ask me" or "merge ask" |

headwork's flag table gives a spawn that names no merge mode `auto` at review 1 or 2 where `check_merge` passes and the
kind is not a `done_check` kind, else `ask`; the column still names it: planning passes it to `spawn`, and the analyzer's plan carries it for an item started
later (`analysis_brief` and `plan_add` take `merge`), so a Review item's plan should already name it. `check_merge`
refuses `auto` for no review, an `allow_ask` command or a project with `merge = "human"`, and at review 3 unless
`merge-auto-deletes` is enforced and the project has `deliver = "pr"`; where it refuses, write `ask`. A deletion is also
caught at the merge by the guard `merge-auto-deletes`, so deletion work only needs the judgment above. Keep `ask` at review
3 unless `headwork rule test` or the config shows that guard enforced.

| Close | When |
|---|---|
| `auto-when-clean` (default) | everything not below, features and level-3 work included |
| `silent` | review 0, a lookup, cleanup, dependency bump, docs typo or config line, or a fix the item fully specifies with a small, tested diff |
| `confirm` | only on the user's or the item's words ("ask me", "show me first", "keep it for follow-ups") |

## 5. Ask once

Goal: every decision the user owns, in one `AskUserQuestion`. Send the plan note first with `SendUserFile`, so the user
decides with it open, and send one `PushNotification` with the ask's first question (none at night).

The ask holds at most 4 questions, and each question has 2 to 4 options. More decisions mean a second ask, sent right
after, never a meta-question. Fill the questions in this order and stop at 4:

| Order | Question | Header | Options |
|---|---|---|---|
| 1 | The wave's go | `Wave 1` | `Go wave 1 (Recommended)`; `Go without #<id>` (the riskiest row); `Hold the wave` |
| 2 | Review items | `Review` | one option per item: `Start #<id>`; multiSelect; items not picked go `backlog_later` only if the user says so, else stay in Review |
| 3 | Ideas to analyze | `Analyze` | one option per idea (`#<id> <project>: <text>`), at most 4, the best first; multiSelect |
| 4 | Drops, step 0 findings, `dep_cancelled`, `task_lost` | `Drops` | one option per item, naming the evidence (`Drop #284: superseded by #357`); multiSelect |
| (in 4's place near night) | Night picks | `Night` | step 7 |

Rules for every question:

- One decision per question. Never bundle several changes into one yes/no.
- Define any term the user did not coin, in the question in plain words ("Model A: one shared queue for all projects").
- Name the item in each option: `#<id>` and three to six words.
- The recommendation goes first, marked `(Recommended)`.
- Never an option meaning "other" or "needs changes": the user types those.

Never ask:

- whether to write, commit or push the plan note (step 6 always does it);
- whether to start work the user's pick already approved (a `Go wave` pick, a `Start` pick, the pick of an option that is a plan);
- how or when the user wants to review analyses;
- which project or item to do next, when the waves already say it;
- about `For you` items, items waiting on a date or event, or running tasks;
- the flags of a row (model, review, merge, close): the tables decide them, and the user changes one by typing it.

## 6. After the answer

Apply the picks in the store, then write the note. Ask nothing more.

| Pick | Store action |
|---|---|
| `Go wave N` | none here; step 6's hand-off to planning is the start |
| `Start #<id>` (Review) | `backlog_unblock` `id`: a plain item spawns from its plan, an epic goes to its runner |
| `Analyze #<id>` | `backlog_analyze` `ids`, with the user's typed words as `note` |
| `Drop #<id>` | `backlog_cancel` with the evidence as reason |
| step 0 findings | as step 0's table |
| Re-point `#<id>` | `backlog_undepend`, `backlog_depend` |
| Retry `#<id>` | `backlog_retry` |
| Nothing picked in a question | nothing; the items stay as they are |

Then:

- Store the order: `backlog_depend` for every `#<id>` in a depends-on cell not yet stored, and `backlog_add` for what the
  reading surfaced (new findings, the user's typed ideas). Never write a class or wave label into an item's text.
- Write `plan-<date>.md` in the notes folder (`plan-<date>b.md` for a second run that day) in the format below. Commit
  and push it straight to the notes repository's `master` (code-home), and also commit and push the regenerated
  `backlog.md` there if the store changed.
- Hand wave 1 to `headwork:planning` in the same turn. Groom again when the user asks, when a wave's last task finishes,
  or when a merge, a revert or a failure changes the order.

Plan note format:

```markdown
# Plan <date> (grooming)

State: <one line per project: running, in review, waiting on the user>. Source: backlog_list, status, plan-<prev>.md.

## Wave 1

| Item | Project | Slug | Model | Effort | Review | Merge | Close | Depends on | Touches | Why |
|---|---|---|---|---|---|---|---|---|---|---|

Later: wave 2 <ids>, wave 3 <ids>.

## Running
## Review (waits on the user)
## Waiting (item: what it waits for)
## For you
## Night (flagged: <ids>, or "none ready: <why>")
## Decisions <date> (the user's picks, applied)
```

## 7. Night fill

When: at the first grooming within three hours before `[night] from_hour` (`headwork night --json` gives the window),
when the user says good night, bed or sleep, or when the user asks. The night list keeps the machine working while they
sleep (`docs/decisions/2026-11-29-night-list.md`). headwork starts flagged items on its own once night is on, at most
`[night] max_running` at a time, in id order.

- Read `backlog_list` with `night: true`. Clear the flag (`backlog_edit` with `night_ok: false`) on any item the day made
  stale.
- A candidate must be all of these:
  - owner agent;
  - analyzed, or in Review (the flag approves the analysis);
  - past `not_before`;
  - top-level: flag the epic, not its child;
  - free of open dependencies;
  - outside any chain still waiting on a merge. An item whose dependency is `in_progress` or in review is not ready, and
    neither is the next link of that chain.
- Prefer one candidate per active project (a project with a running task or open items), then more. Keep candidates with
  disjoint touches and at most one store migration per project.
- The Night question takes 4 options at most. Propose the best 4 candidates across projects. When there are more, add a
  second `Night` question in the same ask in place of a lower-order one, or in a second ask.
- When the candidates form a single chain (each depends on the same unfinished item), say so in the question: one stuck
  review then stops the whole night. Name the chain. When nothing is ready, say "none ready" and why in the note's Night
  section, and send no Night question.
- The pick is the approval: set `night_ok: true` with `backlog_edit` on exactly the picked items, never on others.
- Tell the user, in the last line of the turn, when night starts (the hour, or that they may run `headwork night on` now)
  and that `headwork night off` skips one night.

## Worked example (plan-2026-12-01, wave 1, in this format)

The run read: #343 and #344 are shadow-rule follow-ups of #193, #283 is lost review asks, #332 has no room left
(PR #595 closed), and #306 and #308 are unanalyzed epics.

| Item | Project | Slug | Model | Effort | Review | Merge | Close | Depends on | Touches | Why |
|---|---|---|---|---|---|---|---|---|---|---|
| #343 | headwork | guard-ask-push-race | Opus | high | 2 | auto | auto-when-clean | - | `ops/hook.rs`, `store/src/hooks.rs` | 2: the `ask-push` race lets a push through before the user's answer |
| #344 | headwork | guard-git-outside-ship | Sonnet | medium | 1 | auto | silent | - | `core/src/vocabulary.rs` (rule `worker-git-outside`), `tests/hooks.rs` | 2: stops false denials of `ship.sh` |
| #283 | headwork | lost-review-asks | Sonnet | medium | 1 | auto | auto-when-clean | - | `ops/digest.rs`, `tests/digest.rs` | 3: a review ask lost at a restart shows in the digest |

#280 touches the same guard code as #343 and #344, so it goes to wave 2 with `#343`, `#344` in its depends-on. The ask:
`Wave 1` (Go wave 1), `Analyze` (#306, #308), `Drops` (Drop #332: PR #595 closed, no other room). It had no Review and
no Night question: night was more than three hours away.
