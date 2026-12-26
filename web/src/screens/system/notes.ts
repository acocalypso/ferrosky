// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

/** One paragraph of release notes. */
export interface Note {
  kind: "heading" | "item" | "text";
  text: string;
}

/**
 * Release notes as plain paragraphs. They are Markdown from the changelog; only headings, lists and
 * line breaks matter here, and nothing of the text is ever used as HTML.
 */
export function notes(markdown: string): Note[] {
  const found: Note[] = [];
  let open = false;
  for (const line of markdown.split(/\r?\n/)) {
    const text = line.trim();
    const heading = /^#+\s+(.*)$/.exec(text);
    const item = /^[-*]\s+(.*)$/.exec(text);
    if (!text) open = false;
    else if (heading) {
      found.push({ kind: "heading", text: plain(heading[1]!) });
      open = false;
    } else if (item) {
      found.push({ kind: "item", text: item[1]! });
      open = true;
    } else if (open) found.at(-1)!.text += ` ${text}`;
    else {
      found.push({ kind: "text", text });
      open = true;
    }
  }
  return found.map((note) => ({ ...note, text: plain(note.text) }));
}

const plain = (text: string) =>
  text
    .replace(/\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/\*\*([^*]*)\*\*/g, "$1")
    .replace(/`([^`]*)`/g, "$1");
