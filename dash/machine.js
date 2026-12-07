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
   * Posts `body` to `path` for the button `key`, ignoring a second click while it runs. Resolves to the reply, or to
   * `null` when the write was not sent or threw; the notice under the button carries the reason.
   */
  async function write(key, path, body) {
    if (busy.has(key)) {
      return null;
    }
    busy.add(key);
    notices.delete(key);
    render();
    try {
      const reply = await window.headworkWrite(path, body);
      if (!succeeded(reply)) {
        say(key, reasonOf(reply), true);
        return null;
      }
      return reply;
    } catch (error) {
      say(key, error.message, true);
      return null;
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

  function setNight(mode) {
    return act("night", "/api/night", { mode: mode }, "night " + mode);
  }

  function park() {
    if (!ask(PARK_QUESTION)) {
      return Promise.resolve();
    }
    return act("park", "/api/park", {}, "parking started");
  }

  function resume() {
    return act("resume", "/api/resume", {}, "resume started");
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
   * agrees; says "nothing to <noun>" and posts nothing more when the dry run lists nothing.
   */
  async function sweep(key, path, noun, linesOf) {
    const dry = await write(key, path, { dry_run: true });
    if (!dry) {
      return;
    }
    const lines = linesOf(dry.body || {});
    if (lines.length === 0) {
      say(key, "nothing to " + noun, false);
      render();
      return;
    }
    if (!ask(noun.charAt(0).toUpperCase() + noun.slice(1) + " will do this:\n" + lines.join("\n"))) {
      say(key, "cancelled, nothing changed", false);
      render();
      return;
    }
    const done = await write(key, path, { dry_run: false });
    if (done) {
      const failed = failuresOf(done.body || {});
      say(key, failed.length ? "partly failed: " + failed.join("; ") : noun + " done: " + lines.length + " change" + (lines.length === 1 ? "" : "s"), failed.length > 0);
      render();
      await load();
    }
  }

  function clean() {
    return sweep("clean", "/api/clean", "clean", cleanLines);
  }

  function reap() {
    return sweep("reap", "/api/reap", "reap", reapLines);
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

  function nightText(night) {
    if (!night) {
      return "unknown";
    }
    const held = night.by === "switch" ? "held " + (night.active ? "on" : "off") + " by the switch" : "by the window " + night.from_hour + "-" + night.until_hour + " h";
    return (night.active ? "on" : "off") + " (" + held + ", local hour " + night.local_hour + ")";
  }

  function nightSection(can) {
    const box = make("section", "mc-box");
    box.append(make("h3", "", "Night"));
    box.append(make("div", "", data.night ? nightText(data.night) : "unknown: " + (data.night_error || "no config")));
    if (can) {
      box.append(line(
        button("night", "Night on", "hold night on until the end of the window", () => setNight("on")),
        button("night", "Night off", "hold night off until the end of the window", () => setNight("off")),
        noticeOf("night"),
      ));
    }
    return box;
  }

  function when(text) {
    return text ? text.replace("T", " ").replace(/\.\d+Z$|Z$/, " UTC") : "";
  }

  function parkSection(can) {
    const box = make("section", "mc-box");
    box.append(make("h3", "", "Park and resume"));
    box.append(make("div", "", "mode: " + data.mode));
    if (can) {
      box.append(line(
        button("park", "Park", "every session writes a recap, panes close", park, data.mode !== "normal"),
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
    root.append(nightSection(can), parkSection(can), asksSection(can), sweepSection(can));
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
