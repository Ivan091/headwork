"use strict";

(function () {
  const RELOAD_MS = 30000;
  const banner = document.getElementById("dispatch-banner");
  let timer = null;
  let latest = null;

  function writable() {
    return typeof window.headworkCanWrite === "function" && window.headworkCanWrite();
  }

  async function toggle(paused) {
    const path = paused ? "/api/dispatch/resume" : "/api/dispatch/pause";
    const question = paused
      ? "Resume dispatch? The queue and the runners start what waits."
      : "Pause dispatch? Nothing new starts and nothing stopped comes back; live work goes on.";
    if (window.confirm && !window.confirm(question)) {
      return;
    }
    try {
      const reply = await window.headworkWrite(path, {});
      if (reply.status < 200 || reply.status >= 300) {
        banner.title = reply.body && reply.body.error ? reply.body.error : "refused (" + reply.status + ")";
      }
    } catch (error) {
      banner.title = error.message;
    }
    await load();
  }

  function render(view) {
    latest = view;
    banner.replaceChildren();
    const paused = Boolean(view && view.paused);
    banner.hidden = !paused && !writable();
    banner.className = paused ? "paused" : "running";
    const text = document.createElement("span");
    if (paused) {
      const waiting = view.waiting || { queued: 0, go_marked: 0 };
      text.textContent = view.line + " (" + waiting.queued + " queued, " + waiting.go_marked + " go-marked waiting)";
    } else {
      text.textContent = "dispatch running";
    }
    banner.append(text);
    if (writable()) {
      const button = document.createElement("button");
      button.type = "button";
      button.textContent = paused ? "Resume dispatch" : "Pause dispatch";
      button.addEventListener("click", () => toggle(paused));
      banner.append(button);
    }
  }

  async function load() {
    try {
      const response = await fetch("/api/machine", { cache: "no-store" });
      const body = await response.json();
      if (response.ok && body.dispatch) {
        render(body.dispatch);
      }
    } catch (error) {
      banner.title = error.message;
    }
  }

  window.addEventListener("headwork-token", () => render(latest));
  load();
  timer = setInterval(load, RELOAD_MS);
  window.dispatchProbe = { render, load, stop: () => clearInterval(timer) };
})();
