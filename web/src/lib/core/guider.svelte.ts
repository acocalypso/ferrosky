// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { api, unwrap, type Schemas } from "./api";
import { resource, type Resource } from "./resource.svelte";

/** `guider.state` only reports state changes, so guide steps refresh the RMS at this rate. */
export const RMS_EVERY_MS = 10_000;

/** The guider state for overviews, with an RMS that is at most about ten seconds old. */
export function guiderState(): Resource<Schemas["GuiderStateDto"]> {
  let readAt = 0;
  return resource<Schemas["GuiderStateDto"]>(
    (signal) => {
      readAt = Date.now();
      return unwrap(api.GET("/guider/state", { signal }));
    },
    {
      topics: ["guider.state", "guider.step"],
      reduce: (data, e) => {
        if (e.topic === "guider.state") return e.data as unknown as Schemas["GuiderStateDto"];
        return Date.now() - readAt < RMS_EVERY_MS ? data : undefined;
      },
    },
  );
}
