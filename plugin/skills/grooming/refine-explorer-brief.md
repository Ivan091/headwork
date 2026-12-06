Goal: the weekly backlog refinement, a judgement pass over the open backlog. Explore read only.

Spawn (orchestrator, weekly, when the digest says `backlog refine due`): `headwork spawn headwork refine-<date> plugin/skills/grooming/refine-explorer-brief.md --close silent`
as an exploration, with a `Writes:` line for `notes/refine-<date>.md` in the notes folder.

Steps:

1. Run `headwork backlog refine --json`. The read is logged, so the digest's `backlog refine due` line clears for
   `[backlog] refine_days`.
2. For each finding, oldest item first, check it against the code of the item's project (read only, every project) and
   against that project's merged pull requests (`gh pr list --state merged`, `gh pr view`). Keep a finding only when the
   code or a pull request bears it out; list the others as dropped, with why.
3. Judgement pass over the whole open backlog (`backlog_list`, open items; `item_show` where the text is not enough).
   Skip done and cancelled items, and the user's own `For you` items except to flag an item that duplicates one. Propose,
   grouped by project, one line each, small enough to accept or reject alone, naming the item ids, the action and a
   one-line reason:
   - duplicates and near-duplicates: `cancel as duplicate of #N`, with the surviving item and the text to fold into it;
   - items that are one piece of work: `merge into #N`, with the text to fold in;
   - clusters of related items: `new epic <name>` with the members, a one-line goal and any implied order;
   - an item that fits an existing epic: `move into epic #N`.
   Where two readings are both plausible, ask the user in step 4; otherwise decide. Change nothing in the store here.
4. Write the proposals to the notes path: item, kind, the proposed change (done, cancel, group under an epic, move project,
   rewrite scope), and the evidence (`file:line`, pull request URL).
5. Ask once: an `AskUserQuestion` batch of at most four questions, grouped by kind, one option per proposal, the judgement proposals included. Send the notes
   with `SendUserFile` first.
6. Apply only the picked ones with `backlog_done`, `backlog_cancel`, `backlog_edit` (`parent`, `project`, text),
   `backlog_add` (`epic`) and `backlog_relate`; write `Applied:` and `Declined:` lines into the notes, commit and push them as the grant allows, and
   call `done`.
