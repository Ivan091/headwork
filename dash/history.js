"use strict";

(function () {
  const PAGE = 50;
  const RELOAD_MS = 1000;
  const FIELDS = ["epic", "outcome", "from", "to", "q"];
  const byId = (id) => document.getElementById(id);
  const root = byId("history");
  const projectSelect = byId("project");
  const filters = { epic: "", outcome: "all", from: "", to: "", q: "" };
  let rows = [];
  let next = null;
  let total = 0;
  let loading = false;
  let again = false;
  let timer = null;
  let lastLoad = 0;
  let failure = "";
  const children = new Map();
  const bar = { form: null, count: null, list: null, more: null };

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
    return document.body.dataset.view === "history";
  }

  function readHash() {
    const hash = location.hash;
    if (!hash.startsWith("#history")) {
      return;
    }
    const params = new URLSearchParams(hash.slice("#history".length).replace(/^&/, ""));
    for (const field of FIELDS) {
      filters[field] = params.get(field) || (field === "outcome" ? "all" : "");
    }
  }

  function writeHash() {
    const params = new URLSearchParams();
    for (const field of FIELDS) {
      if (filters[field] && !(field === "outcome" && filters[field] === "all")) {
        params.set(field, filters[field]);
      }
    }
    const rest = params.toString();
    history.replaceState(null, "", "#history" + (rest ? "&" + rest : ""));
  }

  function query(extra) {
    const params = new URLSearchParams();
    if (projectSelect.value) {
      params.set("project", projectSelect.value);
    }
    for (const field of FIELDS) {
      if (filters[field] && !(field === "outcome" && filters[field] === "all")) {
        params.set(field, filters[field]);
      }
    }
    for (const [key, value] of Object.entries(extra || {})) {
      params.set(key, value);
    }
    return params.toString();
  }

  function chip(text, className, title) {
    const element = make("span", "chip" + (className ? " " + className : ""), text);
    if (title) {
      element.title = title;
    }
    return element;
  }

  function linked(text, target) {
    const pieces = text.split(/(https?:\/\/[^\s)]+)/);
    for (const piece of pieces) {
      if (/^https?:\/\//.test(piece)) {
        const link = make("a", "", piece.replace(/^https?:\/\/github\.com\//, ""));
        link.href = piece;
        link.target = "_blank";
        link.rel = "noopener noreferrer";
        target.append(link);
      } else if (piece) {
        target.append(document.createTextNode(piece));
      }
    }
    return target;
  }

  async function reopen(row, button, note) {
    button.disabled = true;
    note.textContent = "";
    try {
      const answer = await window.headworkWrite("/api/items/" + encodeURIComponent(String(row.item.id)) + "/reopen", {});
      if (answer.status >= 200 && answer.status < 300) {
        note.textContent = "reopened: it is back in the Backlog";
        children.clear();
        schedule(true);
        return;
      }
      note.textContent = "refused: " + ((answer.body && typeof answer.body === "object" && (answer.body.error || answer.body.message)) || answer.status);
    } catch (error) {
      note.textContent = String(error.message || error);
    }
    button.disabled = false;
  }

  function renderRow(row, nested) {
    const item = row.item;
    const element = make("div", "hs-row kind-" + item.status + (nested ? " nested" : ""));
    const title = make("div", "hs-title");
    title.append(make("span", "hs-id", "#" + item.id + " "), make("span", "hs-text", item.text));
    element.append(title);
    const chips = make("div", "hs-chips");
    chips.append(
      item.status === "done" ? chip("✓ done", "kind-done") : chip("✕ cancelled", "kind-cancelled"),
      chip(row.finished, "date", "finished"),
      chip(item.project, "project"),
    );
    if (item.kind === "epic") {
      chips.append(chip("epic", "epic-chip"));
    }
    if (item.parent) {
      chips.append(chip("in epic #" + item.parent));
    }
    if (item.task) {
      chips.append(chip(item.task.name, "task", "the task that worked on it"));
    }
    element.append(chips);
    const note = make("div", "hs-note");
    if (item.done_note) {
      linked(item.done_note, note);
    } else if (item.status === "cancelled") {
      note.textContent = "cancelled without a reason";
    }
    element.append(note);
    const actions = make("div", "hs-actions");
    const result = make("span", "hs-result");
    if (row.children > 0) {
      const open = make("button", "hs-expand", children.has(item.id) ? "hide " + row.children + " children" : "show " + row.children + " children");
      open.type = "button";
      open.addEventListener("click", () => toggleChildren(item.id));
      actions.append(open);
    }
    if (window.headworkCanWrite && window.headworkCanWrite()) {
      const button = make("button", "hs-reopen", "Reopen");
      button.type = "button";
      button.title = "put it back in the Backlog";
      button.addEventListener("click", () => reopen(row, button, result));
      actions.append(button);
    }
    actions.append(result);
    element.append(actions);
    return element;
  }

  async function toggleChildren(id) {
    if (children.has(id)) {
      children.delete(id);
      render();
      return;
    }
    const params = new URLSearchParams({ epic: String(id), limit: "200" });
    try {
      const response = await fetch("/api/history?" + params.toString(), { cache: "no-store" });
      const body = await response.json().catch(() => ({}));
      if (!response.ok) {
        throw new Error(body.error || response.statusText);
      }
      children.set(id, body.items);
    } catch (error) {
      failure = "cannot read the children: " + error.message;
    }
    render();
  }

  function field(label, input) {
    const wrap = make("label", "hs-field");
    wrap.append(make("span", "", label + " "), input);
    return wrap;
  }

  function buildForm() {
    const form = make("div", "hs-form");
    const outcome = make("select");
    for (const [value, label] of [
      ["all", "done and cancelled"],
      ["done", "done"],
      ["cancelled", "cancelled"],
    ]) {
      const option = make("option", "", label);
      option.value = value;
      outcome.append(option);
    }
    outcome.value = filters.outcome;
    outcome.addEventListener("change", () => changed("outcome", outcome.value));
    const epic = make("input");
    epic.type = "number";
    epic.min = "1";
    epic.placeholder = "epic #";
    epic.value = filters.epic;
    epic.addEventListener("change", () => changed("epic", epic.value.trim()));
    const from = make("input");
    from.type = "date";
    from.value = filters.from;
    from.addEventListener("change", () => changed("from", from.value));
    const to = make("input");
    to.type = "date";
    to.value = filters.to;
    to.addEventListener("change", () => changed("to", to.value));
    const text = make("input");
    text.type = "search";
    text.placeholder = "find in id, text, note, task";
    text.value = filters.q;
    let typing = null;
    text.addEventListener("input", () => {
      clearTimeout(typing);
      typing = setTimeout(() => changed("q", text.value.trim()), 300);
    });
    const clear = make("button", "", "clear filters");
    clear.type = "button";
    clear.addEventListener("click", () => {
      for (const name of FIELDS) {
        filters[name] = name === "outcome" ? "all" : "";
      }
      projectSelect.value = "";
      buildAll();
      schedule(true);
    });
    form.append(field("outcome", outcome), field("epic", epic), field("from", from), field("to", to), text, clear);
    return form;
  }

  function changed(name, value) {
    filters[name] = value;
    writeHash();
    schedule(true);
  }

  function buildAll() {
    root.replaceChildren();
    bar.form = buildForm();
    bar.count = make("p", "hs-count");
    bar.list = make("div", "hs-list");
    bar.more = make("button", "hs-more", "load more");
    bar.more.type = "button";
    bar.more.addEventListener("click", () => load(false));
    root.append(bar.form, bar.count, bar.list, bar.more);
    render();
  }

  function render() {
    if (!bar.list) {
      return;
    }
    bar.count.textContent = failure || total + " finished item" + (total === 1 ? "" : "s") + (rows.length < total ? ", " + rows.length + " shown" : "");
    bar.list.replaceChildren();
    for (const row of rows) {
      bar.list.append(renderRow(row, false));
      for (const child of children.get(row.item.id) || []) {
        bar.list.append(renderRow(child, true));
      }
    }
    if (!rows.length && !failure) {
      bar.list.append(make("p", "note", "nothing finished matches these filters"));
    }
    bar.more.hidden = next === null;
  }

  async function load(first) {
    if (!shown()) {
      return;
    }
    if (loading) {
      again = again || first;
      return;
    }
    loading = true;
    failure = "";
    try {
      const params = query(first ? { limit: String(PAGE) } : { limit: String(PAGE), after: next });
      const response = await fetch("/api/history?" + params, { cache: "no-store" });
      const body = await response.json().catch(() => ({}));
      if (!response.ok) {
        throw new Error(body.error || response.statusText);
      }
      rows = first ? body.items : rows.concat(body.items);
      next = body.next;
      total = body.total;
      lastLoad = Date.now();
    } catch (error) {
      failure = "cannot read the history: " + error.message;
    } finally {
      loading = false;
    }
    render();
    if (again) {
      again = false;
      schedule(true);
    }
  }

  function schedule(first) {
    if (!shown() || timer) {
      return;
    }
    const wait = Math.max(0, RELOAD_MS - (Date.now() - lastLoad));
    timer = setTimeout(() => {
      timer = null;
      load(first);
    }, first ? Math.min(wait, 50) : wait);
  }

  function onChange() {
    if (shown() && rows.length <= PAGE) {
      schedule(true);
    }
  }

  function onView() {
    if (!shown()) {
      return;
    }
    readHash();
    writeHash();
    buildAll();
    load(true);
  }

  document.addEventListener("dash-view", onView);
  document.addEventListener("dash-change", onChange);
  document.addEventListener("dash-open-history", (event) => {
    for (const name of FIELDS) {
      filters[name] = name === "outcome" ? "all" : "";
    }
    Object.assign(filters, event.detail || {});
    writeHash();
    buildAll();
    load(true);
  });
  projectSelect.addEventListener("change", () => schedule(true));
  if (shown()) {
    onView();
  }
})();
