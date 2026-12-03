# Tuning knobs are constants

Backlog #447 (config simplification, B4). About 57 config keys were numbers, timers and defaults nobody sets: the 18
`[watch]` thresholds except `roots`, six `[hooks]` windows and probe keys, eight `[reviews]` keys except `enabled`, all of
`[epics]`, `[digest]` and `[dash]`, `backlog.stale_days`, `refine` and `refine_days`, `held_long_min` and
`starved_min`, `update.project` and `poll_min`, `usage.keep_days` and `nudge_context_k`, `night.max_running`, `layout.title`,
`leads.part_title`, and a project's `epic_max_parallel` and `epic_integration`.

- The user's config sets only five `[watch]` values, all equal to the default, so no knob is kept.
- Each key is in `RETIRED_KEYS` (since 2026-12-03): an old config loads, strips it and warns once per config hash. A
  project-local `.headwork.toml` may still hold the two epic keys; they are ignored (`RETIRED_OVERLAY_KEYS`).
- The value lives in the type's `Default`; the field is `#[serde(skip)]`, so no layer can set it and `config show` no
  longer writes it. Code and tests keep reading the field, and a test may still set it on a built `Config`.
- `Config::parse_tuned` is the one test seam: it lets a test set a constant through TOML; no layer is read that way.
- Kept: `gates.dir` (a path override), `enabled` keys (`reviews`, `update`, `leads`), `roots`, `gates.cpu` and `gpu`, `night.from_hour` and `until_hour`,
  `usage.prices`, `backlog.file` and `leave_pointer`, and everything else B5 to B8 own.
