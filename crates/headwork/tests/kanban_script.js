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
    dispatchEvent() {},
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
    { key: "backlog", count: 25, cards: backlog },
    { key: "working", count: 0, cards: [] },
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

board.lanes.push({ key: "epic:200", title: "#200 old", epic: { item: { id: 200, status: "done" }, counts: [], tokens: 0 } });
board.epics.push({ id: 200, name: "old", color: 1, done: true });
probe.setBoard(board);
probe.render();
const legendNames = () => find((node) => node.className.includes("epic-chip") && node.className.includes("epic-c")).length;
results.lanesEpicWithDoneHidden = lanesShown();
results.legendWithDoneHidden = legendNames();
const toggles = find((node) => node.tag === "input");
results.togglesWithDone = toggles.length;
toggles[1].checked = true;
toggles[1].handlers.change();
results.lanesEpicWithDoneShown = lanesShown();
results.legendWithDoneShown = legendNames();
find((node) => node.tag === "input")[1].checked = false;
find((node) => node.tag === "input")[1].handlers.change();
results.lanesAfterHidingAgain = lanesShown();

const stageItem = (id, status, extra) => ({ id, status, owner: "agent", text: "item " + id, notes: [], deps: [], ...extra });
const stageCard = (id, status, extra, flags) => ({
  item: stageItem(id, status, extra),
  lane: "project:demo",
  project_lane: "project:demo",
  waiting: false,
  held: false,
  deps: [],
  ...flags,
});
const backlogged = [stageCard(30, "backlog", {}, { analyzed: true }), stageCard(31, "backlog", {}, {})];
const analyzing = [stageCard(11, "in_progress", {}, { analyzer: true })];
const progress = [
  stageCard(12, "in_progress", {}, {}),
  stageCard(13, "backlog", {}, { planned: true }),
  stageCard(17, "blocked", { blocked_reason: "depends" }, { planned: true }),
];
const review = [
  stageCard(14, "blocked", { blocked_reason: "decision", blocked_note: "analysis ready: epic" }, { analysis_ready: true }),
  stageCard(20, "blocked", { blocked_reason: "decision", blocked_note: "epic churn" }, {}),
];
const blocked = [
  stageCard(15, "blocked", { blocked_reason: "task_lost" }, {}),
  stageCard(16, "blocked", { blocked_reason: "event" }, {}),
  stageCard(18, "blocked", { blocked_reason: "partial" }, {}),
];
const staged = {
  today: "2026-11-28",
  columns: [
    { key: "backlog", count: 2, cards: backlogged },
    { key: "analyzing", count: 1, cards: analyzing },
    { key: "review", count: 2, cards: review },
    { key: "up_next", count: 2, cards: progress.filter((card) => card.planned) },
    { key: "working", count: 1, cards: progress.filter((card) => !card.planned) },
    { key: "pr_review", count: 0, cards: [] },
    { key: "stuck", count: 3, cards: blocked },
  ],
  lanes: [{ key: "project:demo", title: "demo", epic: null }],
  epics: [],
  waiting: [],
  unlinked: [],
};
const analysisReply = {
  review: "analysis",
  brief: null,
  children: [{ item: stageItem(21, "backlog", { deps: [] }), task_kind: "code", model: "sonnet", review: 1 }],
  analyzer: null,
  plan: { verdict: "epic: 1 child", estimate: "S", summary: "Do it", questions: ["Which?"], text: "# plan", truncated: false },
};

const heading = () => find((node) => node.className.startsWith("kb-head ")).map((node) => node.children[0].textContent.trim());
const labels = () => find((node) => node.className === "kb-act").map((node) => node.textContent);
const texts = (className) => find((node) => node.className === className).map((node) => node.textContent);

const morningTask = (id, morning) => ({
  id, name: "demo-t" + id, project: "demo", status: "needs-you", model: "sonnet", effort: "medium", prs: ["https://github.com/o/r/pull/9"],
  asking_parts: [], parts: 0, tokens: 0, findings: 0, morning,
});
const morningCard = (id, task, extra) => ({ ...stageCard(id, "in_progress", {}, extra), task });
const morningBoard = {
  today: "2026-11-28",
  columns: [
    { key: "backlog", count: 0, cards: [] },
    {
      key: "working",
      count: 4,
      cards: [
        morningCard(9, morningTask(7, [{ ask: 3, preview: "S:/out/preview.md", waiting_s: 7200 }])),
        morningCard(10, morningTask(8, [{ ask: 4, preview: null, waiting_s: 300 }, { ask: 5, preview: "S:/b.md", waiting_s: 60 }])),
        morningCard(11, morningTask(9, [])),
        morningCard(12, { ...morningTask(10, []), status: "working" }),
      ],
    },
  ],
  lanes: [{ key: "project:demo", title: "demo", epic: null }],
  epics: [],
  waiting: [],
  unlinked: [],
};
sandbox.window.headworkCanWrite = () => false;
probe.setBoard(morningBoard);
probe.render();
const chipsOf = (root) => {
  const out = [];
  root.walk((node) => {
    if (node.className.startsWith("chip ")) {
      out.push(node.textContent);
    }
  });
  return out.filter((text) => /^(morning|review waiting|preview)/.test(text));
};
const stripNode = find((node) => node.className === "kb-strip")[0];
results.morningStrip = chipsOf(stripNode);
results.morningStripCards = find((node) => node.className === "kb-strip")[0].children[1].children.length;
const columnCards = find((node) => node.className.startsWith("kb-card") && !stripNode.children[1].children.includes(node));
results.morningColumn = columnCards.map((node) => chipsOf(node));

