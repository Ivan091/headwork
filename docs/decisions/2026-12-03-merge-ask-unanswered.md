# Guard rule `merge-ask-unanswered` (backlog #392)

With `merge: auto` the default, the tasks that stay on `merge: ask` must really wait for the user. The rule refuses a
`gh pr merge` (any `gh` form `merge_pr_arg` reads) in a worker whose `merge_mode` is `ask` while no `Review` ask of the task
has an answer written by the user (answers beginning `headwork:` are headwork's own and do not count). The facts are read
in `ops/hook.rs::task_facts` (`Store::review_answered`) only for commands that contain `gh`; a read error refuses the merge
with the error, as `epic-merge-hold` does. The check lives in `core/src/guard/merge_ask.rs`.

Any answer releases the merge, including a "hold" one: the worker reads the answer and decides, as it does today. Like
every guard rule it is in shadow mode until `hooks.enforce`; to enforce it, add `merge-ask-unanswered` to
`[hooks] enforce_rules` and to the rule list in claude-config `docs/headwork-guard-rules.md` (outside this repository).
