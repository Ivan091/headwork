# 2026-12-11: a machine-wide loss resumes every interrupted task and retries failed launches

After a reboot or a terminal host crash the 12 h cap on `auto-resume` and the 10 minute settle kept interrupted tasks down for hours (about 144 h lost in the review window). The tick now logs a `machine-loss` event, a global event row with no migration, when the host was down (`host-down`, logged once) and answers again, or when two or more running tasks are lost in one pass (the user chose the two-task rule). A task interrupted after the newest `machine-loss` resumes after 60 s regardless of the cap, and a launch failure (host timeout or resume) recorded since it is retried once at any age.

A task lost alone keeps the old settle and cap, so a task that keeps crashing is not resumed in a loop. The loss is told apart by event ids (`since_event`), not by clocks, because the host-back loss reaches back to the first `host-down` while the two-task loss starts at the pass that found them.
