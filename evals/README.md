# Behavioural evals

Scenarios that grade whether a headless `claude` session, given the rules headwork injects (`rules/*.md`), makes the
right call: asks in the right format, waits for an `Allow`, closes through the ladder, delegates, stays in its folder.
One TOML file per scenario in `scenarios/`; the format, the runner and the list of rules are in `docs/evals.md`.

```bash
headwork eval check                      # parse and validate every scenario (CI runs this)
headwork eval run allow-before-publish   # run one scenario; costs real tokens
```
