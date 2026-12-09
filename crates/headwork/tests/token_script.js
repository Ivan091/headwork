"use strict";

const fs = require("fs");
const vm = require("vm");

const HEX = "ab".repeat(32);

function load(hash, options) {
  const settings = options || {};
  const stored = Object.assign({}, settings.seed || {});
  const replaced = [];
  const fetched = [];
  const localStorage = {
    getItem: (key) => (key in stored ? stored[key] : null),
    setItem: (key, value) => {
      if (settings.throwingSet) {
        throw new Error("QuotaExceededError");
      }
      stored[key] = value;
    },
    removeItem: (key) => {
      delete stored[key];
    },
  };
  const window = { dispatched: [], Event: function (name) { this.name = name; }, dispatchEvent(event) { this.dispatched.push(event.name); } };
  if (settings.tab) {
    const tab = Object.assign({}, settings.tab);
    window.sessionStorage = {
      getItem: (key) => (key in tab ? tab[key] : null),
      setItem: (key, value) => { tab[key] = value; },
      removeItem: (key) => { delete tab[key]; },
      all: tab,
    };
  }
  if (settings.throwing) {
    Object.defineProperty(window, "localStorage", {
      get() {
        throw new Error("blocked");
      },
    });
  } else {
    window.localStorage = localStorage;
  }
  const sandbox = {
    window,
    location: { hash, pathname: "/", search: "?x=1", protocol: settings.protocol || "http:", host: "pc.tail.ts.net" },
    history: { replaceState: (...args) => replaced.push(args) },
    fetch: async (path, init) => {
      fetched.push({ path, init });
      return { status: settings.status || 200, json: async () => ({ ok: true }) };
    },
    JSON,
    String,
    Error,
  };
  vm.runInNewContext(fs.readFileSync(process.argv[2], "utf8"), sandbox);
  return { window, stored, replaced, fetched };
}

async function main() {
  const out = {};

  const plain = load("#t=" + HEX);
  out.stored = plain.stored["headwork-token"] === HEX;
  out.clearedTo = plain.replaced.map((args) => args[2]);
  out.canWrite = plain.window.headworkCanWrite();

  const board = load("#board&t=" + HEX);
  out.boardStored = board.stored["headwork-token"] === HEX;
  out.boardKept = board.replaced.map((args) => args[2]);

  const short = load("#t=" + HEX.slice(0, 63));
  out.shortStored = Object.keys(short.stored).length;
  out.shortCleared = short.replaced.map((args) => args[2]);
  out.shortCanWrite = short.window.headworkCanWrite();

  const nonHex = load("#t=" + "z".repeat(64));
  out.nonHexStored = Object.keys(nonHex.stored).length;
  out.nonHexCleared = nonHex.replaced.length;

  const none = load("");
  out.noFragmentReplaced = none.replaced.length;
  out.noFragmentCanWrite = none.window.headworkCanWrite();

  const other = load("#board");
  out.otherReplaced = other.replaced.length;

  const result = await plain.window.headworkWrite("/api/items", { project: "demo", text: "x" });
  const call = plain.fetched[0];
  out.fetch = {
    count: plain.fetched.length,
    path: call.path,
    method: call.init.method,
    credentials: call.init.credentials,
    contentType: call.init.headers["Content-Type"],
    token: call.init.headers["X-Headwork-Token"] === HEX,
    body: JSON.parse(call.init.body),
  };
  out.result = result;

  let rejected = null;
  try {
    await none.window.headworkWrite("/api/items", {});
  } catch (error) {
    rejected = String(error.message);
  }
  out.rejected = rejected !== null;
  out.rejectedFetches = none.fetched.length;

  const throwing = load("#t=" + HEX, { throwing: true });
  out.throwingDefined = typeof throwing.window.headworkWrite;
  out.throwingCanWrite = throwing.window.headworkCanWrite();

  const upper = load("#t=" + HEX.toUpperCase());
  out.upperStored = upper.stored["headwork-token"] === HEX;
  out.upperCanWrite = upper.window.headworkCanWrite();

  const full = load("#t=" + HEX, { throwingSet: true, seed: { "headwork-token": "cd".repeat(32) } });
  out.fullDefined = typeof full.window.headworkWrite;
  out.fullStale = "headwork-token" in full.stored;
  out.fullCanWrite = full.window.headworkCanWrite();
  out.fullCleared = full.replaced.map((args) => args[2]);
  let fullMessage = null;
  try {
    await full.window.headworkWrite("/api/items", {});
  } catch (error) {
    fullMessage = String(error.message);
  }
  out.fullMessage = fullMessage;

  const fresh = load("", { seed: { "headwork-token": HEX } });
  out.freshCanWrite = fresh.window.headworkCanWrite();
  await fresh.window.headworkWrite("/api/items/1/start", {});
  out.freshFetches = fresh.fetched.length;
  out.freshToken = fresh.fetched[0].init.headers["X-Headwork-Token"] === HEX;

  const rotated = load("", { seed: { "headwork-token": HEX }, status: 403 });
  const refused = await rotated.window.headworkWrite("/api/items/1/start", {});
  out.rotatedStatus = refused.status;
  out.rotatedCanWrite = rotated.window.headworkCanWrite();
  out.rotatedStored = "headwork-token" in rotated.stored;
  out.rotatedDispatched = rotated.window.dispatched;

  const migrated = load("", { tab: { "headwork-token": HEX } });
  out.migratedCanWrite = migrated.window.headworkCanWrite();
  out.migratedTabEmpty = Object.keys(migrated.window.sessionStorage.all).length;

  out.helpHttp = none.window.headworkReadOnlyHelp();
  out.helpHttps = load("", { protocol: "https:" }).window.headworkReadOnlyHelp();

  process.stdout.write(JSON.stringify(out));
}

main().catch((error) => {
  process.stderr.write(String(error.stack));
  process.exit(1);
});
