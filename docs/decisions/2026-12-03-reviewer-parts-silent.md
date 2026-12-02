# 2026-12-03: reviewer parts spawn `close: silent` (backlog #391)

Reviewer parts were created with `close = confirm`, so every one raised a `Close` ask for the user (59 since 2026-11-30).
`spawn_reviewer` (`ops/review.rs`) now spawns them `silent`: a reviewer part closes without a go, and nothing else asks
about it, since the keep or drop of its findings is already the reviewer lead's call (`rules/reviewer.md`: a kept
dispute stays a finding for the implementing lead, and nobody asks the user). `[leads] ask_before_close` is untouched.
