# 2027-01-02: retired rule ids are deleted

Backlog #1175 (#856, step 1 of 6), accepted by the user on 2027-01-02. `stop-wait-unwatched`, `merge-auto-deletes` and
`ask-recommended-first` no longer parse, and `RuleId::is_retired` is gone with them. `headwork shadow-report` marks every
rule name that does not parse `[removed]` and lists it last, the ids removed earlier included.

Evidence: nothing has produced them since 2026-11-29 (`ask-recommended-first`), 2026-12-09 (`merge-auto-deletes`) and
2026-12-17 (`stop-wait-unwatched`).
