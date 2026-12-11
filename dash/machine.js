"use strict";

(function () {
  const RELOAD_MS = 30000;
  const PARK_QUESTION = "Park the machine: every session writes a recap, panes close";
  const byId = (id) => document.getElementById(id);
  const root = byId("machine");
  const notices = new Map();
  const busy = new Set();
  let data = null;
  let timer = null;
  let loading = false;
  let reloadAgain = false;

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
    return document.body.dataset.view === "machine";
  }

  function writable() {
    return typeof window.headworkCanWrite === "function" && window.headworkCanWrite();
  }

  function ask(question) {
    return !window.confirm || window.confirm(question);
  }

  function say(key, text, failed) {
    notices.set(key, { text: text, failed: failed });
  }

  function reasonOf(reply) {
    return reply.body && reply.body.error ? reply.body.error : "refused (" + reply.status + ")";
  }

  function succeeded(reply) {
    return reply.status >= 200 && reply.status < 300;
  }

  /**
   * Posts `body` to `path` without touching the busy guard. Resolves to the reply, or to `null` when the write was not
   * sent, threw or was refused; the notice under the button `key` carries the reason. A refusal whose body `holdsReport`
   * accepts is returned for the caller to read.
   */
  async function post(key, path, body, holdsReport) {
    try {
      const reply = await window.headworkWrite(path, body);
      if (!succeeded(reply) && !(holdsReport && reply.body && holdsReport(reply.body))) {
        say(key, reasonOf(reply), true);
        return null;
      }
      return reply;
    } catch (error) {
      say(key, error.message, true);
      return null;
    }
  }

  /** Posts `body` to `path` for the button `key`, ignoring a second click while it runs. */
  async function write(key, path, body) {
    if (busy.has(key)) {
      return null;
    }
    busy.add(key);
    notices.delete(key);
    render();
    try {
      return await post(key, path, body);
    } finally {
      busy.delete(key);
      render();
    }
  }

  function withWarning(text, reply) {
    return reply.body && reply.body.warning ? text + " (" + reply.body.warning + ")" : text;
  }

  async function act(key, path, body, done) {
    const reply = await write(key, path, body);
    if (reply) {
      say(key, withWarning(done, reply), false);
      render();
      await load();
    }
  }

  function startedText(noun, reply) {
    const body = reply.body || {};
    const pid = body.pid === undefined ? "" : " (pid " + body.pid + ")";
    return noun + " started" + pid + (body.log ? "; its output goes to " + body.log : "");
  }

  async function startProcess(key, path, noun) {
    const reply = await write(key, path, {});
    if (reply) {
      say(key, withWarning(startedText(noun, reply), reply), false);
      render();
      await load();
    }
  }

  function stalled() {
    return Boolean(data && data.park && data.park.stalled);
  }

  function park() {
    if (!ask(stalled() ? PARK_QUESTION + ". The last park stopped before it finished: this carries it on" : PARK_QUESTION)) {
      return Promise.resolve();
    }
    return startProcess("park", "/api/park", "park");
  }

  function resume() {
    return startProcess("resume", "/api/resume", "resume");
  }

  function consoleText(reply, noun) {
    const body = reply.body || {};
    if (body.outcome === "focused") {
      return "focused the " + noun;
    }
    if (body.outcome === "running") {
      return "a " + noun + " runs in a terminal headwork cannot focus: switch to it there";
    }
    return "opened " + (body.title || "the " + noun) + " in the workspace headwork " + noun;
  }

  async function openConsole(body, noun) {
    const reply = await write(noun || "console", "/api/" + (noun || "console"), body);
    if (reply) {
      say(noun || "console", withWarning(consoleText(reply, noun || "console"), reply), false);
      render();
      await load();
    }
  }

  function consoleAge(seconds) {
    if (seconds < 90) {
      return seconds + " s";
    }
    if (seconds < 5400) {
      return Math.round(seconds / 60) + " min";
    }
    return (seconds / 3600).toFixed(1) + " h";
  }

  function projectPick(noun) {
    const pick = make("select", "mc-pick");
    pick.title = "the project whose main checkout the new " + (noun || "console") + " runs in";
    const none = make("option", "", "no project");
    none.value = "";
    pick.append(none);
    (data.projects || []).forEach((name) => {
      const option = make("option", "", name);
      option.value = name;
      pick.append(option);
    });
    return pick;
  }

  const WOULD_CLEAN = ["would_remove", "would_prune"];

  /** The lines a clean dry run lists: each worktree and branch it would remove, with its project and owner. */
  function cleanLines(report) {
    const lines = [];
    (report.projects || []).forEach((project) => {
      (project.worktrees || []).forEach((worktree) => {
        const outcome = worktree.outcome ? worktree.outcome.outcome : "";
        if (WOULD_CLEAN.includes(outcome)) {
          const verb = outcome === "would_prune" ? "prune the record of " : "remove worktree ";
          const branch = worktree.branch ? " (" + worktree.branch + ")" : "";
          lines.push(verb + worktree.path + branch + " - " + project.project + ", " + worktree.owner);
        }
      });
      (project.branches || []).forEach((branch) => {
        if (branch.outcome && branch.outcome.outcome === "would_delete") {
          lines.push("delete branch " + branch.branch + " - " + project.project + ", " + branch.owner);
        }
      });
      if (project.gc && project.gc.gc === "would_run") {
        lines.push("run git gc in " + project.project);
      }
    });
    if (report.locks && report.locks.removed > 0) {
      lines.push("remove " + report.locks.removed + " close lock file" + (report.locks.removed === 1 ? "" : "s"));
    }
    return lines;
  }

  /** The lines a reap dry run lists: each process it would end, with its pid, image and why. */
  function reapLines(report) {
    return (report.ended || [])
      .filter((entry) => entry.outcome && entry.outcome.outcome === "would_end")
      .map((entry) => {
        const why = entry.why && entry.why.kind === "session" ? "session " + entry.why.name + " ended" : "orphaned shell";
        return "end pid " + entry.pid + " " + entry.image + " - " + why;
      });
  }

  /** What a real clean did, from its own reply: worktrees removed or pruned, branches deleted, gc runs, lock files. */
  function cleanDone(report) {
    let count = 0;
    (report.projects || []).forEach((project) => {
      count += (project.worktrees || []).filter((worktree) => worktree.outcome && ["removed", "pruned"].includes(worktree.outcome.outcome)).length;
      count += (project.branches || []).filter((branch) => branch.outcome && branch.outcome.outcome === "deleted").length;
      count += project.gc && project.gc.gc === "ran" ? 1 : 0;
    });
    return count + ((report.locks && report.locks.removed) || 0);
  }

  /** What a real reap did, from its own reply: the processes it ended. */
  function reapDone(report) {
    return (report.ended || []).filter((entry) => entry.outcome && entry.outcome.outcome === "ended").length;
  }

  function failuresOf(report) {
    const failed = [];
    (report.projects || []).forEach((project) => {
      if (project.error) {
        failed.push(project.project + ": " + project.error);
      }
      (project.worktrees || []).forEach((worktree) => {
        if (worktree.outcome && worktree.outcome.outcome === "failed") {
          failed.push(worktree.path + ": " + worktree.outcome.error);
        }
      });
      (project.branches || []).forEach((branch) => {
        if (branch.outcome && branch.outcome.outcome === "failed") {
          failed.push("branch " + branch.branch + ": " + branch.outcome.error);
        }
      });
      if (project.gc && project.gc.gc === "failed") {
        failed.push("git gc in " + project.project + ": " + project.gc.error);
      }
    });
    ((report.locks && report.locks.errors) || []).forEach((error) => failed.push(error));
    (report.ended || []).forEach((entry) => {
      if (entry.outcome && entry.outcome.outcome === "failed") {
        failed.push("pid " + entry.pid + ": " + entry.outcome.error);
      }
    });
    return failed;
  }

  /**
   * Posts the dry run to `path`, lists what it would change in a confirm and posts the real run only when the user
   * agrees; says "nothing to <noun>" and posts nothing more when the dry run lists nothing. The busy guard stays held
   * from the dry run through the apply. A refused apply whose body holds the report shows its error and its failures.
   */
  async function sweep(key, path, noun, spec) {
    if (busy.has(key)) {
      return;
    }
    busy.add(key);
    notices.delete(key);
    render();
    try {
      await sweepSteps(key, path, noun, spec);
    } finally {
      busy.delete(key);
      render();
    }
  }

  async function sweepSteps(key, path, noun, spec) {
    const dry = await post(key, path, { dry_run: true });
    if (!dry) {
      return;
    }
    const lines = spec.lines(dry.body || {});
    if (lines.length === 0) {
      say(key, withWarning("nothing to " + noun, dry), false);
      return;
    }
    const warning = dry.body && dry.body.warning ? "\nWarning: " + dry.body.warning : "";
    if (!ask(noun.charAt(0).toUpperCase() + noun.slice(1) + " will do this:\n" + lines.join("\n") + warning)) {
      say(key, "cancelled, nothing changed", false);
      return;
    }
    const done = await post(key, path, { dry_run: false }, spec.holds);
    if (!done) {
      return;
    }
    const report = done.body || {};
    const failed = failuresOf(report);
    const listed = failed.length ? ": " + failed.join("; ") : "";
    if (!succeeded(done)) {
      say(key, reasonOf(done) + listed, true);
    } else if (failed.length) {
      say(key, "partly failed" + listed, true);
    } else {
      const count = spec.count(report);
      say(key, noun + " done: " + count + " change" + (count === 1 ? "" : "s"), false);
    }
    render();
    await load();
  }

  function clean() {
    return sweep("clean", "/api/clean", "clean", { lines: cleanLines, count: cleanDone, holds: (body) => Array.isArray(body.projects) });
  }

  function reap() {
    return sweep("reap", "/api/reap", "reap", { lines: reapLines, count: reapDone, holds: (body) => Array.isArray(body.ended) });
  }

  /** The question that guards an answer; only an option naming a delete asks, naming the task and what is lost. */
  function answerQuestion(item, option) {
    if (!/delete/i.test(option)) {
      return null;
    }
    return "Answer \"" + option + "\" for " + (item.task || "task " + item.task_id) + "? Its worktree and its uncommitted changes are deleted.";
  }

  function answer(item, index) {
    const option = item.options[index];
    const question = answerQuestion(item, option);
    if (question && !ask(question)) {
      return Promise.resolve();
    }
    return act("ask:" + item.id, "/api/asks/" + encodeURIComponent(String(item.id)) + "/answer", { choice: String(index + 1) }, "answered: " + option);
  }

  function button(key, text, title, handler, disabled) {
    const element = make("button", "mc-btn", text);
    element.type = "button";
    element.title = title;
    element.disabled = busy.has(key) || Boolean(disabled);
    element.addEventListener("click", () => {
      if (!element.disabled) {
        handler();
      }
    });
    return element;
  }

  function noticeOf(key) {
    const note = notices.get(key);
    return note ? make("span", "mc-msg" + (note.failed ? " failed" : ""), note.text) : null;
  }

  function line(...nodes) {
    const row = make("div", "mc-row");
    nodes.filter(Boolean).forEach((node) => row.append(node));
    return row;
  }

  function when(text) {
    return text ? text.replace("T", " ").replace(/\.\d+Z$|Z$/, " UTC") : "";
  }

  function parkSection(can) {
    const box = make("section", "mc-box");
    box.append(make("h3", "", "Park and resume"));
    box.append(make("div", "", "mode: " + data.mode));
    if (stalled()) {
      box.append(make("div", "note", "the park stopped before it finished: Park again to carry it on"));
    }
    if (can) {
      box.append(line(
        button("park", "Park", "every session writes a recap, panes close", park, Boolean(data.park_running) || (data.mode !== "normal" && !stalled())),
        button("resume", "Resume", "bring the panes back with their recaps", resume, data.mode === "parking"),
        noticeOf("park"),
        noticeOf("resume"),
      ));
    }
    const newest = data.park;
    if (!newest) {
      box.append(make("p", "note", "never parked"));
      return box;
    }
    const times = ["started " + when(newest.started_at)];
    if (newest.finished_at) {
      times.push("stopped " + when(newest.finished_at));
    }
    if (newest.resumed_at) {
      times.push("resumed " + when(newest.resumed_at));
    }
    box.append(make("div", "note", "park " + newest.id + ": " + times.join(", ")));
    if (newest.summary_text) {
      box.append(window.headworkMarkdown.render(newest.summary_text));
      if (newest.summary_truncated) {
        box.append(make("p", "note", "the summary is cut"));
      }
    }
    return box;
  }

  function consoleSection(can) {
    const box = make("section", "mc-box");
    box.append(make("h3", "", "Console"));
    const live = data.console || [];
    if (!live.length) {
      box.append(make("div", "note", "no console runs"));
    }
    live.forEach((item) => {
      const where = item.project ? "in " + item.project : "no project";
      const text = item.title + ", " + where + ", " + consoleAge(item.age_s) + (item.surface ? "" : ", in a terminal");
      const row = [make("span", "", text)];
      if (can) {
        row.push(button("console:" + item.session, "Focus", "bring this console's tab to the front", () => openConsole({ session: item.session })));
      }
      box.append(line(...row));
    });
    if (can) {
      const pick = projectPick();
      box.append(line(
        live.length ? null : button("console", "Open console", "a Claude session that steers headwork with its tools, in a host pane", () => openConsole({})),
        pick,
        button("console-new", "New console", "start another console in its own tab, in the picked project's main checkout", () => openConsole(pick.value ? { new: true, project: pick.value } : { new: true })),
        noticeOf("console"),
      ));
    }
    return box;
  }

  function deskSection(can) {
    const box = make("section", "mc-box");
    box.append(make("h3", "", "Desk"));
    const live = data.desk || [];
    if (!live.length) {
      box.append(make("div", "note", "no desk runs"));
    }
    live.forEach((item) => {
      const where = item.project ? "in " + item.project : "no project";
      const text = item.title + ", " + where + ", " + consoleAge(item.age_s) + (item.surface ? "" : ", in a terminal");
      const row = [make("span", "", text)];
      if (can) {
        row.push(button("desk:" + item.session, "Focus", "bring this desk's tab to the front", () => openConsole({ session: item.session }, "desk")));
      }
      box.append(line(...row));
    });
    if (can) {
      const pick = projectPick("desk");
      box.append(line(
        pick,
        button("desk-new", "New desk", "start a general desk session in its own tab, in the picked project's main checkout", () => openConsole(pick.value ? { new: true, project: pick.value } : { new: true }, "desk")),
        noticeOf("desk"),
      ));
    }
    return box;
  }

  function asksSection(can) {
    const box = make("section", "mc-box");
    box.append(make("h3", "", "Waiting asks (" + data.asks.length + ")"));
    if (!data.asks.length) {
      box.append(make("p", "note", "no ask waits on you"));
    }
    data.asks.forEach((item) => {
      const card = make("div", "mc-ask");
      card.append(make("div", "mc-ask-head", (item.task || "no task") + (item.topic ? " - " + item.topic : "")));
      card.append(make("div", "", item.question));
      if (can) {
        const key = "ask:" + item.id;
        const choices = item.options.map((option, index) => button(key, option, "answer " + (index + 1), () => answer(item, index)));
        card.append(line(...choices, noticeOf(key)));
      }
      box.append(card);
    });
    return box;
  }

  function sweepSection(can) {
    const box = make("section", "mc-box");
    box.append(make("h3", "", "Clean up"));
    if (!can) {
      box.append(make("p", "note", "read only"));
      return box;
    }
    box.append(line(
      button("clean", "Clean", "remove the worktrees and branches of finished tasks, after a dry run", clean),
      noticeOf("clean"),
    ));
    box.append(line(
      button("reap", "Reap", "end what ended sessions left running, after a dry run", reap),
      noticeOf("reap"),
    ));
    return box;
  }

  function render() {
    if (!data) {
      return;
    }
    const can = writable();
    root.replaceChildren();
    if (!can) {
      root.append(make("p", "note", "read only: open the page with headwork dash --open to change anything here"));
    }
    const reload = noticeOf("load");
    if (reload) {
      root.append(reload);
    }
    root.append(parkSection(can), consoleSection(can), deskSection(can), asksSection(can), sweepSection(can));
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
      const response = await fetch("/api/machine", { cache: "no-store" });
      const body = await response.json();
      if (!response.ok) {
        throw new Error(body.error || response.statusText);
      }
      data = body;
      notices.delete("load");
      render();
    } catch (error) {
      if (data) {
        say("load", "cannot reload the machine: " + error.message, true);
        render();
      } else {
        root.replaceChildren(make("p", "note", "cannot read the machine: " + error.message));
      }
    } finally {
      loading = false;
      if (reloadAgain) {
        reloadAgain = false;
        load();
      }
    }
  }

  function onView() {
    clearInterval(timer);
    timer = null;
    if (shown()) {
      load();
      timer = setInterval(load, RELOAD_MS);
    }
  }

  window.machineProbe = {
    setData: (value) => {
      data = value;
    },
    render,
    load,
  };

  document.addEventListener("dash-view", onView);
})();
