"use strict";

const fs = require("fs");
const vm = require("vm");

class Element {
  constructor(tag) {
    this.tag = tag;
    this.children = [];
    this.handlers = {};
    this.className = "";
    this.textContent = "";
    this.value = "";
    this.hidden = false;
    this.disabled = false;
  }

  append(...nodes) {
    this.children.push(...nodes);
  }

  replaceChildren(...nodes) {
    this.children = nodes;
  }

  addEventListener(name, handler) {
    this.handlers[name] = handler;
  }

  click() {
    this.handlers.click({ stopPropagation() {}, preventDefault() {} });
  }

  walk(visit) {
    visit(this);
    this.children.forEach((child) => child.walk(visit));
  }
}

const elements = {};
const listeners = {};
const location = { hash: "#history&epic=7", pathname: "/", search: "" };
const fetched = [];
const written = [];
const pages = [
  {
    items: [
      { item: { id: 9, status: "done", text: "ship it", project: "demo", kind: "item", done_note: "merged https://github.com/o/r/pull/3" }, finished: "2026-11-29", children: 0 },
      { item: { id: 8, status: "cancelled", text: "drop it", project: "demo", kind: "item" }, finished: "2026-11-28", children: 0 },
    ],
    next: "2026-11-28:8",
    total: 3,
  },
  { items: [{ item: { id: 5, status: "done", text: "old", project: "demo", kind: "item" }, finished: "2026-11-01", children: 0 }], next: null, total: 3 },
];
const sandbox = {
  document: {
    getElementById: (id) => (elements[id] = elements[id] || new Element("div")),
    createElement: (tag) => new Element(tag),
    createTextNode: (text) => ({ text, className: "", tag: "#text", walk(visit) { visit(this); } }),
    body: { dataset: { view: "history" } },
    addEventListener: (name, handler) => {
      listeners[name] = handler;
    },
  },
  window: {
    headworkCanWrite: () => true,
    headworkWrite: async (path, body) => {
      written.push([path, body]);
      return { status: 200, body: {} };
    },
  },
  location,
  history: {
    replaceState(state, title, url) {
      location.hash = url;
    },
  },
  URLSearchParams,
  encodeURIComponent,
  setTimeout,
  clearTimeout,
  Date,
  Object,
  String,
  Error,
  Math,
  Map,
  console,
  fetch: async (url) => {
    fetched.push(url);
    const page = fetched.length === 2 ? pages[1] : pages[0];
    return { ok: true, statusText: "ok", json: async () => page };
  },
};
vm.runInNewContext(fs.readFileSync(process.argv[2], "utf8"), sandbox);

const settle = () => new Promise((resolve) => setTimeout(resolve, 150));
const root = elements.history;
const find = (predicate) => {
  const found = [];
  root.walk((node) => {
    if (predicate(node)) {
      found.push(node);
    }
  });
  return found;
};
const rows = () => find((node) => node.className.startsWith("hs-row"));
const button = (text) => find((node) => node.tag === "button" && node.textContent === text)[0];

(async () => {
  const results = {};
  await settle();
  results.firstUrl = fetched[0];
  results.rowsFirst = rows().length;
  results.doneEdge = rows()[0].className;
  results.cancelledEdge = rows()[1].className;
  results.count = find((node) => node.className === "hs-count")[0].textContent;
  results.moreShown = !find((node) => node.className === "hs-more")[0].hidden;
  results.noteLinks = find((node) => node.tag === "a").map((node) => node.href);
  button("load more").click();
  await settle();
  results.secondUrl = fetched[1];
  results.rowsAfterMore = rows().length;
  results.moreGone = find((node) => node.className === "hs-more")[0].hidden;
  button("Reopen").click();
  await settle();
  results.reopened = written;
  const outcome = find((node) => node.tag === "select")[0];
  outcome.value = "cancelled";
  outcome.handlers.change();
  await settle();
  results.filterUrl = fetched[fetched.length - 1];
  results.hash = location.hash;
  listeners["dash-open-history"]({ detail: { epic: "3" } });
  await settle();
  results.openedUrl = fetched[fetched.length - 1];
  results.openedHash = location.hash;
  process.stdout.write(JSON.stringify(results));
})();
