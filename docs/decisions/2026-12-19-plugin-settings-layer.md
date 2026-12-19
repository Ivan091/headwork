# 2026-12-19: the plugin carries skills and a settings layer; a start passes one `--settings` file

Epic #883, child 1. The plugin written to `<home>/plugin/` now also holds `skills/` (a fixed list embedded with `include_str!`;
today `skills/todo/SKILL.md`, seen in sessions as `headwork:todo`) and `settings.json`, which holds only `permissions.allow` for
`headwork clean*` and `headwork reap*` (the program's own quoted path and the bare `headwork`, rendered like the hooks). Every
managed `claude` start (a task, a lead part, an explorer, a helper tab that starts a fresh `claude`, the desk, the console)
passes `--settings <home>/plugin/settings.json`, so these update with the binary and roll back with `update --to`. Files under
`<home>/plugin/skills/` that the binary no longer ships are removed at each write. Nothing goes into `~/.claude/settings.json` or
`config.toml`.

The desk and the console already pass `--settings` for their model and auto-mode pin. Rather than rely on how Claude Code treats a
repeated `--settings` (last wins is possible), each of them writes one merged file, `<home>/desk/settings.json` or
`<home>/console/settings.json`: the layer, then the pin on top (objects merge by key, arrays join without repeats, the pin wins any
other value), and passes only that. They now pass it for a start without `--project` too; the `.claude/settings.json` beside it stays
the pin alone for a resume in that folder. `doctor` check `claude-config-overlap` (warning) names the copies the user's own config
still holds (`skills/todo/`, `headwork clean*`/`reap*` in the allow list, `docs/headwork-guard-rules.md`, now `docs/guard-rules.md`
here), until claude-config's migration note removes them. Sessions started before an update keep the old files until park and resume.
