(function () {
  "use strict";
  const KEY = "headwork-token";
  const TOKEN = /^[0-9a-f]{64}$/;

  function store() {
    try {
      return window.sessionStorage;
    } catch (error) {
      return null;
    }
  }

  /**
   * Saves `token` in `tab`; when the storage refuses it (full, or blocked), drops any older token so the page reads as
   * read only rather than writing with a stale one, and never throws.
   */
  function remember(tab, token) {
    try {
      tab.setItem(KEY, token);
      return true;
    } catch (error) {
      try {
        tab.removeItem(KEY);
      } catch (ignored) {
        return false;
      }
      return false;
    }
  }

  /**
   * Moves the token from the fragment `#t=<token>` that `headwork dash` opens into this tab's sessionStorage and takes it
   * out of the address bar, so it is never sent, bookmarked or shown again (docs/dashboard.md, section 8a).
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
        const tab = store();
        if (TOKEN.test(token) && tab !== null) {
          remember(tab, token);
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
    const tab = store();
    const saved = tab === null ? null : tab.getItem(KEY);
    return saved !== null && TOKEN.test(saved) ? saved : null;
  }

  /**
   * Posts `body` as JSON to the write route `path` (e.g. "/api/items/7/start") and resolves to `{status, body}`.
   * Rejects without a token, so callers hide their buttons when `headworkCanWrite()` is false.
   */
  async function headworkWrite(path, body) {
    const sent = token();
    if (sent === null) {
      const how = location.protocol === "https:"
        ? "on the PC run `headwork dash --tailnet " + location.host + "` and open the address it prints"
        : "open the page with `headwork dash --open`";
      throw new Error("read only: a write needs the page's token: " + how);
    }
    const response = await fetch(path, {
      method: "POST",
      cache: "no-store",
      credentials: "omit",
      headers: { "Content-Type": "application/json", "X-Headwork-Token": sent },
      body: JSON.stringify(body === undefined ? {} : body),
    });
    let answer = null;
    try {
      answer = await response.json();
    } catch (error) {
      answer = { error: String(error) };
    }
    return { status: response.status, body: answer };
  }

  window.headworkCanWrite = function () {
    return token() !== null;
  };
  window.headworkWrite = headworkWrite;
  takeFromFragment();
})();
