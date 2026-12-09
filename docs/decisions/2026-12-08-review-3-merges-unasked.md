# Review level 3 merges unasked where guarded

The flag table's merge row gave `auto` only at review 1 and 2, so level-3 tasks always waited for the `Review` ask
(review 836 on PR #323 waited four hours). The row now gives `auto` at every review level where `check_merge` lets it
stand; level 3 still needs `strict_guarded` (`merge-auto-deletes` enforced, `deliver = "pr"`), so an unguarded project
keeps `ask`. `merge ask` per task and in the prompt still wins.

Superseded 2026-12-09 by `2026-12-09-one-merge-flow.md`.
