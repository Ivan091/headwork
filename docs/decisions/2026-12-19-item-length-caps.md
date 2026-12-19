# 2026-12-19: one length rule for the fields of a backlog item

The caps live once in `headwork_core::backlog` (`limits.rs`) and every entry point checks through them: item `text` 8000
characters, plan `brief` 20000, `title` 70 (`MAX_TITLE`), and note lines, `section`, reasons, answers and allowed commands
2000. `ops::backlog::add_item_for` (CLI, worker, lead and explorer `backlog_add`), `propose::propose`, `apply_edit` and
`WriteAction::parse` (console and desk tools) call it; the single `NOTE_MAX` is gone. A refusal reads like "`text` is 9214
characters, at most 8000: put the detail in `brief` (up to 20000) or add it afterwards with item_output_add (kind plan)":
the field, the length, the cap and the way out, the same everywhere.

Why these numbers: the old 2000 was a request-body guard left from the removed loopback dashboard, with no store
constraint or prompt budget behind it. `backlog_list` still prints each item's full `text`, so `text` stays bounded at 8000;
a plan brief is read only by the task it starts, so it takes 20000, and anything longer is a `plan` output on the ticket.
`backlog_add` takes a `brief` (the CLI `--brief` / `--brief-file`) and the console tool also a `title`, so a long item is
one call. The caps apply only to a field being written: an item stored over a cap stays readable and its other fields stay
editable, so no migration. A lead's proposal may carry a `brief`; its other plan fields stay the user's.
