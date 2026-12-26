// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// A modal dialog makes everything outside it inert, so the stop control moves into the dialog
// that was opened last and back to its place in the status bar when all are closed.

/** Moves `node` while dialogs open and close. Returns the function that undoes it. */
export function followDialogs(node: HTMLElement, home: HTMLElement): () => void {
  let stack: Element[] = [];

  function place(): void {
    const open = [...document.querySelectorAll("dialog[open]")];
    stack = [...stack.filter((d) => open.includes(d)), ...open.filter((d) => !stack.includes(d))];
    const target = stack.at(-1) ?? home;
    node.classList.toggle("floating", target !== home);
    if (node.parentElement !== target) target.appendChild(node);
  }

  const observer = new MutationObserver(place);
  observer.observe(document.body, {
    subtree: true,
    childList: true,
    attributes: true,
    attributeFilter: ["open"],
  });
  place();
  return () => {
    observer.disconnect();
    node.remove();
  };
}
