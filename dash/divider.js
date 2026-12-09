"use strict";

(() => {
  const divider = document.getElementById("divider");
  const main = document.querySelector("main");
  if (!divider || !main) {
    return;
  }
  const MIN = 280;
  const PANELS = [
    { id: "ticket", variable: "--ticket-w", key: "headwork-ticket-width" },
    { id: "panel", variable: "--side-w", key: "headwork-side-width" },
  ];

  const clamp = (px) => Math.max(MIN, Math.min(px, Math.floor(window.innerWidth * 0.85)));

  const store = () => {
    try {
      return window.localStorage || null;
    } catch (error) {
      return null;
    }
  };

  const widths = new Map();

  const apply = (panel, px) => {
    widths.set(panel.id, px);
    main.style.setProperty(panel.variable, `${clamp(px)}px`);
  };

  PANELS.forEach((panel) => {
    const saved = Number(store() && store().getItem(panel.key));
    if (saved > 0) {
      apply(panel, saved);
    }
  });

  window.addEventListener("resize", () => {
    PANELS.forEach((panel) => {
      if (widths.has(panel.id)) {
        apply(panel, widths.get(panel.id));
      }
    });
  });

  const visible = () =>
    PANELS.find((panel) => {
      const element = document.getElementById(panel.id);
      return element && !element.hidden;
    });

  divider.addEventListener("pointerdown", (event) => {
    const panel = visible();
    if (!panel) {
      return;
    }
    event.preventDefault();
    divider.setPointerCapture(event.pointerId);
    divider.classList.add("dragging");
    const move = (e) => apply(panel, main.getBoundingClientRect().right - e.clientX);
    const stop = () => {
      divider.classList.remove("dragging");
      divider.removeEventListener("pointermove", move);
      divider.removeEventListener("pointerup", stop);
      divider.removeEventListener("pointercancel", stop);
      const width = parseInt(main.style.getPropertyValue(panel.variable), 10);
      if (width > 0 && store()) {
        store().setItem(panel.key, String(width));
      }
    };
    divider.addEventListener("pointermove", move);
    divider.addEventListener("pointerup", stop);
    divider.addEventListener("pointercancel", stop);
  });
})();
