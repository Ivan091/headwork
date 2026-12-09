"use strict";

const fs = require("fs");
const vm = require("vm");

class Element {
  constructor(tag) {
    this.tag = tag;
    this.tagName = tag.toUpperCase();
    this.children = [];
    this.handlers = {};
    this.className = "";
    this.textContent = "";
    this.dataset = {};
    this.value = "";
    this.type = "";
    this.checked = false;
    this.options = [];
    this.classList = { toggle() {}, add() {} };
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

  querySelector() {
    return new Element("input");
  }

  click() {
    this.handlers.click({ stopPropagation() {}, preventDefault() {} });
  }

  walk(visit) {
    visit(this);
    this.children.forEach((child) => child.walk(visit));
  }
}

const readonly = process.argv[3] === "readonly";
const elements = {};
const posted = [];
const state = {
  replies: {},
  confirm: true,
  served: { items: [], analyzed: [], startable: [], today: "2026-11-29" },
};
const sandbox = {
  document: {
    getElementById: (id) => (elements[id] = elements[id] || new Element("div")),
    createElement: (tag) => new Element(tag),
    body: { dataset: {} },
    addEventListener() {},
    activeElement: null,
  },
  window: {
    headworkCanWrite: () => !readonly,
    headworkWrite: async (path, body) => {
      posted.push({ path, body });
      return state.replies[path] || { status: 200, body: {} };
    },
    confirm: () => state.confirm,
  },
  fetch: async () => ({ ok: true, json: async () => state.served }),
  setInterval: () => 0,
  clearInterval() {},
  console,
};
sandbox.window.window = sandbox.window;
elements.project = new Element("select");
elements.project.options = [{ value: "" }, { value: "demo" }, { value: "other" }];
vm.runInNewContext(fs.readFileSync(process.argv[2], "utf8"), sandbox);
const probe = sandbox.window.backlogProbe;
const root = elements["backlog-tab"];

const idea = (id, extra) => ({
  id,
  status: "backlog",
  kind: "item",
  project: "demo",
  owner: "agent",
  text: "idea " + id,
  notes: [],
  parent: null,
  ...extra,
});
const find = (predicate) => {
  const found = [];
  root.walk((node) => {
    if (predicate(node)) {
      found.push(node);
    }
  });
  return found;
};
const acts = (prefix) => find((node) => node.className === "bl-act" && node.textContent.startsWith(prefix));
const exact = (text) => find((node) => node.className === "bl-act" && node.textContent === text);
const rows = () => find((node) => node.className.startsWith("bl-row")).length;
const messages = () => find((node) => node.className.startsWith("bl-msg")).map((node) => node.textContent);
const textBox = () => find((node) => node.tag === "input" && node.placeholder === "Add an idea")[0];
const settle = async () => {
  for (let turn = 0; turn < 8; turn += 1) {
    await new Promise((resolve) => setImmediate(resolve));
  }
};
const serve = (items, analyzed, startable) => {
  state.served = { items, analyzed, startable, today: "2026-11-29" };
  probe.setData(state.served);
  posted.length = 0;
  probe.selected.clear();
  probe.render();
};
const checkRow = (index) => {
  const box = find((node) => node.tag === "input" && node.type === "checkbox" && node.title.startsWith("select #"))[index];
  box.checked = true;
  box.handlers.change();
};

(async () => {
  const results = {};
  serve(
    [idea(1), idea(2), idea(3, { owner: "user" }), idea(4, { status: "done" }), idea(5, { parent: 9 }), idea(6), idea(7, { groomed: true })],
    [2],
    [2, 3]
  );
  results.rows = rows();
  results.analyzeButtons = acts("Analyze").length;
  results.startButtons = exact("Start").length;
  results.toDoButtons = acts("To Do").length;
  results.headingNotes = find((node) => node.className === "bl-head").map((head) => head.children.filter((c) => c.className === "note").length);
  results.analyzedBadges = find((node) => node.className === "chip analyzed").length;

  if (readonly) {
    console.log(JSON.stringify(results));
    return;
  }

  if (process.argv[3] === "edit") {
    serve([idea(1, { deps: [2], not_before: "2026-12-20" }), idea(2), idea(3, { go_at: "2026-12-08T10:00:00Z" })], [1, 3], []);
    const go = () => find((node) => node.tag === "input" && node.type === "checkbox" && node.title.startsWith("go #"));
    results.goBoxes = go().map((box) => box.checked);
    go()[1].checked = true;
    go()[1].handlers.change();
    await settle();
    results.goOne = posted.splice(0);
    checkRow(0);
    checkRow(1);
    probe.render();
    exact("Go")[0].click();
    await settle();
    results.flagSelected = posted.splice(0);
    checkRow(0);
    checkRow(1);
    probe.render();
    exact("Clear go")[0].click();
    await settle();
    results.clearSelected = posted.splice(0);

    probe.selected.clear();
    probe.render();
    acts("Edit")[0].click();
    const field = (title) => find((node) => node.tag === "input" && node.placeholder === title)[0];
    field("text").value = "new words";
    field("YYYY-MM-DD").value = "";
    acts("Save")[0].click();
    await settle();
    results.save = posted.splice(0);

    acts("#2")[0].click();
    await settle();
    results.undepend = posted.splice(0);
    field("#id").value = "#3";
    acts("Add dependency")[0].click();
    await settle();
    results.depend = posted.splice(0);
    acts("Block")[0].click();
    results.blockWithoutNote = { posted: posted.length, messages: messages() };
    field("why it waits").value = "after the release";
    acts("Block")[0].click();
    await settle();
    results.block = posted.splice(0);

    const dropRows = find((node) => node.className.startsWith("bl-row"));
    dropRows[2].handlers.dragstart();
    dropRows[0].handlers.drop({ preventDefault() {} });
    await settle();
    results.order = posted.splice(0);
    dropRows[0].handlers.dragstart();
    dropRows[0].handlers.drop({ preventDefault() {} });
    await settle();
    results.orderOntoItself = posted.length;
    console.log(JSON.stringify(results));
    return;
  }

  probe.filter.stage = "analyzed";
  probe.render();
  results.analyzedOnly = rows();
  probe.filter.stage = "new";
  probe.render();
  results.notAnalyzed = rows();
  probe.filter.stage = "";
  probe.filter.text = "idea 3";
  probe.render();
  results.textMatch = rows();
  probe.filter.text = "";
  probe.filter.owner = "user";
  probe.render();
  results.ownerMatch = rows();
  probe.filter.owner = "";
  probe.render();

  exact("Start")[0].click();
  await settle();
  results.startPosted = posted.slice();
  results.startMessages = messages();

  acts("To Do")[0].click();
  await settle();
  results.toDoPosted = posted.slice();

  serve([idea(1), idea(2)], [], [2]);
  acts("Cancel")[0].click();
  await settle();
  results.cancelPosted = posted.slice();
  state.confirm = false;
  posted.length = 0;
  acts("Cancel")[0].click();
  await settle();
  results.cancelDeclined = posted.length;
  state.confirm = true;

  serve([idea(1), idea(2), idea(3, { owner: "user" })], [2], [2, 3]);
  checkRow(0);
  checkRow(2);
  probe.render();
  results.selectionButtons = acts("").map((node) => node.textContent).filter((text) => text.endsWith("selected"));
  acts("Analyze selected")[0].click();
  await settle();
  results.analyzeSelectedPosted = posted.slice();

  state.replies["/api/items/analyze"] = {
    status: 409,
    body: { results: [{ item: 1, refused: "owner is user" }] },
  };
  serve([idea(1)], [], []);
  acts("Analyze")[0].click();
  await settle();
  results.refusedReason = find((node) => node.className.startsWith("bl-msg")).map((node) => node.textContent);
  delete state.replies["/api/items/analyze"];

  serve([idea(2), idea(3), idea(4)], [], [2, 3, 4]);
  state.replies["/api/items/3/start"] = { status: 409, body: { error: "belongs to epic" } };
  checkRow(0);
  checkRow(1);
  checkRow(2);
  probe.render();
  acts("Start selected")[0].click();
  await settle();
  results.startSelectedPosted = posted.map((one) => one.path);
  results.startSelectedMessage = messages();
  delete state.replies["/api/items/3/start"];

  serve([idea(2), idea(3), idea(4)], [], []);
  state.replies["/api/items/3/groom"] = { status: 409, body: { error: "cancelled" } };
  checkRow(0);
  checkRow(1);
  checkRow(2);
  probe.render();
  acts("To Do selected")[0].click();
  await settle();
  results.toDoSelectedPosted = posted.map((one) => one.path);
  results.toDoSelectedMessage = messages();
  delete state.replies["/api/items/3/groom"];

  serve([], [], []);
  results.emptyProjects = find((node) => node.tag === "select" && node.title === "project").map((node) => node.children.length);
  textBox().value = "first idea";
  textBox().handlers.input();
  state.replies["/api/items"] = { status: 409, body: { error: "no such project" } };
  find((node) => node.className === "bl-add")[0].handlers.submit({ preventDefault() {} });
  await settle();
  results.addFailed = { posted: posted.slice(), kept: textBox().value, messages: messages() };
  state.replies["/api/items"] = { status: 200, body: {} };
  posted.length = 0;
  find((node) => node.className === "bl-add")[0].handlers.submit({ preventDefault() {} });
  await settle();
  results.addDone = { posted: posted.slice(), kept: textBox().value, messages: messages() };

  serve([idea(1), idea(2), idea(3, { owner: "user" }), idea(4, { kind: "epic" })], [2], [2]);
  results.startNow = { buttons: exact("Start now").length };
  exact("Start now")[0].click();
  await settle();
  results.startNow.posted = posted.slice();
  state.confirm = false;
  posted.length = 0;
  exact("Start now")[0].click();
  await settle();
  results.startNow.declined = posted.length;
  state.confirm = true;

  serve([], [], []);
  textBox().value = "small fix";
  textBox().handlers.input();
  const flag = (title, value) => {
    const box = find((node) => node.tag === "select" && node.title === title)[0];
    box.value = value;
    box.handlers.change();
  };
  flag("kind", "explore");
  flag("model", "sonnet");
  flag("review level", "2");
  state.replies["/api/items"] = { status: 200, body: { items: ["#7 [demo] small fix (agent)"] } };
  find((node) => node.className === "bl-act" && node.textContent === "Add and start now")[0].handlers.click({ preventDefault() {} });
  await settle();
  results.addAndStart = { posted: posted.slice(), kept: textBox().value, messages: messages() };
  delete state.replies["/api/items"];

  const epic = (id, extra) => idea(id, { kind: "epic", ...extra });
  const nestedItems = [
    epic(10),
    idea(11, { parent: 10, deps: [12] }),
    idea(12, { parent: 10 }),
    epic(20, { groomed: true }),
    idea(21, { parent: 20 }),
  ];
  serve(nestedItems, [], []);
  const childRows = find((node) => node.className === "bl-row bl-child");
  results.nested = {
    rows: rows(),
    children: childRows.length,
    childText: childRows.map((box) => find((node) => node.className === "bl-text" && box.children[0].children[0].children.includes(node))[0].textContent),
    childChips: childRows.map((box) => {
      const chips = [];
      box.walk((node) => node.className.startsWith("chip") && chips.push(node.textContent));
      return chips;
    }),
    childButtons: childRows.map((box) => {
      const names = [];
      box.walk((node) => node.className === "bl-act" && names.push(node.textContent));
      return names;
    }),
    childCheckboxes: childRows.map((box) => {
      let count = 0;
      box.walk((node) => node.tag === "input" && (count += 1));
      return count;
    }),
    toDoButtons: acts("To Do").length,
  };
  probe.filter.text = "idea 12";
  probe.render();
  results.nested.childMatchShowsEpic = rows();
  probe.filter.text = "";
  probe.render();

  const waiting = (id, extra) => idea(id, { status: "blocked", blocked_reason: "depends", deps: [31], ...extra });
  serve([idea(31), waiting(32), waiting(33, { groomed: true })], [], []);
  const waitingRows = find((node) => node.className.startsWith("bl-row"));
  results.waiting = {
    rows: waitingRows.length,
    chips: waitingRows.map((box) => {
      const chips = [];
      box.walk((node) => node.className.startsWith("chip") && chips.push(node.textContent));
      return chips;
    }),
  };

  const tagged = [
    epic(40),
    idea(41, { parent: 40 }),
    idea(42),
  ];
  state.served = { items: tagged, analyzed: [], startable: [], today: "2026-11-29", epics: [{ id: 40, name: "idea 40", color: 7, done: false }] };
  probe.setData(state.served);
  probe.render();
  const colourOf = (box) => box.className.split(" ").filter((name) => name.startsWith("epic-c") || name === "has-epic");
  const chipClasses = (box) => {
    const names = [];
    box.walk((node) => node.className.startsWith("chip epic-chip") && names.push(node.className));
    return names;
  };
  const taggedRows = find((node) => node.className.startsWith("bl-row"));
  results.epicColours = taggedRows.map((box) => ({ row: colourOf(box), chips: chipClasses(box) }));

  console.log(JSON.stringify(results));
})();
