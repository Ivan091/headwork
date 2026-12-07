"use strict";

(() => {
  const divider = document.getElementById("divider");
  const main = document.querySelector("main");
  if (!divider || !main) {
    return;
  }
  const KEY = "headwork-side-width";
  const MIN = 280;

  const clamp = (px) => Math.max(MIN, Math.min(px, Math.floor(window.innerWidth * 0.85)));

  const apply = (px) => {
    main.style.setProperty("--side-w", `${clamp(px)}px`);
  };

  const saved = Number(window.localStorage && window.localStorage.getItem(KEY));
  if (saved > 0) {
    apply(saved);
  }

  divider.addEventListener("pointerdown", (event) => {
    event.preventDefault();
    divider.setPointerCapture(event.pointerId);
    divider.classList.add("dragging");
    const move = (e) => apply(main.getBoundingClientRect().right - e.clientX);
    const stop = () => {
      divider.classList.remove("dragging");
      divider.removeEventListener("pointermove", move);
      divider.removeEventListener("pointerup", stop);
      divider.removeEventListener("pointercancel", stop);
      const width = parseInt(main.style.getPropertyValue("--side-w"), 10);
      if (width > 0 && window.localStorage) {
        window.localStorage.setItem(KEY, String(width));
      }
    };
    divider.addEventListener("pointermove", move);
    divider.addEventListener("pointerup", stop);
    divider.addEventListener("pointercancel", stop);
  });
})();
