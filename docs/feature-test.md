# The feature test, in code

No headwork feature starts without a number, and each is checked 30 days after its merge (#841 decision 11, epic #842;
the charter holds the feature test, `headwork numbers` is the instrument, `docs/numbers.md`).

A feature in a frozen area of the charter also needs the user's go in its pull request body
(`Freeze: go by the user, <YYYY-MM-DD> (#<item>)`, `scripts/freeze-check.sh`).

## The line

An item of project `headwork` carries one line, in its text, its notes or its stored brief:

```
Number: <figure of headwork numbers> from <baseline> to <target>
Number: none (fix)
Number: none (deletion)
Number: none (docs)
```

The figure is a JSON key of `headwork numbers` (`untouched_pct`, `touches_per_item`, `spend.unmanaged_pct`). A machine-level
figure is read by its path in the week, one token: `tick.tick_full_spawns`, `tick.tick_full_ms`, `tick.tick_ms_per_hour`
(what the tick costs, `docs/numbers.md` figure h). Items of other
projects need no line.

## Where it is enforced

- `analysis_finish` refuses a `single` verdict whose item has no line, and an `epic` verdict when a child that is not
  cancelled has none. The refusal names the item and the two forms. A `reject` needs none.
- `backlog start --now` (the desk's "Start now") starts the item anyway and prints a warning: no analysis stands between the
  user's go and the task, so the user decides.

## The check

The tick stage `feature_checks` (slow) reads the code items merged in the last 60 days. For each headwork item whose last
pull request merged 30 days or more ago and whose line names a figure, it adds a `For you` item `Feature check #N` unless one
already exists. Its notes quote the item and the line, give the figure in the week of the merge and in the last finished
week, and say the default is deletion. `none (...)` items get no check. No stored state: the item itself is the record, so
there is no migration.

Number: share of merged headwork code items that carry a number, from 0% to 100% of those merged after this lands.
