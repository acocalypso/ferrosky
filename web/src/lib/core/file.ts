// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Handing a file that this page made to the user: a download, in the app the share sheet.

import { IN_APP } from "./daemon";

const shares = (file: File) => navigator.canShare?.({ files: [file] }) === true;

/** The web view of Android neither downloads nor shares a file that a page made. */
export const canSave = (name: string, type: string): boolean => !IN_APP || shares(new File([], name, { type }));

/** False when the share sheet was used or closed: there is nothing to confirm then. */
export async function saveFile(file: File): Promise<boolean> {
  if (IN_APP) {
    try {
      await navigator.share({ files: [file] });
    } catch (error) {
      if (!(error instanceof DOMException && error.name === "AbortError")) throw error;
    }
    return false;
  }
  const link = document.createElement("a");
  link.href = URL.createObjectURL(file);
  link.download = file.name;
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 60_000);
  return true;
}
