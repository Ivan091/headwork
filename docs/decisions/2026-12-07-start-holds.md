# Start holds, lead proposals and the allowed-commands field (2026-12-07)

Backlog #381 (#223 C8, rows 12 and 13 of `S:/Code/notes/ideas/223-vision-user-2026-11.md`; rescoped by grill decisions
9, 13 and 14 in `notes/ideas/223-no-orchestrator-grill.md` and by R1 and R3 of `notes/ideas/45-vs-223-reconcile.md`).
The conflict checks of `headwork:planning` and the orchestrator's relays for leads become code.

## Holds

- Two hard holds only (grill decision 9): a planned store migration, and a me-sim scene. No `Touches:` matching; the
  shadow `touches` would-hold of R3 is #483's.
- The facts live on the task, not only on the item: `tasks.migration` and `tasks.scene`, copied from the item's plan
  (`backlog_items.migration`, `backlog_items.scene`) when its task is spawned, and settable on a CLI `spawn`, the MCP
  `spawn` and a lead's `part_spawn` (`migration`, `scene`). A spawn linked to a backlog item (start now, an analyzed start,
  the epic runner, a respawn, CLI `spawn --backlog`, MCP `spawn` with `backlog`) takes the item's plan in one place:
  `migration` is OR-ed with the explicit flag; an explicit `scene` wins over the planned one, else the planned one is
  used; an explorer task takes no planned holds. The user-go and merge checks (`AllowAsks`) see the merged request, and
  the holds are written in the task's INSERT
  (`NewTask.holds`). A spawn starts its task in the same queue pump that created it, before the item is
  linked, so a hold read through the item link would miss the first start.
- The pure rule is `core::backlog::start_hold(candidate, live)`. A candidate is held by another live task (not queued,
  not closed) of the same project when both plan a store migration and they are not children of one integration epic
  (that epic already holds its one migration on its integration branch), or when both name the same scene. A lead and its
  parts never hold each other. This is a deliberate exception to the scene rule ("at most one agent on one me-sim scene",
  `~/.headwork/rules/added.md`): the lead hands its scene to its part and coordinates instead of editing it, so the two do
  not work the scene at once. Two parts of one lead on one scene do hold each other.
- A scene has one rule in core (`check_scene`, `parse_scene`) for every input path (CLI, dashboard, MCP); the store
  below them only trims: trimmed; blank is none on adds and spawns and
  clears on edits; at most 100 characters; no control characters.
- The guard sits in the store's `start_task`, beside the slot guard, as `Refusal::Held`: every start goes through it
  (the queue, the night runner, the epic runner, the dashboard's Start and Start now, a CLI spawn). A held task stays
  queued and starts in the first pump after its holder merges or closes (`2026-12-11-holds-release-at-merged.md`). The `refused` event of a hold is logged once while the
  same hold repeats, as for a gone dependency.
- `start_task` reads the hold inside an immediate transaction, so two processes starting two migration tasks of one
  project at once cannot both pass: the second waits for the first's write and then sees it live.
- The night and epic runners also check the item's plan before they claim it (`item-held`, logged once per holder), so a
  held item takes no night or stage slot and the runner moves on to the next candidate.
- Subagents are not seen by headwork; the `added.md` rule keeps covering them in prose.

## Lead proposals

Superseded by `2026-12-20-proposals-go-to-analysis.md`: no block and no cap, and parts propose too.

- Leads get `backlog_add` and `backlog_list` (explorers had them alone). A lead's add is a proposal (R1 supersedes grill
  decision 13): the item is added owner `agent`, blocked `decision` with a note naming the lead and its item, and the
  event `item-proposed` is logged. Nothing starts until the user unblocks or starts it in the dashboard.
- A proposal is added, blocked `decision` and logged `item-proposed` in one immediate store transaction, with the cap
  checked inside it, so concurrent proposals cannot pass the cap and no stray unblocked item is left. It is logged as the
  orchestrator guard role, since headwork may not block for a decision.
- A lead may propose at most `PROPOSE_CAP` (5) items per task: the loop guard the grill left open.
- The lead's own item does not wait on the proposal as a dependency: a dependency would block an item that is in
  progress with a live task. The proposal's note names the lead's item instead, and a lead that cannot go on without it
  blocks its own item with `item_block` (`event`).
- An explorer keeps its pick-limited path; a lead that is an explorer adds as an explorer.

## Allowed commands

- `backlog_items.allow_ask` holds the exact user-only commands the user allows the item's task to ask for. Only the user
  sets it: the CLI `backlog edit --allow-ask` / `--no-allow-ask` with no managed `HEADWORK_SESSION`, and the dashboard's
  item edit. The store's setter refuses any actor but `user`; no MCP tool takes the field, and an agent's edit that names
  it is refused.
- Setting is refused when the item's planned kind (default `code`) is not main-only in its project. A later edit that
  changes the kind or the project to one that is not main-only is refused while commands are stored, unless the edit
  clears them.
- Each command is checked when set (one line, no backticks, runs a user-only command), before anything is written. The
  edit and the commands are written in two steps, not all-or-nothing.
- The item's task gets the commands as `--allow-ask` at its spawn, after the request's own and without repeats, so its
  first action is the `Allow` ask. This holds only when the spawn's kind is main-only in the project; otherwise the
  commands are left out, `item-allow-ask-skipped` is logged and the CLI or MCP result says so. An analyzer start takes
  no allowed commands.
