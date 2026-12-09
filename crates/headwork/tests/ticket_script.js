"use strict";

const fs = require("fs");
const vm = require("vm");
const assert = require("assert");

class Element {
  constructor(tag) {
    this.tag = tag;
    this.children = [];
    this.handlers = {};
    this.className = "";
    this.textContent = "";
    this.dataset = {};
    this.value = "";
    this.hidden = false;
    this.classList = { add() {}, remove() {}, toggle() {} };
    this.scrollTop = 0;
  }

  querySelector(selector) {
    const name = selector.slice(1);
    let found = null;
    this.children.forEach((child) => {
      if (found) {
        return;
      }
      if (child.className.split(" ").includes(name)) {
        found = child;
      } else {
        found = child.querySelector(selector);
      }
    });
    return found;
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
    this.handlers.click({ stopPropagation() {}, preventDefault() {} });
  }

  walk(visit) {
    visit(this);
    this.children.forEach((child) => child.walk(visit));
  }
}

const elements = {};
const writes = [];
const listeners = {};
const hashes = [];
const dispatched = [];
const sandbox = {
  document: {
    getElementById: (id) => (elements[id] = elements[id] || new Element("aside")),
    createElement: (tag) => new Element(tag),
    body: { dataset: { view: "board" }, classList: { add() {}, remove() {} } },
    addEventListener: (name, handler) => {
      listeners[name] = handler;
    },
    dispatchEvent: (event) => {
      dispatched.push([event.type, event.detail]);
    },
  },
  window: {
    addEventListener() {},
    headworkCanWrite: () => true,
    headworkWrite: async (path, body) => {
      writes.push({ path, body });
      return { status: 200, body: {} };
    },
  },
  history: {
    replaceState: (state, title, url) => {
      hashes.push(url);
    },
  },
  location: { hash: "" },
  Event: function Event(type) {
    this.type = type;
  },
  CustomEvent: function CustomEvent(type, init) {
    this.type = type;
    this.detail = init.detail;
  },
  fetch: () => new Promise(() => {}),
  setTimeout: () => 0,
  confirm: () => true,
  console,
};
sandbox.window.window = sandbox.window;
sandbox.window.confirm = () => true;
vm.runInNewContext(fs.readFileSync(process.argv[3], "utf8"), sandbox);
vm.runInNewContext(fs.readFileSync(process.argv[2], "utf8"), sandbox);
const probe = sandbox.window.ticketProbe;
const root = elements.ticket;

const find = (predicate) => {
  const found = [];
  root.walk((node) => {
    if (predicate(node)) {
      found.push(node);
    }
  });
  return found;
};
const text = (node) => {
  let out = node.textContent;
  node.children.forEach((child) => {
    out += text(child);
  });
  return out;
};
const named = (className) => find((node) => node.className.split(" ").includes(className));

const output = (id, kind, title, extra) => ({
  id,
  item_id: 7,
  task_id: null,
  task: null,
  kind,
  title,
  body: "",
  url: null,
  path: null,
  meta: {},
  created_by: "user",
  created_at: "2026-12-02T10:00:00Z",
  superseded_by: null,
  ...extra,
});
const base = {
  id: 7,
  project: "headwork",
  section: null,
  title: "Ticket panel",
  text: "Ticket panel with a long description that says more than the title does.",
  notes: "- a note\n- another",
  added: "2026-12-01",
  status: "in_progress",
  blocked_reason: null,
  blocked_note: null,
  owner: "agent",
  not_before: null,
  due: "2026-12-05",
  done_on: null,
  done_note: null,
  kind: "item",
  parent_id: null,
  brief: "# Brief\n\nDo it <script>alert(1)</script>",
  task_kind: "code",
  model: "sonnet",
  review: 1,
  respawns: 0,
  task_id: 3,
  task: "headwork-ticket",
  deps: [],
  dependents: [],
  children: [],
  tasks: [{ task_id: 3, name: "headwork-ticket", kind: "code", state: "working", model: "sonnet", role: "worker", linked_at: "2026-12-02T09:00:00Z", is_live: true }],
  prs: [],
  reviews: [],
  asks: [],
  recaps: [],
  reports: [],
  outputs: { current: [], history: [], children: [] },
};
const results = {};

