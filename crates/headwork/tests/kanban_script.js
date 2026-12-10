"use strict";

const fs = require("fs");
const vm = require("vm");

class Element {
  constructor(tag) {
    this.tag = tag;
    this.children = [];
    this.handlers = {};
    this.parent = null;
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
    nodes.forEach((node) => (node.parent = this));
    this.children.push(...nodes);
  }

  replaceChildren(...nodes) {
    nodes.forEach((node) => (node.parent = this));
    this.children = nodes;
  }

  matches(selector) {
    return selector.split(",").some((part) => {
      const name = part.trim();
      return name.startsWith(".") ? this.className.split(" ").includes(name.slice(1)) : this.tag === name;
    });
  }

  closest(selector) {
    for (let node = this; node; node = node.parent) {
      if (node.matches(selector)) {
        return node;
      }
    }
    return null;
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
const documentListeners = {};
const sandbox = {
  document: {
    getElementById: (id) => (elements[id] = elements[id] || new Element("div")),
    createElement: (tag) => new Element(tag),
    body: { dataset: {} },
    addEventListener: (name, handler) => {
      documentListeners[name] = handler;
    },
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
    { key: "todo", count: 25, cards: backlog },
    { key: "in_progress", count: 0, cards: [] },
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
board.lanes.push({ key: "epic:201", title: "#201 idle", epic: { item: { id: 201, status: "backlog" }, counts: [], tokens: 0 } });
board.epics.push({ id: 201, name: "idle", color: 2, done: false });
probe.setBoard(board);
probe.render();
results.idleEpicHidden = [lanesShown(), legendNames()];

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
const analyzing = [stageCard(11, "in_progress", {}, { analyzer: true, stage_label: "analyzing" })];
const progress = [
  stageCard(12, "in_progress", {}, { stage_label: "working" }),
  stageCard(13, "backlog", {}, { planned: true, stage_label: "go" }),
  stageCard(17, "blocked", { blocked_reason: "depends" }, {
    planned: true,
    stage_label: "waits for 2 (1 working, 1 idea)",
    deps: [
      { id: 6, status: "in_progress", title: "Build the base", label: "working", action: null, skip: null },
      { id: 7, status: "backlog", title: "Sketch it", label: "idea", action: { kind: "analyze" }, skip: null },
      { id: 8, status: "done", title: "Finished one", label: "done", action: null, skip: null },
    ],
  }),
];
const review = [
  stageCard(14, "blocked", { blocked_reason: "decision", blocked_note: "analysis ready: epic" }, { analysis_ready: true }),
  stageCard(20, "blocked", { blocked_reason: "decision", blocked_note: "epic churn" }, {}),
  stageCard(15, "blocked", { blocked_reason: "task_lost" }, {}),
  stageCard(18, "blocked", { blocked_reason: "partial" }, {}),
  stageCard(19, "blocked", { blocked_reason: "dep_cancelled" }, {}),
];
const blocked = [stageCard(16, "blocked", { blocked_reason: "event" }, { stage_label: "waits for an event" })];
const staged = {
  today: "2026-11-28",
  columns: [
    { key: "analyze", count: 1, cards: analyzing },
    { key: "todo", count: 2, cards: progress.filter((card) => card.planned) },
    { key: "in_progress", count: 1, cards: progress.filter((card) => !card.planned) },
    { key: "needs_you", count: 5, cards: review },
    { key: "on_hold", count: 1, cards: blocked },
    { key: "paused", count: 0, cards: [] },
  ],
  lanes: [{ key: "project:demo", title: "demo", epic: null }],
  epics: [],
  waiting: [],
  unlinked: [],
};
const loose = {
  id: 90, name: "loose-task", project: "demo", status: "working", model: "sonnet", effort: "medium", prs: [],
  asking_parts: [], parts: 0, tokens: 0, findings: 0,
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
    {
      key: "in_progress",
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
  return out.filter((text) => /^needs you/.test(text));
};
results.stripAboveBoard = find((node) => node.className === "kb-strip").map((node) => node.children[0].textContent);
results.morningColumn = find((node) => node.className.startsWith("kb-card")).map((node) => chipsOf(node));

(async () => {
  const calls = [];
  sandbox.window.headworkCanWrite = () => false;
  probe.setBoard(staged);
  probe.render();
  results.noItemSectionWhenEmpty = find((node) => node.className === "kb-strip kb-unlinked").length;
  probe.setBoard({ ...staged, unlinked: [loose] });
  probe.render();
  results.noItemSection = find((node) => node.className === "kb-strip kb-unlinked").map((node) => [node.tag, node.children[0].textContent, node.open === true]);
  probe.setBoard(staged);
  probe.render();
  results.headings = heading();
  results.readOnlyButtons = labels();
  const chipsOfCard = (id) => {
    const out = [];
    find((node) => node.className.startsWith("kb-card") && node.children[0].children[0].textContent === "#" + id)[0].walk((node) => {
      if (node.className.startsWith("chip ")) {
        out.push(node.textContent);
      }
    });
    return out;
  };
  results.plannedDependencyChips = chipsOfCard(17);
  results.plannedChipTitles = find((node) => node.className === "chip stage" && node.title && node.title.includes("#6")).map((node) => node.title);
  results.cancelledDependencyChips = chipsOfCard(19);
  results.stageLabels = texts("chip stage");
  results.needsYouCards = find((node) => node.className.startsWith("kb-col"))[3].children.length;
  results.analyzedChips = find((node) => node.className.startsWith("chip")).map((node) => node.textContent).filter((text) => text.includes("analyzed"));
  results.readyChip = find((node) => node.className === "chip status-review").map((node) => node.textContent);
  const dietBoard = {
    ...staged,
    columns: [
      {
        key: "needs_you",
        count: 1,
        cards: [
          {
            ...stageCard(40, "blocked", { blocked_reason: "task_lost", project: "demo", due: "2026-01-01", parent: 100, title: "Short title", added: "2026-11-01", notes: ["a note"], owner: "user", task_kind: "code" }, { drift: true }),
            task: { id: 1, name: "worker-a", model: "opus", effort: "high", status: "working", prs: ["https://x/pull/7"], pr_badges: [{ url: "https://x/pull/7", checks: "failing", mergeable: "conflicting" }], parts: 2, asking_parts: [], tokens: 500, findings: 3, morning: [{ ask: 1, preview: "S:/p.md", waiting_s: 60 }], silent: true },
          },
        ],
      },
    ],
  };
  probe.setBoard(dietBoard);
  probe.render();
  const dietCard = find((node) => node.className.startsWith("kb-card"))[0];
  const dietNodes = [];
  dietCard.walk((node) => {
    if (node !== dietCard && node.textContent !== "" && node.children.length === 0) {
      dietNodes.push(node.textContent);
    }
  });
  results.dietCard = dietNodes;
  const pausedBoard = {
    ...staged,
    columns: [
      {
        key: "paused",
        count: 2,
        cards: [
          {
            ...stageCard(50, "blocked", { blocked_reason: "paused", blocked_note: "wait for the release" }, {}),
            pause: { since: "2026-12-03T10:00:00Z", dependents: 2, waits_on: null },
          },
          {
            ...stageCard(51, "blocked", { blocked_reason: "dep_paused", blocked_note: "#50 paused" }, {}),
            pause: { since: "2026-12-03T10:00:00Z", dependents: 0, waits_on: 50 },
          },
        ],
      },
    ],
  };
  probe.setBoard(pausedBoard);
  probe.render();
  results.pausedHeading = heading();
  results.pausedCards = find((node) => node.className.startsWith("kb-card")).map((card) => {
    const out = [];
    card.walk((node) => {
      if (node !== card && node.textContent !== "" && node.children.length === 0) {
        out.push(node.textContent);
      }
    });
    return out;
  });
  results.pausedReadOnlyButtons = labels();
  probe.setBoard(staged);
  probe.render();

  sandbox.window.headworkCanWrite = () => true;
  sandbox.window.headworkWrite = async () => ({ status: 200, body: {} });
  probe.setBoard(pausedBoard);
  probe.render();
  results.pausedButtons = labels();
  sandbox.window.headworkCanWrite = () => false;
  probe.setBoard(staged);
  probe.render();

  sandbox.window.headworkCanWrite = () => true;
  sandbox.window.headworkWrite = async (path, body) => {
    calls.push([path, body]);
    return { status: 200, body: {} };
  };
  sandbox.fetch = async (url) => {
    if (url.startsWith("/api/kanban")) {
      return { ok: true, json: async () => staged };
    }
    calls.push([url]);
    return { ok: true, json: async () => ({}) };
  };
  probe.render();
  results.writableButtons = labels();
  const settle = () => new Promise((resolve) => setImmediate(resolve));
  const press = async (text, index) => {
    find((node) => node.className === "kb-act" && node.textContent === text)[index || 0].click();
    await settle();
  };
  results.cardsHaveNoReviewPanel = find((node) => node.className === "kb-panel" || node.className.startsWith("kb-panel ")).length;
  await press("Unblock");
  results.blockedButtons = labels();
  await press("Retry");
  await press("Retry", 1);
  await press("Re-analyze");
  await press("Unblock");
  await press("Drop dependency");
  sandbox.window.confirm = () => true;
  await press("Cancel");
  probe.setBoard(pausedBoard);
  probe.render();
  await press("Resume");
  probe.setBoard(staged);
  probe.render();
  results.calls = calls.slice();
  const opened = [];
  sandbox.window.ticketOpen = (id) => opened.push(id);
  probe.render();
  find((node) => node.className.startsWith("kb-card"))[0].click();
  results.cardClickOpensTheTicket = opened;
  const unreadEntries = [
    { item: 7, kind: "report", created_at: "2020-01-01T00:00:00Z", title: "Explore it", project: "demo" },
    { item: 8, kind: "plan", created_at: "2020-01-02T00:00:00Z", title: "Plan it", project: "demo" },
  ];
  const unreadBoard = { ...staged, recent: [{ item: stageItem(7, "done", { project: "demo" }), finished: "2026-11-27" }], recent_total: 1, unread: unreadEntries };
  probe.setBoard(unreadBoard);
  probe.render();
  const circle = elements["unread-circle"];
  results.circle = [circle.hidden, circle.textContent];
  const strips = find((node) => node.className === "kb-strip kb-unread");
  results.unreadStrip = strips.map((node) => [node.tag, node.children[0].textContent, node.open === true]);
  const unreadRows = find((node) => node.className === "kb-unread-item");
  results.unreadRows = unreadRows.map((row) => row.children.map((node) => node.textContent).slice(1, 4));
  results.unreadRowsHaveAge = unreadRows.every((row) => /^\d+ d$/.test(row.children[4].textContent));
  const finishedStrip = find((node) => node.className === "kb-strip kb-finished")[0];
  const dots = [];
  finishedStrip.walk((node) => {
    if (node.className.startsWith("chip ") && node.textContent === "● unread") {
      dots.push(node.textContent);
    }
  });
  results.finishedCardDot = dots;
  const openedFromStrip = [];
  sandbox.window.ticketOpen = (id) => openedFromStrip.push(id);
  unreadRows[1].click();
  results.unreadRowOpensTheTicket = openedFromStrip;
  probe.setBoard(staged);
  probe.render();
  results.circleHiddenAtZero = [circle.hidden, find((node) => node.className === "kb-strip kb-unread").length];
  probe.setBoard(unreadBoard);
  probe.render();
  circle.click();
  results.circleOpensTheStrip = [circle.hidden, circle.textContent, find((node) => node.className === "kb-strip kb-unread").map((node) => node.open === true)];
  const taskCalls = [];
  const confirms = [];
  sandbox.window.headworkCanWrite = () => true;
  sandbox.window.headworkWrite = async (path, body) => {
    taskCalls.push([path, body]);
    return path.includes("/91/") ? { status: 409, body: { error: "its pull requests are open" } } : { status: 200, body: { warning: "a worktree stayed" } };
  };
  sandbox.window.confirm = (question) => {
    confirms.push(question);
    return true;
  };
  const taskOf = (id, state, extra) => ({ ...loose, id, name: "task-" + id, state, ...extra });
  probe.setBoard({
    ...staged,
    unlinked: [taskOf(90, "working", { parts: 2, asking_parts: ["task-90-a"] }), taskOf(91, "closing"), taskOf(92, "closed"), taskOf(93, "dropped")],
  });
  probe.render();
  const rowLabels = () => {
    const rows = [];
    find((node) => node.className === "kb-strip kb-unlinked").forEach((strip) => strip.walk((row) => row.className === "kb-acts" && rows.push(row.children.filter((node) => node.className === "kb-act").map((node) => node.textContent))));
    return rows;
  };
  results.taskButtons = rowLabels();
  const settleTasks = () => new Promise((resolve) => setImmediate(resolve));
  const pressTask = async (text, index) => {
    find((node) => node.className === "kb-act" && node.textContent === text)[index || 0].click();
    await settleTasks();
  };
  await pressTask("Close");
  await pressTask("Cancel task");
  await pressTask("Force close");
  await pressTask("Close", 1);
  results.taskCalls = taskCalls.slice();
  results.taskConfirms = confirms.slice();
  results.taskNotices = find((node) => node.className.startsWith("kb-msg")).map((node) => node.textContent).slice(-2);
  sandbox.window.confirm = () => false;
  taskCalls.length = 0;
  await pressTask("Force close");
  await pressTask("Cancel task");
  results.declinedTaskCalls = taskCalls.length;
  sandbox.window.headworkCanWrite = () => false;
  probe.render();
  results.readOnlyTaskButtons = rowLabels();
  const outlinedBoard = {
    ...staged,
    columns: [
      {
        key: "todo",
        count: 3,
        cards: [
          stageCard(200, "backlog", {}),
          stageCard(201, "backlog", {}, { deps: [{ id: 200, status: "backlog" }] }),
          stageCard(202, "backlog", {}, { deps: [{ id: 201, status: "backlog" }] }),
        ],
      },
    ],
  };
  const outlineState = () => ({
    classes: find((node) => node.className.startsWith("kb-card")).map((node) => (node.className.match(/ol-[a-z]+/) || [""])[0]),
    strip: find((node) => node.className === "kb-outline-strip").length,
  });
  const fire = (name, target) => root.handlers[name]({ target });
  const blank = new Element("div");
  root.append(blank);
  const panelPress = () => elements.ticket.handlers.pointerdown({});
  probe.setBoard(outlinedBoard);
  sandbox.location.hash = "#item=201";
  probe.render();
  results.outlineShown = outlineState();
  fire("pointerdown", blank);
  fire("click", blank);
  results.outlineAfterBoardClick = outlineState();
  panelPress();
  results.outlineAfterPanelPress = outlineState();
  const toolbarTarget = find((node) => node.className === "kb-switch")[0];
  fire("pointerdown", toolbarTarget);
  fire("click", toolbarTarget);
  results.outlineAfterToolbarClick = outlineState();
  const cardTarget = find((node) => node.className.startsWith("kb-card"))[0];
  fire("pointerdown", cardTarget);
  fire("click", cardTarget);
  results.outlineAfterCardClick = outlineState();
  documentListeners["dash-ticket"]({ detail: { open: true } });
  fire("click", blank);
  results.outlineAfterClickWithoutPress = outlineState();
  fire("pointerdown", blank);
  fire("click", blank);
  documentListeners["dash-ticket"]({ detail: { open: true } });
  results.outlineAfterTicketOpened = outlineState();
  fire("pointerdown", blank);
  fire("click", blank);
  sandbox.location.hash = "#board";
  documentListeners["dash-ticket"]({ detail: { open: false } });
  results.outlineAfterClose = outlineState();
  sandbox.location.hash = "#item=201";
  documentListeners["dash-ticket"]({ detail: { open: true } });
  results.outlineBackOnReopen = outlineState();
  sandbox.window.ticketOpen = (id) => {
    sandbox.location.hash = "#item=" + id;
    documentListeners["dash-ticket"]({ detail: { open: true } });
  };
  fire("pointerdown", blank);
  fire("click", blank);
  find((node) => node.className.startsWith("kb-card"))[2].click();
  results.outlineMovesToClickedCard = outlineState();
  const limitBoard = {
    ...staged,
    columns: [
      { key: "todo", count: 2, cards: [], limit: null, over: false },
      { key: "in_progress", count: 4, cards: [], limit: 5, over: false },
      { key: "needs_you", count: 6, cards: [], limit: 5, over: true },
    ],
  };
  const headTexts = () => find((node) => node.className.startsWith("kb-head ")).map((node) => node.children.map((child) => child.textContent).join(""));
  const limitButtons = () => find((node) => node.className === "kb-limit-btn");
  const limitCalls = [];
  sandbox.window.headworkCanWrite = () => false;
  probe.setBoard(limitBoard);
  probe.render();
  results.limitHeadsReadOnly = headTexts();
  results.limitHeadClasses = find((node) => node.className.startsWith("kb-head ")).map((node) => node.className);
  results.limitHeadTitles = find((node) => node.className.startsWith("kb-head ")).map((node) => node.title);
  results.limitControlsReadOnly = limitButtons().length;
  sandbox.window.headworkCanWrite = () => true;
  sandbox.window.headworkWrite = async (path, body) => {
    limitCalls.push([path, body]);
    return { status: 200, body: {} };
  };
  probe.render();
  results.limitControlsWritable = limitButtons().map((node) => node.textContent);
  limitButtons()[0].click();
  const inputs = () => find((node) => node.className.startsWith("kb-limit-input"));
  results.limitInputOpened = inputs().length;
  results.limitInputValueEmpty = inputs()[0].value;
  inputs()[0].value = "3";
  inputs()[0].handlers.input();
  probe.render();
  results.limitInputKeepsTypedValue = inputs()[0].value;
  inputs()[0].handlers.keydown({ key: "Enter" });
  await settle();
  results.limitSetCalls = limitCalls.splice(0);
  results.limitInputAfterSave = inputs().length;
  limitButtons()[1].click();
  results.limitEditValue = inputs()[0].value;
  results.limitClearOffered = limitButtons().map((node) => node.textContent);
  inputs()[0].handlers.keydown({ key: "Escape" });
  results.limitInputAfterEscape = inputs().length;
  results.limitCallsAfterEscape = limitCalls.length;
  limitButtons()[1].click();
  limitButtons().filter((node) => node.textContent === "clear")[0].click();
  await settle();
  results.limitClearCalls = limitCalls.splice(0);
  limitButtons()[0].click();
  inputs()[0].value = "0";
  inputs()[0].handlers.input();
  inputs()[0].handlers.keydown({ key: "Enter" });
  await settle();
  results.limitZeroCalls = limitCalls.length;
  results.limitZeroStillEditing = inputs().length;
  inputs()[0].handlers.keydown({ key: "Escape" });
  sandbox.window.headworkCanWrite = () => false;
  sandbox.location.hash = "";
  process.stdout.write(JSON.stringify(results));
})();
