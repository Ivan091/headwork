"use strict";

const fs = require("fs");
const vm = require("vm");
const assert = require("assert");

const handlers = {};
const styles = {};
const storage = { "headwork-side-width": "400" };
const asides = { ticket: { hidden: false }, panel: { hidden: true } };
const divider = {
  handlers,
  classList: { add() {}, remove() {} },
  setPointerCapture() {},
  addEventListener(name, handler) {
    handlers[name] = handler;
  },
  removeEventListener() {},
};
const main = {
  style: {
    setProperty: (name, value) => {
      styles[name] = value;
    },
    getPropertyValue: (name) => styles[name] || "",
  },
  getBoundingClientRect: () => ({ right: 1000 }),
};
const resize = {};
const sandbox = {
  document: {
    getElementById: (id) => (id === "divider" ? divider : asides[id]),
    querySelector: () => main,
  },
  window: {
    innerWidth: 1000,
    localStorage: {
      getItem: (key) => storage[key] || null,
      setItem: (key, value) => {
        storage[key] = value;
      },
    },
    addEventListener: (name, handler) => {
      resize[name] = handler;
    },
  },
};
vm.runInNewContext(fs.readFileSync(process.argv[2], "utf8"), sandbox);

const drag = (clientX) => {
  handlers.pointerdown({ preventDefault() {}, pointerId: 1 });
  handlers.pointermove({ clientX });
  handlers.pointerup();
};

const results = {};
results.initialSide = styles["--side-w"];
results.initialTicket = styles["--ticket-w"] || null;
drag(300);
results.ticketAfterDrag = [styles["--ticket-w"], styles["--side-w"], storage["headwork-ticket-width"], storage["headwork-side-width"]];
asides.ticket.hidden = true;
asides.panel.hidden = false;
drag(700);
results.panelAfterDrag = [styles["--ticket-w"], styles["--side-w"], storage["headwork-ticket-width"], storage["headwork-side-width"]];
drag(990);
results.clampedMin = styles["--side-w"];
sandbox.window.innerWidth = 600;
asides.ticket.hidden = false;
asides.panel.hidden = true;
resize.resize();
results.reclamped = styles["--ticket-w"];

assert.deepStrictEqual(results, {
  initialSide: "400px",
  initialTicket: null,
  ticketAfterDrag: ["700px", "400px", "700", "400"],
  panelAfterDrag: ["700px", "300px", "700", "300"],
  clampedMin: "280px",
  reclamped: "510px",
});
