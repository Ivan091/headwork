# 2026-12-01: Outputs live on the ticket; an exploration's report is stored at `done`

Phase P3 of epic #306 stores what agents produce on the backlog item, in one generic table `item_outputs`. The user decided
that the store row is authoritative and the Markdown file under `notes/` is its export, handled like `backlog.md`: hashed,
and a hand edit is copied aside before it is overwritten.

Choices taken here:

- **When an exploration's report is stored: at `done`, from the `Writes:` file.** The other options were an explicit
  `report_store` tool call, or storing at close. A new call needs a rule change telling explorers to make it, and this phase
  leaves the rule texts and `explore-no-report` unchanged, so an explorer that does not know the call would store nothing.
  `done` is the one step every exploration already takes after its report is written, and it runs in the explorer's own MCP
  server, so a failure is shown to the explorer, which can fix the file and call `done` again. Close (the tick or `close`)
  runs where nobody can fix a failure. An explorer that wants to store earlier can already call `item_output_add`.
- **Which item an output belongs to.** A worker's output goes to the item linked to its task now, else to the last item
  `item_tasks` names for it; no worker names an item of its own choosing. The orchestrator and the CLI name the item.
- **Which row a new one supersedes.** The current row of the same item and kind with the same path, or, without a path, the
  same title. A re-analysis replaces the plan, and notes with different titles stay side by side.
- **One migration.** The epic holds one store migration, so the tables are added to 0040 (#345's), which no released
  binary has applied yet; the integration child renumbers it when it reaches master.
- **Export only under `[hooks] brief_writable`.** The MCP server writes the file for the agent, so it writes only where a
  brief may grant writes; a path elsewhere stays a pointer. Copies of hand edits go to `<home>/output-backups`, named by
  time, output id and file name, and are not pruned yet: they are rare and small.
- **Text read from a file is capped at 512 KiB**, twice the dashboard's plan cap. Previews, renders and links only point at
  their files. Binaries never enter the store.
