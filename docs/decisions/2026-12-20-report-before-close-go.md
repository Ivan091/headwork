# 2026-12-20: the report is checked before the close go

## Cause

On 2026-12-19 and 20, #908 (`headwork-i908-auto-mode-blocks-897`) and #894 (`claude-config-e887-894-prune-windows-headwork`)
held `Close` asks for hours. Neither had a recorded pull request and neither had sent its report.

- `ops::close::is_clean` is false without a report, so `close_go` returned `CloseGo::Awaiting` for a lead that closes when clean.
- `check_close` and `check_finish` tested the go (`lead-close-unasked`, "ask the user first") before the report
  (`report-missing`), so the worker was sent into a `Close` ask although only its report was missing.
- After the user's go, #908's `done` was refused for the missing report. It sent the report and closed 12 s later.

## Choice

- `check_close` and `check_finish` test `!report_sent` (`ReportMissing`) before `CloseGo::Awaiting` (`LeadCloseUnasked`).
  Nothing else in the order changed. `is_clean` keeps its report condition, which the tick's merged-grace, reported-done and
  idle paths use.
- `rules/lead.md`: a task whose item is blocked on an `event` (outcome `partial`) sends its report and calls `done` with no
  `Close` ask. The ask stays for an open job, part or ask, and for `close: confirm`. This matches `rules/worker.md`
  ("Waiting on an outside event").

## Not chosen

- No timeout on `Close` asks: an ask the user has not answered stays open.
- No change to place accounting: waiting tasks already hold no In progress place
  (`2026-12-13-wip-counts-active-work.md`).
- `done`'s summary is not stored as the report: the report stays an explicit `report` call.
