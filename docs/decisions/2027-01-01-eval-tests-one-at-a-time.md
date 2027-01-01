# The eval tests run one at a time under nextest

Replaces the limit of two of `2026-12-29-eval-tests-two-at-a-time.md`. On 2027-01-01 the gates of #721 and #722 filled the
tmpfs on `target/tmp` again ("No space left on device"), with two eval tests at once: the debug binary each eval home
copies keeps growing.

The nextest group `eval-homes` (`.config/nextest.toml`) now lets one test of the `eval_*` and `fake_claude` binaries run at
a time. The rest of the run stays parallel. A larger tmpfs and the other options stay rejected for the reasons given there.
What fills the tmpfs has not been measured; backlog item #1156 is for that.
