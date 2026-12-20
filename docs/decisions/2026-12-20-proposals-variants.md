# Proposals must offer variants

Date: 2026-12-20. Supersedes three lines of `2026-12-19-proposals-ask-options.md`: the inline ask line `3. ... (A: ... · B: ...)`, "Alternatives
are asked for, not required ... core validation is unchanged", and "Alternatives are shown inline in full".

## Decision

- A new proposal offers none (a plain yes/no) or at least three alternatives A, B, C; one or two are refused with
  `TooFewAlternatives`. Round 1 of any proposals flow (a task's, the desk's too) needs at least one proposal with three or more, else
  `FirstRoundWithoutVariants`: round 1 offers the variants of the whole approach.
- The check runs where a draft becomes a proposal (`Round::next`), never in `Proposal::validate`, so rounds already stored
  with zero, one or two alternatives still read.
- A leading `A:` or `A.` that matches the alternative's own letter is stripped, so `A: A: text` cannot happen.
- The ask text and the round file put each alternative on its own line under its statement, indented with one tab
  (`\tA: text`), replacing the inline `(A: ... · B: ...)`; the plan's `## Answers` lists them under each decided proposal and
  marks the taken one.
- The trade-off is a text convention (`B: refuse thin drafts — 250 lines, enforced`), asked for by the rules and the tool
  text; no new field.

- The floor of three (`MIN_VARIANTS`) is the one number for both rules: one or two alternatives are a false choice, and a
  round 1 without a three-way choice has not offered the approach's variants. A worker whose round 1 holds only plain open
  choices is refused with `FirstRoundWithoutVariants` and adds the variants of the whole approach; this is intended.
- Rejected: a minimum of two (A or B is a thumbs-up on the statement), and a separate trade-off field (the text convention
  costs no schema change).
- Alternative text is flattened to one line when rendered (newlines become spaces); the Markdown file and the plan end each
  alternative line with a hard break (two spaces) so a viewer shows one per line; the ask text has none.
- A letter prefix is stripped only when a space follows it, so `A.I. triage` stays whole.

## Why

In #887 round 1 had seven proposals and no alternatives, which core allowed since it asked for no minimum; later rounds
squeezed the alternatives inline and the plan dropped them. No store migration.
