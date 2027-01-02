# 2027-01-02: worker-fable enforced

Backlog #1176 (#856, proposals round 1), accepted by the user on 2027-01-02. `worker-fable` moves from `Log` to `Enforce`.

A worker's subagent call on Fable without the user's approval for the task is refused.

Evidence: 1 would-deny since 2026-12-01, on 2026-12-25, an explorer's Fable subagent. Whether the user had said yes is not
recorded, hence a way to record it: an `AskUserQuestion` headed `Allow` that names `Fable`, alone, in backticks, answered with an
option starting with `Allow`, opens Fable for that task (event `fable-allowed`). A part asks for itself.
