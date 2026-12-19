---
name: todo
description: Keep the user's to-do list of deferred work and ideas ("later" items), so nothing they postpone is forgotten. Invoke whenever the user asks to add something to the to-do list, to show it, to mark an item done or drop it, when work is postponed with "for the future" or "later", and when writing a recap's "later" part.
---

# todo

The user postpones ideas and work often ("for the future", "later", "add it to the to-do list"). In a session headwork runs, this skill owns that list: it is headwork's backlog.

- The list lives in headwork's store, one list for all projects on the machine; the dashboard shows it. No file is exported or committed.
- Read and change it only with the `backlog_*` tools (CLI `headwork backlog`); headwork's rules own how to use them, including dropping an item with its reason. Never delete an item silently.
- **Adding:** when the user asks to add something, or postpones work, check for an existing item first and extend it instead of duplicating; otherwise add one with enough detail that a fresh session can act on it, then confirm in one line ("Added to the to-do list: ...").
- **Showing:** when asked, show the open items grouped by project, shortest form first, with the date added.
- **Done or dropped:** mark it done (or drop it with the reason) when the user says so or when the work lands (a merged pull request, a finished run), and say so in the report.
- **Recaps:** the "later" part of every recap comes from the open items for the current project, a few words each.
- **Memory:** the list is the one place the items live; do not keep a second copy in memory files.
