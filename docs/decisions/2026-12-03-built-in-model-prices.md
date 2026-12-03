# 2026-12-03: Built-in model prices, `[usage.prices]` as an override

The list prices of the current models live in code (`BUILTIN_PRICES` in `crates/core/src/usage.rs`), keyed by model name
prefix, so a machine needs no `[usage.prices]` config to get estimates and a new model is priced by a release. A
configured entry matching a model, exact or by prefix, still wins over the built-in table, so an existing override such
as `claude-opus` keeps covering every Opus; the built-in table answers only when no override matches. The values are the
ones the user had in `config.toml` for the four current models.
