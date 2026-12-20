# Proposals must offer variants

Date: 2026-12-20. Supersedes the inline-alternatives line of `2026-12-19-proposals-ask-options.md`.

## Decision

- A new proposal offers none (a plain yes/no) or at least three alternatives A, B, C; one or two are refused with
  `TooFewAlternatives`. Round 1 of a task's flow needs at least one proposal with three or more, else
  `FirstRoundWithoutVariants`: round 1 offers the variants of the whole approach.
- The check runs where a draft becomes a proposal (`Round::next`), never in `Proposal::validate`, so rounds already stored
  with zero, one or two alternatives still read.
- A leading `A:` or `A.` that matches the alternative's own letter is stripped, so `A: A: text` cannot happen.
- The ask text and the round file put each alternative on its own line under its statement, indented with one tab
  (`\tA: text`), replacing the inline `(A: ... · B: ...)`; the plan's `## Answers` lists them under each decided proposal and
  marks the taken one.
- The trade-off is a text convention (`B: refuse thin drafts — 250 lines, enforced`), asked for by the rules and the tool
  text; no new field.

## Why

In #887 round 1 had seven proposals and no alternatives, which core allowed since it asked for no minimum; later rounds
squeezed the alternatives inline and the plan dropped them. No store migration.
