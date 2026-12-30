# A proposals round states the problem before the possible answers

Backlog #1137, go by the user 2026-12-30 for the frozen area Planning (a fix).

A round opened with a solution, and what was broken came last, under "Why this", written as a defence of the recommended
option. A user who had not followed the task could not decide from that.

- **Two required texts.** A round has a `problem`, its introduction, of at most 500 characters; each new proposal has its own
  `problem`, the part of it that this choice settles. `background` is only the reasons for the recommendation.
- **A missing one is refused** where drafts become a round (`Round::next`), and the message says what to write: what happens
  today, who or what it affects, why a decision is needed. The same refusal reaches a session that loaded the old tool
  description. Code checks that the text exists, its length and that no line starts with `## `, not its quality.
- **Order.** Read-as line, the round's problem, the open count, then per proposal: problem, statement, alternatives, "Why this".
- **The question** holds the round's problem in full. Both texts are kept as one line (whitespace collapsed). Its first line
  is `Proposals round N. The problem: ...`, because the sidebar, `ask-push`, `digest` and `inbox` show only that line; the
  read-as line comes second.
- **Stored rounds** have neither text, still read and print as before. No store migration: rounds are JSON events.

Changes `2026-12-29-proposals-one-report.md`: the question now also holds the round's problem, and the read-as line is no
longer its first line. It is still one printed report and one short question.

Rejected:

- Only an introduction for the round: a late proposal can still be unclear on its own.
- Only a problem per proposal: nothing explains the whole, and shared context is repeated.
- No new field, the background moved above the alternatives: that text argues for the recommended option.
- Asking for the text in the rules and tool description without a check: nothing would guarantee it.

The tool lists stayed within their byte budgets, so none was raised.
