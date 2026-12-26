// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Generates src/lib/core/api.d.ts from the OpenAPI snapshot of the API tests, which always
// matches the daemon in this tree (docs/api-snapshots/v1.json is only the frozen baseline).
// The generator is a package of its own in scripts/api-types: it needs TypeScript 5.
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const web = fileURLToPath(new URL("..", import.meta.url));
const snapshot = readFileSync(
  join(web, "../crates/api/tests/snapshots/foundation__openapi.snap"),
  "utf8",
);
// An insta snapshot is a front matter between two `---` lines, then the document.
const body = snapshot.replace(/^---\r?\n[\s\S]*?\r?\n---\r?\n/, "");
JSON.parse(body);
const dir = mkdtempSync(join(tmpdir(), "ferrosky-api-"));
try {
  const input = join(dir, "openapi.json");
  writeFileSync(input, body);
  execFileSync(
    process.execPath,
    [
      join(web, "scripts/api-types/node_modules/openapi-typescript/bin/cli.js"),
      input,
      "--default-non-nullable=false",
      "--empty-objects-unknown",
      "--output",
      join(web, "src/lib/core/api.d.ts"),
    ],
    { stdio: "inherit" },
  );
} finally {
  rmSync(dir, { recursive: true });
}
