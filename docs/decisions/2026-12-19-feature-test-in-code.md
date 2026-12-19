# 2026-12-19: the feature test is enforced in code (#854)

- The `Number:` line is read from the item's text, notes or stored brief (`headwork_core::backlog::number`), so a plain item,
  an epic child and a start-now item are all checked the same way. Only project `headwork` needs it.
- `analysis_finish` refuses; `start --now` warns (`Change::number_missing`), because there the user's own go replaces the
  analysis.
- The check item is found by its text `Feature check #N`, any status, so no migration is needed and a dropped check is not
  reopened. The window of 60 days lets a tick that was down for weeks still catch a due check.
- "Then" is the figure in the ISO week of the merge, "now" the last finished week, both from `headwork numbers`.
