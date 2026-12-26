// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Catalogue packs of the daemon, kept in the browser: 6 MB of JSON that change with a new
// version of the pack only.

import { api, unwrap, type Schemas } from "$core/api";

export type Pack = Schemas["CatalogPackDto"];

export interface Layer {
  objects: Record<string, unknown>[];
}

interface Entry {
  id: string;
  key: string;
  layer: Layer;
}

/** Changes when the data of a pack does. */
export const packKey = (pack: Pack): string => [pack.id, pack.version ?? "", pack.sourceSha256, pack.objectCount].join(" ");

const DATABASE = "ferrosky-atlas";
const STORE = "packs";

function open(): Promise<IDBDatabase> {
  return new Promise((resolve, reject) => {
    const request = indexedDB.open(DATABASE, 1);
    request.onupgradeneeded = () => request.result.createObjectStore(STORE, { keyPath: "id" });
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error ?? new Error("no database"));
    request.onblocked = () => reject(new Error("database blocked"));
  });
}

/** One request on the pack store; the browser may refuse storage, then the pack is loaded again. */
async function store<T>(mode: IDBTransactionMode, run: (packs: IDBObjectStore) => IDBRequest<T>): Promise<T | undefined> {
  try {
    const database = await open();
    try {
      return await new Promise<T>((resolve, reject) => {
        const transaction = database.transaction(STORE, mode);
        const request = run(transaction.objectStore(STORE));
        transaction.oncomplete = () => resolve(request.result);
        transaction.onabort = transaction.onerror = () => reject(transaction.error ?? new Error("not stored"));
      });
    } finally {
      database.close();
    }
  } catch {
    return undefined;
  }
}

/** A pack from the browser, or from the daemon. One version per pack is kept. */
export async function loadLayer(pack: Pack, signal: AbortSignal): Promise<Layer> {
  const key = packKey(pack);
  const kept = await store<Entry | undefined>("readonly", (packs) => packs.get(pack.id));
  if (kept?.key === key && Array.isArray(kept.layer?.objects)) return kept.layer;
  const answer = (await unwrap(
    api.GET("/catalog/export/{layer}", { params: { path: { layer: pack.id } }, signal }),
  )) as unknown as Layer;
  const layer: Layer = { objects: answer.objects };
  void store("readwrite", (packs) => packs.put({ id: pack.id, key, layer } satisfies Entry));
  return layer;
}
