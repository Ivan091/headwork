# An explorer creates one epic for its picks

Backlog item #484 (Mac #56).

- `backlog_add` of an exploration accepts `epic` once per `backlog-picked` event, needing at least one pick. The epic is
  not counted against the picks (`backlog_pick_counts` skips `backlog-added` events of kind `epic`; the event now carries
  `kind`), so the user's picks all become items.
- The items may name that epic, and no other, as `parent` (`explorer_epic`). Dependencies (`after`) and an epic's own
  parent stay the orchestrator's.
- The epic is related `See also` to the explorer's own item, and carries the usual `Source:` suffix.
- Chosen over the cancelled Mac #55 `item_propose` direction: epics stay the unit of work, so no orchestrator step follows
  an exploration.
