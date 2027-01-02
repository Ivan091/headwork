# 2027-01-02: the `worker-long-job` rule is deleted

Backlog #1175 (#856, step 1 of 6), accepted by the user on 2027-01-02. The rule, `project.<name>.long_jobs` and its
doctor check are gone. The key is retired: a config that still has it loads with a warning. The worker rules still say to
start long processes with `job_start`.

Evidence, every would-deny event since 2026-12-01: 4 hits, all false. Three were background preview renders in me-sim
(`--profile thumbnail` and `--profile stage`) and one was `scripts/rl-run.sh build`.
