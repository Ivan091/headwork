# 2026-12-26: a loop's pull request on a risky path waits for the user's merge (#870)

`docs/internals.md`, "Improvement loops", describes the result. The brief left these open:

- **A `Merge` answer counts for the pull request its question names.** Elsewhere one answered `Merge` ask releases every
  later merge of the task. A loop merges many pull requests in one task, so that would end the hold after its first one.
  A time cut ("answered after the last merge") was dropped: a merge's time is recorded only by a later poll.
- **The merge is read from the files, the hook is not.** Only `headwork wait --merge` asks the git host for the file list; the
  hook stays on the store and holds a loop's other ways to merge until the user answered. It does so under the existing
  `merge-ask-unanswered`, which logs and does not block yet, as for every `merge: ask` task.
- **A project with a delivery script holds every loop merge,** under the same rule. The script merges before headwork can read the pull request's
  files. Its loops run the script with `--no-merge` and merge after the `Merge` answer. Letting them merge unattended needs a
  look at the branch's files before the script, which no project needs before loops are switched on (#872).
- **`[loop] ask_paths` is one list for all projects,** like the rest of `[loop]`; its default names headwork's own paths.
- **The charter's frozen areas are not paths here,** though the plan named them: they are areas of features, and the loop
  rules (#869) forbid picking them.
