# Linux test jobs in the gate (#970)

- The Linux jobs of `gate.yml` carry `continue-on-error: true` until the gate requires them (#971). Without it a Linux
  failure would fail the run on master, which `master-red` turns into a merge block and the release guard into a refused
  release.
- A failed Linux job stays a failed check on a pull request, so `headwork wait --checks --merge` stops on it (the
  user's choice of 2026-12-23): flakes show up before the gate requires the jobs.
- `scripts/run-class.jq` leaves the Linux jobs out, so one that failed does not turn a run without runners into a
  `mixed` one that `rerun-unacquired` leaves alone.
- `identify` completes a name Linux cut to 15 characters from the program's file name, because `judge` compares the
  image of a job recorded without identity with its command line.
- The tests run as one archive in two partitions; the doctests and the rules-size step run in `checks-linux`, so a
  partition builds nothing.
- `scripts/windows-clippy.sh` checks the Windows target with `scripts/stub-cc.sh` as C compiler and archiver: checking
  never links.
