# 2026-12-20: a missing config.toml means the defaults

The user accepted on 2026-12-19 (epic #887) that a missing `config.toml` is not an error. `Home::load_config` returns `Config::default()` with no projects, `config_file::read_text` returns an empty text, and `config show --origin` lists nothing set. `[machine]` may be absent from a file, so an empty file parses. `doctor` warns `no config file, using defaults`, and a command that needs a project gives one refusal, `Config::require_projects`.

`report_droppable` also lists a `[usage.prices.<model>]` entry equal to the built-in table. The doctor `plan-folder` check is deleted: analyses and epic plans always go to `<home>/ideas` and `<home>/epics`. `[hooks] brief_writable` stays empty by default, since a non-empty default would switch off the automatic `Writes:` line of unlinked explorations. There is no derived `watch.roots` default: a project's parent can be the home folder, and the tick walks roots recursively.
