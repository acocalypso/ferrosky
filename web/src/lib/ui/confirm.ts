// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { mount, unmount } from "svelte";
import ConfirmDialog from "./ConfirmDialog.svelte";

export interface ConfirmOptions {
  title: string;
  message: string;
  confirmLabel: string;
  cancelLabel: string;
  /** Name of the close button in the dialog header. */
  closeLabel: string;
  danger?: boolean;
}

let open: Promise<boolean> | null = null;

/**
 * Asks before a destructive action. Resolves `true` only for the confirm button. While one
 * question is open, further calls resolve `false` rather than stacking dialogs.
 */
export function confirm(options: ConfirmOptions): Promise<boolean> {
  if (open) return Promise.resolve(false);
  open = new Promise<boolean>((resolve) => {
    const host = document.createElement("div");
    document.body.appendChild(host);
    const instance = mount(ConfirmDialog, {
      target: host,
      props: {
        ...options,
        ondone: (answer: boolean) => {
          open = null;
          resolve(answer);
          // After the dialog has closed and given focus back.
          queueMicrotask(() => {
            void unmount(instance);
            host.remove();
          });
        },
      },
    });
  });
  return open;
}
