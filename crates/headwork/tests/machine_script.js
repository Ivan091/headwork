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
    this.disabled = false;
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
const written = [];
const confirms = [];
let answerConfirm = true;
let replies = [];
const machine = {
  mode: "normal",
  night: { active: false, by: "window", switch: null, local_hour: 14, from_hour: 22, until_hour: 6 },
  park: {
    id: 4,
    started_at: "2026-12-06T21:00:00Z",
    finished_at: "2026-12-06T21:05:00Z",
    resumed_at: "2026-12-06T22:00:00Z",
    summary: "recaps/park-4.md",
    summary_text: "# Resumed\nall back",
    summary_truncated: false,
  },
  asks: [
    { id: 11, task: "demo-slug", task_id: 5, topic: "worktree", question: "Keep the worktree?", options: ["Keep it", "Delete it"] },
  ],
};
const sandbox = {
  document: {
    getElementById: (id) => (elements[id] = elements[id] || new Element("div")),
    createElement: (tag) => new Element(tag),
    body: { dataset: { view: "machine" } },
    addEventListener() {},
  },
  window: {
    headworkCanWrite: () => true,
    headworkWrite: async (path, body) => {
      written.push([path, body]);
      const reply = replies.shift();
      return reply || { status: 200, body: {} };
    },
    confirm: (question) => {
      confirms.push(question);
      return answerConfirm;
    },
    headworkMarkdown: {
      render: (text) => {
        const element = new Element("div");
        element.className = "md";
        element.textContent = text;
        return element;
      },
    },
  },
  fetch: async () => ({ ok: true, json: async () => machine }),
  setInterval: () => 0,
  clearInterval() {},
  console,
};
sandbox.window.window = sandbox.window;
vm.runInNewContext(fs.readFileSync(process.argv[2], "utf8"), sandbox);
const probe = sandbox.window.machineProbe;
const root = elements.machine;

const find = (predicate) => {
  const found = [];
  root.walk((node) => {
    if (predicate(node)) {
      found.push(node);
    }
  });
  return found;
};
const buttons = () => find((node) => node.tag === "button");
const press = async (text, index) => {
  buttons().filter((node) => node.textContent === text)[index || 0].click();
  await new Promise((resolve) => setImmediate(resolve));
  await new Promise((resolve) => setImmediate(resolve));
};
const messages = () => find((node) => node.className.startsWith("mc-msg")).map((node) => node.textContent);
const reset = () => {
  written.length = 0;
  confirms.length = 0;
  answerConfirm = true;
  replies = [];
};

const cleanDry = {
  dry_run: true,
  projects: [
    {
      project: "demo",
      worktrees: [
        { path: "S:/Code/demo/demo-old", branch: "old", owner: "task demo-old", outcome: { outcome: "would_remove" } },
        { path: "S:/Code/demo/demo-keep", branch: "keep", owner: "agent", outcome: { outcome: "left", reason: "dirty" } },
      ],
      branches: [{ branch: "stale", owner: "task demo-stale", outcome: { outcome: "would_delete" } }],
      gc: null,
    },
  ],
  locks: { removed: 0, errors: [] },
};
const reapDry = {
  dry_run: true,
  ended: [
    { pid: 321, image: "tail.exe", why: { kind: "orphan" }, outcome: { outcome: "would_end" } },
    { pid: 322, image: "node.exe", why: { kind: "session", name: "demo-old" }, outcome: { outcome: "would_end" } },
  ],
  spared: [],
  shells_judged: true,
};

(async () => {
  const results = {};
  probe.setData(machine);
  probe.render();
  results.buttons = buttons().map((node) => node.textContent);
  results.markdown = find((node) => node.className === "md").map((node) => node.textContent);
  results.parkEnabled = buttons().filter((node) => node.textContent === "Park").map((node) => node.disabled);

  machine.mode = "parking";
  probe.render();
  results.parkingDisabled = buttons().filter((node) => ["Park", "Resume"].includes(node.textContent)).map((node) => [node.textContent, node.disabled]);
  machine.mode = "normal";
  probe.render();

  await press("Park");
  results.parkConfirm = confirms.slice();
  results.parkWrites = written.slice();
  reset();
  answerConfirm = false;
  await press("Park");
  results.parkDeclinedWrites = written.length;
  reset();

  await press("Resume");
  results.resumeConfirms = confirms.length;
  results.resumeWrites = written.slice();
  reset();

  await press("Night on");
  await press("Night off");
  results.nightWrites = written.slice();
  reset();

  await press("Keep it");
  results.keepConfirms = confirms.length;
  results.keepWrites = written.slice();
  reset();
  answerConfirm = false;
  await press("Delete it");
  results.deleteDeclined = [confirms.slice(), written.length];
  reset();
  await press("Delete it");
  results.deleteAccepted = [confirms.length, written.slice()];
  reset();

  replies = [{ status: 200, body: cleanDry }];
  answerConfirm = false;
  await press("Clean");
  results.cleanDeclined = [written.slice(), confirms.slice()];
  reset();

  replies = [{ status: 200, body: cleanDry }, { status: 200, body: { ...cleanDry, dry_run: false } }];
  await press("Clean");
  results.cleanApplied = written.slice();
  reset();

  replies = [{ status: 200, body: { dry_run: true, projects: [], locks: { removed: 0, errors: [] } } }];
  await press("Clean");
  results.cleanEmpty = [written.slice(), confirms.length, messages().includes("nothing to clean")];
  reset();

  replies = [{ status: 200, body: reapDry }];
  answerConfirm = false;
  await press("Reap");
  results.reapDeclined = [written.slice(), confirms.slice()];
  reset();

  replies = [{ status: 200, body: reapDry }, { status: 200, body: { ...reapDry, dry_run: false } }];
  await press("Reap");
  results.reapApplied = written.slice();
  reset();

  replies = [{ status: 200, body: { dry_run: true, ended: [], spared: [], shells_judged: true } }];
  await press("Reap");
  results.reapEmpty = [written.slice(), confirms.length, messages().includes("nothing to reap")];
  reset();

  replies = [{ status: 409, body: { error: "the machine is not normal" } }];
  await press("Park");
  results.refused = messages().includes("the machine is not normal");
  reset();

  sandbox.window.headworkCanWrite = () => false;
  probe.render();
  results.readOnlyButtons = buttons().map((node) => node.textContent);

  process.stdout.write(JSON.stringify(results));
})();
