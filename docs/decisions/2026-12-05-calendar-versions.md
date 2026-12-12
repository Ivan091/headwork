# Release versions follow the calendar

Date: 2026-12-05. Decided by the user, from three options.

Releases were `0.1.<run_number>`: the number said nothing about when a release shipped and counted every workflow run.
From the first release after `v0.1.191` the version is `<year>.<month>.<n>`, for example `v2026.12.1`: the UTC year and
month of the dispatch, then the release's number within that month, counted from the existing tags in a `version` job at
the start of `release.yml`.

- `Version` already compares three numbers, so `headwork update` sees `2026.12.1` as newer than `0.1.191` and needs no change.
- The month is not zero padded, so the tag parses as numbers and sorts as a version.
- Earlier tags stay as they are; the notes' previous-tag lookup takes the newest `v<n>.<n>.<n>` tag.
- `CARGO_PKG_VERSION` stays `0.1.0`; the release build sets `HEADWORK_VERSION`.
- A release built twice in one month gets `.1`, `.2`, and so on; a workflow re-run reuses its first number.

Superseded by `2026-12-11-day-in-release-versions.md`: the tag now carries the day.
