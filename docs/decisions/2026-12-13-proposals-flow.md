# 2026-12-13: Agents switch to the proposals flow (epic #729, child 3)

The rules and the analyzer brief now tell agents to put two or more open choices to the user as proposals rounds
(`proposals` tool, `Proposals` ask; `docs/decisions/2026-12-13-proposals-tool.md`). The idea comes from Lucas Meijer's lplan
skill (https://github.com/lucasmeijer/lplan); it has no license, so the rules and brief text are written in our own words.

## Who uses it

- Analyzers (`core::backlog::epic` brief, `rules/explorer.md`): the grill is proposals rounds until none is open.
- Epic and re-plan explorers: rounds on the plan's open choices before `plan_add`, not open questions left in the plan file.
- Report explorers: `## Open questions` become a round (`explore-questions-unasked` counts an answered `Proposals` ask).
  The `Backlog` multi-select ask stays.
- Leads: the scope confirmation, unless the brief settles it. Workers: two or more open choices; a single choice keeps the
  plain `AskUserQuestion` rule. The desk: several choices; its "Yes, do it" / "No, leave it" confirmations stay.
- `Allow`, `Review` and `Close` asks are unchanged.
- **Not the console** (`rules/console.md` unchanged): it is a Haiku forwarder whose asks are single confirmations.

## Mapping of the old grill

| Old `Go` ask option | Now |
|---|---|
| Go | `implement` (or `accept` with nothing left open): call `analysis_finish`; Go is the default |
| Park | a typed `park`, recorded by headwork as the pick |
| Drop | a typed `drop`, recorded by headwork as the pick |

Any other pushback keeps the analysis going. Accepted decisions go into `analysis_brief` or the children's briefs.

## Dropped

The dashboard card the epic named is dropped: the web dashboard was removed on 2026-12-12
(`docs/decisions/2026-12-12-dashboard-removed.md`). The surfaces are the sent file, `backlog show` and `inbox`/`digest`.
