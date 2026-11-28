"use strict";

const fs = require("fs");
const vm = require("vm");

class Element {
  constructor(tag) {
    this.tag = tag;
    this.children = [];
    this.handlers = {};
    this.className = "";
    this.textContent = "";
    this.dataset = {};
    this.value = "";
    this.classList = {
      toggle: () => {},
      add: () => {},
    };
  }

  append(...nodes) {
    this.children.push(...nodes);
  }

  replaceChildren(...nodes) {
    this.children = nodes;
  }

  addEventListener(name, handler) {
    this.handlers[name] = handler;
  }

  click() {
    if (this.handlers.click) {
      this.handlers.click({ stopPropagation() {}, preventDefault() {} });
    }
  }

  walk(visit) {
    visit(this);
    this.children.forEach((child) => child.walk(visit));
  }
}

const elements = {};
const sandbox = {
  document: {
    getElementById: (id) => (elements[id] = elements[id] || new Element("div")),
    createElement: (tag) => new Element(tag),
    body: { dataset: {} },
    addEventListener() {},
  },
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
const root = elements.board;

const card = (id, lane, extra) => ({
  item: { id, status: "backlog", owner: "agent", text: "item " + id, notes: [], added: "2026-11-28" },
  lane,
  project_lane: "project:demo",
  waiting: false,
  held: false,
  deps: [],
  ...extra,
});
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
    { key: "epic:100", title: "#100 e", epic: { item: { id: 100, status: "backlog" }, counts: [], tokens: 0 } },
  ],
  epics: [{ id: 100, name: "e", color: 0 }],
  waiting: [],
  unlinked: [],
};
probe.setBoard(board);

const find = (predicate) => {
  const found = [];
  root.walk((node) => {
    if (predicate(node)) {
      found.push(node);
    }
  });
  return found;
};
const cards = () => find((node) => node.className.startsWith("kb-card")).length;
const button = (text) => find((node) => node.className === "kb-cap-btn" && node.textContent === text)[0];
const headText = () => find((node) => node.className.startsWith("kb-head "))[0].children.map((node) => node.textContent).join("");
const lanesShown = () => find((node) => node.className === "kb-lane").length;

const results = {};
probe.render();
results.cardsAtFirst = cards();
results.head = headText();
results.moreOffered = Boolean(button("show 10 more"));
results.lanesProject = lanesShown();
button("show 10 more").click();
results.cardsAfterMore = cards();
results.headAfterMore = headText();
probe.render();
results.cardsAfterRerender = cards();
button("show all").click();
results.cardsAfterAll = cards();
results.moreGone = !button("show 10 more");
results.lessOffered = Boolean(button("show 10"));
button("show 10").click();
results.cardsAfterLess = cards();

const checkbox = find((node) => node.tag === "input")[0];
checkbox.checked = true;
checkbox.handlers.change();
results.lanesEpic = lanesShown();
results.cardsEpic = cards();
const cardsOfLane = {};
find((node) => node.className === "kb-lane").forEach((lane) => {
  let count = 0;
  lane.walk((node) => {
    if (node.className.startsWith("kb-card")) {
      count += 1;
    }
  });
  cardsOfLane[lane.children[0].tag === "div" ? "epic" : "project"] = count;
});
results.cardsOfLane = cardsOfLane;
process.stdout.write(JSON.stringify(results));
