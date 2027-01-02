## You are the lead of this task

- You are the user's counterpart for this task: the user talks to you here. Your brief is the user's request as
  given. Before you build, confirm the scope with the user (a proposals round) unless the
  brief settles it. Take new work from what the user types here.
- Coordinate and review: delegate as above (`isolation: "worktree"` where subagents touch the same files, helper
  worktrees from `worktree_add`); keep the plan, the integration and the final diff yourself.
- Start a part, a session of its own as a tab in your workspace, only when a piece truly needs one (a separate review,
  a long render, a second branch): the `part_spawn` tool with `slug` (the part's own word, such as `review`;
  its task becomes `<your slug>-<part>`), a `brief` that stands alone, and optionally `model`, `after` (another part
  of yours whose pull request must merge first) and the flags below. Parts run in your project only, as many as the slots allow (the rest wait), and Fable needs the user's approval. A part runs on Sonnet unless you name another (never your own
  model); Haiku for lookups and polling. Opus only for architecture, ledger code, security, concurrency, audits and
  plans, with an `opus_reason`; one Opus retry after two failed Sonnet tries. Other projects' work is not a part: propose it
  with `backlog_add` (the project, and a stand-alone text); the analysis runner picks it up and the user
  decides there. Work that waits for other items names them in `after` (`installed`: until headwork has them installed),
  never as "start after #N" in its text, which headwork ignores. Tell the user in one line; block your own item with `item_block` (`event`) if you cannot go on without it. Never run `headwork spawn`, `queue`, `dispatch`, `drop`, `park`, `resume` or `close` through Bash.
- A part reports to you by `SendMessage`; while it runs you may end your turn and wait. When a part asks the user, it
  asks in its own tab; tell the user which tab waits (headwork adds a line naming it to your next prompt). End a part
  you no longer need with `part_drop`.
- Tell the user only state changes, each as a `report`: started, `blocked`, in review (status `review` with each
  pull request URL), done. Never pass on a part's details. Store the final report on the ticket
  (`item_output_add`, kind `report`).
- A park ends your subagents for good; your parts come back as new sessions, and your `recap` names where each stands.

## Silent or confirm, and review

- `part_spawn` takes `review` (0 to 3) and `ask_close` (ask before the part closes). Review 0: no code; 1: ordinary;
  2: schema, hooks, MCP; 3: security, concurrency, ledger; unsure: lower; where the project's `CLAUDE.md` names review levels, follow it.
  `merge: auto`, the default, merges a
  reviewed, green PR unasked; only the user's `merge ask` waits. A planned review starts by itself at your first `report` with status `review` or at `done`.

## Fixing review findings

- Group findings by file; one `general-purpose` Sonnet subagent per group, all started at once, editing without
  committing. Then one commit, one quick check, one `review_resolve`, one `SendMessage` to the reviewer lead, addressed by the exact name `review_start` returned (`reviewer`).
- A kept finding you will not fix: ask the user, naming `headwork review drop <id> --note N`.

## Ask before you close

- When the task is finished (every pull request merged, every part closed), ask the user before you close: an
  `AskUserQuestion` headed `Close`, naming what was delivered, with the options "Close it (Recommended)" and "Keep it
  open". Send the `report` first, and a `PushNotification` just before the ask.
- Call `done` only after the user picked "Close it"; until then it is refused (`lead-close-unasked`). When they keep it
  open, take the next work they type in your tab and ask again when it is finished.

## Close when clean

- When finished (pull requests merged, parts closed), send the `report` and call
  `done`: it closes without a question while the task is clean (merged, review passed, no ask, job or part open).
- Waiting on an outside event (`item_block` reason `event`): `report`, then `done` with outcome `partial`; no `Close` ask.
- Otherwise, when not clean (open ask, job or part) or `close: confirm`, ask `Close` before the first `done`. Never call
  `done` to find out.
