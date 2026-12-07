"use strict";

(function () {
  const RELOAD_MS = 30000;
  const byId = (id) => document.getElementById(id);
  const root = byId("backlog-tab");
  const projectSelect = byId("project");
  const filter = { project: "", owner: "", stage: "", text: "" };
  const selected = new Set();
  const notices = new Map();
  const drawers = new Set();
  let dragging = null;
  const FLAGS = [
    ["kind", "kind", [["", "kind: default"], ["code", "code"], ["explore", "explore"]]],
    ["model", "model", [["", "model: default"], ["opus", "opus"], ["sonnet", "sonnet"], ["haiku", "haiku"]]],
    ["review", "review level", [["", "review: default"], ["0", "review 0"], ["1", "review 1"], ["2", "review 2"], ["3", "review 3"]]],
    ["close", "how it closes", [["", "close: default"], ["auto-when-clean", "auto when clean"], ["silent", "silent"], ["confirm", "confirm"]]],
    ["merge", "who merges", [["", "merge: default"], ["ask", "ask"], ["auto", "auto"]]],
  ];
  const draft = { project: "", text: "", notes: "", kind: "", model: "", review: "", close: "", merge: "" };
  let data = null;
  let timer = null;
  let loading = false;
  let reloadAgain = false;
  let message = null;
  let tonight = null;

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
    return document.body.dataset.view === "backlog";
  }

  function writable() {
    return typeof window.headworkCanWrite === "function" && window.headworkCanWrite();
  }

  function itemPath(id, verb) {
    return "/api/items/" + encodeURIComponent(String(id)) + "/" + verb;
  }

  function idSet(name) {
    return new Set(data && data[name] ? data[name] : []);
  }

  function isIdea(item) {
    const waits = item.status === "blocked" && item.blocked_reason === "depends";
    return (item.status === "backlog" || waits) && !item.parent && !item.groomed;
  }

  function isChildOfIdea(item) {
    return Boolean(item.parent) && (item.status === "backlog" || (item.status === "blocked" && item.blocked_reason === "depends"));
  }

  function childrenOf(epic) {
    if (!data || epic.kind !== "epic") {
      return [];
    }
    return data.items.filter((item) => item.parent === epic.id && isChildOfIdea(item));
  }

  function hay(item) {
    return "#" + item.id + " " + item.text + " " + item.project + " " + (item.section || "");
  }

  function matches(item, analyzed) {
    if (filter.project && item.project !== filter.project) {
      return false;
    }
    if (filter.owner && item.owner !== filter.owner) {
      return false;
    }
    if (filter.stage === "analyzed" && !analyzed.has(item.id)) {
      return false;
    }
    if (filter.stage === "new" && analyzed.has(item.id)) {
      return false;
    }
    const needle = filter.text.trim().toLowerCase();
    return !needle || [item].concat(childrenOf(item)).some((one) => hay(one).toLowerCase().includes(needle));
  }

  function visible() {
    if (!data) {
      return [];
    }
    const analyzed = idSet("analyzed");
    return data.items.filter((item) => isIdea(item) && matches(item, analyzed));
  }

  function outcome(reply) {
    const body = reply.body || {};
    const ok = reply.status >= 200 && reply.status < 300;
    const results = Array.isArray(body.results) ? body.results : [];
    const reasons = results
      .filter((one) => one.refused || one.error)
      .map((one) => "#" + one.item + ": " + (one.refused || one.error));
    if (body.error) {
      reasons.unshift(body.error);
    }
    if (!ok && !reasons.length) {
      reasons.push("refused (" + reply.status + ")");
    }
    if (reasons.length) {
      return { text: reasons.join("; "), failed: !ok || reasons.length >= results.length };
    }
    return { text: body.warning ? "done, but: " + body.warning : "done", failed: false };
  }

  async function post(path, body) {
    try {
      return outcome(await window.headworkWrite(path, body));
    } catch (error) {
      return { text: error.message, failed: true };
    }
  }

  async function finish(ids, result, owner) {
    if (!result.failed) {
      ids.forEach((id) => selected.delete(id));
    }
    if (owner === "item") {
      notices.set(ids[0], result);
    } else {
      message = result;
    }
    await load();
    render();
    return !result.failed;
  }

  function send(path, body, ids, owner) {
    message = null;
    ids.forEach((id) => notices.delete(id));
    return post(path, body).then((result) => finish(ids, result, owner));
  }

  function analyze(ids, owner) {
    return send("/api/items/analyze", { ids }, ids, owner);
  }

  function cancel(ids, owner) {
    const words = ids.length === 1 ? "this idea" : ids.length + " ideas";
    if (window.confirm && !window.confirm("Cancel " + words + "?")) {
      return Promise.resolve(false);
    }
    return send("/api/items/cancel", { ids }, ids, owner);
  }

  function start(id, owner) {
    return send(itemPath(id, "start"), {}, [id], owner);
  }

  async function startAll(ids) {
    message = null;
    const done = [];
    let stopped = null;
    for (const id of ids) {
      const result = await post(itemPath(id, "start"), {});
      if (result.failed) {
        stopped = "#" + id + ": " + result.text;
        break;
      }
      done.push(id);
    }
    const started = done.length ? "started " + done.map((id) => "#" + id).join(", ") : "none started";
    return finish(done, { text: started + (stopped ? "; stopped at " + stopped : ""), failed: stopped !== null }, "bar");
  }

  function groom(id, owner) {
    return send(itemPath(id, "groom"), {}, [id], owner);
  }

  async function groomAll(ids) {
    message = null;
    const done = [];
    let stopped = null;
    for (const id of ids) {
      const result = await post(itemPath(id, "groom"), {});
      if (result.failed) {
        stopped = "#" + id + ": " + result.text;
        break;
      }
      done.push(id);
    }
    const moved = done.length ? "moved to To Do: " + done.map((id) => "#" + id).join(", ") : "none moved";
    return finish(done, { text: moved + (stopped ? "; stopped at " + stopped : ""), failed: stopped !== null }, "bar");
  }

  function startGroom() {
    const project = filter.project || (data && data.items.length ? data.items[0].project : "");
    return send("/api/groom", { project }, [], "bar");
  }

  function nightFlag(ids, on) {
    return send("/api/items/night", { ids, on }, ids, "bar");
  }

  function order(id, before) {
    if (id === before) {
      return Promise.resolve(false);
    }
    return send("/api/items/order", { id, before }, [id], "item");
  }

  function labelled(label, field) {
    const wrap = make("label", "bl-field");
    wrap.append(make("span", "note", label), field);
    return wrap;
  }

  function textField(value, placeholder) {
    const field = document.createElement("input");
    field.type = "text";
    field.value = value || "";
    field.placeholder = placeholder || "";
    return field;
  }

  function dateOrNull(text) {
    const value = text.trim();
    return value === "" ? null : value;
  }

  function drawer(item) {
    const box = make("div", "bl-drawer");
    const text = textField(item.text, "text");
    const project = dropdown("project", item.project, projects().map((name) => [name, name]), () => {});
    const owner = dropdown("owner", item.owner, [["agent", "agent"], ["user", "you"]], () => {});
    const notBefore = textField(item.not_before, "YYYY-MM-DD");
    const due = textField(item.due, "YYYY-MM-DD");
    const note = textField("", "add a note line");
    const allowed = document.createElement("textarea");
    allowed.rows = 2;
    allowed.placeholder = "one user-only command per line";
    allowed.disabled = true;
    let allowedBefore = null;
    fetch("/api/items/" + item.id, { cache: "no-store" })
      .then((response) => (response.ok ? response.json() : null))
      .then((view) => {
        if (view && Array.isArray(view.allow_ask)) {
          allowedBefore = view.allow_ask;
          allowed.value = view.allow_ask.join("\n");
          allowed.disabled = !writable();
        }
      })
      .catch(() => {});
    const fields = make("div", "bl-fields");
    fields.append(
      labelled("text", text),
      labelled("project", project),
      labelled("owner", owner),
      labelled("not before", notBefore),
      labelled("due", due),
      labelled("note", note),
      labelled("allowed commands", allowed)
    );
    const save = button("Save", "save the fields", () => {
      const body = {};
      if (text.value.trim() !== item.text) {
        body.text = text.value.trim();
      }
      if (project.value !== item.project) {
        body.project = project.value;
      }
      if (owner.value !== item.owner) {
        body.owner = owner.value;
      }
      if (dateOrNull(notBefore.value) !== (item.not_before || null)) {
        body.not_before = dateOrNull(notBefore.value);
      }
      if (dateOrNull(due.value) !== (item.due || null)) {
        body.due = dateOrNull(due.value);
      }
      if (note.value.trim()) {
        body.append = note.value.trim();
      }
      const allowedNow = allowed.value.split("\n").map((line) => line.trim()).filter((line) => line !== "");
      if (allowedBefore !== null && allowedNow.join("\n") !== allowedBefore.join("\n")) {
        body.allow_ask = allowedNow;
      }
      if (!Object.keys(body).length) {
        notices.set(item.id, { text: "nothing changed", failed: false });
        render();
        return;
      }
      send(itemPath(item.id, "edit"), body, [item.id], "item");
    });
    const deps = make("div", "bl-deps");
    deps.append(make("span", "note", "depends on"));
    (item.deps || []).forEach((dep) => {
      deps.append(button("#" + dep + " \u00d7", "remove this dependency", () => send(itemPath(item.id, "undepend"), { on: dep }, [item.id], "item")));
    });
    const dependOn = textField("", "#id");
    deps.append(
      dependOn,
      button("Add dependency", "make it wait for that item", () => {
        const id = Number.parseInt(dependOn.value.replace("#", ""), 10);
        if (!Number.isInteger(id) || id <= 0) {
          notices.set(item.id, { text: "give an item id", failed: true });
          render();
          return;
        }
        send(itemPath(item.id, "depend"), { on: [id] }, [item.id], "item");
      })
    );
    const hold = make("div", "bl-hold");
    const reason = dropdown("reason", "event", [["event", "waits for an event"], ["decision", "waits for a decision"]], () => {});
    const why = textField("", "why it waits");
    hold.append(
      reason,
      why,
      button("Block", "block the item with this note", () => {
        if (!why.value.trim()) {
          notices.set(item.id, { text: "a block needs a note", failed: true });
          render();
          return;
        }
        send(itemPath(item.id, "block"), { reason: reason.value, note: why.value.trim() }, [item.id], "item");
      })
    );
    if (item.status === "blocked") {
      hold.append(button("Unblock", "take it back to where it was", () => send(itemPath(item.id, "unblock"), {}, [item.id], "item")));
    }
    box.append(fields, save, deps, hold);
    return box;
  }

  function button(text, title, handler) {
    const element = make("button", "bl-act", text);
    element.type = "button";
    element.title = title;
    element.addEventListener("click", (event) => {
      event.stopPropagation();
      handler();
    });
    return element;
  }

  function openDeps(item) {
    const open = new Set(data ? data.items.filter((one) => one.status !== "done" && one.status !== "cancelled").map((one) => one.id) : []);
    return (item.deps || []).filter((id) => open.has(id));
  }

  function epicTag(item) {
    const id = item.kind === "epic" ? item.id : item.parent;
    return id && data && data.epics ? data.epics.find((tag) => tag.id === id) : undefined;
  }

  function epicChip(tag, label) {
    return make("span", "chip epic-chip epic-c" + tag.color, label);
  }

  function childRow(item) {
    const tag = epicTag(item);
    const box = make("div", "bl-row bl-child" + (tag ? " has-epic epic-c" + tag.color : ""));
    const main = make("div", "bl-main");
    const head = make("div", "bl-line");
    head.append(make("span", "bl-id", "#" + item.id), make("span", "bl-text", item.text));
    const chips = make("div", "bl-chips");
    if (tag) {
      chips.append(epicChip(tag, "#" + tag.id));
    }
    const waiting = openDeps(item);
    if (waiting.length) {
      chips.append(make("span", "chip held", "waits for " + waiting.map((id) => "#" + id).join(", ")));
    } else if (item.status === "blocked") {
      chips.append(make("span", "chip held", "blocked"));
    }
    main.append(head, chips);
    const acts = make("div", "bl-acts");
    if (writable()) {
      acts.append(button("Cancel", "cancel this item", () => cancel([item.id], "item")));
    }
    const note = notices.get(item.id);
    if (note) {
      acts.append(make("span", "bl-msg" + (note.failed ? " failed" : ""), note.text));
    }
    box.append(main, acts);
    return box;
  }

  function row(item, analyzed, startable) {
    const tag = epicTag(item);
    const box = make("div", "bl-row" + (tag ? " has-epic epic-c" + tag.color : ""));
    const pick = document.createElement("input");
    pick.type = "checkbox";
    pick.checked = selected.has(item.id);
    pick.disabled = !writable();
    pick.title = "select #" + item.id;
    pick.addEventListener("change", () => {
      if (pick.checked) {
        selected.add(item.id);
      } else {
        selected.delete(item.id);
      }
      render();
    });
    const night = document.createElement("input");
    night.type = "checkbox";
    night.checked = Boolean(item.night_ok);
    night.disabled = !writable();
    night.title = "night flag #" + item.id;
    night.addEventListener("change", () => nightFlag([item.id], night.checked));
    if (writable()) {
      box.draggable = true;
      box.addEventListener("dragstart", () => {
        dragging = item.id;
      });
      box.addEventListener("dragover", (event) => event.preventDefault());
      box.addEventListener("drop", (event) => {
        event.preventDefault();
        const moved = dragging;
        dragging = null;
        if (moved !== null) {
          order(moved, item.id);
        }
      });
    }
    const main = make("div", "bl-main");
    const head = make("div", "bl-line");
    head.append(make("span", "bl-id", "#" + item.id), make("span", "bl-text", item.text));
    const chips = make("div", "bl-chips");
    chips.append(make("span", "chip", item.project));
    chips.append(make("span", "chip owner-" + item.owner, item.owner === "user" ? "you" : "agent"));
    if (analyzed.has(item.id)) {
      chips.append(make("span", "chip analyzed", "analyzed"));
    }
    if (item.night_ok) {
      chips.append(make("span", "chip", "night"));
    }
    if (item.kind === "epic") {
      chips.append(tag ? epicChip(tag, "epic") : make("span", "chip", "epic"));
    }
    const waiting = openDeps(item);
    if (item.status === "blocked" && waiting.length) {
      chips.append(make("span", "chip held", "waits for " + waiting.map((id) => "#" + id).join(", ")));
    }
    if (item.not_before && data && item.not_before > data.today) {
      chips.append(make("span", "chip held", "not before " + item.not_before));
    }
    if (item.due) {
      chips.append(make("span", "chip" + (data && item.due < data.today ? " overdue" : ""), "due " + item.due));
    }
    main.append(head, chips);
    item.notes.forEach((note) => main.append(make("div", "bl-note", note)));
    const acts = make("div", "bl-acts");
    if (writable()) {
      if (item.owner !== "user") {
        acts.append(button("Analyze", "send it to an analyzer", () => analyze([item.id], "item")));
      }
      if (startable.has(item.id)) {
        acts.append(button("Start", "start it from its analysis", () => start(item.id, "item")));
      } else if (item.owner !== "user" && item.kind !== "epic" && item.status === "backlog" && !analyzed.has(item.id)) {
        acts.append(button("Start now", "start its task at once with no analysis, from its flags or the defaults", () => startNow(item.id, "item", null)));
      }
      const move = item.kind === "epic" ? "mark the epic groomed: it and its children move" : "mark it groomed: it moves";
      acts.append(button("To Do", move + " to the board's To Do", () => groom(item.id, "item")));
      acts.append(button("Cancel", "cancel this idea", () => cancel([item.id], "item")));
      acts.append(
        button("Edit", "edit its fields and dependencies", () => {
          if (drawers.has(item.id)) {
            drawers.delete(item.id);
          } else {
            drawers.add(item.id);
          }
          render();
        })
      );
    }
    const note = notices.get(item.id);
    if (note) {
      acts.append(make("span", "bl-msg" + (note.failed ? " failed" : ""), note.text));
    }
    if (writable() && drawers.has(item.id)) {
      main.append(drawer(item));
    }
    box.append(pick, night, main, acts);
    return box;
  }

  function dropdown(label, value, choices, onChange) {
    const element = document.createElement("select");
    element.title = label;
    choices.forEach(([choice, text]) => {
      const option = document.createElement("option");
      option.value = choice;
      option.textContent = text;
      element.append(option);
    });
    element.value = value;
    element.addEventListener("change", () => onChange(element.value));
    return element;
  }

  function projects() {
    const names = new Set((data ? data.items : []).map((item) => item.project));
    Array.from(projectSelect.options || []).forEach((option) => {
      if (option.value) {
        names.add(option.value);
      }
    });
    return Array.from(names).sort();
  }

  function flagBody() {
    const body = {};
    FLAGS.forEach(([name]) => {
      if (draft[name] !== "") {
        body[name] = name === "review" ? Number(draft[name]) : draft[name];
      }
    });
    return body;
  }

  function addBody(words, flags) {
    const body = Object.assign({ project: draft.project, text: words }, flags);
    if (draft.notes.trim()) {
      body.notes = [draft.notes.trim()];
    }
    return body;
  }

  function flagWords(body) {
    const words = FLAGS.map(([name]) => name + " " + (body[name] === undefined ? "default" : body[name]));
    return words.join(", ") + " (a default is the flag table's)";
  }

  function addedId(reply) {
    const lines = reply.body && Array.isArray(reply.body.items) ? reply.body.items : [];
    const found = /^#(\d+)/.exec(lines[0] || "");
    return found ? Number(found[1]) : null;
  }

  function startNow(id, owner, flags) {
    const words = flags ? "Start #" + id + " now with no analysis?\n" + flagWords(flags) : "Start #" + id + " now with no analysis?\nIts flags come from its plan, else the flag table's defaults.";
    if (window.confirm && !window.confirm(words)) {
      return Promise.resolve(false);
    }
    return send(itemPath(id, "start-now"), {}, [id], owner);
  }

  async function addAndStart(words) {
    const flags = flagBody();
    if (window.confirm && !window.confirm("Add this idea and start it now with no analysis?\nproject " + draft.project + ": " + words + "\n" + flagWords(flags))) {
      return;
    }
    message = null;
    let reply;
    try {
      reply = await window.headworkWrite("/api/items", addBody(words, flags));
    } catch (error) {
      await finish([], { text: error.message, failed: true }, "bar");
      return;
    }
    const added = outcome(reply);
    const id = addedId(reply);
    if (added.failed || id === null) {
      await finish([], added.failed ? added : { text: "added, but its number was not read: start it from the list", failed: true }, "bar");
      return;
    }
    draft.text = "";
    draft.notes = "";
    const started = await post(itemPath(id, "start-now"), {});
    await finish([id], started.failed ? { text: "#" + id + " added, not started: " + started.text, failed: true } : { text: "#" + id + " started", failed: false }, "bar");
  }

  function addBox() {
    const form = make("form", "bl-add");
    const names = projects();
    if (!names.includes(draft.project)) {
      draft.project = names.includes(filter.project) ? filter.project : names[0] || "";
    }
    const project = dropdown("project", draft.project, names.map((name) => [name, name]), (value) => {
      draft.project = value;
    });
    const text = document.createElement("input");
    text.type = "text";
    text.placeholder = "Add an idea";
    text.autocomplete = "off";
    text.maxLength = 2000;
    text.value = draft.text;
    text.addEventListener("input", () => {
      draft.text = text.value;
    });
    const notes = document.createElement("input");
    notes.type = "text";
    notes.placeholder = "Notes (optional)";
    notes.autocomplete = "off";
    notes.maxLength = 2000;
    notes.value = draft.notes;
    notes.addEventListener("input", () => {
      draft.notes = notes.value;
    });
    const submit = make("button", "bl-act", "Add idea");
    submit.type = "submit";
    const now = make("button", "bl-act", "Add and start now");
    now.type = "button";
    now.title = "add it and start its task at once, with no analysis";
    form.append(project, text, notes, submit, now);
    const flags = make("div", "bl-flags");
    FLAGS.forEach(([name, title, choices]) => {
      flags.append(dropdown(title, draft[name], choices, (value) => {
        draft[name] = value;
      }));
    });
    form.append(flags);
    const checked = () => {
      const words = draft.text.trim();
      if (!words || !draft.project) {
        message = { text: words ? "pick a project" : "write the idea first", failed: true };
        render();
        return null;
      }
      return words;
    };
    now.addEventListener("click", async (event) => {
      event.preventDefault();
      const words = checked();
      if (words !== null) {
        await addAndStart(words);
      }
    });
    form.addEventListener("submit", async (event) => {
      event.preventDefault();
      const words = checked();
      if (words === null) {
        return;
      }
      message = null;
      const result = await post("/api/items", addBody(words, flagBody()));
      if (!result.failed) {
        draft.text = "";
        draft.notes = "";
        result.text = result.text === "done" ? "idea added" : result.text;
      }
      await finish([], result, "bar");
    });
    return form;
  }

  function controls(count) {
    const bar = make("div", "bl-controls");
    bar.append(
      dropdown("project", filter.project, [["", "every project"]].concat(projects().map((name) => [name, name])), (value) => {
        filter.project = value;
        render();
      }),
      dropdown("owner", filter.owner, [["", "any owner"], ["user", "you"], ["agent", "agent"]], (value) => {
        filter.owner = value;
        render();
      }),
      dropdown("stage", filter.stage, [["", "new and analyzed"], ["new", "not analyzed"], ["analyzed", "analyzed"]], (value) => {
        filter.stage = value;
        render();
      })
    );
    const find = document.createElement("input");
    find.type = "search";
    find.placeholder = "find an idea";
    find.value = filter.text;
    find.addEventListener("input", () => {
      filter.text = find.value;
      render();
      const again = root.querySelector(".bl-controls input");
      again.focus();
      again.setSelectionRange(find.value.length, find.value.length);
    });
    bar.append(find, make("span", "note", count + (count === 1 ? " idea" : " ideas")));
    return bar;
  }

  function tonightPanel() {
    const box = make("div", "bl-tonight");
    if (!tonight || !tonight.ready.length) {
      box.append(make("span", "note", "nothing can run tonight"));
    } else {
      const count = tonight.ready.length;
      box.append(make("strong", "", count + (count === 1 ? " item can run tonight" : " items can run tonight")));
      const unflagged = tonight.ready.filter((item) => !item.flagged).map((item) => item.id);
      tonight.ready.forEach((item) => {
        box.append(make("span", "chip" + (item.flagged ? " on" : ""), "#" + item.id + " " + item.title));
      });
      if (writable() && unflagged.length) {
        box.append(button("Flag all for night", "set the night flag of every candidate shown", () => nightFlag(unflagged, true)));
      }
      (tonight.chains || [])
        .filter((chain) => chain.head_ready)
        .forEach((chain) => {
          const behind = chain.behind.map((id) => "#" + id).join(", ");
          box.append(make("div", "bl-msg failed", "chain: #" + chain.head + " holds " + behind + " behind it; one stuck review stops them"));
        });
    }
    if (writable()) {
      box.append(button("Groom the backlog", "start a read-only explorer that proposes cancels, dependencies, epics and an order on a ticket", () => startGroom()));
    }
    return box;
  }

  function selectionBar(items, startable) {
    const bar = make("div", "bl-selection");
    const ids = items.map((item) => item.id).filter((id) => selected.has(id));
    const all = document.createElement("input");
    all.type = "checkbox";
    all.title = "select every idea shown";
    all.checked = items.length > 0 && ids.length === items.length;
    all.addEventListener("change", () => {
      items.forEach((item) => (all.checked ? selected.add(item.id) : selected.delete(item.id)));
      render();
    });
    bar.append(all, make("span", "note", ids.length + " selected"));
    if (ids.length) {
      const owners = new Map(items.map((item) => [item.id, item.owner]));
      const agent = ids.filter((id) => owners.get(id) !== "user");
      if (agent.length) {
        bar.append(button("Analyze selected", "send the selection to analyzers", () => analyze(agent, "bar")));
      }
      const ready = ids.filter((id) => startable.has(id));
      if (ready.length) {
        bar.append(button("Start selected", "start the analyzed ones of the selection", () => startAll(ready)));
      }
      bar.append(button("To Do selected", "mark the selection groomed: it moves to the board's To Do", () => groomAll(ids)));
      bar.append(button("Flag night", "set the night flag of the analyzed ones of the selection", () => nightFlag(ids, true)));
      bar.append(button("Clear night", "clear the night flag of the selection", () => nightFlag(ids, false)));
      bar.append(button("Cancel selected", "cancel the selection", () => cancel(ids, "bar")));
    }
    return bar;
  }

  function render() {
    root.replaceChildren();
    if (!data) {
      return;
    }
    const items = visible();
    const analyzed = idSet("analyzed");
    const startable = idSet("startable");
    const head = make("div", "bl-head");
    head.append(make("h2", "bl-heading", "Backlog"));
    if (!writable()) {
      head.append(make("span", "note", "read only: open the page with headwork dash --open to analyze, start or cancel"));
    }
    root.append(head);
    if (writable()) {
      root.append(addBox());
    }
    if (message) {
      root.append(make("div", "bl-msg" + (message.failed ? " failed" : ""), message.text));
    }
    root.append(tonightPanel());
    root.append(controls(items.length));
    if (writable()) {
      root.append(selectionBar(items, startable));
    }
    const list = make("div", "bl-list");
    items.forEach((item) => {
      list.append(row(item, analyzed, startable));
      childrenOf(item).forEach((child) => list.append(childRow(child)));
    });
    if (!items.length) {
      list.append(make("p", "note", "no ideas match"));
    }
    root.append(list);
  }

  async function load() {
    if (!shown()) {
      return;
    }
    if (loading) {
      reloadAgain = true;
      return;
    }
    loading = true;
    try {
      const response = await fetch("/api/backlog?status=open", { cache: "no-store" });
      const body = await response.json();
      if (!response.ok) {
        throw new Error(body.error || response.statusText);
      }
      data = body;
      try {
        const night = await fetch("/api/night/candidates", { cache: "no-store" });
        tonight = night.ok ? await night.json() : null;
      } catch (error) {
        tonight = null;
      }
      const present = new Set(body.items.map((item) => item.id));
      Array.from(selected).forEach((id) => {
        if (!present.has(id)) {
          selected.delete(id);
        }
      });
      render();
    } catch (error) {
      if (data) {
        message = { text: "cannot reload the backlog: " + error.message, failed: true };
        render();
      } else {
        root.replaceChildren(make("p", "note", "cannot read the backlog: " + error.message));
      }
    } finally {
      loading = false;
      if (reloadAgain) {
        reloadAgain = false;
        load();
      }
    }
  }

  function typing() {
    const active = document.activeElement;
    return Boolean(active) && active.tagName === "INPUT" && (active.type === "text" || active.type === "search");
  }

  function onView() {
    clearInterval(timer);
    timer = null;
    if (shown()) {
      filter.project = projectSelect.value;
      load();
      timer = setInterval(() => {
        if (!typing()) {
          load();
        }
      }, RELOAD_MS);
    }
  }

  window.backlogProbe = {
    setData: (value) => {
      data = value;
    },
    render,
    filter,
    selected,
  };

  document.addEventListener("dash-view", onView);
  projectSelect.addEventListener("change", () => {
    filter.project = projectSelect.value;
    render();
  });
})();
