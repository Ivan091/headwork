"use strict";

(function () {
  const RELOAD_MS = 1000;
  const TITLE_MAX = 70;
  const ASK_LABEL = { review: "Review", decision: "Decision", question: "Question" };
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
  const TEXT_FILTERS = [
    ["all", "everything"],
    ["ask", "asks"],
    ["review", "reviews"],
    ["task", "recaps and reports"],
  ];
  const FILE_KINDS = new Set(["preview", "render"]);
  const HIDDEN_KINDS = new Set(["decision", "review_summary"]);
  const root = document.getElementById("ticket");
  const answers = new Map();
  const notes = new Map();
  const viewed = new Map();
  const opened = new Set();
  const replacedOpen = new Set();
  const reopening = new Set();
  let state = null;
  let timer = null;
  let loading = false;
  let again = false;
  let lastLoad = 0;
  let away = false;
  let kept = null;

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

  function button(text, title, handler, className) {
    const element = make("button", className || "tk-btn", text);
    element.type = "button";
    if (title) {
      element.title = title;
    }
    element.addEventListener("click", (event) => {
      event.stopPropagation();
      handler();
    });
    return element;
  }

  function writable() {
    return typeof window.headworkCanWrite === "function" && window.headworkCanWrite();
  }

  function clip(text, limit) {
    return text.length > limit ? text.slice(0, limit - 1).trimEnd() + "…" : text;
  }

  function day(stamp) {
    return stamp ? String(stamp).slice(0, 10) : "";
  }

  function moment(stamp) {
    return stamp ? String(stamp).replace("T", " ").slice(5, 16) : "";
  }

  function plural(count, word) {
    return count + " " + word + (count === 1 ? "" : "s");
  }

  function ticketUrl(id) {
    return "/api/items/" + encodeURIComponent(String(id));
  }

  function analysisUrl(id) {
    return ticketUrl(id) + "/analysis";
  }

  function outputUrl(id, output, route) {
    return ticketUrl(id) + "/outputs/" + encodeURIComponent(String(output)) + "/" + route;
  }

  function itemOf(hash) {
    const found = /^#item=(\d{1,15})$/.exec(hash);
    return found ? Number(found[1]) : null;
  }

  function cardOf(id) {
    return typeof window.kanbanCardOf === "function" ? window.kanbanCardOf(id) : null;
  }

  function titleOf(data) {
    return data.title && data.title.trim() !== "" ? data.title : clip(data.text, TITLE_MAX);
  }

  function reviewable(data) {
    return data.status === "blocked" && data.blocked_reason === "decision";
  }

  function mediaKind(path) {
    const lower = String(path || "").toLowerCase();
    if (/\.(png|jpe?g|gif|webp|bmp)$/.test(lower)) {
      return "image";
    }
    return /\.(mp4|webm|mov|m4v)$/.test(lower) ? "video" : "";
  }

  function allOutputs(data) {
    return data.outputs.current.concat(data.outputs.history, data.outputs.children);
  }

  function imageResolver(data) {
    return (source) => {
      const wanted = String(source).replace(/\\/g, "/").toLowerCase();
      const found = allOutputs(data).find((output) => {
        if (!FILE_KINDS.has(output.kind) || !output.path) {
          return false;
        }
        const path = output.path.replace(/\\/g, "/").toLowerCase();
        return path === wanted || path.endsWith("/" + wanted.replace(/^\.\//, ""));
      });
      return found ? outputUrl(found.item_id, found.id, "file") : null;
    };
  }

  function markdown(text, data) {
    return window.headworkMarkdown.render(text, { image: imageResolver(data) });
  }

  function say(text, failed) {
    if (state) {
      state.notice = { text: text, failed: failed };
      render();
    }
  }

  async function act(verb, body, done) {
    const id = state.id;
    state.notice = null;
    try {
      const reply = await window.headworkWrite(ticketUrl(id) + "/" + verb, body);
      if (reply.status >= 200 && reply.status < 300) {
        say(done, false);
        load();
        document.dispatchEvent(new Event("dash-change"));
      } else {
        say(reply.body && reply.body.error ? reply.body.error : "refused (" + reply.status + ")", true);
      }
    } catch (error) {
      say(error.message, true);
    }
  }

  const RESULT_KINDS = new Set(["report", "plan", "decision"]);

  function hasResults(data) {
    return data.status === "done" && allOutputs(data).some((output) => RESULT_KINDS.has(output.kind));
  }

  function isUnread(data) {
    return Number(data.unread || 0) > 0;
  }

  async function markResults(id, verb) {
    try {
      const reply = await window.headworkWrite("/api/items/" + id + "/" + verb, {});
      if (reply.status >= 200 && reply.status < 300) {
        load();
        document.dispatchEvent(new Event("dash-change"));
        return;
      }
      say(reply.body && reply.body.error ? reply.body.error : "refused (" + reply.status + ")", true);
    } catch (error) {
      say(error.message, true);
    }
  }

  async function fetchJson(url) {
    const response = await fetch(url, { cache: "no-store" });
    const body = await response.json();
    if (!response.ok) {
      throw new Error(body.error || response.statusText);
    }
    return body;
  }

  async function load() {
    if (!state || away) {
      return;
    }
    if (loading) {
      again = true;
      return;
    }
    loading = true;
    const id = state.id;
    try {
      const data = await fetchJson(ticketUrl(id));
      let analysis = null;
      let analysisError = null;
      if (reviewable(data)) {
        try {
          analysis = await fetchJson(analysisUrl(id));
        } catch (error) {
          analysisError = "cannot read the analysis: " + error.message;
        }
      }
      if (state && state.id === id) {
        state.data = data;
        state.error = null;
        state.analysis = analysis;
        state.analysisError = analysisError;
        lastLoad = Date.now();
        if (!editing()) {
          render();
        }
      }
    } catch (error) {
      if (state && state.id === id) {
        state.error = "cannot read the ticket: " + error.message;
        render();
      }
    } finally {
      loading = false;
      if (again) {
        again = false;
        schedule();
      }
    }
  }

  const SCROLLERS = [".tk-body", ".tk-main", ".tk-side"];

  function scrollOffsets() {
    const offsets = {};
    SCROLLERS.forEach((selector) => {
      const element = root.querySelector ? root.querySelector(selector) : null;
      if (element) {
        offsets[selector] = element.scrollTop;
      }
    });
    return offsets;
  }

  function restoreOffsets(offsets) {
    SCROLLERS.forEach((selector) => {
      const element = root.querySelector ? root.querySelector(selector) : null;
      if (element && offsets[selector] > 0) {
        element.scrollTop = offsets[selector];
      }
    });
  }

  function hide() {
    if (!state || away) {
      return;
    }
    kept = scrollOffsets();
    away = true;
    if (timer) {
      clearTimeout(timer);
      timer = null;
    }
    root.hidden = true;
    document.body.classList.remove("ticket-open");
  }

  function unhide() {
    if (!state || !away) {
      return;
    }
    away = false;
    root.hidden = false;
    document.body.classList.add("ticket-open");
    try {
      history.replaceState(null, "", "#item=" + state.id);
    } catch (error) {
      root.title = String(error);
    }
    const offsets = kept || {};
    kept = null;
    restoreOffsets(offsets);
    if (typeof requestAnimationFrame === "function") {
      requestAnimationFrame(() => restoreOffsets(offsets));
    }
    load();
  }

  function schedule() {
    if (!state || timer || away) {
      return;
    }
    const wait = Math.max(0, RELOAD_MS - (Date.now() - lastLoad));
    timer = setTimeout(() => {
      timer = null;
      load();
    }, wait);
  }

  function editing() {
    const active = document.activeElement;
    return Boolean(active) && typeof active.className === "string" && active.className.split(" ").includes("tk-input");
  }

  function show(id) {
    if (state && state.id === id) {
      unhide();
      document.dispatchEvent(new CustomEvent("dash-ticket", { detail: { open: true } }));
      return;
    }
    away = false;
    kept = null;
    state = { id: id, data: null, error: null, analysis: null, analysisError: null, tab: "description", filter: "all", notice: null };
    root.hidden = false;
    document.body.classList.add("ticket-open");
    try {
      history.replaceState(null, "", "#item=" + id);
    } catch (error) {
      root.title = String(error);
    }
    render();
    load();
    document.dispatchEvent(new CustomEvent("dash-ticket", { detail: { open: true } }));
  }

  function close(keepHash) {
    if (!state) {
      return;
    }
    state = null;
    away = false;
    kept = null;
    root.hidden = true;
    document.body.classList.remove("ticket-open");
    root.replaceChildren();
    if (!keepHash) {
      history.replaceState(null, "", "#board");
    }
    document.dispatchEvent(new CustomEvent("dash-ticket", { detail: { open: false } }));
  }

  function field(list, name, value) {
    if (value === undefined || value === null || value === "" || (value.length === 0 && typeof value !== "string")) {
      return;
    }
    list.append(make("dt", "", name));
    const cell = make("dd");
    if (typeof value === "string") {
      cell.textContent = value;
    } else if (Array.isArray(value)) {
      value.forEach((part) => cell.append(part));
    } else {
      cell.append(value);
    }
    list.append(cell);
  }

  function itemLink(ref) {
    const link = make("button", "tk-link", "#" + ref.id);
    link.type = "button";
    link.title = clip(ref.text || "", 120) + (ref.status ? " · " + ref.status.replace("_", " ") : "");
    link.addEventListener("click", () => show(ref.id));
    return link;
  }

  function refLine(ref) {
    const row = make("div", "tk-ref");
    row.append(itemLink(ref), make("span", "", " " + clip(ref.text || "", 90)), make("span", "tk-dim", " · " + depWord(ref)));
    return row;
  }

  /** The state of a dependency in words: the server's label, else the raw status. */
  function depWord(ref) {
    return ref.label || ref.status.replace("_", " ");
  }

  function actionWord(action) {
    const words = { analyze: "Analyze", start: "Start", approve: "Approve", retry: "Retry", resume: "Resume" };
    return action.kind === "start_epic" ? "Start epic #" + action.epic : words[action.kind] || action.kind;
  }

  function startable(dep) {
    return Boolean(dep.action) && !dep.skip;
  }

  function chosenDeps(data) {
    const off = state.waitsOff || new Set();
    return data.frontier.filter((dep) => startable(dep) && !off.has(dep.id));
  }

  async function startDeps(data) {
    const chosen = chosenDeps(data);
    if (!chosen.length) {
      return;
    }
    const lines = chosen.map((dep) => "#" + dep.id + " " + clip(dep.text || "", 60) + " - " + actionWord(dep.action));
    if (window.confirm && !window.confirm("Start these dependencies of #" + data.id + "?\n" + lines.join("\n"))) {
      return;
    }
    state.notice = null;
    state.waitsResults = null;
    try {
      const reply = await window.headworkWrite(ticketUrl(data.id) + "/start-deps", { ids: chosen.map((dep) => dep.id) });
      state.waitsResults = reply.body && reply.body.results ? reply.body.results : null;
      if (reply.status >= 200 && reply.status < 300) {
        say("dependencies started", false);
        load();
        document.dispatchEvent(new Event("dash-change"));
      } else {
        say(reply.body && reply.body.error ? reply.body.error : "none started (" + reply.status + ")", true);
      }
    } catch (error) {
      say(error.message, true);
    }
  }

  /** The "Waits for" block: the ready frontier with a checkbox per dependency that has an action. Needs the token. */
  function waitsBlock(data) {
    if (!writable() || !data.frontier || !data.frontier.length) {
      return null;
    }
    const box = make("div", "tk-waits");
    box.append(make("div", "tk-waits-title", "Waits for"));
    const off = state.waitsOff || (state.waitsOff = new Set());
    const go = button("", "start the checked dependencies", () => startDeps(data), "tk-btn");
    const count = () => {
      const n = chosenDeps(data).length;
      go.textContent = "Start selected (" + n + ")";
      go.disabled = n === 0;
    };
    data.frontier.forEach((dep) => {
      const row = make("label", "tk-wait");
      const input = make("input");
      input.type = "checkbox";
      input.disabled = !startable(dep);
      input.checked = startable(dep) && !off.has(dep.id);
      input.addEventListener("change", () => {
        if (input.checked) {
          off.delete(dep.id);
        } else {
          off.add(dep.id);
        }
        count();
      });
      row.append(input, make("span", "", " #" + dep.id + " " + clip(dep.text || "", 70)), make("span", "tk-dim", " · " + depWord(dep)));
      if (dep.action) {
        row.append(make("span", "tk-dim", " · " + actionWord(dep.action)));
      }
      if (dep.skip) {
        row.append(make("span", "tk-dim", " (" + dep.skip + ")"));
      }
      box.append(row);
    });
    count();
    box.append(go);
    (state.waitsResults || []).forEach((result) => {
      const text = "#" + result.item + " " + (result.action || "nothing") + ": " + (result.refused ? "refused: " + result.refused : result.note || "started");
      box.append(make("div", "tk-wait-result" + (result.refused ? " failed" : ""), text));
    });
    return box;
  }

  function stageOf(data, card) {
    if (card && card.stage_label) {
      return card.stage_label;
    }
    return data.status.replace("_", " ");
  }

  function statusText(data) {
    if (data.status === "blocked" && (data.blocked_reason === "paused" || data.blocked_reason === "dep_paused")) {
      return BLOCKED_WORDS[data.blocked_reason];
    }
    if (data.status === "blocked" && data.blocked_reason) {
      return "blocked: " + (BLOCKED_WORDS[data.blocked_reason] || data.blocked_reason);
    }
    return data.status.replace("_", " ");
  }

  function assigneeOf(data) {
    if (data.task) {
      const live = data.tasks.find((task) => task.is_live);
      const link = make("button", "tk-link", data.task + (live ? " · " + live.state : ""));
      link.type = "button";
      link.title = "open this task";
      link.addEventListener("click", () => {
        if (live && typeof window.dashSelect === "function") {
          window.dashSelect("task:" + live.task_id);
        }
      });
      return link;
    }
    return data.owner === "user" ? "you" : "";
  }

  function prLine(pr) {
    const row = make("div", "tk-ref");
    const link = make("a", "", "#" + pr.number);
    link.href = pr.url;
    link.target = "_blank";
    link.rel = "noopener noreferrer";
    const bits = [pr.state];
    if (pr.checks_state && pr.checks_state !== "none") {
      bits.push("checks " + pr.checks_state);
    }
    if (pr.mergeable === "conflicting") {
      bits.push("conflicts");
    }
    if (pr.review_state) {
      bits.push(String(pr.review_state).replace("_", " "));
    }
    row.append(link, make("span", "tk-dim", " " + bits.join(" · ")));
    return row;
  }

  function commentLine(comment) {
    const row = make("div", "tk-ref");
    const link = make("a", "", "#" + comment.pr_number);
    link.href = comment.pr_url;
    link.target = "_blank";
    link.rel = "noopener noreferrer";
    const place = comment.path ? " " + comment.path + (comment.line ? ":" + comment.line : "") : "";
    const first = String(comment.body || "").split("\n")[0];
    const text = first.length > 80 ? first.slice(0, 80) + "…" : first;
    row.append(link, make("span", "tk-dim", " " + comment.state + " · " + comment.author + place + " · " + text));
    return row;
  }

  function sidebarOf(data, card) {
    const list = make("dl", "tk-facts");
    const live = data.tasks.find((task) => task.is_live);
    const dates = [];
    if (data.due) {
      dates.push("due " + data.due);
    }
    if (data.not_before) {
      dates.push("not before " + data.not_before);
    }
    if (data.done_on) {
      dates.push("done " + data.done_on);
    }
    const effort = card && card.task ? card.task.effort : "";
    const model = data.model || (live ? live.model : "");
    const tokens = card && card.task && card.task.tokens ? card.task.tokens : 0;
    const review = [];
    if (data.review) {
      review.push("planned " + data.review);
    }
    if (card && card.task && card.task.review) {
      review.push("L" + card.task.review.level + " r" + card.task.review.round);
    }
    field(list, "Project", data.project);
    field(list, "Type", data.kind === "epic" ? "epic" : data.task_kind || "item");
    field(list, "Stage", stageOf(data, card));
    field(list, "Status", statusText(data));
    field(list, "Assignee", assigneeOf(data));
    field(list, "Owner", data.owner === "user" ? "you" : "agent");
    field(list, "Model", model ? model + (effort ? " · " + effort : "") : "");
    field(list, "Review", review.join(" · "));
    field(list, "Allowed commands", (data.allow_ask || []).map((command) => make("div", "", command)));
    field(list, "Epic", data.parent_id ? itemLink({ id: data.parent_id, text: "", status: "" }) : "");
    field(
      list,
      "Depends",
      data.deps.map((dep) => {
        const link = itemLink(dep);
        link.textContent = "#" + dep.id + (dep.status === "done" ? " ✓" : dep.status === "cancelled" ? " ✕" : " " + depWord(dep));
        return link;
      }),
    );
    field(list, "Dates", dates.join(" · "));
    field(list, "Created", data.added || "");
    field(list, "Tokens", tokens ? String(tokens) : "");
    field(list, "Pull requests", data.prs.map(prLine));
    field(list, "PR comments", (data.comments || []).map(commentLine));
    field(
      list,
      "Tasks",
      data.tasks.length ? plural(data.tasks.length, "task") + (live ? " (1 live)" : "") + ": " + data.tasks.map((task) => task.name).join(", ") : "",
    );
    const more = make("details", "tk-more");
    more.append(make("summary", "", "more"));
    const extra = make("dl", "tk-facts");
    field(extra, "Respawns", data.respawns ? String(data.respawns) : "");
    field(extra, "Section", data.section || "");
    field(extra, "Task kind", data.task_kind || "");
    field(extra, "Task id", data.task_id ? String(data.task_id) : "");
    field(extra, "Item id", String(data.id));
    const json = make("a", "", "the JSON");
    json.href = ticketUrl(data.id);
    json.target = "_blank";
    json.rel = "noopener noreferrer";
    field(extra, "Raw", json);
    more.append(extra);
    const box = make("div", "tk-side");
    box.append(list, more);
    return box;
  }

  function actionsOf(data, card) {
    const row = make("div", "tk-acts");
    if (!writable()) {
      return row;
    }
    const planned = Boolean(card && card.planned);
    const reason = data.blocked_reason;
    if (reviewable(data) && state.analysis) {
      if (state.analysis.review === "analysis") {
        row.append(
          button("Start", "start it as the analysis says", () => {
            if (window.confirm(startQuestion(data))) {
              act("start", {}, "started");
            }
          }),
          button("Later", "back to the backlog, analyzed", () => act("later", {}, "back in the backlog")),
        );
      }
      if (state.analysis.review === "decision") {
        row.append(button("Unblock", "put it back where it was", () => act("unblock", {}, "unblocked")));
      }
    } else if (data.status === "blocked" && !planned) {
      if (reason === "task_lost" || reason === "partial") {
        row.append(button("Retry", "respawn its task from the stored plan", () => act("retry", {}, "retry started")));
      }
      if (reason === "paused") {
        row.append(button("Resume", "take it off the pause", () => act("unblock", {}, "resumed")));
      }
      if (reason === "event") {
        row.append(button("Unblock", "put it back where it was", () => act("unblock", {}, "unblocked")));
      }
    }
    if (data.stalled !== null && data.stalled !== undefined && data.status !== "done" && data.status !== "cancelled") {
      row.append(
        button("Start", "the epic's runner skipped it (" + data.stalled + "): start its task from its plan", () => {
          if (window.confirm("Start #" + data.id + "?" + String.fromCharCode(10) + "The epic's runner skipped it: " + data.stalled)) {
            act("start", {}, "started");
          }
        }),
      );
    }
    if (data.status === "backlog" && data.owner !== "user" && data.kind !== "epic" && !data.parent_id) {
      row.append(
        button("Start now", "start its task at once with no analysis, from its flags or the defaults", () => {
          if (window.confirm("Start #" + data.id + " now with no analysis?" + String.fromCharCode(10) + "Its flags come from its plan, else the flag table's defaults.")) {
            act("start-now", {}, "started");
          }
        }),
      );
    }
    if (data.status === "done" || data.status === "cancelled") {
      row.append(button("Reopen", "take it back to the backlog", () => act("reopen", {}, "reopened")));
    }
    if (data.status !== "done" && data.status !== "cancelled") {
      row.append(button("Cancel item", "cancel this item" + ((data.tasks || []).some((task) => task.is_live) ? " and drop its task" : ""), () => cancelItem(data)));
    }
    const working = (data.tasks || []).find((task) => task.is_live);
    if (working) {
      const parts = card && card.task && card.task.id === working.task_id ? card.task : null;
      if (working.state !== "closing") {
        row.append(button("Close", "close " + working.name, () => taskAct(working, "close", {}, "task closed")));
      }
      row.append(button("Cancel task", "drop " + working.name + " and close it", () => cancelTask(working, parts)));
      if (working.state === "closing") {
        row.append(button("Force close", "finish the close of " + working.name + " stuck in closing", () => forceCloseTask(working)));
      }
    }
    (data.tasks || [])
      .filter((task) => task.state === "dropped")
      .forEach((task) => {
        row.append(button("Close", "finish the close of " + task.name + " that was dropped", () => taskAct(task, "close", {}, "task closed")));
      });
    return row;
  }

  async function cancelItem(data) {
    if (window.confirm && !window.confirm("Cancel #" + data.id + "?")) {
      return;
    }
    state.notice = null;
    try {
      const reply = await window.headworkWrite("/api/items/cancel", { ids: [data.id] });
      if (reply.status >= 200 && reply.status < 300) {
        say("cancelled", false);
        load();
        document.dispatchEvent(new Event("dash-change"));
      } else {
        say(reply.body && reply.body.error ? reply.body.error : "refused (" + reply.status + ")", true);
      }
    } catch (error) {
      say(error.message, true);
    }
  }

  const running = new Set();

  function partsNote(task) {
    const count = task ? task.parts || 0 : 0;
    if (count === 0) {
      return "";
    }
    const asking = (task.asking_parts || []).length ? " (" + task.asking_parts.join(", ") + " waiting on you)" : "";
    return " Its " + (count === 1 ? "1 part is" : count + " parts are") + " dropped too" + asking + ".";
  }

  async function taskAct(task, verb, body, done) {
    const guard = verb + ":" + task.task_id;
    if (running.has(guard)) {
      return;
    }
    running.add(guard);
    state.notice = null;
    try {
      const reply = await window.headworkWrite("/api/tasks/" + encodeURIComponent(String(task.task_id)) + "/" + verb, body);
      if (reply.status >= 200 && reply.status < 300) {
        const warning = reply.body && reply.body.warning ? " (" + reply.body.warning + ")" : "";
        say(done + warning, false);
        load();
        document.dispatchEvent(new Event("dash-change"));
      } else {
        say(reply.body && reply.body.error ? reply.body.error : "refused (" + reply.status + ")", true);
      }
    } catch (error) {
      say(error.message, true);
    } finally {
      running.delete(guard);
    }
  }

  function cancelTask(task, parts) {
    if (window.confirm && !window.confirm("Cancel task " + task.name + "?" + partsNote(parts))) {
      return Promise.resolve();
    }
    return taskAct(task, "cancel", {}, "task cancelled");
  }

  function forceCloseTask(task) {
    const question = "Force close " + task.name + "? It finishes the close; a worktree the remove command refuses is kept on disk.";
    if (window.confirm && !window.confirm(question)) {
      return Promise.resolve();
    }
    return taskAct(task, "close", { force: true }, "task closed");
  }

  function startQuestion(data) {
    const plan = state.analysis ? state.analysis.plan : null;
    const parts = ["Start #" + data.id + "?"];
    if (state.analysis && state.analysis.children.length) {
      parts.push(plural(state.analysis.children.length, "child") + " will run");
    }
    if (plan && plan.verdict) {
      parts.push("verdict: " + plan.verdict);
    }
    if (plan && plan.estimate) {
      parts.push("estimate: " + plan.estimate);
    }
    return parts.join("\n");
  }

  function headerOf(data, card) {
    const head = make("div", "tk-head");
    const top = make("div", "tk-top");
    top.append(make("span", "tk-key", "#" + data.id));
    const tools = make("span", "tk-tools");
    tools.append(
      button("✕", "close (Esc)", () => close(false), "tk-icon"),
    );
    top.append(tools);
    head.append(top, make("h2", "tk-title", titleOf(data)));
    const line = make("div", "tk-statusline");
    line.append(make("span", "chip status-" + data.status, stageOf(data, card)));
    if (isUnread(data)) {
      const dot = make("span", "chip unread-dot", "● unread");
      dot.title = "results not read yet";
      line.append(dot);
    }
    if (writable() && isUnread(data)) {
      line.append(button("Mark read", "mark the results of this item read", () => markResults(data.id, "read"), "tk-btn"));
    } else if (writable() && hasResults(data)) {
      line.append(button("Mark unread", "mark the results of this item unread", () => markResults(data.id, "unread"), "tk-btn"));
    }
    const acts = actionsOf(data, card);
    if (acts.children.length) {
      line.append(acts);
    }
    head.append(line);
    if (state.notice) {
      head.append(make("div", "tk-msg" + (state.notice.failed ? " failed" : ""), state.notice.text));
    }
    return head;
  }

  function section(title, node) {
    const box = make("section", "tk-section");
    box.append(make("h3", "", title));
    box.append(node);
    return box;
  }

  function textBlock(title, text, data) {
    if (!text || String(text).trim() === "") {
      return null;
    }
    return section(title, markdown(text, data));
  }

  function fileRow(id, file) {
    const row = make("div", "kb-file");
    const url = outputUrl(id, file.output, "file");
    row.append(make("b", "", file.kind + " " + file.title + " "));
    if (file.missing) {
      row.append(make("span", "tk-msg failed", "missing: " + file.path));
    } else if (file.media_type && file.media_type.startsWith("image/")) {
      const image = make("img", "tk-thumb");
      image.src = url;
      image.alt = file.title;
      image.loading = "lazy";
      row.append(image);
    } else if (file.media_type && file.media_type.startsWith("video/")) {
      const video = make("video", "tk-thumb");
      video.src = url;
      video.controls = true;
      video.preload = "metadata";
      row.append(video);
    } else {
      row.append(make("span", "", file.path));
    }
    return row;
  }

  function analysisOf(data) {
    const box = make("div", "tk-analysis");
    if (state.analysisError) {
      box.append(make("div", "tk-msg failed", state.analysisError));
      return box;
    }
    const review = state.analysis;
    if (!review) {
      box.append(make("div", "tk-dim", "reading the analysis…"));
      return box;
    }
    const plan = review.plan;
    const fact = (name, text) => {
      if (text) {
        const row = make("div", "tk-fact");
        row.append(make("b", "", name + " "), make("span", "", text));
        box.append(row);
      }
    };
    fact("Verdict", plan ? plan.verdict : "");
    fact("Estimate", plan ? plan.estimate : "");
    fact("Summary", plan ? plan.summary : "");
    if (!plan) {
      box.append(make("div", "tk-dim", "no plan file to read"));
    }
    if (review.brief) {
      box.append(section("Brief", markdown(review.brief, data)));
    }
    (review.files || []).forEach((file) => box.append(fileRow(data.id, file)));
    if (review.children.length) {
      const list = make("div");
      review.children.forEach((child, index) => {
        const bits = [index + 1 + ".", "#" + child.item.id, child.item.text];
        const tags = [child.task_kind, child.model, child.review ? "review " + child.review : null].filter(Boolean);
        if (tags.length) {
          bits.push("· " + tags.join(" "));
        }
        if (child.item.deps && child.item.deps.length) {
          bits.push("· after " + child.item.deps.map((dep) => "#" + dep).join(", "));
        }
        list.append(make("div", "tk-ref", bits.join(" ")));
      });
      box.append(section("Children", list));
    }
    const grilled = plan && plan.answers ? plan.answers : [];
    if (grilled.length) {
      const list = make("div");
      grilled.forEach((answer, index) => list.append(make("div", "tk-ref", index + 1 + ". " + answer)));
      box.append(section("Answers", list));
    }
    const typed = answers.get(data.id) || { list: [], note: "" };
    answers.set(data.id, typed);
    const questions = plan ? plan.questions : [];
    if (questions.length) {
      const list = make("div");
      questions.forEach((question, index) => {
        list.append(make("div", "tk-question", index + 1 + ". " + question));
        if (writable()) {
          const input = make("input", "tk-input");
          input.placeholder = "your answer";
          input.value = typed.list[index] || "";
          input.addEventListener("input", () => {
            typed.list[index] = input.value;
          });
          input.addEventListener("blur", () => render());
          list.append(input);
        }
      });
      box.append(section("Questions", list));
    }
    if (plan) {
      const details = make("details", "tk-plan");
      details.open = opened.has("plan:" + data.id);
      details.addEventListener("toggle", () => {
        if (details.open) {
          opened.add("plan:" + data.id);
        } else {
          opened.delete("plan:" + data.id);
        }
      });
      details.append(make("summary", "", "the plan" + (plan.truncated ? " (cut)" : "")));
      details.append(markdown(plan.text, data));
      box.append(details);
    }
    if (writable()) {
      const note = make("input", "tk-input");
      note.placeholder = "a note for the next analysis (optional)";
      note.value = typed.note || "";
      note.addEventListener("input", () => {
        typed.note = note.value;
      });
      note.addEventListener("blur", () => render());
      box.append(note);
      box.append(
        button("Re-analyze", "analyze again with the note and answers", () => {
          const given = typed.list
            .map((answer, index) => ({ n: index + 1, answer: (answer || "").trim() }))
            .filter((entry) => entry.answer !== "");
          const body = {};
          if ((typed.note || "").trim() !== "") {
            body.note = typed.note.trim();
          }
          if (given.length) {
            body.answers = given;
          }
          act("reanalyze", body, "analyzing again");
        }),
      );
    }
    return box;
  }

  function descriptionTab(data) {
    const box = make("div", "tk-tabbody");
    if (reviewable(data)) {
      box.append(section("Analysis", analysisOf(data)));
    }
    const long = data.text && data.text.trim() !== titleOf(data) ? data.text : "";
    [
      textBlock("Description", long, data),
      textBlock("Brief", reviewable(data) ? "" : data.brief, data),
      textBlock("Notes", data.notes, data),
      textBlock("Blocked", data.blocked_note, data),
      textBlock("Done", data.done_note, data),
    ].forEach((part) => {
      if (part) {
        box.append(part);
      }
    });
    if (!box.children.length) {
      box.append(make("div", "tk-dim", data.text));
    }
    return box;
  }

  function reportsOf(data) {
    return data.outputs.current.filter((output) => !HIDDEN_KINDS.has(output.kind));
  }

  function replacedOf(data) {
    return data.outputs.history.filter((output) => !HIDDEN_KINDS.has(output.kind));
  }

  function childrenOutputs(data) {
    return data.outputs.children.filter((output) => !HIDDEN_KINDS.has(output.kind));
  }

  async function openOutput(output) {
    const key = output.id;
    if (opened.has(key)) {
      opened.delete(key);
      render();
      return;
    }
    opened.add(key);
    render();
    if (FILE_KINDS.has(output.kind) || output.kind === "link") {
      return;
    }
    viewed.set(key, { pending: true });
    const unreadAtOpen = Boolean(state && state.data && isUnread(state.data) && RESULT_KINDS.has(output.kind) && writable());
    const itemId = state ? state.id : null;
    try {
      const response = await fetch(outputUrl(output.item_id, output.id, "view"), { cache: "no-store" });
      const text = await response.text();
      viewed.set(key, {
        ok: response.ok,
        text: text,
        source: response.headers.get("X-Headwork-Source"),
        disk: response.headers.get("X-Headwork-Disk"),
      });
    } catch (error) {
      viewed.set(key, { ok: false, text: error.message });
    }
    render();
    if (unreadAtOpen && state && state.id === itemId && viewed.get(key) && viewed.get(key).ok) {
      await markResults(itemId, "read");
    }
  }

  async function reread(output) {
    state.notice = null;
    try {
      const reply = await window.headworkWrite(outputUrl(output.item_id, output.id, "reread"), {});
      if (reply.status >= 200 && reply.status < 300) {
        opened.delete(output.id);
        viewed.delete(output.id);
        say(reply.body && reply.body.changed ? "stored the file's text again" : "the file holds the stored text", false);
        load();
      } else {
        say(reply.body && reply.body.error ? reply.body.error : "refused (" + reply.status + ")", true);
      }
    } catch (error) {
      say(error.message, true);
    }
  }

  function diskNote(output, seen) {
    if (!output.path || !seen || !seen.disk) {
      return null;
    }
    const wording = {
      changed: "the file changed since this text was stored",
      missing: "the file is gone",
      unreadable: "the file cannot be read now",
      unknown: "the notes folders are unknown, the file was not compared",
      "not-served": "the file is outside what the viewer reads",
    };
    const text = wording[seen.disk];
    if (!text) {
      return null;
    }
    const row = make("div", "tk-msg" + (seen.disk === "changed" ? "" : " failed"), text + " ");
    if (seen.disk === "changed" && writable() && !output.superseded_by) {
      row.append(button("re-read", "store the file's text as the newer version", () => reread(output)));
    }
    return row;
  }

  function viewerOf(output, data) {
    const box = make("div", "tk-viewer");
    if (FILE_KINDS.has(output.kind)) {
      const kind = mediaKind(output.path);
      const url = outputUrl(output.item_id, output.id, "file");
      if (output.missing) {
        box.append(make("div", "tk-msg failed", "missing: " + output.path));
      } else if (kind === "image") {
        const image = make("img", "tk-thumb");
        image.src = url;
        image.alt = output.title;
        image.loading = "lazy";
        box.append(image);
      } else if (kind === "video") {
        const video = make("video", "tk-thumb");
        video.src = url;
        video.controls = true;
        video.preload = "metadata";
        box.append(video);
      } else {
        box.append(make("div", "tk-dim", output.path || ""));
      }
      return box;
    }
    if (output.kind === "link" && output.url) {
      const href = window.headworkMarkdown.safeHref(output.url);
      if (href) {
        const link = make("a", "", output.url);
        link.href = href;
        link.target = "_blank";
        link.rel = "noopener noreferrer";
        box.append(link);
      } else {
        box.append(make("div", "tk-dim", output.url));
      }
      return box;
    }
    const seen = viewed.get(output.id);
    const note = diskNote(output, seen);
    if (note) {
      box.append(note);
    }
    if (output.body && output.body.trim() !== "") {
      box.append(markdown(output.body, data));
    } else if (!seen || seen.pending) {
      box.append(make("div", "tk-dim", "reading…"));
    } else if (seen.ok) {
      box.append(markdown(seen.text, data));
    } else {
      box.append(make("div", "tk-msg failed", seen.text));
    }
    return box;
  }

  function outputRow(output, data, showItem) {
    const row = make("div", "tk-output");
    const head = make("button", "tk-output-head");
    head.type = "button";
    const icon = FILE_KINDS.has(output.kind) ? "🖼" : output.kind === "link" ? "🔗" : "📄";
    head.append(make("span", "", icon + " " + output.title), make("span", "tk-dim", " " + output.kind + " · " + day(output.created_at) + (showItem ? " · #" + output.item_id : "")));
    head.addEventListener("click", () => openOutput(output));
    row.append(head);
    if (output.path) {
      row.append(make("div", "tk-path tk-dim", output.path));
    }
    if (opened.has(output.id)) {
      row.append(viewerOf(output, data));
    }
    const proposal = proposalOf(output);
    if (proposal && writable() && !output.superseded_by) {
      row.append(button("Apply", "apply this proposal through the dashboard's own action", () => applyProposal(output, proposal)));
    }
    return row;
  }

  function proposalOf(output) {
    const meta = output.meta && output.meta.groom;
    if (!meta || typeof meta.action !== "string") {
      return null;
    }
    const ids = (list) => Array.isArray(list) && list.length > 0 && list.every((id) => Number.isInteger(id) && id > 0);
    const item = Number.isInteger(meta.item) && meta.item > 0 ? meta.item : null;
    if (meta.action === "cancel" && ids(meta.ids)) {
      return { path: "/api/items/cancel", body: { ids: meta.ids, reason: meta.reason || null } };
    }
    if (meta.action === "depend" && item && ids(meta.on)) {
      return { path: "/api/items/" + item + "/depend", body: { on: meta.on } };
    }
    if (meta.action === "edit" && item && meta.fields && typeof meta.fields === "object") {
      return { path: "/api/items/" + item + "/edit", body: meta.fields };
    }
    if (meta.action === "order" && item) {
      return { path: "/api/items/order", body: { id: item, before: Number.isInteger(meta.before) ? meta.before : null } };
    }
    return null;
  }

  async function applyProposal(output, proposal) {
    if (window.confirm && !window.confirm("Apply: " + output.title + "?")) {
      return;
    }
    try {
      const reply = await window.headworkWrite(proposal.path, proposal.body);
      if (reply.status >= 200 && reply.status < 300) {
        say("applied: " + output.title, false);
        document.dispatchEvent(new Event("dash-change"));
      } else {
        say(reply.body && reply.body.error ? reply.body.error : "refused (" + reply.status + ")", true);
      }
    } catch (error) {
      say(error.message, true);
    }
  }

  function reportsTab(data) {
    const box = make("div", "tk-tabbody");
    reportsOf(data).forEach((output) => box.append(outputRow(output, data, false)));
    const kids = childrenOutputs(data);
    if (kids.length) {
      const list = make("div");
      kids.forEach((output) => list.append(outputRow(output, data, true)));
      box.append(section("Children's reports", list));
    }
    const replaced = replacedOf(data);
    if (replaced.length) {
      const details = make("details", "tk-replaced");
      details.open = replacedOpen.has(data.id);
      details.addEventListener("toggle", () => {
        if (details.open) {
          replacedOpen.add(data.id);
        } else {
          replacedOpen.delete(data.id);
        }
      });
      details.append(make("summary", "", "replaced (" + replaced.length + ")"));
      replaced.forEach((output) => details.append(outputRow(output, data, false)));
      box.append(details);
    }
    return box;
  }

  function stamped(stamp) {
    const time = Date.parse(stamp);
    return Number.isNaN(time) ? 0 : time;
  }

  function entriesOf(data) {
    const entries = [];
    data.asks.forEach((ask) => {
      entries.push({ kind: "ask", at: ask.answered_at || ask.created_at, ask: ask });
    });
    data.reviews.forEach((review) => {
      entries.push({ kind: "review", at: review.finished_at || review.requested_at, review: review });
    });
    const reports = data.reports.map((report) => ({ report: report, used: false }));
    data.recaps.forEach((recap) => {
      const near = reports.find(
        (entry) => !entry.used && entry.report.task === recap.task && Math.abs(stamped(entry.report.at) - stamped(recap.created_at)) <= 600000,
      );
      if (near) {
        near.used = true;
      }
      entries.push({ kind: "task", at: recap.created_at, recap: recap, report: near ? near.report : null });
    });
    reports
      .filter((entry) => !entry.used)
      .forEach((entry) => entries.push({ kind: "task", at: entry.report.at, recap: null, report: entry.report }));
    return entries.sort((a, b) => stamped(b.at) - stamped(a.at));
  }

  function askEntry(ask) {
    const box = make("div", "tk-entry tk-ask" + (ask.state === "pending" || ask.answer === null ? " waiting" : ""));
    box.append(make("div", "tk-entry-head", "ask · " + (ASK_LABEL[ask.kind] || ask.kind) + (ask.topic ? " · " + ask.topic : "")));
    box.append(make("div", "tk-entry-text", ask.question));
    box.append(make("div", "tk-entry-answer", ask.answer ? "→ " + ask.answer : "waiting for an answer"));
    return box;
  }

  async function reopenFinding(decided) {
    if (reopening.has(decided.finding)) {
      return;
    }
    reopening.add(decided.finding);
    state.notice = null;
    try {
      const reply = await window.headworkWrite("/api/findings/" + encodeURIComponent(String(decided.finding)) + "/reopen", {});
      if (reply.status >= 200 && reply.status < 300) {
        say("finding " + decided.finding + " reopened", false);
        load();
        document.dispatchEvent(new Event("dash-change"));
      } else {
        say(reply.body && reply.body.error ? reply.body.error : "refused (" + reply.status + ")", true);
      }
    } catch (error) {
      say(error.message, true);
    } finally {
      reopening.delete(decided.finding);
    }
  }

  function findingRow(decided) {
    const row = make("div", "tk-finding");
    row.append(make("b", "", "#" + decided.finding + " " + decided.resolution + " "), make("span", "", decided.summary));
    if (decided.citation) {
      row.append(make("div", "tk-dim", "citation " + decided.citation));
    }
    if (decided.note) {
      row.append(make("div", "tk-dim", decided.note));
    }
    const fixed = decided.resolution === "cited-accepted" || decided.resolution === "dispute-accepted";
    const move = button(fixed ? "Have it fixed" : "Drop it", "", () => reopenFinding(decided));
    if (!writable()) {
      move.disabled = true;
      move.title = "read only: open the page with `headwork dash --open`";
    } else if (!decided.reopen || !decided.reopen.to) {
      const why = decided.reopen && decided.reopen.refused ? decided.reopen.refused : "not checked";
      move.disabled = true;
      move.title = why;
      row.append(make("div", "tk-dim", why));
    }
    row.append(move);
    return row;
  }

  function reviewEntry(review) {
    const box = make("div", "tk-entry tk-review");
    const bits = ["review " + review.id, review.flow, "L" + review.level + " r" + review.round, review.outcome || review.state];
    if (review.part) {
      bits.push(review.part);
    }
    box.append(make("div", "tk-entry-head", bits.join(" · ")));
    if (review.summary) {
      box.append(make("div", "tk-entry-text", review.summary));
    }
    const counts = Object.entries(review.findings || {}).map(([word, count]) => count + " " + word);
    if (counts.length) {
      box.append(make("div", "tk-dim", plural(review.findings_total, "finding") + ": " + counts.join(", ")));
    }
    (review.decided || []).forEach((decided) => box.append(findingRow(decided)));
    return box;
  }

  function taskEntry(entry) {
    const box = make("div", "tk-entry tk-task");
    const who = entry.recap ? entry.recap.task : entry.report.task;
    box.append(make("div", "tk-entry-head", (entry.recap ? "recap " + entry.recap.kind : "report") + " · " + who));
    if (entry.report) {
      const bits = [entry.report.status, entry.report.summary].filter(Boolean);
      if (bits.length) {
        box.append(make("div", "tk-entry-text", bits.join(": ")));
      }
      if (entry.report.pr) {
        box.append(make("div", "tk-dim", entry.report.pr));
      }
    }
    if (entry.recap) {
      const details = make("details", "tk-recap");
      details.open = opened.has("recap:" + entry.recap.task + entry.recap.created_at);
      details.addEventListener("toggle", () => {
        const key = "recap:" + entry.recap.task + entry.recap.created_at;
        if (details.open) {
          opened.add(key);
        } else {
          opened.delete(key);
        }
      });
      details.append(make("summary", "", "recap"));
      details.append(markdown(entry.recap.body, state.data));
      box.append(details);
    }
    return box;
  }

  function activityTab(data) {
    const box = make("div", "tk-tabbody");
    const bar = make("div", "tk-filters");
    TEXT_FILTERS.forEach(([key, label]) => {
      const choice = button(label, "", () => {
        state.filter = key;
        render();
      }, "tk-chip" + (state.filter === key ? " on" : ""));
      bar.append(choice);
    });
    box.append(bar);
    entriesOf(data)
      .filter((entry) => state.filter === "all" || entry.kind === state.filter)
      .forEach((entry) => {
        const row = make("div", "tk-row");
        row.append(make("span", "tk-when", moment(entry.at)));
        row.append(entry.kind === "ask" ? askEntry(entry.ask) : entry.kind === "review" ? reviewEntry(entry.review) : taskEntry(entry));
        box.append(row);
      });
    return box;
  }

  function relationsTab(data) {
    const box = make("div", "tk-tabbody");
    [
      ["Children", data.children],
      ["Depends on", data.deps],
      ["Waited on by", data.dependents],
    ].forEach(([title, refs]) => {
      if (refs.length) {
        const list = make("div");
        refs.forEach((ref) => list.append(refLine(ref)));
        box.append(section(title, list));
      }
    });
    return box;
  }

  function tabsOf(data) {
    const reports = reportsOf(data).length + childrenOutputs(data).length + replacedOf(data).length;
    const shownReports = reportsOf(data).length + childrenOutputs(data).length;
    const activity = entriesOf(data).length;
    const relations = data.children.length + data.deps.length + data.dependents.length;
    const tabs = [["description", "Description", descriptionTab]];
    if (reports) {
      tabs.push(["reports", "Reports (" + shownReports + ")", reportsTab]);
    }
    if (activity) {
      tabs.push(["activity", "Activity (" + activity + ")", activityTab]);
    }
    if (relations) {
      tabs.push(["relations", "Children & deps (" + relations + ")", relationsTab]);
    }
    return tabs;
  }

  function render() {
    if (!state) {
      return;
    }
    const offsets = away ? kept || {} : scrollOffsets();
    root.replaceChildren();
    if (state.error) {
      const head = make("div", "tk-head");
      head.append(make("span", "tk-key", "#" + state.id), button("✕", "close (Esc)", () => close(false), "tk-icon"));
      root.append(head, make("div", "tk-msg failed", state.error));
      return;
    }
    const data = state.data;
    if (!data) {
      root.append(make("div", "tk-dim", "reading #" + state.id + "…"));
      return;
    }
    const card = cardOf(data.id);
    const tabs = tabsOf(data);
    if (!tabs.some((tab) => tab[0] === state.tab)) {
      state.tab = "description";
    }
    root.append(headerOf(data, card));
    const body = make("div", "tk-body");
    const main = make("div", "tk-main");
    const bar = make("div", "tk-tabs");
    tabs.forEach(([key, label]) => {
      const tab = button(label, "", () => {
        state.tab = key;
        render();
      }, "tk-tab" + (state.tab === key ? " on" : ""));
      bar.append(tab);
    });
    const waits = waitsBlock(data);
    if (waits) {
      main.append(waits);
    }
    main.append(bar, tabs.find((tab) => tab[0] === state.tab)[2](data));
    body.append(main, sidebarOf(data, card));
    root.append(body);
    if (!away) {
      restoreOffsets(offsets);
    }
  }

  function fromHash() {
    const id = itemOf(location.hash);
    if (id === null) {
      if (state && !away) {
        close(true);
      }
      return;
    }
    show(id);
  }

  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && state && !editing()) {
      close(false);
    }
  });
  document.addEventListener("dash-change", schedule);
  document.addEventListener("dash-view", () => {
    if (!state) {
      return;
    }
    if (document.body.dataset.view !== "board") {
      hide();
    } else {
      unhide();
    }
  });
  window.addEventListener("hashchange", fromHash);
  window.ticketOpen = show;
  window.ticketClose = () => close(false);
  window.ticketProbe = {
    open: (id, data, analysis) => {
      state = { id: id, data: data, error: null, analysis: analysis || null, analysisError: null, tab: "description", filter: "all", notice: null };
      root.hidden = false;
      render();
    },
    select: (tab) => {
      state.tab = tab;
      render();
    },
    close: () => close(true),
    away: () => away,
  };
  fromHash();
})();
