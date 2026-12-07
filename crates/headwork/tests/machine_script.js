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
let machineLoads = 0;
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
  fetch: async () => (machineLoads += 1, { ok: true, json: async () => machine }),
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

  machine.park_running = true;
  probe.render();
  results.parkRunningDisabled = buttons().filter((node) => node.textContent === "Park").map((node) => node.disabled);
  machine.park_running = false;
  probe.render();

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

  const cleanFailed = {
    dry_run: false,
    projects: [
      {
        project: "demo",
        worktrees: [
          { path: "S:/Code/demo/demo-old", branch: "old", owner: "task demo-old", outcome: { outcome: "failed", error: "locked by a process" } },
          { path: "S:/Code/demo/demo-gone", branch: "gone", owner: "task demo-gone", outcome: { outcome: "removed" } },
        ],
        branches: [{ branch: "stale", owner: "task demo-stale", outcome: { outcome: "deleted" } }],
        gc: null,
      },
    ],
    locks: { removed: 0, errors: ["lock demo.lock: access denied"] },
    error: "1 removal failed",
  };
  replies = [{ status: 200, body: cleanDry }, { status: 500, body: cleanFailed }];
  machineLoads = 0;
  await press("Clean");
  results.cleanFailed = [messages(), machineLoads];
  reset();

  const reapFailed = {
    dry_run: false,
    ended: [
      { pid: 321, image: "tail.exe", why: { kind: "orphan" }, outcome: { outcome: "failed", error: "access denied" } },
      { pid: 322, image: "node.exe", why: { kind: "session", name: "demo-old" }, outcome: { outcome: "ended" } },
    ],
    error: "1 kill failed",
  };
  replies = [{ status: 200, body: reapDry }, { status: 500, body: reapFailed }];
  await press("Reap");
  results.reapFailed = messages();
  reset();

  replies = [{ status: 200, body: { ...cleanDry, warning: "a project could not be read" } }, { status: 200, body: { dry_run: false, projects: [] } }];
  await press("Clean");
  results.cleanWarned = [confirms.slice(), written.slice()];
  reset();

  replies = [{ status: 200, body: { ...cleanDry, dry_run: false, projects: [{ project: "demo", worktrees: [{ path: "p", outcome: { outcome: "removed" } }], branches: [] }] } }];
  replies.unshift({ status: 200, body: cleanDry });
  await press("Clean");
  results.cleanDone = messages();
  reset();

  let release;
  const gate = new Promise((resolve) => {
    release = resolve;
  });
  const realWrite = sandbox.window.headworkWrite;
  sandbox.window.headworkWrite = async (path, body) => {
    const reply = await realWrite(path, body);
    if (body.dry_run === true) {
      await gate;
    }
    return reply;
  };
  replies = [{ status: 200, body: cleanDry }, { status: 200, body: { dry_run: false, projects: [] } }];
  const first = buttons().filter((node) => node.textContent === "Clean")[0];
  first.click();
  await new Promise((resolve) => setImmediate(resolve));
  const secondDisabled = buttons().filter((node) => node.textContent === "Clean")[0].disabled;
  first.click();
  release();
  await new Promise((resolve) => setImmediate(resolve));
  await new Promise((resolve) => setImmediate(resolve));
  await new Promise((resolve) => setImmediate(resolve));
  results.betweenClicks = [secondDisabled, written.length];
  sandbox.window.headworkWrite = realWrite;
  reset();

  machine.mode = "parking";
  machine.park = { ...machine.park, stalled: true, deadline: "2026-12-06T21:30:00Z" };
  probe.render();
  results.stalledPark = [
    buttons().filter((node) => node.textContent === "Park").map((node) => node.disabled),
    find((node) => node.textContent.startsWith("the park stopped")).map((node) => node.textContent),
  ];
  replies = [{ status: 200, body: { started: "park", pid: 77, log: "C:/h/logs/park.log" } }];
  await press("Park");
  results.stalledConfirm = confirms.slice();
  results.startMessage = messages();
  machine.mode = "normal";
  machine.park = { ...machine.park, stalled: false };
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
