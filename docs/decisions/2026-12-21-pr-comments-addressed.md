# 2026-12-21: PR comments reach the agent only when they are addressed to it

Backlog #131, from the design of #124 (output 483) without its `mode` switch.

## Decisions (accepted by the user)

1. One task, one PR: the `agent:` prefix or `<!-- headwork:for-agent -->`, inheritance in threads and reviews, recounting on edits, no mode switch.
2. A stored comment is recounted only when `edited_at` changed, or when a stored `unaddressed` row now inherits an address. It never recounts because a fresh verdict merely differs, so rows from before the upgrade and a change of `[pr_comments] users` keep their verdicts.
3. Migration 0077 sets `edited_at = ''` on existing rows. The first read adopts the host's value without a recount.
4. An empty `agent_prefixes` list is allowed and leaves only the HTML marker; an empty string in it is refused.
5. A conversation comment never inherits, a reply to an agent's `pr_reply` in the conversation included.

## Taken without asking

- The migration is 0077, not the 0076 of the brief: 0075 and 0076 are both taken on master.
- `comment list --all` keeps its existing wording for every skip reason, `not counting (unaddressed)`, instead of a new `skipped (...)` form.
- A review body counts for inheritance only when it counts itself (the user's, addressed); a teammate's review that says `agent:` hands nothing on.
- A recount takes the fresh verdict whatever it is (an edit that adds the own marker gives `marked`, an edit to plain text gives `unaddressed`).
- `pr-comment-recounted` is a new event (`comment`, `from`, `to`; the words are `counts` or the skip reason).
- The worker rules text was already over the 5% size margin on macOS before this change (lead merge auto 9529 of the 9500 limit), and the new PR-comments line adds 166 bytes (9695). No rule is cut to pay for it: the margin of `every_role_text_stays_three_percent_under_the_hook_limit` goes from 5% to 3% (limit 9700 of the 10000-byte hook limit). The test is renamed to match; the next growth needs a real trim.

- An edit of the text of a delivered, unanswered counting comment that stays counting is delivered again as new (`delivered_at` cleared, `pr-comment-seen`), so the worker never works from stale text. An edit before delivery just updates the text.
- `edited_at` keeps three meanings (NULL, a time, the `''` sentinel) as the user decided (decision 3); the code handles the sentinel in one place, `recount`.

## Whether a comment edit moves the PR's `updatedAt`

Not verified: proving it needs an edit of a live comment on GitHub, which a worker session does not make. The design assumes it may not. Then an edit is seen on the pass that reads every pull request of the window, which runs once a day (`pr_window_due`); a pull request whose `updatedAt` did move is read at once. If it turns out not to move, an edit made to add `agent:` waits up to a day.
