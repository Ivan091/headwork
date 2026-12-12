# 2026-11-28: kanban epics are coloured chips, grouping by epic is a switch, columns are capped

Superseded by `2026-12-12-dashboard-removed.md`: the web dashboard was removed.

The board opens on project lanes; the "group by epic" switch (off, page state only) brings the epic lanes back. The server
sends every card both lanes (`lane`, `project_lane`) and `epics` with a `color`.

Epic colour rule: the epic's rank by id among all epics (not the filtered ones), modulo twelve palette entries
(`core::kanban::EPIC_COLORS`). Deterministic and stable (a new epic has the highest id, so earlier colours never move),
unique for up to twelve epics, then the palette starts over; the chip's `#id name` is the cue that stays unique. No colour is stored.

Each column shows ten cards at first (`DEFAULT_CAP`), with `show 10 more` and `show all` under the header and the hidden count in it;
the choice is not stored. The merged Done / cancelled header is one line (nowrap, ellipsis, details in the tooltip) so its top and cards align.
No migration.
