# 2026-12-31: the snapshot is one Markdown file with tables and charts (#1152)

Amends `2026-12-09-board-snapshot.md`. The file was mostly finished work in running text, and "Needs you" repeated a
digest cut at ten lines.

- One Markdown file with tables, emoji and a Mermaid chart per epic, and no HTML page beside it. A page would look better
  but is a second renderer to keep, and the console tool and agents need the text anyway. Coloured text, inline SVG and
  callouts are left out because VS Code and GitHub do not both show them.
- The plan blocks and goals are gone; `item_show` has them.
- "Needs you" is built from the digest's typed facts, not its text, and `headwork digest` is unchanged. All standing
  findings that ask for an action are rows at once, without the digest's `finding_hours` wait, so nothing is hidden.
- Items blocked by a `decision` or a pause are listed under "Parked" only, not under "Needs you" as well.
- An item a finding already names (a skipped epic child) is not listed again under "Next".
- The count of older finished items reads every history page and includes children of finished epics
  (`HistoryFilter::flat`).
