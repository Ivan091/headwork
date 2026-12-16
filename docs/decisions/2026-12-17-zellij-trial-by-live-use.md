# Zellij trial by live use (2026-12-17)

Backlog #787 asked for a headwork-level Zellij trial (`spawn`, `park`, `resume`, `close`, `console`) over a separate home.

Decisions, made by the user at the analysis:

1. No separate trial home and no `hw-trial-*` sessions: headwork has used real Zellij on this machine since 2026-12-16 01:42, and that live use is the headwork-level trial.
2. The `worker-admin` guard rule stays as it is: no opening that lets a worker run a home of its own against real hosts.
3. `docs/zellij.md` records the live use in "Live use since 2026-12-16": each step, the event that shows it, its status.
4. The PR comment typed into an idle pane stays a watch: the first `pr-comment-delivered` after the switch confirms it. Nothing is inserted into the real store and nothing is sent to GitHub.