probe.open(7, base);
results.emptyTabs = named("tk-tab").map(text);
results.emptyHasNoActivity = named("tk-tab").every((tab) => !text(tab).startsWith("Activity"));
results.title = text(named("tk-title")[0]);
const sections = named("tk-section").map((section) => text(section.children[0]));
results.descriptionSections = sections;
assert.strictEqual(find((node) => node.tag === "script").length, 0, "raw HTML in a brief is text");
const facts = named("tk-facts")[0];
const fieldNames = facts.children.filter((node) => node.tag === "dt").map(text);
results.fields = fieldNames;
assert.ok(fieldNames.length <= 15, "at most 15 sidebar fields: " + fieldNames.length);

const rich = {
  ...base,
  asks: [
    { id: 1, task: "t", kind: "review", topic: null, question: "Merge it?", options: [], state: "answered", answer: "Good, merge it", created_at: "2026-12-02T10:00:00Z", answered_at: "2026-12-02T11:00:00Z" },
  ],
  reviews: [
    {
      id: 5, task: "t", part: null, flow: "code", level: 2, round: 1, state: "done", requested_at: "2026-12-02T08:00:00Z",
      finished_at: "2026-12-02T09:30:00Z", outcome: "approved", summary: "all fine", findings: { fixed: 1 }, findings_total: 1,
      decided: [{ finding: 11, resolution: "cited-accepted", summary: "nit", note: null, citation: null, reopen: { to: "fix" } }],
    },
  ],
  recaps: [{ task: "t", kind: "session", body: "recap **body**", created_at: "2026-12-02T12:00:00Z" }],
  reports: [
    { at: "2026-12-02T12:03:00Z", task: "t", status: "ok", summary: "PR open", pr: null, links: [] },
    { at: "2026-12-02T13:00:00Z", task: "other", status: "ok", summary: "alone", pr: null, links: [] },
  ],
  outputs: {
    current: [
      output(1, "decision", "Merge it?", { body: "Answer: x" }),
      output(2, "review_summary", "Review 5: fixed", { body: "all fine" }),
      output(3, "report", "Exploration report", { body: "# Report\n\nbody", path: "S:/Code/notes/r.md" }),
      output(4, "preview", "Shot", { path: "S:/Youtube/Renders/shot.png" }),
    ],
    history: [output(9, "report", "Old report", { body: "old", superseded_by: 3 })],
    children: [],
  },
  deps: [{ id: 2, text: "first", status: "done", task: null, task_state: null }],
};
probe.open(7, rich);
results.richTabs = named("tk-tab").map(text);
probe.select("reports");
results.reportRows = named("tk-output").map((row) => text(row.children[0]).replace(/^\S+ /, ""));
results.replaced = named("tk-replaced").length;
probe.select("activity");
const rows = named("tk-row");
results.activityRows = rows.length;
results.activityKinds = rows.map((row) => row.children[1].className.split(" ")[1]);
results.mergedTask = rows.filter((row) => text(row).includes("recap session") && text(row).includes("PR open")).length;
results.reopenOffered = find((node) => node.tag === "button" && node.textContent === "Have it fixed").length;
probe.select("relations");
results.relations = named("tk-section").map((section) => text(section.children[0]));

const review = {
  ...base,
  status: "blocked",
  blocked_reason: "decision",
  brief: null,
};
const analysisReply = {
  review: "analysis",
  brief: "brief **text**",
  plan: { verdict: "go", estimate: "S", summary: "small", questions: ["Which one?"], text: "# Plan", truncated: false },
  children: [],
  files: [],
};
probe.open(7, review, analysisReply);
results.analysisSections = named("tk-section").map((section) => text(section.children[0]));
results.reviewButtons = find((node) => node.tag === "button" && ["Start", "Later", "Re-analyze"].includes(node.textContent)).map(text);



