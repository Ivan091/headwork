# 2026-12-03: every file a task writes becomes a ticket output (backlog #403)

`done` stored only an exploration's first `Writes:` file. It now stores every `.md` or `.txt` `Writes:` file under `[hooks] brief_writable` for a task of any kind (`store_done_outputs` in `ops/outputs.rs`), as a `plan` when the name contains `plan`, else a `report` titled after the file.

The item is the one named in the first line of the brief as `Backlog #<id>` when that item exists, else the task's single linked item. A spawn without `--backlog` creates its own item, so the brief's first line is the only sign that the orchestrator meant an existing ticket; a `Backlog #` further down is context and is ignored.

`headwork backlog output backfill` is a dry run unless given `--apply`. It finds absolute notes paths in item text and notes, and the `Writes:` files of explorations linked through `item_tasks`; an item that already holds an output at that path is skipped, so it is idempotent.
