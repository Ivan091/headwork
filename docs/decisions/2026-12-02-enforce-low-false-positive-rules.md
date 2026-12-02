# 2026-12-02: the low-false-positive hard rules are enforced; `enforce = true` proposed for 2026-12-16

The harness audit (backlog item 7) found most hard rules still shadow two weeks after the shadow week ended. The user
approved promoting the rules with no false positives (item 9). `shadow-report --since 14d` on 2026-12-02 (5396 events,
101 sessions, 75 would-deny):

| Rule | Would-deny | Verdict |
|---|---|---|
| `orchestrator-edit`, `orchestrator-git`, `orchestrator-delivery` | 0 | enforce |
| `reviewer-write`, `explore-write` | 0 | enforce |
| `worker-default-branch` | 0 | enforce |
| `worker-git-outside` | 16 | enforce: every one is a worker running git in a main checkout of `~/.claude` or the machine profile repository, which `worker-edit-outside` (already enforced) refuses for edits |
| `worker-force-push` | 4 | enforce after the fix below: all four were `--force-with-lease` to the branch checked out in the task's own worktree, by tasks with several pull requests |
| `worker-admin` | 2 | enforce after the fix below: one was `headwork update --dry-run` in a non-headwork task, the other a real `headwork install` |

Fixes that remove the false positives, in this change:

- `worker-force-push` also allows a lease to the branch checked out in the task's own folder, besides the branch the
  store records (`docs/decisions/2026-11-25-force-with-lease.md`), never to a default branch or a detached `HEAD`.
  `worker-git-outside` keeps the push inside the task's own folder, and the lease keeps it from clobbering work it has
  not seen.
- `worker-admin` lets any worker run `headwork update --dry-run` (with `--json` and `--wait`), which installs nothing;
  a plain update stays for projects that install.

The shared list lives in the user config repository (`headwork/config.toml`, `[hooks] enforce_rules`); this
repository cannot change it, so the orchestrator makes that change, after this change's release is installed so the
fixed rules are what gets enforced. No migration note: `config sync` carries a shared key.

Still shadow: `worker-fable`, `subagent-opus`, `orchestrator-build`, the review and stop nudges and the rest.
`[hooks] enforce = true` is proposed for 2026-12-16, after a fortnight of `shadow-report --since 14d` on them; it waits
for the user's go, as the shadow week did.