const settle = () => new Promise((resolve) => setImmediate(resolve));
const press = async (label, index) => {
  find((node) => node.tag === "button" && node.textContent === label)[index || 0].click();
  await settle();
};
const buttons = () => find((node) => node.tag === "button" && node.className === "tk-btn").map((node) => [node.textContent, Boolean(node.disabled), node.title]);

(async () => {
  let served = review;
  sandbox.fetch = async (url) => ({ ok: true, json: async () => (url.endsWith("/analysis") ? analysisReply : served) });
  sandbox.window.confirm = () => false;
  await press("Start");
  results.writesAfterDeclinedStart = writes.length;
  sandbox.window.confirm = () => true;
  await press("Start");
  await press("Later");
  const answer = find((node) => node.className === "tk-input")[0];
  answer.value = "the second";
  answer.handlers.input();
  await press("Re-analyze");
  results.writes = writes.map((write) => [write.path, write.body]);
  results.noticeAfterWrite = named("tk-msg").map(text);

  probe.open(7, { ...rich, status: "done" });
  results.doneButtons = buttons().map((entry) => entry[0]);
  probe.open(7, { ...rich, status: "blocked", blocked_reason: "task_lost" });
  results.blockedButtons = buttons().map((entry) => entry[0]);

  probe.open(7, { ...rich, status: "blocked", blocked_reason: "paused", blocked_note: "later" });
  results.pausedButtons = buttons().map((entry) => entry[0]);
  results.pausedStatus = named("tk-facts")[0].children.map(text).filter((entry) => entry.includes("paused"));
  const pausedWrites = writes.length;
  await press("Resume");
  results.pausedWrites = writes.slice(pausedWrites).map((write) => [write.path, write.body]);
  probe.open(7, { ...rich, status: "blocked", blocked_reason: "dep_paused", blocked_note: "#3 paused" });
  results.depPausedButtons = buttons().map((entry) => entry[0]);
  results.depPausedStatus = named("tk-facts")[0].children.map(text).filter((entry) => entry.includes("paused"));

  const closing = { ...rich, tasks: rich.tasks.map((task) => ({ ...task, state: "closing" })) };
  probe.open(7, closing);
  results.closingButtons = buttons().map((entry) => entry[0]);
  const closeWrites = writes.length;
  sandbox.window.confirm = () => false;
  await press("Force close");
  results.forceCloseDeclined = writes.length - closeWrites;
  sandbox.window.confirm = () => true;
  await press("Force close");
  results.forceCloseWrites = writes.slice(closeWrites).map((write) => [write.path, write.body]);
  probe.open(7, rich);
  await press("Close");
  results.closeWrites = writes.slice(closeWrites + 1).map((write) => [write.path, write.body]);

  const droppedWrites = writes.length;
  const droppedTasks = rich.tasks.map((task) => ({ ...task, state: "dropped", is_live: false }));
  probe.open(7, { ...rich, tasks: droppedTasks });
  results.droppedButtons = buttons().map((entry) => entry[0]);
  await press("Close");
  results.droppedWrites = writes.slice(droppedWrites).map((write) => [write.path, write.body]);
  probe.open(7, { ...rich, tasks: rich.tasks.map((task) => ({ ...task, state: "closed", is_live: false })) });
  results.closedButtons = buttons().map((entry) => entry[0]);

  served = rich;
  probe.open(7, rich);
  probe.select("activity");
  const before = writes.length;
  await press("Have it fixed");
  results.reopenWrites = writes.slice(before).map((write) => write.path);
  const sent = writes.length;
  const again = find((node) => node.tag === "button" && node.textContent === "Have it fixed")[0];
  again.click();
  again.click();
  await settle();
  results.doubleClickWrites = writes.slice(sent).filter((write) => write.path.startsWith("/api/findings/")).length;

  sandbox.window.headworkWrite = async () => ({ status: 409, body: { error: "no longer allowed" } });
  await press("Have it fixed");
  results.refusedNotice = named("tk-msg").map(text);

  const refused = {
    ...rich,
    reviews: [{ ...rich.reviews[0], decided: [{ ...rich.reviews[0].decided[0], reopen: { refused: "already dropped" } }] }],
  };
  probe.open(7, refused);
  probe.select("activity");
  results.refusedFinding = buttons().filter((entry) => entry[0] === "Have it fixed").map((entry) => [entry[1], entry[2]]);
  sandbox.window.headworkCanWrite = () => false;
  probe.open(7, rich);
  probe.select("activity");
  results.readOnlyButtons = buttons().map((entry) => entry[1]);
  results.readOnlyActions = named("tk-acts").map((node) => node.children.length);

  const unreadItem = { ...rich, status: "done", unread: 1, results_read_at: null };
  const chipsNow = () => named("chip").map(text).filter((entry) => entry.includes("unread"));
  const markWrites = () => writes.filter((write) => /\/api\/items\/7\/(read|unread)$/.test(write.path)).map((write) => write.path);
  sandbox.window.headworkCanWrite = () => true;
  sandbox.window.headworkWrite = async (path, body) => {
    writes.push({ path, body });
    return { status: 200, body: {} };
  };
  served = unreadItem;
  probe.open(7, unreadItem);
  results.unreadChip = chipsNow();
  results.unreadButtons = buttons().map((entry) => entry[0]).filter((label) => label.startsWith("Mark"));
  const markBefore = markWrites().length;
  await press("Mark read");
  results.markReadWrites = markWrites().slice(markBefore);
  const readItem = { ...rich, status: "done", unread: 0, results_read_at: "2026-12-05T10:00:00Z" };
  served = readItem;
  probe.open(7, readItem);
  results.readChip = chipsNow();
  results.readButtons = buttons().map((entry) => entry[0]).filter((label) => label.startsWith("Mark"));
  const unmarkBefore = markWrites().length;
  await press("Mark unread");
  results.markUnreadWrites = markWrites().slice(unmarkBefore);
  const noResults = { ...base, status: "done", unread: 0, results_read_at: "2026-12-05T10:00:00Z" };
  probe.open(7, noResults);
  results.noResultsButtons = buttons().map((entry) => entry[0]).filter((label) => label.startsWith("Mark"));

  sandbox.fetch = async (url) => {
    if (url.includes("/outputs/")) {
      return { ok: true, text: async () => "# Report", headers: { get: () => null } };
    }
    return { ok: true, json: async () => served };
  };
  served = unreadItem;
  probe.open(7, unreadItem);
  probe.select("reports");
  const openBefore = markWrites().length;
  named("tk-output")[0].children[0].click();
  await settle();
  await settle();
  results.openingAReportMarksRead = markWrites().slice(openBefore);
  probe.open(7, readItem);
  probe.select("reports");
  const quietBefore = markWrites().length;
  named("tk-output")[0].children[0].click();
  await settle();
  await settle();
  results.openingOnAReadItemWrites = markWrites().slice(quietBefore);

  sandbox.window.headworkCanWrite = () => false;
  probe.open(7, unreadItem);
  results.readOnlyUnreadChip = chipsNow();
  results.readOnlyUnreadButtons = buttons().map((entry) => entry[0]).filter((label) => label.startsWith("Mark"));
  probe.select("reports");
  const guardBefore = markWrites().length;
  named("tk-output")[0].children[0].click();
  await settle();
  await settle();
  results.readOnlyOpenWrites = markWrites().slice(guardBefore);

  sandbox.window.headworkCanWrite = () => true;
  sandbox.window.confirm = () => true;
  const stalledWrites = [];
  sandbox.window.headworkWrite = async (path, body) => {
    stalledWrites.push(path);
    return { status: 200, body: {} };
  };
  const stalledChild = { ...base, status: "backlog", parent_id: 9, stalled: "not in the epic's project" };
  served = stalledChild;
  probe.open(7, stalledChild);
  results.stalledButtons = buttons().map((entry) => entry[0]).filter((label) => label === "Start");
  await press("Start");
  await settle();
  results.stalledWrites = stalledWrites;
  const plainChild = { ...base, status: "backlog", parent_id: 9, stalled: null };
  served = plainChild;
  probe.open(7, plainChild);
  results.plainChildButtons = buttons().map((entry) => entry[0]).filter((label) => label === "Start");

  sandbox.window.headworkCanWrite = () => true;
  const waitsWrites = [];
  sandbox.window.headworkWrite = async (path, body) => {
    waitsWrites.push([path, body]);
    return {
      status: 200,
      body: { results: [{ item: 3, action: "Analyze", started: true, note: "analyzer started" }, { item: 5, action: "Start epic #9", started: false, refused: "no slot" }] },
    };
  };
  const dep = (id, label, action, skip) => ({ id, text: "dep " + id, status: "backlog", task: null, task_state: null, label, action, skip });
  const waiting = {
    ...base,
    status: "blocked",
    blocked_reason: "depends",
    deps: [dep(3, "idea", { kind: "analyze" }, null)],
    frontier: [
      dep(3, "idea", { kind: "analyze" }, null),
      dep(4, "paused", { kind: "resume" }, "paused"),
      dep(5, "in epic #9 (not started)", { kind: "start_epic", epic: 9 }, null),
      dep(6, "working", null, null),
    ],
  };
  served = waiting;
  probe.open(7, waiting);
  const boxes = () => find((node) => node.tag === "input");
  results.waitsDependsField = named("tk-facts")[0].children.filter((node) => node.tag === "dd").map(text).filter((entry) => entry.includes("#3"));
  results.waitsBoxes = boxes().map((box) => [box.checked, Boolean(box.disabled)]);
  results.waitsButton = buttons().filter((entry) => entry[0].startsWith("Start selected")).map((entry) => [entry[0], entry[1]]);
  boxes()[0].checked = false;
  boxes()[0].handlers.change();
  results.waitsButtonAllOff = buttons().filter((entry) => entry[0].startsWith("Start selected")).map((entry) => [entry[0], entry[1]]);
  boxes()[0].checked = true;
  boxes()[0].handlers.change();
  let asked = "";
  sandbox.window.confirm = (question) => {
    asked = question;
    return true;
  };
  await press("Start selected (2)");
  await settle();
  await settle();
  results.waitsConfirm = asked;
  results.waitsPost = waitsWrites;
  results.waitsResults = named("tk-wait-result").map(text);
  sandbox.window.headworkCanWrite = () => false;
  probe.open(7, waiting);
  results.waitsReadOnly = named("tk-waits").length;
  sandbox.window.confirm = () => true;

  probe.open(7, rich);
  probe.select("reports");
  results.noWideButton = find((node) => node.tag === "button" && (node.textContent === "⤢" || node.textContent === "⤡")).length;
  named("tk-body")[0].scrollTop = 120;
  probe.select("reports");
  results.narrowScrollKept = named("tk-body")[0].scrollTop;
  named("tk-main")[0].scrollTop = 40;
  named("tk-side")[0].scrollTop = 15;
  probe.select("reports");
  results.columnsScrollKept = [named("tk-main")[0].scrollTop, named("tk-side")[0].scrollTop];
  probe.select("reports");
  hashes.length = 0;
  sandbox.document.body.dataset.view = "backlog";
  listeners["dash-view"]();
  results.hiddenOffBoard = [root.hidden, probe.away(), named("tk-tab").length > 0];
  sandbox.document.body.dataset.view = "board";
  hashes.push("#board");
  listeners["dash-view"]();
  results.backOnBoard = [root.hidden, probe.away(), hashes[hashes.length - 1]];
  results.tabAfterReturn = named("tk-tab").filter((tab) => tab.className.split(" ").includes("on")).map(text);
  dispatched.length = 0;
  listeners.keydown({ key: "Escape" });
  results.escTellsTheBoard = dispatched.filter((entry) => entry[0] === "dash-ticket");
  results.escAfterReturn = [root.hidden, hashes[hashes.length - 1], named("tk-tab").length];

  process.stdout.write(JSON.stringify(results));
})();
