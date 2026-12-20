# 2026-12-20: headwork reads no file from inside a project repository

The user decided on 2026-12-19 (epic #887) that repositories should not know headwork manages them, so the project-local `.headwork.toml` overlay is deleted: `ProjectOverlay`, `with_overlay`, `OVERLAY_KEYS`, `RETIRED_OVERLAY_KEYS` and `ConfigError::OverlayKey` are gone, and `detect_projects` reads no overlay. Per-project policy (`main_only`, `user_only`, `long_jobs`, `jobs.*`) lives in `[project.<name>]` of `~/.headwork/config.toml`. A checkout that still holds a `.headwork.toml` is not an error: the loader prints one line per config hash, `ignored; move its keys to [project.<name>] in config.toml`, with a marker `config-overlay.seen` beside `config.toml`. headwork's own root `.headwork.toml` was dead (its `migrations` key was a retired overlay key) and is deleted; no other repository had one on 2026-12-19.

The older decisions that describe the overlay stay as history.
