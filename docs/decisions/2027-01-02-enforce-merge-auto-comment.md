# 2027-01-02: merge-auto-comment enforced

Backlog #1176 (#856, proposals round 1), accepted by the user on 2027-01-02. `merge-auto-comment` moves from `Log` to `Enforce`.

A merge of a task on `merge: auto` with an unanswered comment of the user's on its pull requests is refused.

Evidence: 4 would-deny within minutes on 2026-12-12, all false: one notice an agent posted on several pull requests at once
under the user's GitHub account. `pr-comment-raw`, enforced since 2026-12-17, blocks that source, and `comment dismiss` is the
way out of a comment that needs no answer.
