# 2026-12-04: machine keys detected or gone

Backlog #449 (config simplification, B6). `[machine]` needs no key now.

| Key | Now |
|---|---|
| `host` | detected: cmux on macOS, wmux elsewhere (`HostKind::detected`); a set key still wins and is reported when it equals the detection |
| `shell` | already found (Git Bash on Windows, `bash` elsewhere); a set key still wins and is reported when it equals the found shell |
| `host_bin` | already found (`WMUX_CLI`, the default install folder, `PATH`); a set key still wins |
| `remote_control`, `project.<name>.remote_control` | retired: sessions always start with Remote Control |
| `resume_after_crash` | retired: it is `ask` (a logon resume leaves a crash to the orchestrator, a night resume runs) |
| `[models]`, `project.<name>.models` | retired: the default is Sonnet, every model is allowed, Fable needs the user, `explore` runs Opus. `Config::models` stays as a fixed value, not a config section; the table-driven defaults come with #223 |
| `rules_dir` | retired: the rules folder is always `<home>/rules`, holding only files a person edits on purpose; the built-in role files are managed there by hash (#316) and the store's `rule_add` rules are the other source |

- Retired keys are stripped with one warning per config hash, like the earlier ones (`RETIRED_KEYS`).
- The `ProjectWidensModels`, `NoModels` and `DefaultModelNotAllowed` errors went with the keys.
- Migration note `2026-12-04-retire-rules-dir` has an `agent` step (`scripts/retire-rules-dir.sh`): it backs the whole rules
  folder up to `rules.bak-<date>` and removes the role files that equal a built-in version (`scripts/refresh-rules.sh`).
  Hand-edited files stay as overrides.
