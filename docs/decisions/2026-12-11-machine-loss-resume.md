# 2026-12-11: a machine-wide loss resumes every interrupted task

Replaced for tasks by `2026-12-25-headwork-asks-the-user.md`: one reopening, then a question. The `machine-loss` event stays for jobs.

After a reboot or a terminal host crash the 12 h cap on `auto-resume` and the 10 minute settle kept interrupted tasks down for hours (about 144 h lost in the review window). The tick now logs a `machine-loss` event, a global event row with no migration, when two or more running tasks are lost in one pass (the user chose the two-task rule). A task interrupted after the newest `machine-loss` resumes after 60 s regardless of the cap. A start that fails is retried like any other (`2026-12-25-one-way-to-open-a-task.md`).

A task lost alone keeps the old settle and cap, so a task that keeps crashing is not resumed in a loop. The loss is told apart by event ids (`since_event`), not by clocks.