(async () => {
  const calls = [];
  sandbox.window.headworkCanWrite = () => false;
  probe.setBoard(staged);
  probe.render();
  results.headings = heading();
  results.readOnlyButtons = labels();
  results.analyzedChips = find((node) => node.className.startsWith("chip")).map((node) => node.textContent).filter((text) => text.includes("analyzed"));
  results.readyChip = find((node) => node.className === "chip status-review").map((node) => node.textContent);

  sandbox.window.headworkCanWrite = () => true;
  sandbox.window.confirm = () => true;
  sandbox.window.headworkWrite = async (path, body) => {
    calls.push([path, body]);
    return { status: 200, body: {} };
  };
  sandbox.fetch = async (url) => {
    if (url.startsWith("/api/kanban")) {
      return { ok: true, json: async () => staged };
    }
    calls.push([url]);
    return { ok: true, json: async () => (url.includes("/20/") ? { ...analysisReply, review: "decision" } : analysisReply) };
  };
  probe.render();
  results.writableButtons = labels();
  const settle = () => new Promise((resolve) => setImmediate(resolve));
  const press = async (text, index) => {
    find((node) => node.className === "kb-act" && node.textContent === text)[index || 0].click();
    await settle();
  };
  const open = async (index) => press("Open the review", index);
  await open(1);
  results.panelFacts = find((node) => node.className === "kb-fact").map((node) => node.children.map((part) => part.textContent).join(""));
  results.panelChildren = texts("kb-child");
  results.panelQuestions = texts("kb-question");
  results.panelButtons = labels();
  sandbox.window.confirm = () => false;
  await press("Start");
  results.callsAfterDeclinedStart = calls.length;
  sandbox.window.confirm = () => true;
  await press("Start");
  await open(1);
  await press("Later");
  await open(1);
  const answer = find((node) => node.className === "kb-answer")[0];
  answer.value = "the second";
  answer.handlers.input();
  await press("Re-analyze");
  await open(0);
  results.decisionPanelButtons = labels();
  await press("Unblock");
  results.blockedButtons = labels();
  await press("Retry");
  await press("Retry", 1);
  await press("Re-analyze");
  await press("Unblock");
  results.calls = calls.slice();
  const decide = (finding, resolution, extra) => ({
    finding, resolution, summary: "finding " + finding, note: null, citation: null, reopen: null, ...extra,
  });
  const ticket = {
    id: 30,
    reviews: [
      {
        id: 5,
        flow: "standard",
        state: "done",
        decided: [
          decide(1, "reviewer-kept", { note: "kept", reopen: { to: "user-dropped" } }),
          decide(2, "cited-accepted", { note: "ok (a.rs:3)", citation: "a.rs:3", reopen: { to: "user-kept" } }),
          decide(3, "user-dropped", { reopen: { refused: "finding 3 is already dropped by the user" } }),
        ],
      },
    ],
  };
  const taskBoard = {
    ...staged,
    columns: [
      { key: "backlog", count: 0, cards: [] },
      { key: "working", count: 1, cards: [morningCard(30, { ...morningTask(11, []), status: "working" })] },
    ],
  };
  let refuse = false;
  sandbox.window.headworkWrite = async (path, body) => {
    calls.push([path, body]);
    return refuse ? { status: 409, body: { error: "no longer allowed" } } : { status: 200, body: [] };
  };
  sandbox.fetch = async (url) => {
    calls.push([url]);
    return { ok: true, json: async () => (url.startsWith("/api/kanban") ? taskBoard : ticket) };
  };
  probe.setBoard(taskBoard);
  probe.render();
  const before = calls.length;
  await press("Review findings");
  results.findingCalls = calls.slice(before);
  const findingMoves = () => find((node) => node.className === "kb-act").map((node) => [node.textContent, Boolean(node.disabled), node.title]);
  results.findingRows = texts("kb-finding").length;
  results.findingMovesWritable = findingMoves();
  results.findingReasons = texts("kb-msg");
  results.findingNotes = texts("kb-note");
  await press("Drop it");
  results.afterDrop = calls.slice(before + 1);
  refuse = true;
  await press("Have it fixed");
  results.refusedNotice = texts("kb-msg failed");
  sandbox.window.headworkCanWrite = () => true;
  refuse = false;
  probe.setBoard(taskBoard);
  probe.render();
  const sent = calls.length;
  const dropIt = find((node) => node.className === "kb-act" && node.textContent === "Drop it")[0];
  dropIt.click();
  dropIt.click();
  await settle();
  results.doubleClickWrites = calls.slice(sent).filter((call) => call[0].startsWith("/api/findings/")).length;
  const doneBoard = {
    ...staged,
    columns: [{ key: "backlog", count: 0, cards: [] }],
    recent: [{ item: stageItem(31, "done", {}), finished: "2026-12-02" }],
    recent_total: 1,
  };
  probe.setBoard(doneBoard);
  probe.render();
  results.doneCardOffersFindings = find((node) => node.className === "kb-act" && node.textContent === "Review findings").length;
  sandbox.window.headworkCanWrite = () => false;
  probe.setBoard(taskBoard);
  probe.render();
  results.findingMovesReadOnly = findingMoves().map((move) => move[1]);
  process.stdout.write(JSON.stringify(results));
})();
