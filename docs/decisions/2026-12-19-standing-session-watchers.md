# 2026-12-19: watchers leave a standing session alone (#828, epic #827)

A `keep` task is a standing session: only the user closes it. Idle at the prompt is its normal state.

- Left alone: the idle park and its `idle-slot` notice, the `stuck` finding for the causes `nothing-pending` and `pr-open`,
  the failure ladder on those causes, `merged-idle`. The quiet nudge, merged-grace and reported-done closes were already
  exempt.
- Still on: a `stuck` finding for a real hang, failing checks, a conflict, a review needing action, an ended job or a
  merged dependency, auto-resume after a crash, park and resume.
- PR comments reach it: the Stop guard no longer exempts `keep` from `stop-pr-comment` and the hold until the comments are
  answered; the idle-prompt line and `headwork wait` never excluded it.
- A merge never finishes the item the task is linked to (`task_ended` skips the in-progress items of a `keep` task that
  reaches `merged`). Other items the merged pull request names are finished as before.
- A `keep` task that is later closed follows the ordinary task-end table.
