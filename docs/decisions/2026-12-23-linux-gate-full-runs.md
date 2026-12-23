# 2026-12-23: Merges need Linux, Windows and macOS run nightly and for a release

Item #971 (epic #966), the user's decisions of 2026-12-23. A merge waited 20 minutes at the median and 51 in the slowest
tenth, for Windows and for hosted Macs. It replaces the systems named in `2026-12-11-every-pull-request-runs-all-tests.md`,
`2026-12-23-no-macos-on-pull-requests.md`, the "not yet required" part of `2026-12-23-linux-test-jobs.md`, in
`2026-12-22-outlast-runner-shortages.md` which runs get hourly retries and that the release needs a green gate run, and in
`2026-12-03-release-without-tests.md` the premise that the pull request already ran the tests on both systems.

This is not the old reduced gate. That one left out 29% of the tests, and 17 of 18 red master runs had passed it. Here no
test is left out by choice: every pull request runs every test that builds on Linux. What it cannot see is Windows and
macOS behaviour, the `#[cfg(windows)]` tests included, which clippy for the Windows target compiles but nobody runs before
the nightly. That would have let 2 or 3 real breaks through in the 12 days before.

- `full.yml` holds the Windows and macOS jobs. The nightly, a run by hand and `release.yml` use the same file, so a release
  cannot test less than the nightly.
- A release looks for a green `full.yml` run of its exact commit, else runs it. A green gate no longer clears a release: it
  says nothing about Windows or macOS. A failed lookup only costs the test time.
- GitHub records a run by hand under the branch tip, whatever commit it checked out. The run's title names that commit, and
  one filter (`scripts/full-runs.jq`) decides for the release guard and for `master-red` which runs count.
- An issue of the nightly has the second label `full-red`, and each workflow closes only its own issue. A green full run by
  hand on master's tip closes it too: otherwise a merged fix would block merges until the next night.
- A red full run by hand raises nothing: someone is already looking at it.
- The nightly's issue lists the merges since the last green full run and blames none; there is no automatic search.
- Hourly retries are for the nightly only, on its own commit: master moves many times a day. A gate run needs no Mac.
- The Windows and macOS caches are saved by full runs of master, never by the release build, which would save a cache
  without the test build under the same key.
- The Windows doctests and rules-size step run in `build-windows`, after the archive, where nothing has to be rebuilt.

Known limits: a Windows or macOS break can sit on master for a day, though never in a release. A release without a
nightly on its commit takes about 20 minutes longer, plus the wait for a Mac. The full tests inside a release raise no
`master-red` issue; the release itself is reported as failed.
