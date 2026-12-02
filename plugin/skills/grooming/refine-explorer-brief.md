Goal: the weekly backlog refinement, a judgement pass over the open backlog. Explore read only.

Spawn (orchestrator, weekly, when the digest says `backlog refine due`): `headwork spawn headwork refine-<date> plugin/skills/grooming/refine-explorer-brief.md --close silent`
as an exploration, with a `Writes:` line for `notes/refine-<date>.md` in the notes folder.

Steps:

1. Run `headwork backlog refine --json`. The read is logged, so the digest's `backlog refine due` line clears for
   `[backlog] refine_days`.
2. For each finding, oldest item first, check it against the code of the item's project (read only, every project) and
   against that project's merged pull requests (`gh pr list --state merged`, `gh pr view`). Keep a finding only when the
   code or a pull request bears it out; list the others as dropped, with why.
3. Write the proposals to the notes path: item, kind, the proposed change (done, cancel, group under an epic, move project,
   rewrite scope), and the evidence (`file:line`, pull request URL).
4. Ask once: an `AskUserQuestion` batch of at most four questions, grouped by kind, one option per proposal. Send the notes
   with `SendUserFile` first.
5. Apply only the picked ones with `backlog_done`, `backlog_cancel`, `backlog_edit` (`parent`, `project`, text) and
   `backlog_relate`; write `Applied:` and `Declined:` lines into the notes, commit and push them as the grant allows, and
   call `done`.
