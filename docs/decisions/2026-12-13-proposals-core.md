# The pure core of the proposals flow (2026-12-13)

Epic #729 replaces batched multiple-choice asks with rounds of numbered proposals. `core::proposals` holds the pure part:
the model (`Round`, `Proposal`, `Alternative`), numbering across rounds (`Round::next`), the reply reader (`read_reply`
into a `Reading`) and the renderers (`render_markdown`, `render_ask_text`, `render_decisions`). Nothing calls it yet.

## Why pure

The grammar and the rendering are the part that must not drift between the hook, the MCP tool and the tests. In `core` they
take facts as arguments, need no store or host and are covered by table and `proptest` tests. No migration, rule or MCP
change comes with it.

## Grammar

Case, surrounding whitespace and punctuation are ignored. In order:

- `accept`, `ok`, `yes` (or the AcceptAll option): every open proposal accepted.
- `implement`, `go` (or the Implement option): the same, with `go`.
- `park`, `drop` alone: nothing decided, `pick` set.
- Letter pairs only (`3b`, `3b 5a`, `5A, 3b`): the proposals before the lowest named number are accepted, each named one
  takes its alternative, the rest stay open ("unread" in the summary line).
- Text with exactly one number and no letter on it (`4`, `up to 4`, `not sure about 4`): proposals before it accepted, it and
  the rest open.
- Anything else, or a number or letter the round lacks, or two letters for one number: unread, nothing decided, the raw text
  kept for the agent.

## Cut-off rule

Nothing at or after the lowest number the user names is ever accepted by the reading: a pushback on proposal N may change
everything the later proposals rest on, and the proposals are ordered by how much of the plan a pushback would change.

## Choices

- The summary line counts open proposals truthfully: for `3b` on ten proposals it reads
  `Read "3b": 1-2 accepted, 3 takes B, 4-10 unread. 7 open.` (the brief's example said 8).
- Runs in the summary line break where proposal numbers have gaps, so carried numbers are never shown as a range.
- `render_ask_text` takes the previous reading, since it opens with the read-as line.
- `Round::next` takes the highest number ever used because the carried proposals alone do not show numbers that were decided.
- `Reading::carried` and `Reading::settled` give the open and the decided proposals of a round for the next round and for
  `render_decisions`.

## Credit

The idea comes from Lucas Meijer's lplan skill (https://github.com/lucasmeijer/lplan). Its repository has no license, so the
design is written in our own words and no text or code was copied.
