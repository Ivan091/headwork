# The gate unpacks the test programs onto disk, not into the test tmpfs

`scripts/check.sh` points `TMPDIR` at `target/tmp`, which the Linux gate mounts as a tmpfs, so `cargo nextest run
--archive-file` unpacked the test programs there. Measured on 2027-01-01, they took 7.5 GiB of its 7.9 GiB, and the gates
of #721 and #722 failed with "No space left on device". The eval homes of `2026-12-29-eval-tests-two-at-a-time.md` only
used what was left.

`check.sh` now unpacks into `target/nextest-extract` on the runner's disk. The tests' temporary folders stay in the tmpfs
(`HEADWORK_TEST_TMP` is fixed at compile time), which then peaked at 0.6 GiB. The two-at-a-time limit of the eval tests
stays as it is.

Rejected: a larger tmpfs, which takes the memory the tests run in; running the eval tests one at a time, which was tried
and still filled it.

The folder is emptied before a run, since nextest keeps it, and removed after a local one. The log prints the sizes before and
after the tests, and `scripts/test-archive-unpack.sh` refuses unpacking under `target/tmp`. Also rejected: linking the programs
into the eval homes, which saves about 200 MB a home and changes product code; all of `target/tmp` on disk, which slows every
store test.
