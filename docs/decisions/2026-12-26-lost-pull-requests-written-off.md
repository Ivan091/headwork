# 2026-12-26: a pull request the user wrote off no longer fails a lookup (#868)

A recorded URL that stops resolving is an error that stops the close until someone looks (2026-11-22,
`docs/history/decisions.md`). That stays the rule of `prs::lookup`, which every close, the tick and `pr_items` use, for loops and
ordinary tasks alike. It is narrowed for one case: a pull request the user counted as closed in the ask headed `Loop PR`
(`prs.written_off_at`). Someone has looked then, and failing on it again would leave the task with no way to close.

- Such a pull request reads as closed for as long as the host cannot resolve it. Once it does, the host's answer counts again.
- The branches of the task then have no pull request when their repository cannot be resolved either, but only when it is the
  written-off one's, by the name the host's answer gives, so a fork as `origin` does not matter. One nobody reported stays unseen, so the first such lookup of a task
  logs `pr-lookup-past-lost`. The user was told that the login may be what is missing.
- One the host itself called closed before it was lost still fails the lookup: nobody looked at that loss.

Only a loop asks today, so an ordinary task with a lost pull request fails its close as before. So does a released loop whose
repository is lost with no pull request recorded: there is no row to write off, and one nobody reported may be open. Its
`done` says so and names the way out, the user's own `headwork close`.
