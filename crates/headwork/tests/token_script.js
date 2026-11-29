"use strict";

const fs = require("fs");
const vm = require("vm");

const HEX = "ab".repeat(32);

function load(hash, options) {
  const settings = options || {};
  const stored = Object.assign({}, settings.seed || {});
  const replaced = [];
  const fetched = [];
  const sessionStorage = {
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
  const window = {};
  if (settings.throwing) {
    Object.defineProperty(window, "sessionStorage", {
      get() {
        throw new Error("blocked");
      },
    });
  } else {
    window.sessionStorage = sessionStorage;
  }
  const sandbox = {
    window,
    location: { hash, pathname: "/", search: "?x=1" },
    history: { replaceState: (...args) => replaced.push(args) },
    fetch: async (path, init) => {
      fetched.push({ path, init });
      return { status: 200, json: async () => ({ ok: true }) };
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

  process.stdout.write(JSON.stringify(out));
}

main().catch((error) => {
  process.stderr.write(String(error.stack));
  process.exit(1);
});
