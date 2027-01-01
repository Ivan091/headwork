# The eval tests run two at a time under nextest

The Linux gate keeps `target/tmp` on a tmpfs. Every eval home a test makes gets its own copies of the debug binary, and two
tests (`eval_cases crash` and `eval_run a_failed_step_marks_the_run_even_when_a_later_session_makes_good`) keep theirs for over
a minute. With four such tests at once the tmpfs filled up, and the gates of #707 and #708 failed on 2026-12-29 with "No space
left on device". Which tests meet depends on the order, so a new test on any branch could bring it on.

The nextest group `eval-homes` (`.config/nextest.toml`) lets two tests of the `eval_*` and `fake_claude` binaries run at once.
Every test still runs, once.

Rejected: a larger tmpfs, which takes the memory the tests run in; `target/tmp` on the runner's disk, which slows every
store test; retries, which hide the cause.

The unpacked test programs took most of that tmpfs too: `2027-01-01-test-programs-unpack-to-disk.md`.
