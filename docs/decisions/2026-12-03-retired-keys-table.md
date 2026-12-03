# One retired-key table at config load (2026-12-03)

Backlog #442 (B1 of the config simplification).

- `RETIRED_KEYS` replaces `RETIRED_PROJECT_KEYS`, `Config::deprecated_keys`, `Config::cap_keys`, the `max_children` and
  `root_writable` serde aliases and the dummy `heavy_slots` and `heavy_gate` fields. The strip runs in `Config::parse`,
  so every loader and `config sync` share it.
- A renamed key moves its value to the new key unless that is set; before, both set was a duplicate-field error.
- The `[todo]` section is reported from the table and still folded by `fold_todo`, which owns the conflict check.
- The cap keys (`machine.max_workers`, `idle_overflow`, `project.*.max_workers`, `leads.max_parts`) are still read by the
  start guard, so they are not retired and `doctor` no longer warns about them; the old warning said sessions were not
  capped while the code capped them.
- Dates in the table are when the key was retired; the old warnings carried no release, and `2026-11-25` is the date of
  the heavy-key retirement, reused for the older renames.
- Once per config hash is kept in `<home>/config-retired.seen`; the event actor is `tick`, the closest of the existing actors.
- The four `[merge]` keys of B0 (#445) are not in the table: they are still parsed on this branch's base.
