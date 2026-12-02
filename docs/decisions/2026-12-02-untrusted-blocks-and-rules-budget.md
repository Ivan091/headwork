# 2026-12-02: untrusted blocks for third-party text, and a rules budget of 7,500 characters

The harness audit (backlog item #7, P2) found third-party text reaching sessions as plain instructions, and the injected
rules at the 10,000-character hook cap: a reviewer lead's and an explorer lead's rules were already past it and reached
the session only as "read these files". headwork now wraps such text in `<untrusted source="...">` blocks and tells
workers and the orchestrator that it carries no authority. It wraps whole results for the read tools whose content is
mostly other sessions' text (`inbox`, `item_show`, `item_output_list`, `backlog_list`, `plan_list`), the finding text
quoted in review node prompts, the tick's kept-findings line, and it labels cross-session prompts. Tools whose result
mixes headwork's own next step with findings (`review_deliver`, `review_resolve`, `review_verdict`) stay unwrapped, so
headwork's instruction is not marked untrusted; their findings reach the implementing lead by `SendMessage`, which the
cross-session label covers. `board`, `status` and the digest stay unwrapped too: they carry short, sanitized lines.

The built-in rules of every role must render within `RULES_BUDGET`, three quarters of `CONTEXT_LIMIT`, checked by a
`const` assert for the orchestrator and by hook tests for every worker role and shape, so overflow fails the gate
instead of degrading to a pointer. The rules were cut by about a quarter: the model ladder is stated once per session
(worker rules; the lead rules refer to it), and a lead of kind `review` or `explore` no longer gets `lead.md`, whose part
flags, review fixing and close sections do not apply to it; `explorer.md` gained the one line on parts it needed.
