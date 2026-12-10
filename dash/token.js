(function () {
  "use strict";
  const KEY = "headwork-token";
  const TOKEN = /^[0-9a-f]{64}$/;

  function store() {
    try {
      return window.localStorage;
    } catch (error) {
      return null;
    }
  }

  function tabStore() {
    try {
      return window.sessionStorage;
    } catch (error) {
      return null;
    }
  }

  /**
   * Saves `token` in `kept`; when the storage refuses it (full, or blocked), drops any older token so the page reads as
   * read only rather than writing with a stale one, and never throws.
   */
  function remember(kept, token) {
    try {
      kept.setItem(KEY, token);
      return true;
    } catch (error) {
      try {
        kept.removeItem(KEY);
      } catch (ignored) {
        return false;
      }
      return false;
    }
  }

  /**
   * Moves a token an older page left in this tab's sessionStorage into localStorage, so a tab open before the change
   * keeps its write access.
   */
  function migrateTabToken() {
    const tab = tabStore();
    const kept = store();
    if (tab === null || kept === null) {
      return;
    }
    try {
      const old = tab.getItem(KEY);
      if (old === null) {
        return;
      }
      if (TOKEN.test(old) && kept.getItem(KEY) === null) {
        remember(kept, old);
      }
      tab.removeItem(KEY);
    } catch (error) {
      return;
    }
  }

  function announce() {
    try {
      if (typeof window.dispatchEvent === "function" && typeof window.Event === "function") {
        window.dispatchEvent(new window.Event("headwork-token"));
      }
    } catch (error) {
      return;
    }
  }

  /** Forgets the stored token after the server refused it, and tells the page so it turns read only. */
  function forget() {
    const kept = store();
    try {
      if (kept !== null) {
        kept.removeItem(KEY);
      }
    } catch (error) {
      return;
    } finally {
      announce();
    }
  }

  /**
   * Moves the token from the fragment `#t=<token>` that `headwork dash` opens into localStorage, where it survives tabs,
   * browser and server restarts, and takes it out of the address bar, so it is never sent, bookmarked or shown again
   * (docs/dashboard.md, section 8a).
   */
  function takeFromFragment() {
    const hash = location.hash.replace(/^#/, "");
    if (hash === "") {
      return;
    }
    const parts = hash.split("&");
    const kept = [];
    for (const part of parts) {
      if (part.startsWith("t=")) {
        const token = part.slice(2).toLowerCase();
        const where = store();
        if (TOKEN.test(token) && where !== null) {
          remember(where, token);
        }
      } else {
        kept.push(part);
      }
    }
    if (kept.length !== parts.length) {
      const rest = kept.length > 0 ? "#" + kept.join("&") : "";
      history.replaceState(null, "", location.pathname + location.search + rest);
    }
  }

  function token() {
    const kept = store();
    let saved = null;
    try {
      saved = kept === null ? null : kept.getItem(KEY);
    } catch (error) {
      saved = null;
    }
    return saved !== null && TOKEN.test(saved) ? saved : null;
  }

  /** How to get a writable page, worded for the address the page is served on. */
  function help() {
    return location.protocol === "https:"
      ? "on the PC run `headwork dash --tailnet " + location.host + "` and open the address it prints"
      : "open the page with `headwork dash --open`";
  }

  /**
   * Posts `body` as JSON to the write route `path` (e.g. "/api/items/7/start") and resolves to `{status, body}`.
   * Rejects without a token, so callers hide their buttons when `headworkCanWrite()` is false. A 403 means the token was
   * rotated: it is forgotten and the page turns read only.
   */
  async function send(path, body, despite) {
    const sent = token();
    if (sent === null) {
      throw new Error("read only: a write needs the page's token: " + help());
    }
    const headers = { "Content-Type": "application/json", "X-Headwork-Token": sent };
    if (despite) {
      headers["X-Headwork-Despite-Pause"] = "1";
    }
    const response = await fetch(path, {
      method: "POST",
      cache: "no-store",
      credentials: "omit",
      headers: headers,
      body: JSON.stringify(body === undefined ? {} : body),
    });
    let answer = null;
    try {
      answer = await response.json();
    } catch (error) {
      answer = { error: String(error) };
    }
    if (response.status === 403) {
      forget();
    }
    return { status: response.status, body: answer };
  }

  /**
   * [`send`], and when dispatch is paused and the write starts work, asks whether to start this one despite the pause; on
   * a yes it sends the write again with the override. The pause itself stays.
   */
  async function headworkWrite(path, body) {
    const reply = await send(path, body, false);
    const reason = reply.body && typeof reply.body.error === "string" ? reply.body.error : "";
    if (reply.status === 409 && reason.startsWith("dispatch is paused") && typeof window.confirm === "function") {
      const asked = reason.split("; headwork dispatch resume")[0];
      if (window.confirm("Start this one despite the pause? " + asked)) {
        return send(path, body, true);
      }
    }
    return reply;
  }

  window.headworkCanWrite = function () {
    return token() !== null;
  };
  window.headworkReadOnlyHelp = help;
  window.headworkWrite = headworkWrite;
  migrateTabToken();
  takeFromFragment();
})();
