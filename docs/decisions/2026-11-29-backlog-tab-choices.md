# 2026-11-29: the Backlog tab's list, facts and reload

The tab lists top-level `backlog` items only (an epic's children belong to its plan, and neither Analyze nor Start takes them),
and `/api/backlog` names two facts for them instead of one: `analyzed` (an analysis was logged: the badge and the stage
filter) and `startable` (what a start accepts, which also holds for the user's own items and an epic's children: the Start
button). Both are computed only for `backlog` items. The tab reloads every 30 s except while a text box has focus, so typing
is never redrawn under the user, and what is typed in the Add idea box is kept in the page so a refusal loses nothing.
