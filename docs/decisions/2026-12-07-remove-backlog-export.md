# 2026-12-07: Remove the backlog.md export

Backlog #376 (epic #223, grill decision 16 of 2026-12-03): nothing exports `backlog.md` on its own any more. The tick's
`backlog` stage, the export after every change, close and epic or night step, `Change.export`, `[backlog] file`,
`[backlog] leave_pointer` and the file-move machinery (`point_away`, `backlog-file-moved`, `backlog-export-failed`) are gone,
and so is `[hooks] orchestrator_repos` with its guard scope: the orchestrator owns no git anywhere, since code-home, the one
notes repository it committed in, is being retired (#431).

`headwork backlog export --file P` and `import --file P` stay for use on demand; `--file` is now required, since no key
names a file. The three keys are retired entries in `RETIRED_KEYS` (`2026-12-07`): a config that still sets them loads, is
reported once, and `doctor` names them, so no migration note is needed. The store columns `backlog_files.configured_at` and
the pointer helpers in `core::backlog` stay for now; a later store migration can drop them.
