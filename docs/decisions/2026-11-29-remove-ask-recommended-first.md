# 2026-11-29: remove the guard rule `ask-recommended-first`

The user decided: "this is a weird rule; we don't need it at all". The rule denied an ask with more than one
`(Recommended)` option or one not first (it let option 1 always be the recommendation for a number tap on the phone).

- `check_ask` no longer looks at `(Recommended)`; an ask with two, or a non-first one, is allowed.
- `RuleId::AskRecommendedFirst` stays in the vocabulary as a retired id nothing produces, so stored events and
  `shadow-report` that hold `ask-recommended-first` still read. No store migration.
- The rules tell sessions that recommendation first, marked `(Recommended)`, is customary, not required.
