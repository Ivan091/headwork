# 2026-12-27: release baselines for the live tier

Item #1050, the third child of the live eval tier (#906). Use: `docs/evals.md`.

The user decided: baselines are kept per release in `~/.headwork`; a different model, Claude Code version or config hash is
reported and reruns nothing; a live run starts only on the user's word and never gates a release; the night queue gets a
recipe, not an entry.

## Choices

- **A release is asked, not listed.** `eval support` is a hidden command that answers `live-tier 1`; a program that does not
  know it is refused before the token is read. So releases made after the live tier and before this command are refused too.
- **The download is the updater's,** taken out as one function: asset, `SHA256SUMS`, hash check, executable bit. The folder
  is `<home>/eval-releases/<tag>`, never `updates/`, and no update state is read or written.
- **A broken run stores no baseline.** A run that could not be played, or that failed and did not end `done` (timeout,
  blocked), neither stores nor replaces one. The paid report is kept as `<tag>.rejected.json`, and renaming it to `<tag>.json`
  accepts it, so nothing paid is lost and accepting is the user's choice. A run that failed but ended `done` is the release's
  figure.
- **A stored baseline is never narrowed.** A run that would drop cases is refused before it is paid. No merging: cases made
  under other models or configuration would share one set of versions.
- **The newest release with a baseline is the default,** even when its baseline holds fewer cases than an older one's; the
  report notes each case it lacks.
- **The two paid commands are built-in `Allow` commands,** like `headwork release`, not a project's `user_only` entry, so no
  machine config has to change. The guard reads the subcommand and `--tier`, wherever the flags stand. A brief may name them
  under any kind, since they run over eval homes of the task's own checkout.
