# 2026-12-11: Release versions carry the day

Releases are tagged `v<year>.<MM>.<DD>.<n>`, for example `v2026.12.11.1`: the UTC date of the dispatch, month and day zero-padded, and `n` counting that day's releases from 1. This supersedes `2026-12-05-calendar-versions.md`, whose month-only tag hid how many releases a busy month held.

`Version` reads four-part tags since v2026.12.7, so installed binaries follow the change. The `version` job fails when the new tag does not sort strictly above the newest existing tag by `sort -V`. The previous-tag lookups keep the glob `v[0-9]*.[0-9]*.[0-9]*`, which matches four parts, and git's version sort compares digit runs numerically. `CARGO_PKG_VERSION` stays `0.1.0`.
