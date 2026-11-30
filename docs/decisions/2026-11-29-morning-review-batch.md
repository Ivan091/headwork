# 2026-11-29: batch the night's `Review` asks for the morning, keep the pane

Option A of the morning review batch: the worker still raises its `Review` ask, and while night is on (the `[night]` window or
the `headwork night on` switch, the same test the night runner uses) the hook marks the ask `batched_at` (migration 0039)
and does not require a `PushNotification` before it. The worker rule says to send none at night, as the user chose: nothing
rings overnight, and the digest push at `[digest] push_hour` carries the batch. The tick's `ask-stale` reminder skips a batched
ask until it is released (the rule below), then behaves as before. The pane stays open, so the worker keeps its
context for the user's typed changes; `free_slot_while_asking` already frees its slot.

The digest lists each batched ask under `Morning review (N)`, above the plain asks, which never repeat it. The preview is
the newest path of a `SendUserFile` `tool-used` event of the asking session before the ask (the hook now logs `paths`), and the
action after Good is the label of the option that starts with `Good` (the worker rule has it write the action there), which is
simpler and sturdier than reading the question text. Pull request URLs are the task's open `prs` rows.

Interactions: a dispute (#270, #290) never asks the user and is never batched. Under `auto-when-clean` (#271) the task closes
after the morning Good and the merge; a batched ask keeps it unclean until then, and `merged-idle` cannot fire because nothing
merges before the tap. The batched ask's slot is already freed, so `[night] max_running` is unaffected.

The batched ask is the one whose first question is headed `Review`, the question that also gives the stored kind
(`core/src/guard/ask.rs::is_review_header` serves the batching, the kind and the `ask-review-file` rule); a later question headed
`Review` does not batch an ask and it keeps the `ask-push` requirement. `batched_at` is written by the ask's own insert, and
the `ask-opened` event says `"batched": true`.

The reminder of a batched ask follows one rule (`core/src/night.rs::batch_released`): it is held while night is on. Night
switched off by hand (`headwork night off`) releases it. Once the window is over it is released when `[digest] push` is off,
when a `digest-pushed` event exists at or after the ask's `batched_at` (`WaitingAsk.batched.digest_pushed`, read in the same
query as the overdue asks), or when the morning push is no longer due (`morning_push_due`): the push is due when
`[digest] push_hour` is a daytime hour (outside the night window) and the local hour is from `[night] until_hour` up to and
including `push_hour`. At the push hour's tick the asks stage runs before the digest stage, so the ask is still held and the
digest push goes first; if that push fails the ask is released the hour after. The tick reads the night status (with the
local hour) and config once per pass; when the status cannot be read, batched asks stay held and plain asks are reminded as
before.

push_hour is taken as the user's morning. A daytime `push_hour` after `until_hour` holds the batch until that push, so an
evening `push_hour` such as 18 delays the batch until 18:00; the recommended setting is `push_hour` at or shortly after
`until_hour`. A `push_hour` inside the night window or before `until_hour` releases the batch at night's end: with night
22..7 and `push_hour` 23, an ask batched at 02:00 is reminded at 07:00 rather than waiting for 23:00 the next day.

0038 belongs to the disputes branch (#155), which merged first; this change was rebased onto it so 0039 follows 0038.
The store's `the_migration_files_are_numbered_by_their_place_in_the_list` test (from #155) keeps it that way. Never
insert a migration before one already released.

The stage-first bullet in `rules/worker.md` is paid for by a budget trim. The largest lead's rendered rules (a `confirm` lead)
were 9 983 bytes against `CONTEXT_LIMIT` 10 000 on Windows (origin/master: 9 943), which overflowed on macOS, whose
placeholders render longer; the bullet was then cut until `rules/worker.md` is 12 bytes shorter than on origin/master. Compared with
origin/master, the changes in that file are exactly these, so the wording is not unchanged:

- The "Before a review ask (header `Review`), send what is under review with `SendUserFile`" bullet is replaced by the
  stage-first bullet: stage the result (PR open, gate green, `SendUserFile` preview), ask with header `Review` on the first
  question and the action in the Good label, send no `PushNotification` at night.
- The phone bullet dropped "the user" and "to read" ("Hand any report or file over with `SendUserFile` and say so"); the rest
  stands.
- The delegation bullet dropped "own", the reason "every turn re-reads your whole conversation", "with a compact result",
  "running", "clear" (before "spec") and the instruction "Ask for concrete output"; it keeps "Ask for paths, line numbers and
  failing test names".
- The `AskUserQuestion` bullet is reflowed with the same words, and a stray blank line after `## How to work` is gone.
