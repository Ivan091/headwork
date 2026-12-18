# cmux host retired (2026-12-19)

Zellij is the only real host on macOS (#841 decision 9, epic #842, ticket 850). `crates/adapters/src/host/cmux.rs`, its tests and
fixtures and `docs/cmux.md` are deleted. `cmux` stays a value of `[machine] host` so an old config still parses, but building the
host fails with an error naming Zellij; the detected host on macOS is Zellij. `config check` reports `cmux` as unsuited to
Windows and macOS. Old research and trial notes that mention cmux stay as history. Migration:
`migrations/2026-12-19-cmux-host-retired.toml`. Real host adapters: 3 to 2.
