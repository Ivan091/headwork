"use strict";

(function () {
  const RELOAD_MS = 1000;
  const COLUMNS = {
    analyze: "Analyze",
    todo: "To Do",
    in_progress: "In progress",
    needs_you: "Needs you",
    on_hold: "On hold",
    paused: "Paused",
  };
  const needsYou = (card) => Boolean(card.waiting || (card.task && card.task.status === "needs-you"));
  const byId = (id) => document.getElementById(id);
  const root = byId("board");
  const projectSelect = byId("project");
  const searchInput = byId("search");
  const status = byId("status");
  const graphButton = byId("view-graph");
  const boardButton = byId("view-board");
  const historyButton = byId("view-history");
  const backlogButton = byId("view-backlog");
  const machineButton = byId("view-machine");
  const unreadCircle = byId("unread-circle");
  const DEFAULT_CAP = 10;
  const CAP_STEP = 10;
  const caps = {};
  const notices = new Map();
  let groupByEpic = false;
  let showDoneEpics = false;
  let board = null;
  let timer = null;
  let loading = false;
  let again = false;
  let lastLoad = 0;
  let outline = null;
  let outlineOff = false;
  let pressedOutside = false;
  let unreadOpen = false;

  function make(tag, className, text) {
    const element = document.createElement(tag);
    if (className) {
      element.className = className;
    }
    if (text !== undefined) {
      element.textContent = text;
    }
    return element;
  }

  function itemHash() {
    return /^#item=\d+$/.test(location.hash);
  }

  function shown() {
    return document.body.dataset.view === "board";
  }

  function setView(view) {
    document.body.dataset.view = view;
    graphButton.classList.toggle("on", view === "graph");
    boardButton.classList.toggle("on", view === "board");
    historyButton.classList.toggle("on", view === "history");
    backlogButton.classList.toggle("on", view === "backlog");
    machineButton.classList.toggle("on", view === "machine");
    try {
      localStorage.setItem("headwork-view", view);
    } catch (error) {
      status.title = String(error);
    }
    if (view !== "history" && !(view === "board" && itemHash())) {
      history.replaceState(null, "", view === "graph" ? location.pathname + location.search : "#" + view);
    }
    window.dispatchEvent(new Event("resize"));
    if (view === "board") {
      load();
    }
    document.dispatchEvent(new Event("dash-view"));
  }

  function initialView() {
    if (itemHash()) {
      return "board";
    }
    if (location.hash === "#board" || location.hash === "#backlog" || location.hash === "#machine") {
      return location.hash.slice(1);
    }
    if (location.hash.startsWith("#history")) {
      return "history";
    }
    try {
      const saved = localStorage.getItem("headwork-view");
      return (saved === "board" || saved === "backlog" || saved === "machine") && location.hash === "" ? saved : "graph";
    } catch (error) {
      return "graph";
    }
  }

  function short(tokens) {
    if (tokens >= 1e6) {
      return (tokens / 1e6).toFixed(1) + "M";
    }
    if (tokens >= 1e3) {
      return Math.round(tokens / 1e3) + "k";
    }
    return String(tokens);
  }

  function chip(text, className, title) {
    const element = make("span", "chip " + (className || ""), text);
    if (title) {
      element.title = title;
    }
    return element;
  }

  function epicTag(id) {
    return board.epics.find((tag) => tag.id === id);
  }

  function clip(text, limit) {
    return text.length > limit ? text.slice(0, limit - 1).trimEnd() + "…" : text;
  }

  function epicChip(tag) {
    return chip("#" + tag.id + " " + clip(tag.name, 30), "epic-chip epic-c" + tag.color, "epic #" + tag.id + ": " + tag.name);
  }

  function unreadList() {
    return board && Array.isArray(board.unread) ? board.unread : [];
  }

  function unreadAge(createdAt) {
    const then = Date.parse(createdAt);
    if (Number.isNaN(then)) {
      return "";
    }
    const minutes = Math.max(0, Math.floor((Date.now() - then) / 60000));
    if (minutes < 60) {
      return minutes + " min";
    }
    if (minutes < 2880) {
      return Math.floor(minutes / 60) + " h";
    }
    return Math.floor(minutes / 1440) + " d";
  }

  function updateCircle() {
    const count = unreadList().length;
    unreadCircle.hidden = count === 0;
    unreadCircle.textContent = String(count);
    unreadCircle.title = count + " unread " + (count === 1 ? "result" : "results") + ": show them";
  }

  function unreadStrip(text) {
    const entries = unreadList().filter((entry) => !text || ["#" + entry.item, entry.title, entry.project].join(" ").toLowerCase().includes(text));
    if (!unreadList().length) {
      return null;
    }
    const box = make("details", "kb-strip kb-unread");
    box.open = unreadOpen;
    box.addEventListener("toggle", () => {
      unreadOpen = box.open;
    });
    box.append(make("summary", "", "Unread results (" + unreadList().length + ")"));
    const list = make("div", "kb-unread-list");
    entries.forEach((entry) => {
      const row = make("button", "kb-unread-item");
      row.type = "button";
      row.title = "open the ticket";
      row.append(make("span", "unread-dot-mark", "●"), make("span", "kb-id", entry.project + " #" + entry.item), make("span", "kb-unread-title", clip(entry.title, 80)), make("span", "chip", entry.kind), make("span", "kb-unread-age", unreadAge(entry.created_at)));
      row.addEventListener("click", () => {
        window.ticketOpen(entry.item);
        render();
      });
      list.append(row);
    });
    box.append(list);
    return box;
  }

  function matches(card, text) {
    if (!text) {
      return true;
    }
    const haystack = ["#" + card.item.id, card.item.text, card.task ? card.task.name : ""].join(" ").toLowerCase();
    return haystack.includes(text);
  }

  function taskChips(card, chips) {
    const task = card.task;
    const name = make("button", "chip task status-" + task.status.replace(" ", "-"), task.name + " · " + task.status);
    name.type = "button";
    name.title = "open this task";
    name.addEventListener("click", (event) => {
      event.stopPropagation();
      window.dashSelect("task:" + task.id);
    });
    chips.append(name);
    const graph = make("button", "chip link", "graph");
    graph.type = "button";
    graph.title = "show this task in the graph";
    graph.addEventListener("click", (event) => {
      event.stopPropagation();
      setView("graph");
      window.dashSelect("task:" + task.id);
    });
    chips.append(graph);
    chips.append(chip(task.model + " · " + task.effort, "model"));
    if (task.review) {
      chips.append(chip("in review L" + task.review.level + " r" + task.review.round + " · " + task.review.findings + " findings"));
    } else if (task.review_plan) {
      chips.append(chip("review " + task.review_plan + " planned"));
    }
    task.prs.forEach((url) => {
      const number = url.split("/").pop();
      const link = make("a", "chip pr", "PR #" + number);
      link.href = url;
      link.target = "_blank";
      link.rel = "noopener noreferrer";
      link.addEventListener("click", (event) => event.stopPropagation());
      chips.append(link);
      const badge = (task.pr_badges || []).find((entry) => entry.url === url);
      if (badge && badge.checks !== "none") {
        chips.append(chip("checks " + badge.checks, "checks-" + badge.checks));
      }
      if (badge && badge.mergeable === "conflicting") {
        chips.append(chip("conflicts", "checks-failing"));
      }
    });
    if (task.parts) {
      const asking = task.asking_parts.length;
      chips.append(chip(task.parts + " parts" + (asking ? ", " + asking + " need you" : "")));
    }
    if (task.tokens) {
      chips.append(chip(short(task.tokens), "tokens", task.estimate ? "about " + task.estimate : "tokens"));
    }
    if (task.findings) {
      chips.append(chip(task.findings + " findings", "overdue"));
    }
    if (task.waiting_for) {
      chips.append(chip("waiting for " + task.waiting_for));
    }
    if (task.silent) {
      chips.append(chip("silent"));
    }
    if (task.dead_dependency) {
      chips.append(chip("waits on " + task.dead_dependency, "overdue"));
    }
  }

  const TITLE_MAX = 70;
  const BLOCKED_WORDS = {
    depends: "waits for a dependency",
    decision: "waits for your decision",
    event: "waits for an event",
    task_lost: "its task was lost",
    partial: "its task ended partial",
    dep_cancelled: "a dependency was cancelled",
    paused: "paused",
    dep_paused: "waits on a paused item",
  };

  function titleOf(item) {
    return item.title && item.title.trim() !== "" ? item.title : clip(item.text, TITLE_MAX);
  }

  function assigneeOf(card) {
    if (card.task) {
      return card.task.name + " · " + card.task.model;
    }
    return card.item.owner === "user" ? "you" : "";
  }

  function isPaused(item) {
    return item.status === "blocked" && (item.blocked_reason === "paused" || item.blocked_reason === "dep_paused");
  }

  function pauseChips(card) {
    const pause = card.pause;
    const out = [];
    if (!pause) {
      return out;
    }
    if (card.item.blocked_reason === "dep_paused" && pause.waits_on !== null && pause.waits_on !== undefined) {
      out.push(chip("waits on paused #" + pause.waits_on, "paused"));
    } else {
      out.push(chip(pause.since ? "paused since " + pause.since.slice(0, 10) : "paused", "paused", pause.since || ""));
    }
    if (pause.dependents > 0) {
      out.push(chip(pause.dependents + " waiting on it", "paused"));
    }
    return out;
  }

  /** One line per open dependency of a card that waits: `#12 Title - label`; empty for any other chip. */
  function waitsTitle(card) {
    if (!(card.stage_label || "").startsWith("waits for ") || !(card.deps || []).length) {
      return "";
    }
    return card.deps
      .filter((dep) => dep.status !== "done" && dep.status !== "cancelled")
      .map((dep) => "#" + dep.id + " " + clip(dep.title || "", 80) + " - " + (dep.label || dep.status))
      .join("\n");
  }

  function warningOf(card) {
    const item = card.item;
    const task = card.task;
    if (isPaused(item)) {
      return "";
    }
    if (item.status === "blocked" && item.blocked_reason === "depends" && (card.planned || (card.stage_label || "").startsWith("waits for"))) {
      return "";
    }
    if (item.status === "blocked" && item.blocked_reason) {
      return BLOCKED_WORDS[item.blocked_reason] || item.blocked_reason.replace("_", " ");
    }
    if (task && task.dead_dependency) {
      return "waits on " + task.dead_dependency;
    }
    const badges = task && task.pr_badges ? task.pr_badges : [];
    if (badges.some((badge) => badge.checks === "failing")) {
      return "checks failing";
    }
    if (badges.some((badge) => badge.mergeable === "conflicting")) {
      return "pull request conflicts";
    }
    return card.drift ? "no live task" : "";
  }

  function needsYouReason(card) {
    return "this item or its task waits on you";
  }

  function writable() {
    return typeof window.headworkCanWrite === "function" && window.headworkCanWrite();
  }

  function itemPath(id, verb) {
    return "/api/items/" + encodeURIComponent(String(id)) + "/" + verb;
  }

  function say(id, text, failed) {
    notices.set(id, { text: text, failed: failed });
    render();
  }

  async function act(id, verb, body, done) {
    notices.delete(id);
    try {
      const reply = await window.headworkWrite(itemPath(id, verb), body);
      if (reply.status >= 200 && reply.status < 300) {
        say(id, done, false);
        load();
      } else {
        const why = reply.body && reply.body.error ? reply.body.error : "refused (" + reply.status + ")";
        say(id, why, true);
      }
    } catch (error) {
      say(id, error.message, true);
    }
  }

  function actButton(text, title, handler) {
    const element = make("button", "kb-act", text);
    element.type = "button";
    element.title = title;
    element.addEventListener("click", (event) => {
      event.stopPropagation();
      handler();
    });
    return element;
  }

  async function cancelItem(id) {
    if (window.confirm && !window.confirm("Cancel #" + id + "?")) {
      return;
    }
    notices.delete(id);
    try {
      const reply = await window.headworkWrite("/api/items/cancel", { ids: [id] });
      if (reply.status >= 200 && reply.status < 300) {
        say(id, "cancelled", false);
        load();
      } else {
        const why = reply.body && reply.body.error ? reply.body.error : "refused (" + reply.status + ")";
        say(id, why, true);
      }
    } catch (error) {
      say(id, error.message, true);
    }
  }

  const OVER = ["closing", "closed", "dropped", "failed", "merged"];

  const running = new Set();

  function partsNote(task) {
    const parts = task.parts || 0;
    if (parts === 0) {
      return "";
    }
    const asking = (task.asking_parts || []).length ? " (" + task.asking_parts.join(", ") + " waiting on you)" : "";
    return " Its " + (parts === 1 ? "1 part is" : parts + " parts are") + " dropped too" + asking + ".";
  }

  async function taskAct(task, key, verb, body, done) {
    const guard = verb + ":" + task.id;
    if (running.has(guard)) {
      return;
    }
    running.add(guard);
    notices.delete(key);
    try {
      const reply = await window.headworkWrite("/api/tasks/" + encodeURIComponent(String(task.id)) + "/" + verb, body);
      if (reply.status >= 200 && reply.status < 300) {
        const warning = reply.body && reply.body.warning ? " (" + reply.body.warning + ")" : "";
        say(key, done + warning, false);
        load();
      } else {
        const why = reply.body && reply.body.error ? reply.body.error : "refused (" + reply.status + ")";
        say(key, why, true);
      }
    } catch (error) {
      say(key, error.message, true);
    } finally {
      running.delete(guard);
    }
  }

  function cancelTask(task, key) {
    if (window.confirm && !window.confirm("Cancel task " + task.name + "?" + partsNote(task))) {
      return Promise.resolve();
    }
    return taskAct(task, key, "cancel", {}, "task cancelled");
  }

  function forceCloseTask(task, key) {
    const question = "Force close " + task.name + "? It finishes the close; a worktree the remove command refuses is kept on disk.";
    if (window.confirm && !window.confirm(question)) {
      return Promise.resolve();
    }
    return taskAct(task, key, "close", { force: true }, "task closed");
  }

  function appendTaskActions(row, task, key) {
    if (!OVER.includes(task.state)) {
      row.append(actButton("Close", "close " + task.name, () => taskAct(task, key, "close", {}, "task closed")));
      row.append(actButton("Cancel task", "drop " + task.name + " and close it", () => cancelTask(task, key)));
    }
    if (task.state === "dropped") {
      row.append(actButton("Close", "finish the close of " + task.name + " that was dropped", () => taskAct(task, key, "close", {}, "task closed")));
    }
    if (task.state === "closing") {
      row.append(actButton("Force close", "finish the close of " + task.name + " stuck in closing", () => forceCloseTask(task, key)));
    }
  }

  function actionsOf(card) {
    const item = card.item;
    const note = notices.get(item.id);
    const row = make("div", "kb-acts");
    if (writable() && item.status === "blocked" && !card.planned) {
      const reason = item.blocked_reason;
      if (reason === "task_lost" || reason === "partial") {
        row.append(actButton("Retry", "respawn its task from the stored plan", () => act(item.id, "retry", {}, "retry started")));
      }
      if (reason === "task_lost" || reason === "partial") {
        row.append(actButton("Re-analyze", "analyze it again", () => act(item.id, "reanalyze", {}, "analyzing again")));
      }
      if (reason === "paused") {
        row.append(actButton("Resume", "take it off the pause", () => act(item.id, "unblock", {}, "resumed")));
      }
      if (reason === "dep_cancelled") {
        row.append(actButton("Drop dependency", "drop the cancelled dependencies", () => act(item.id, "drop-cancelled-deps", {}, "dependency dropped")));
        row.append(actButton("Cancel", "cancel this item", () => cancelItem(item.id)));
      }
      if (reason === "event") {
        row.append(actButton("Unblock", "put it back where it was", () => act(item.id, "unblock", {}, "unblocked")));
      }
    }
    if (writable() && item.status !== "done" && item.status !== "cancelled" && !(item.status === "blocked" && item.blocked_reason === "dep_cancelled")) {
      row.append(actButton("Cancel item", "cancel this item", () => cancelItem(item.id)));
    }
    if (writable() && card.task && card.task.id) {
      appendTaskActions(row, card.task, item.id);
    }
    if (note) {
      row.append(make("span", "kb-msg" + (note.failed ? " failed" : ""), note.text));
    }
    return row.children.length ? row : null;
  }

  function openItemId() {
    const found = /^#item=(\d+)$/.exec(location.hash);
    return found ? Number(found[1]) : null;
  }

  /** The transitive upstream (what the card waits on) and downstream (what waits on it) of the open ticket's card. */
  function outlineOf(rootId) {
    const cards = new Map();
    board.columns.forEach((column) => column.cards.forEach((card) => cards.set(card.item.id, card)));
    const start = cards.get(rootId);
    if (!start) {
      return null;
    }
    const downstreamOf = new Map();
    cards.forEach((card) =>
      (card.deps || []).forEach((dep) => {
        downstreamOf.set(dep.id, (downstreamOf.get(dep.id) || []).concat(card.item.id));
      }),
    );
    const up = new Set();
    const done = new Set();
    const queue = [rootId];
    while (queue.length) {
      const card = cards.get(queue.pop());
      ((card && card.deps) || []).forEach((dep) => {
        if (cards.has(dep.id)) {
          if (!up.has(dep.id) && dep.id !== rootId) {
            up.add(dep.id);
            queue.push(dep.id);
          }
        } else if (dep.status === "done") {
          done.add(dep.id);
        }
      });
    }
    const down = new Set();
    const pending = [rootId];
    while (pending.length) {
      (downstreamOf.get(pending.pop()) || []).forEach((id) => {
        if (id !== rootId && !down.has(id)) {
          down.add(id);
          pending.push(id);
        }
      });
    }
    return { root: rootId, up, down, done };
  }

  function outlineStrip(sets) {
    const hidden = new Set();
    board.columns.forEach((column) =>
      column.cards.forEach((card) => {
        const id = card.item.id;
        if ((outline.up.has(id) || outline.down.has(id)) && !sets[column.key].shown.has(card)) {
          hidden.add(id);
        }
      }),
    );
    const strip = make("div", "kb-outline-strip");
    strip.append(make("span", "kb-outline-title", "#" + outline.root + ": " + outline.up.size + " up / " + outline.down.size + " down"));
    outline.done.forEach((id) => strip.append(chip("✓ #" + id, "kind-done", "done dependency")));
    if (hidden.size) {
      strip.append(chip(hidden.size + " hidden", "held", "outlined cards hidden by the column cap"));
    }
    return strip;
  }

  function outlineClass(id) {
    if (!outline) {
      return "";
    }
    if (id === outline.root) {
      return " ol-root";
    }
    if (outline.up.has(id)) {
      return " ol-up";
    }
    return outline.down.has(id) ? " ol-down" : " ol-dim";
  }

  function renderCard(card, today) {
    const item = card.item;
    const tag = item.parent ? epicTag(item.parent) : undefined;
    const element = make("div", "kb-card kind-" + item.status + (tag ? " has-epic epic-c" + tag.color : "") + (card.waiting ? " waiting" : "") + (needsYou(card) ? " asks" : "") + (card.held ? " held" : "") + (card.drift ? " drift" : "") + outlineClass(item.id));
    element.tabIndex = 0;
    element.title = tag ? "epic #" + tag.id + ": " + tag.name : "";
    const head = make("div", "kb-head");
    head.append(make("span", "kb-id", item.project ? item.project + " #" + item.id : "#" + item.id));
    const type = item.kind === "epic" ? "epic" : item.task_kind || "";
    if (type) {
      head.append(make("span", "kb-type", type));
    }
    if (item.status === "done") {
      head.append(chip("✓ done" + (item.done_on ? " " + item.done_on : ""), "kind-done"));
    }
    if (item.status === "cancelled") {
      head.append(chip("✕ cancelled", "kind-cancelled"));
    }
    element.append(head, make("div", "kb-text", titleOf(item)));
    if (item.blocked_reason === "paused" && item.blocked_note) {
      element.append(make("div", "kb-pause-note", clip(item.blocked_note, 140)));
    }
    const chips = make("div", "kb-chips");
    if (unreadList().some((entry) => entry.item === item.id)) {
      chips.append(chip("● unread", "unread-dot", "results not read yet"));
    }
    if (isPaused(item)) {
      chips.append(...pauseChips(card));
    }
    if (card.stage_label && !isPaused(item)) {
      chips.append(chip(card.stage_label, "stage", waitsTitle(card)));
    }
    const assignee = assigneeOf(card);
    if (assignee) {
      chips.append(chip(assignee, "assignee" + (item.owner === "user" ? " owner-user" : "")));
    }
    const date = item.due || item.not_before;
    if (date) {
      const label = item.due ? "due " + date : "not before " + date;
      const late = item.due && item.due < today && item.status !== "done";
      chips.append(chip(label, late ? "overdue" : card.held ? "held" : ""));
    }
    const warning = warningOf(card);
    if (warning) {
      chips.append(chip("⚠ " + warning, "warning", warning));
    }
    if (needsYou(card)) {
      chips.append(chip("needs you", "status-needs-you badge", needsYouReason(card)));
    }
    if (chips.children.length) {
      element.append(chips);
    }
    const acts = actionsOf(card);
    if (acts !== null) {
      element.append(acts);
    }
    const open = () => {
      window.ticketOpen(item.id);
      render();
    };
    element.addEventListener("click", open);
    element.addEventListener("keydown", (event) => {
      if (event.key === "Enter" || event.key === " ") {
        event.preventDefault();
        open();
      }
    });
    return element;
  }

  function laneHead(lane) {
    const head = make("h3", lane.epic ? "kb-epic" : "", lane.epic ? clip(lane.title, 70) : lane.title);
    head.title = lane.title;
    if (!lane.epic) {
      return head;
    }
    const epic = lane.epic;
    const tag = epicTag(epic.item.id);
    const box = make("div", "kb-epic-head" + (tag ? " has-epic epic-c" + tag.color : ""));
    box.append(head);
    box.append(chip("epic · " + epic.item.status.replace("_", " "), "status-" + epic.item.status));
    if (epic.item.integration) box.append(chip("integration branch", "integration", "the epic runs on an integration branch"));
    epic.counts.forEach((entry) => box.append(chip(entry.count + " " + entry.status.replace("_", " "), "status-" + entry.status)));
    if (epic.counts.some((entry) => entry.status === "done" || entry.status === "cancelled")) {
      const link = make("button", "chip link", "finished in History");
      link.type = "button";
      link.title = "the done and cancelled children of this epic";
      link.addEventListener("click", () => showHistory({ epic: String(epic.item.id) }));
      box.append(link);
    }
    if (epic.tokens) {
      box.append(chip(short(epic.tokens), "tokens", "tokens its children's tasks spent"));
    }
    return box;
  }

  function unlinkedCard(task) {
    const element = make("div", "kb-card");
    const title = make("div", "kb-title");
    title.append(make("span", "kb-text", task.name));
    element.append(title);
    const chips = make("div", "kb-chips");
    taskChips({ task: task }, chips);
    element.append(chips);
    const key = "task-" + task.id;
    const row = make("div", "kb-acts");
    if (writable()) {
      appendTaskActions(row, task, key);
    }
    const note = notices.get(key);
    if (note) {
      row.append(make("span", "kb-msg" + (note.failed ? " failed" : ""), note.text));
    }
    if (row.children.length) {
      element.append(row);
    }
    return element;
  }

  function showHistory(filters) {
    document.dispatchEvent(new CustomEvent("dash-open-history", { detail: filters }));
  }

  function finishedStrip(text) {
    const recent = (board.recent || []).filter((entry) => matches(entry, text));
    const box = make("details", "kb-strip kb-finished");
    const total = board.recent_total || recent.length;
    box.append(make("summary", "", "Finished in the last 2 days (" + total + ")"));
    const row = make("div", "kb-strip-cards");
    recent.forEach((entry) => {
      const card = renderCard({ item: entry.item }, board.today);
      card.append(make("div", "kb-note", "finished " + entry.finished));
      row.append(card);
    });
    if (board.recent_error) {
      row.append(make("span", "note", "cannot read the finished items: " + board.recent_error));
    } else if (!recent.length) {
      row.append(make("span", "note", "nothing finished lately"));
    }
    const all = make("button", "chip link", "all in History");
    all.type = "button";
    all.addEventListener("click", () => showHistory({}));
    row.append(all);
    box.append(row);
    return box;
  }

  function ordered(column) {
    return column.cards
      .slice()
      .sort((a, b) => Number(needsYou(b)) - Number(needsYou(a)) || Number(a.held) - Number(b.held) || b.item.id - a.item.id);
  }

  function visibleSets(text) {
    const sets = {};
    for (const column of board.columns) {
      const cap = caps[column.key] || DEFAULT_CAP;
      const all = ordered(column).filter((card) => matches(card, text));
      sets[column.key] = { shown: new Set(all.slice(0, cap)), total: all.length, hidden: Math.max(0, all.length - cap) };
    }
    return sets;
  }

  function laneField() {
    return groupByEpic ? "lane" : "project_lane";
  }

  function columnBody(column, lane, shown) {
    const body = make("div", "kb-col");
    const mine = (card) => card[laneField()] === lane && shown.has(card);
    ordered(column).filter(mine).forEach((card) => body.append(renderCard(card, board.today)));
    return body;
  }

  /** The epics with a card on the board (the epic itself or one of its items); an epic still all in the backlog has none. */
  function epicsOnBoard() {
    const ids = new Set();
    board.columns.forEach((column) =>
      column.cards.forEach((card) => {
        ids.add(card.item.id);
        if (card.lane && card.lane.startsWith("epic:")) {
          ids.add(Number(card.lane.slice(5)));
        }
      }),
    );
    return ids;
  }

  /** Whether the toolbar and the lanes show an epic: a done one only with "show done epics", any other only on the board. */
  function epicShown(id, done, onBoard) {
    return done ? showDoneEpics : onBoard.has(id);
  }

  function lanes() {
    if (!groupByEpic) {
      return board.lanes.filter((lane) => !lane.epic);
    }
    const used = new Set();
    board.columns.forEach((column) => ordered(column).forEach((card) => used.add(card.lane)));
    const onBoard = epicsOnBoard();
    return board.lanes.filter((lane) =>
      lane.epic ? epicShown(lane.epic.item.id, lane.epic.item.status === "done", onBoard) : used.has(lane.key),
    );
  }

  const CONTROL_SELECTOR = ".kb-card, .kb-toolbar, .kb-cap, .kb-strip, button, a, input, select, label, summary";

  function onBlankBoard(target) {
    return Boolean(target) && typeof target.closest === "function" && target.closest(CONTROL_SELECTOR) === null;
  }

  function setOutlineOff(value) {
    if (outlineOff !== value) {
      outlineOff = value;
      render();
    }
  }

  function toolbar() {
    const bar = make("div", "kb-toolbar");
    const label = make("label", "kb-switch");
    const box = make("input");
    box.type = "checkbox";
    box.checked = groupByEpic;
    box.addEventListener("change", () => {
      groupByEpic = box.checked;
      render();
    });
    label.append(box, make("span", "", " group by epic"));
    bar.append(label);
    if (board.epics.some((tag) => tag.done)) {
      const doneLabel = make("label", "kb-switch");
      const doneBox = make("input");
      doneBox.type = "checkbox";
      doneBox.checked = showDoneEpics;
      doneBox.addEventListener("change", () => {
        showDoneEpics = doneBox.checked;
        render();
      });
      doneLabel.append(doneBox, make("span", "", " show done epics"));
      bar.append(doneLabel);
    }
    const legend = make("span", "kb-legend");
    const onBoard = epicsOnBoard();
    board.epics.filter((tag) => epicShown(tag.id, tag.done, onBoard)).forEach((tag) => legend.append(epicChip(tag)));
    bar.append(legend);
    return bar;
  }

  function capButton(text, onClick) {
    const button = make("button", "kb-cap-btn", text);
    button.type = "button";
    button.addEventListener("click", () => {
      onClick();
      render();
    });
    return button;
  }

  function capCell(column, set) {
    const cell = make("div", "kb-cap");
    const cap = caps[column.key] || DEFAULT_CAP;
    if (set.hidden > 0) {
      cell.append(
        capButton("show " + Math.min(CAP_STEP, set.hidden) + " more", () => {
          caps[column.key] = cap + CAP_STEP;
        }),
        capButton("show all", () => {
          caps[column.key] = Number.MAX_SAFE_INTEGER;
        }),
      );
    } else if (set.total > DEFAULT_CAP && caps[column.key] > DEFAULT_CAP) {
      cell.append(
        capButton("show " + DEFAULT_CAP, () => {
          delete caps[column.key];
        }),
      );
    }
    return cell;
  }

  let limitEdit = null;

  function limitButton(column, limited) {
    const button = make("button", "kb-limit-btn", limited ? "edit" : "limit");
    button.type = "button";
    button.title = limited ? "Change or clear the WIP limit" : "Set a WIP limit";
    button.addEventListener("click", (event) => {
      event.stopPropagation();
      limitEdit = { column: column.key, value: typeof column.limit === "number" ? String(column.limit) : "", error: "" };
      render();
    });
    return button;
  }

  async function saveLimit(column, text) {
    const trimmed = text.trim();
    if (trimmed !== "" && (!/^[0-9]+$/.test(trimmed) || Number(trimmed) < 1)) {
      limitEdit.error = "a whole number of 1 or more, or empty to clear";
      render();
      return;
    }
    try {
      const reply = await window.headworkWrite("/api/limit", { column: column.key, max: trimmed === "" ? null : Number(trimmed) });
      if (reply.status >= 200 && reply.status < 300) {
        limitEdit = null;
        render();
        load();
      } else {
        limitEdit.error = reply.body && reply.body.error ? reply.body.error : "refused (" + reply.status + ")";
        render();
      }
    } catch (error) {
      limitEdit.error = error.message;
      render();
    }
  }

  function limitEditor(column) {
    const box = make("span", "kb-limit-edit");
    const input = make("input", "kb-limit-input");
    input.type = "number";
    input.min = "1";
    input.step = "1";
    input.value = limitEdit.value;
    input.title = limitEdit.error || "Enter saves, empty clears, Escape cancels";
    if (limitEdit.error) {
      input.className += " bad";
    }
    input.addEventListener("input", () => {
      limitEdit.value = input.value;
    });
    input.addEventListener("keydown", (event) => {
      if (event.key === "Enter") {
        saveLimit(column, input.value);
      } else if (event.key === "Escape") {
        limitEdit = null;
        render();
      }
    });
    box.append(input);
    if (typeof column.limit === "number") {
      const clear = make("button", "kb-limit-btn", "clear");
      clear.type = "button";
      clear.title = "Remove the WIP limit";
      clear.addEventListener("click", (event) => {
        event.stopPropagation();
        saveLimit(column, "");
      });
      box.append(clear);
    }
    if (typeof input.focus === "function") {
      setTimeout(() => input.focus(), 0);
    }
    return box;
  }

  function render() {
    if (!board) {
      return;
    }
    updateCircle();
    const text = searchInput.value.trim().toLowerCase();
    const sets = visibleSets(text);
    root.replaceChildren();
    const openId = openItemId();
    outline = openId === null || outlineOff ? null : outlineOf(openId);
    root.append(toolbar());
    if (outline) {
      root.append(outlineStrip(sets));
    }
    const unread = unreadStrip(text);
    if (unread) {
      root.append(unread);
    }
    root.append(finishedStrip(text));
    const heads = make("div", "kb-heads");
    const titles = make("div", "kb-grid");
    const caprow = make("div", "kb-grid");
    for (const column of board.columns) {
      const set = sets[column.key];
      const head = make("div", "kb-head status-" + column.key);
      const notes = [];
      if (set.hidden) {
        notes.push(set.hidden + " hidden");
      }
      const limited = typeof column.limit === "number";
      head.append(make("span", "kb-name", COLUMNS[column.key] + " "));
      if (limitEdit && limitEdit.column === column.key) {
        head.append(limitEditor(column));
      } else {
        head.append(make("span", "kb-count", limited ? column.count + " / " + column.limit : String(column.count)));
        if (writable()) {
          head.append(limitButton(column, limited));
        }
      }
      if (notes.length) {
        head.append(make("span", "kb-count", " · " + notes.join(" · ")));
      }
      if (column.over) {
        head.className += " kb-over";
      }
      head.title =
        COLUMNS[column.key] +
        ": " +
        column.count +
        (limited ? " of " + column.limit : "") +
        (column.over ? " (over the WIP limit)" : "") +
        (notes.length ? " · " + notes.join(" · ") : "");
      titles.append(head);
      caprow.append(capCell(column, set));
    }
    heads.append(titles, caprow);
    root.append(heads);
    for (const lane of lanes()) {
      const section = make("section", "kb-lane");
      section.append(laneHead(lane));
      const grid = make("div", "kb-grid");
      board.columns.forEach((column) => grid.append(columnBody(column, lane.key, sets[column.key].shown)));
      section.append(grid);
      root.append(section);
    }
    const loose = board.unlinked.filter((task) => !text || task.name.toLowerCase().includes(text));
    if (loose.length) {
      const section = make("details", "kb-strip kb-unlinked");
      section.append(make("summary", "", "Tasks without an item (" + loose.length + ")"));
      const row = make("div", "kb-strip-cards");
      loose.forEach((task) => row.append(unlinkedCard(task)));
      section.append(row);
      root.append(section);
    }
  }

  function url() {
    const project = projectSelect.value;
    return "/api/kanban" + (project ? "?project=" + encodeURIComponent(project) : "");
  }

  async function load() {
    if (limitEdit) {
      schedule();
      return;
    }
    if (loading) {
      again = true;
      return;
    }
    loading = true;
    try {
      const response = await fetch(url(), { cache: "no-store" });
      const body = await response.json();
      if (!response.ok) {
        throw new Error(body.error || response.statusText);
      }
      board = body;
      lastLoad = Date.now();
      if (shown()) {
        render();
      } else {
        updateCircle();
      }
    } catch (error) {
      if (!shown()) {
        return;
      }
      root.replaceChildren(make("p", "note", "cannot read the board: " + error.message));
    } finally {
      loading = false;
      if (again) {
        again = false;
        schedule();
      }
    }
  }

  function schedule() {
    if (timer) {
      return;
    }
    const wait = Math.max(0, RELOAD_MS - (Date.now() - lastLoad));
    timer = setTimeout(() => {
      timer = null;
      load();
    }, wait);
  }

  window.kanbanCardOf = (id) => {
    if (!board) {
      return null;
    }
    for (const column of board.columns) {
      const found = column.cards.find((card) => card.item.id === id);
      if (found) {
        return found;
      }
    }
    return null;
  };

  window.kanbanProbe = {
    setBoard: (value) => {
      board = value;
    },
    render,
  };

  document.addEventListener("dash-change", schedule);
  document.addEventListener("dash-ticket", (event) => {
    if (event.detail && event.detail.open) {
      outlineOff = false;
    }
    render();
  });
  root.addEventListener("pointerdown", (event) => {
    pressedOutside = onBlankBoard(event.target);
  });
  root.addEventListener("click", (event) => {
    const outside = pressedOutside && onBlankBoard(event.target);
    pressedOutside = false;
    if (outside && openItemId() !== null) {
      setOutlineOff(true);
    }
  });
  byId("ticket").addEventListener("pointerdown", () => setOutlineOff(false));
  projectSelect.addEventListener("change", load);
  searchInput.addEventListener("input", render);
  graphButton.addEventListener("click", () => setView("graph"));
  boardButton.addEventListener("click", () => setView("board"));
  historyButton.addEventListener("click", () => setView("history"));
  document.addEventListener("dash-open-history", () => setView("history"));
  backlogButton.addEventListener("click", () => setView("backlog"));
  machineButton.addEventListener("click", () => setView("machine"));
  unreadCircle.addEventListener("click", () => {
    unreadOpen = true;
    setView("board");
    render();
  });
  setView(initialView());
  load();
})();
