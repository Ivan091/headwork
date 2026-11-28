"use strict";

const fs = require("fs");
const vm = require("vm");

const stub = () => ({
  addEventListener() {},
  classList: { toggle() {} },
  dataset: {},
  value: "",
  append() {},
  replaceChildren() {},
});
const sandbox = {
  document: { getElementById: stub, body: { dataset: {} }, addEventListener() {} },
  window: { dispatchEvent() {} },
  localStorage: { getItem: () => null, setItem() {} },
  history: { replaceState() {} },
  location: { hash: "", pathname: "/", search: "" },
  Event: function Event() {},
  fetch: () => new Promise(() => {}),
  setTimeout: () => 0,
  console,
};
sandbox.window.window = sandbox.window;
vm.runInNewContext(fs.readFileSync(process.argv[2], "utf8"), sandbox);
const probe = sandbox.window.kanbanProbe;

const card = (id, lane, extra) => ({ item: { id }, lane, project_lane: "project:demo", waiting: false, held: false, ...extra });
const backlog = [];
for (let id = 1; id <= 25; id += 1) {
  backlog.push(card(id, id % 2 ? "epic:100" : "project:demo"));
}
backlog[0].waiting = true;
const board = {
  today: "2026-11-28",
  columns: [
    { key: "backlog", count: 25, cards: backlog, groups: [], more: 0, cancelled: 0 },
    { key: "in_progress", count: 0, cards: [], groups: [{ key: "working", cards: [] }], more: 0, cancelled: 0 },
  ],
  lanes: [
    { key: "project:demo", title: "demo", epic: null },
    { key: "epic:100", title: "#100 e", epic: { item: { id: 100 }, counts: [], tokens: 0 } },
  ],
  epics: [{ id: 100, name: "e", color: 0 }],
  waiting: [],
  unlinked: [],
};
probe.setBoard(board);

const results = {};
let sets = probe.visibleSets("");
results.shown = sets.backlog.shown.size;
results.hidden = sets.backlog.hidden;
results.waitingFirst = sets.backlog.shown.has(backlog[0]);
results.newestShown = sets.backlog.shown.has(backlog[24]);
results.oldestHidden = !sets.backlog.shown.has(backlog[1]);
probe.setCap("backlog", 20);
sets = probe.visibleSets("");
results.shown20 = sets.backlog.shown.size;
results.hidden20 = sets.backlog.hidden;
probe.setCap("backlog", Number.MAX_SAFE_INTEGER);
results.hiddenAll = probe.visibleSets("").backlog.hidden;
probe.setCap("backlog", undefined);
results.filtered = probe.visibleSets("#25").backlog.total;
results.projectField = probe.laneField();
results.projectLanes = probe.lanes().map((lane) => lane.key);
probe.setGroupByEpic(true);
results.epicField = probe.laneField();
results.epicLanes = probe.lanes().map((lane) => lane.key);
process.stdout.write(JSON.stringify(results));
