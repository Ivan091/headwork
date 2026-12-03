"use strict";

(function () {
  const RELOAD_MS = 1000;
  const COLUMNS = {
    backlog: "Backlog",
    analyzing: "Analyzing",
    review: "Your review",
    up_next: "Up next",
    working: "Working",
    pr_review: "PR review",
    stuck: "Stuck",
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
  const expanded = new Set();
  const DEFAULT_CAP = 10;
  const CAP_STEP = 10;
  const caps = {};
  const panels = new Map();
  const findingPanels = new Map();
  const reopening = new Set();
  const notices = new Map();
  const planOpen = new Set();
  let groupByEpic = false;
  let showDoneEpics = false;
  let board = null;
  let timer = null;
  let loading = false;
  let again = false;
  let lastLoad = 0;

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

  function shown() {
    return document.body.dataset.view === "board";
  }

  function setView(view) {
    document.body.dataset.view = view;
    graphButton.classList.toggle("on", view === "graph");
    boardButton.classList.toggle("on", view === "board");
    historyButton.classList.toggle("on", view === "history");
    backlogButton.classList.toggle("on", view === "backlog");
    try {
      localStorage.setItem("headwork-view", view);
    } catch (error) {
      status.title = String(error);
    }
    if (view !== "history") {
      history.replaceState(null, "", view === "graph" ? location.pathname + location.search : "#" + view);
    }
    window.dispatchEvent(new Event("resize"));
    if (view === "board") {
      load();
    }
    document.dispatchEvent(new Event("dash-view"));
  }

  function initialView() {
    if (location.hash === "#board" || location.hash === "#backlog") {
      return location.hash.slice(1);
    }
    if (location.hash.startsWith("#history")) {
      return "history";
    }
    try {
      const saved = localStorage.getItem("headwork-view");
      return (saved === "board" || saved === "backlog") && location.hash === "" ? saved : "graph";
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
    (task.morning || []).forEach((review) => {
      const minutes = Math.round(review.waiting_s / 60);
      const waited = minutes >= 60 ? Math.round(minutes / 60) + "h" : minutes + "m";
      chips.append(chip("morning review", "status-review", "a Review ask batched for the morning, waiting " + waited));
      if (review.preview) {
        chips.append(chip("preview " + review.preview, "preview", review.preview));
      }
    });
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

  function editing() {
    const active = document.activeElement;
    return Boolean(active) && typeof active.className === "string" && active.className.split(" ").includes("kb-answer");
  }

  function keepFocusFree(input) {
    input.addEventListener("blur", () => render());
  }

  function writable() {
    return typeof window.headworkCanWrite === "function" && window.headworkCanWrite();
  }

  function reviewable(card) {
    return card.item.status === "blocked" && card.item.blocked_reason === "decision";
  }

  function itemPath(id, verb) {
    return "/api/items/" + encodeURIComponent(String(id)) + "/" + verb;
  }

  function analysisUrl(id) {
    return "/api/items/" + encodeURIComponent(String(id)) + "/analysis";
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
        panels.delete(id);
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
      if (reason === "event") {
        row.append(actButton("Unblock", "put it back where it was", () => act(item.id, "unblock", {}, "unblocked")));
      }
    }
    if (note) {
      row.append(make("span", "kb-msg" + (note.failed ? " failed" : ""), note.text));
    }
    return row.children.length ? row : null;
  }

  function plural(count, word) {
    return count + " " + word + (count === 1 ? "" : "s");
  }

  function startQuestion(card, data) {
    const plan = data.plan;
    const parts = ["Start #" + card.item.id + "?"];
    if (data.children.length) {
      parts.push(plural(data.children.length, "child") + " will run");
    }
    if (plan && plan.verdict) {
      parts.push("verdict: " + plan.verdict);
    }
    if (plan && plan.estimate) {
      parts.push("estimate: " + plan.estimate);
    }
    return parts.join("\n");
  }

  function panelOf(card) {
    const id = card.item.id;
    const box = make("div", "kb-panel");
    box.addEventListener("click", (event) => event.stopPropagation());
    const state = panels.get(id);
    if (!state) {
      box.append(actButton("Open the review", "summary, children, questions and the plan", () => openPanel(id)));
      return box;
    }
    if (state.error) {
      box.append(make("div", "kb-msg failed", state.error));
      return box;
    }
    if (!state.data) {
      box.append(make("div", "note", "reading the analysis…"));
      return box;
    }
    const data = state.data;
    const plan = data.plan;
    const field = (name, text) => {
      if (text) {
        const row = make("div", "kb-fact");
        row.append(make("b", "", name + " "), make("span", "", text));
        box.append(row);
      }
    };
    field("Verdict", plan ? plan.verdict : "");
    field("Estimate", plan ? plan.estimate : "");
    field("Summary", plan ? plan.summary : "");
    if (!plan) {
      box.append(make("div", "note", "no plan file to read"));
    }
    field("Brief", data.brief || "");
    (data.files || []).forEach((file) => {
      const row = make("div", "kb-file");
      const url = "/api/items/" + encodeURIComponent(String(id)) + "/outputs/" + encodeURIComponent(String(file.output)) + "/file";
      row.append(make("b", "", file.kind + " " + file.title + " "));
      if (file.missing) {
        row.append(make("span", "kb-msg failed", "missing: " + file.path));
      } else if (file.media_type && file.media_type.startsWith("image/")) {
        const image = make("img", "kb-thumb");
        image.src = url;
        image.alt = file.title;
        image.loading = "lazy";
        row.append(image);
      } else if (file.media_type && file.media_type.startsWith("video/")) {
        const video = make("video", "kb-thumb");
        video.src = url;
        video.controls = true;
        video.preload = "metadata";
        row.append(video);
      } else {
        row.append(make("span", "", file.path));
      }
      box.append(row);
    });
    if (data.children.length) {
      box.append(make("h5", "", "Children"));
      data.children.forEach((child, index) => {
        const bits = [index + 1 + ".", "#" + child.item.id, child.item.text];
        const tags = [child.task_kind, child.model, child.review ? "review " + child.review : null].filter(Boolean);
        if (tags.length) {
          bits.push("· " + tags.join(" "));
        }
        if (child.item.deps && child.item.deps.length) {
          bits.push("· after " + child.item.deps.map((dep) => "#" + dep).join(", "));
        }
        box.append(make("div", "kb-child", bits.join(" ")));
      });
    }
    const questions = plan ? plan.questions : [];
    if (questions.length) {
      box.append(make("h5", "", "Questions"));
      questions.forEach((question, index) => {
        box.append(make("div", "kb-question", index + 1 + ". " + question));
        if (writable()) {
          const input = make("input", "kb-answer");
          input.placeholder = "your answer";
          input.value = state.answers[index] || "";
          input.addEventListener("input", () => {
            state.answers[index] = input.value;
          });
          keepFocusFree(input);
          box.append(input);
        }
      });
    }
    if (plan) {
      const details = make("details", "kb-plan");
      details.open = planOpen.has(id);
      details.addEventListener("toggle", () => {
        if (details.open) {
          planOpen.add(id);
        } else {
          planOpen.delete(id);
        }
      });
      details.append(make("summary", "", "the plan" + (plan.truncated ? " (cut)" : "")));
      details.append(make("pre", "", plan.text));
      box.append(details);
    }
    if (writable()) {
      const note = make("input", "kb-answer");
      note.placeholder = "a note for the next analysis (optional)";
      note.value = state.note || "";
      note.addEventListener("input", () => {
        state.note = note.value;
      });
      keepFocusFree(note);
      box.append(note);
      const row = make("div", "kb-acts");
      if (data.review === "analysis") {
        row.append(
          actButton("Start", "start it as the analysis says", () => {
            if (window.confirm(startQuestion(card, data))) {
              act(id, "start", {}, "started");
            }
          }),
        );
      }
      if (data.review === "decision") {
        row.append(actButton("Unblock", "put it back where it was", () => act(id, "unblock", {}, "unblocked")));
      }
      row.append(
        actButton("Re-analyze", "analyze again with the note and answers", () => {
          const answers = state.answers
            .map((answer, index) => ({ n: index + 1, answer: (answer || "").trim() }))
            .filter((entry) => entry.answer !== "");
          const body = {};
          if ((state.note || "").trim() !== "") {
            body.note = state.note.trim();
          }
          if (answers.length) {
            body.answers = answers;
          }
          act(id, "reanalyze", body, "analyzing again");
        }),
      );
      if (data.review === "analysis") {
        row.append(actButton("Later", "back to the backlog, analyzed", () => act(id, "later", {}, "back in the backlog")));
      }
      box.append(row);
    }
    return box;
  }

  function ticketUrl(id) {
    return "/api/items/" + encodeURIComponent(String(id));
  }

  function reopenMove(decided) {
    return decided.resolution === "cited-accepted" || decided.resolution === "dispute-accepted" ? "Have it fixed" : "Drop it";
  }

  async function reopenFinding(itemId, decided) {
    const state = findingPanels.get(itemId);
    if (reopening.has(decided.finding)) {
      return;
    }
    reopening.add(decided.finding);
    state.notice = null;
    try {
      const reply = await window.headworkWrite("/api/findings/" + encodeURIComponent(String(decided.finding)) + "/reopen", {});
      if (reply.status >= 200 && reply.status < 300) {
        await openFindings(itemId);
        load();
        return;
      }
      state.notice = reply.body && reply.body.error ? reply.body.error : "refused (" + reply.status + ")";
    } catch (error) {
      state.notice = error.message;
    } finally {
      reopening.delete(decided.finding);
    }
    render();
  }

  function findingRow(itemId, decided) {
    const row = make("div", "kb-finding");
    row.append(make("b", "", "#" + decided.finding + " " + decided.resolution + " "), make("span", "", decided.summary));
    if (decided.citation) {
      row.append(make("div", "kb-note", "citation " + decided.citation));
    }
    if (decided.note) {
      row.append(make("div", "kb-note", decided.note));
    }
    const move = actButton(reopenMove(decided), "", () => reopenFinding(itemId, decided));
    if (!writable()) {
      move.disabled = true;
      move.title = "read only: open the page with `headwork dash --open`";
    } else if (!decided.reopen || !decided.reopen.to) {
      const why = decided.reopen && decided.reopen.refused ? decided.reopen.refused : "not checked";
      move.disabled = true;
      move.title = why;
      row.append(make("div", "kb-msg", why));
    }
    row.append(move);
    return row;
  }

  function findingsOf(card) {
    const id = card.item.id;
    const box = make("div", "kb-panel kb-findings");
    box.addEventListener("click", (event) => event.stopPropagation());
    const state = findingPanels.get(id);
    if (!state) {
      box.append(actButton("Review findings", "the findings the reviews decided, to reopen", () => openFindings(id)));
      return box;
    }
    if (state.error) {
      box.append(make("div", "kb-msg failed", state.error));
      return box;
    }
    if (!state.data) {
      box.append(make("div", "note", "reading the reviews…"));
      return box;
    }
    let any = false;
    state.data.reviews.forEach((review) => {
      if (!review.decided.length) {
        return;
      }
      any = true;
      box.append(make("h5", "", "Review " + review.id + " · " + review.flow + " · " + review.state));
      review.decided.forEach((decided) => box.append(findingRow(id, decided)));
    });
    if (!any) {
      box.append(make("div", "note", "no decided findings"));
    }
    if (state.notice) {
      box.append(make("div", "kb-msg failed", state.notice));
    }
    return box;
  }

  async function openFindings(id) {
    const state = { data: null, error: null, notice: null };
    findingPanels.set(id, state);
    render();
    try {
      const response = await fetch(ticketUrl(id), { cache: "no-store" });
      const body = await response.json();
      if (!response.ok) {
        throw new Error(body.error || response.statusText);
      }
      state.data = body;
    } catch (error) {
      state.error = "cannot read the ticket: " + error.message;
    }
    render();
  }

  async function openPanel(id) {
    const state = { data: null, error: null, answers: [], note: "" };
    panels.set(id, state);
    render();
    try {
      const response = await fetch(analysisUrl(id), { cache: "no-store" });
      const body = await response.json();
      if (!response.ok) {
        throw new Error(body.error || response.statusText);
      }
      state.data = body;
    } catch (error) {
      state.error = "cannot read the analysis: " + error.message;
    }
    render();
  }

  function renderCard(card, today) {
    const item = card.item;
    const tag = item.parent ? epicTag(item.parent) : undefined;
    const element = make("div", "kb-card kind-" + item.status + (tag ? " has-epic epic-c" + tag.color : "") + (card.waiting ? " waiting" : "") + (needsYou(card) ? " asks" : "") + (card.held ? " held" : "") + (card.drift ? " drift" : ""));
    element.tabIndex = 0;
    const title = make("div", "kb-title");
    title.append(make("span", "kb-id", "#" + item.id + " "), make("span", "kb-text", item.text));
    element.append(title);
    const chips = make("div", "kb-chips");
    chips.append(chip(item.owner === "user" ? "you" : "agent", "owner-" + item.owner));
    if (item.parent) {
      chips.append(tag ? epicChip(tag) : chip("in epic #" + item.parent));
    }
    if (card.deps && card.deps.length) {
      const labels = card.deps.map((dep) => "#" + dep.id + " " + dep.status.replace("_", " "));
      const open = card.deps.some((dep) => dep.status !== "done" && dep.status !== "cancelled");
      chips.append(chip("after " + labels.join(", "), open ? "held" : "", open ? "waits for these items" : "every dependency is over"));
    }
    if (item.not_before) {
      chips.append(chip("not before " + item.not_before, item.not_before > today ? "held" : ""));
    }
    if (item.due) {
      chips.append(chip("due " + item.due, item.due < today && item.status !== "done" ? "overdue" : ""));
    }
    if (item.status === "blocked") {
      chips.append(chip("blocked: " + item.blocked_reason, "status-blocked"));
    }
    if (needsYou(card)) {
      chips.append(chip("needs you", "status-needs-you badge", "this item or its task waits on you"));
    }
    if (card.stage_label) {
      chips.append(chip(card.stage_label, "stage-label"));
    }
    if (card.drift) {
      chips.append(chip("no live task", "overdue"));
    }
    if (item.status === "backlog") {
      chips.append(chip(card.analyzed ? "analyzed" : "not analyzed", card.analyzed ? "analyzed" : ""));
    }
    if (card.analysis_ready) {
      chips.append(chip("analysis ready", "status-review"));
    } else if (item.status === "blocked" && item.blocked_reason === "decision") {
      chips.append(chip("decision", "status-review"));
    }
    if (card.task && (card.task.morning || []).length) {
      chips.append(chip("review waiting", "status-review", "the task holds a Review ask batched for the morning"));
    }
    if (item.status === "done") {
      chips.append(chip("✓ done" + (item.done_on ? " " + item.done_on : ""), "kind-done"));
    }
    if (item.status === "cancelled") {
      chips.append(chip("✕ cancelled", "kind-cancelled"));
    }
    if (item.status === "backlog" && item.added) {
      chips.append(chip("added " + item.added));
    }
    if (card.task) {
      taskChips(card, chips);
    } else if (item.task) {
      chips.append(chip(item.task.name + " · " + item.task.state));
    }
    element.append(chips);
    const more = make("div", "kb-more");
    if (item.blocked_note) {
      more.append(make("div", "kb-note", item.blocked_note));
    }
    (item.notes || []).forEach((note) => more.append(make("div", "kb-note", note)));
    if (item.done_note) {
      more.append(make("div", "kb-note", item.done_note));
    }
    if (card.task && card.task.updated_at) {
      more.append(make("div", "kb-note", "task changed " + card.task.updated_at));
    }
    element.append(more);
    const key = String(item.id);
    const acts = actionsOf(card);
    if (acts !== null) {
      element.append(acts);
    }
    if (reviewable(card)) {
      element.append(panelOf(card));
    }
    if (card.task || item.status === "done") {
      element.append(findingsOf(card));
    }
    element.classList.toggle("open", expanded.has(key));
    const flip = () => {
      if (expanded.has(key)) {
        expanded.delete(key);
      } else {
        expanded.add(key);
      }
      element.classList.toggle("open");
    };
    element.addEventListener("click", flip);
    element.addEventListener("keydown", (event) => {
      if (event.key === "Enter" || event.key === " ") {
        event.preventDefault();
        flip();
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

  function strip(text) {
    const ids = new Set(board.waiting);
    const cards = [];
    for (const column of board.columns) {
      for (const card of column.cards) {
        if (ids.has(card.item.id) || (card.task && card.task.status === "needs-you")) {
          if (matches(card, text) && !cards.includes(card)) {
            cards.push(card);
          }
        }
      }
    }
    const box = make("section", "kb-strip");
    box.append(make("h2", "", "Needs you (" + cards.length + ")"));
    const row = make("div", "kb-strip-cards");
    cards.forEach((card) => row.append(renderCard(card, board.today)));
    if (!cards.length) {
      row.append(make("span", "note", "nothing waits on you"));
    }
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

  function lanes() {
    if (!groupByEpic) {
      return board.lanes.filter((lane) => !lane.epic);
    }
    const used = new Set();
    board.columns.forEach((column) => ordered(column).forEach((card) => used.add(card.lane)));
    return board.lanes.filter((lane) => (lane.epic ? showDoneEpics || lane.epic.item.status !== "done" : used.has(lane.key)));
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
    board.epics.filter((tag) => showDoneEpics || !tag.done).forEach((tag) => legend.append(epicChip(tag)));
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

  function render() {
    if (!board) {
      return;
    }
    const text = searchInput.value.trim().toLowerCase();
    const sets = visibleSets(text);
    root.replaceChildren();
    root.append(toolbar());
    root.append(strip(text));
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
      head.append(make("span", "kb-name", COLUMNS[column.key] + " "), make("span", "kb-count", String(column.count)));
      if (notes.length) {
        head.append(make("span", "kb-count", " · " + notes.join(" · ")));
      }
      head.title = COLUMNS[column.key] + ": " + column.count + (notes.length ? " · " + notes.join(" · ") : "");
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
      const section = make("section", "kb-lane");
      section.append(make("h3", "", "No item (" + loose.length + ")"));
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
    if (!shown()) {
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
      if (!editing()) {
        render();
      }
    } catch (error) {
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
    if (!shown() || timer) {
      return;
    }
    const wait = Math.max(0, RELOAD_MS - (Date.now() - lastLoad));
    timer = setTimeout(() => {
      timer = null;
      load();
    }, wait);
  }

  window.kanbanProbe = {
    setBoard: (value) => {
      board = value;
    },
    render,
  };

  document.addEventListener("dash-change", schedule);
  projectSelect.addEventListener("change", load);
  searchInput.addEventListener("input", render);
  graphButton.addEventListener("click", () => setView("graph"));
  boardButton.addEventListener("click", () => setView("board"));
  historyButton.addEventListener("click", () => setView("history"));
  document.addEventListener("dash-open-history", () => setView("history"));
  backlogButton.addEventListener("click", () => setView("backlog"));
  setView(initialView());
})();
