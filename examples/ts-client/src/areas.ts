// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Read the state of every area of the API, as an app does when it opens a screen.
import { get, ProblemError, type Answer, type Readable } from "./client.js";

async function show<P extends Readable>(path: P, line: (answer: Answer<P>) => string): Promise<void> {
  try {
    console.log(`${path.padEnd(28)} ${line(await get(path))}`);
  } catch (error) {
    // A missing device or an unused feature is an ordinary answer with a reason.
    if (!(error instanceof ProblemError) || error.problem.status >= 500) throw error;
    console.log(`${path.padEnd(28)} ${error.problem.reason ?? error.problem.title}`);
  }
}

await show("/system/info", (info) => `${info.instance.name}, version ${info.version}`);
await show("/system/capabilities", (it) => Object.keys(it).join(", "));
await show("/devices", (it) => `${Object.values(it).filter((device) => device?.connected).length} connected`);
await show("/profiles", (it) => `${it.items.length} profiles`);
await show("/site", (it) => JSON.stringify(it));
await show("/night", (it) => Object.keys(it).join(", "));
await show("/images", (it) => `${it.items.length} images`);
await show("/jobs", (it) => `${it.items.length} jobs`);
await show("/prompts", (it) => `${it.length} open questions`);
await show("/guider/state", (it) => JSON.stringify(it).slice(0, 80));
await show("/guider/logs", (it) => `${it.length} guide logs`);
await show("/sequencer/state", (it) => it.status);
await show("/sequencer/item-types", (it) => `${it.length} instructions, conditions and triggers`);
await show("/sequences", (it) => `${it.length} saved sequences`);
await show("/scheduler", (it) => JSON.stringify(it).slice(0, 80));
await show("/scheduler/projects", (it) => JSON.stringify(it).slice(0, 80));
await show("/autofocus/reports", (it) => `${it.items.length} autofocus runs`);
await show("/flats/runs", (it) => `${it.items.length} flat runs`);
await show("/platesolve/solvers", (it) => JSON.stringify(it).slice(0, 80));
await show("/catalog/packs", (it) => `${it.length} catalogues`);
await show("/surveys/sources", (it) => `${it.length} sky surveys`);
await show("/landscapes", (it) => JSON.stringify(it).slice(0, 80));
await show("/coordination", (it) => JSON.stringify(it).slice(0, 80));
await show("/files", (it) => JSON.stringify(it).slice(0, 80));
await show("/indi/server", (it) => JSON.stringify(it).slice(0, 80));
await show("/phd2/profiles", (it) => JSON.stringify(it).slice(0, 80));
