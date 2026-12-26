// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Applies the saved theme before the first paint. A file, so a strict CSP needs no inline script.
(function () {
  try {
    var root = document.documentElement;
    var theme = localStorage.getItem("ferrosky.theme");
    if (theme !== "day" && theme !== "night") theme = "dark";
    root.setAttribute("data-theme", theme);
    var level = Number(localStorage.getItem("ferrosky.nightBrightness"));
    if (level >= 0.3 && level <= 1) root.style.setProperty("--night-brightness", String(level));
    var ground = { day: "#eef2f4", dark: "#0b1119", night: "#000000" }[theme];
    document.querySelector('meta[name="theme-color"]').setAttribute("content", ground);
    document
      .querySelector('meta[name="color-scheme"]')
      .setAttribute("content", theme === "day" ? "light" : "dark");
  } catch (e) {
    // Storage is blocked: the dark default stays.
  }
})();
