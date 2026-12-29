# A proposals round is one printed report and one short question

Supersedes `2026-12-24-proposals-pieces.md` (backlog #1076).

The user disliked switching between several `AskUserQuestion` questions whose text was cut by the limit of about 2,000
characters. The agent now prints the whole round as one report in the session, then asks one short question.

- **No question limit matters.** The question holds the round's number, open count, read-as line, reply hint and file name,
  so no round is split and no proposal is refused for its length. A round may hold one proposal.
- **The hook matches the question's text** against the one stored with the round (rebuilt for an older round), spacing ignored, and records an
  answer only for it. An answer to a piece asked before the update is not recorded, so `Accept all and implement` on a
  piece can never accept the whole round. The refusal quotes the right question, and a `proposals` call on a waiting round
  returns its report again, so an older or resumed session recovers by itself.
- **Words headwork cannot read decide nothing**: they reach the agent, which answers or changes the proposals, prints the
  updated report and asks again.
- **No rule checks that the report was printed**: text printed in the same message as the ask is not in the transcript yet
  when the `PreToolUse` hook runs. The question names the file and the file is still sent.
- **Rejected:** no question and a typed answer through `await_input` (no one-tap accept, new code to tell an answer from
  other text); a web page; the old pieces under a printed report.

Evidence:

- Live test 2026-12-29, Claude Code 2.1.358 in Zellij 0.46.2: with an `AskUserQuestion` open, PageUp, Ctrl+Home and mouse
  wheel events scroll text printed before it to its first line, and Ctrl+End returns to the question. Claude draws
  full-screen, so Zellij's own scrollback does not hold the text.
- 81 of 142 stored rounds have over 1,500 characters of statements and alternatives; the median round is 3,310 characters
  with the backgrounds, the longest 7,201.
- 22 of 170 stored answers could not be read, most of them questions back to the agent.
- Not tested: the phone (Remote Control); the sidebar was read in code, not watched.
