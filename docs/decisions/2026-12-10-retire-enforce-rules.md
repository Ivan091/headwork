# Retire `[hooks] enforce_rules`

Backlog #561, item B8 of the config simplification (epic #441). On 2026-12-06 the user decided to drop the key with "log only".

- `hooks.enforce_rules` is a `RETIRED_KEYS` entry (`2026-12-10`): a config that sets it loads, is stripped and warns once per config hash.
- A guard rule blocks only by `RuleId::mode` or under `hooks.enforce`. A rule that blocked only through the list (such as `worker-edit-outside`) logs would-deny events again.
- `migrations/2026-12-10-retire-enforce-rules.toml` tells a machine that still sets the key (possibly the Mac) that it loses that block.
