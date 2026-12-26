// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
//
// Generates crates/astrometry/tests/data/{atlas_bodies,atlas_comets}.csv by running the Celestia
// Atlas (MIT, astronomy-engine 2.1.19) JavaScript. Usage:
//   ATLAS_DIR=/path/to/celestia_atlas node gen_ephem.mjs
// Epochs and sites are deterministic (seeded LCG), 1990-2050.
import { writeFileSync, readFileSync, mkdirSync } from "node:fs";
import { pathToFileURL } from "node:url";
import path from "node:path";

const atlas = process.env.ATLAS_DIR ?? path.resolve("../../reference/celestia_atlas");
const load = (p) => import(pathToFileURL(path.join(atlas, p)).href);
const { getSolarSystemObjects, getJupiterMoonObjects } = await load("src/core/solar-system.js");
const { getCometObjects } = await load("src/core/comets.js");
const comets = JSON.parse(readFileSync(path.join(atlas, "data/comets.json"), "utf8")).objects;

let state = 20260101n;
const rnd = () => {
  state = (state * 6364136223846793005n + 1442695040888963407n) & 0xffffffffffffffffn;
  return Number(state >> 11n) / 2 ** 53;
};
const sites = [
  [-23.437, -68.179, 2430],
  [48.2, 11.6, 520],
  [0.0, 90.0, 0],
  [-33.9, 151.2, 20],
  [64.8, -147.7, 130],
  [28.76, -17.89, 2330],
];
const start = Date.UTC(1990, 0, 1);
const span = Date.UTC(2050, 0, 1) - start;
const epochs = Array.from({ length: 48 }, () => Math.round(start + rnd() * span));
epochs.push(Date.UTC(2000, 0, 1, 12), Date.UTC(2026, 10, 22, 0));
epochs.sort((a, b) => a - b);
const iso = (ms) => new Date(ms).toISOString().replace(".000Z", "Z");

const out = ["utc,latitude,longitude,elevation,body,ra_deg,dec_deg,distance_au,magnitude,phase"];
epochs.forEach((ms, i) => {
  const site = sites[i % sites.length];
  const observer = { latitudeDeg: site[0], longitudeDeg: site[1], elevationM: site[2] };
  for (const o of [...getSolarSystemObjects(ms, observer), ...getJupiterMoonObjects(ms, observer)]) {
    out.push([iso(ms), ...site, o.name, o.raDeg, o.decDeg, o.distanceAu, o.magnitude, o.phaseFraction ?? ""].join(","));
  }
});

const picked = comets.filter((_, i) => i % 40 === 0);
const cometOut = ["id,perihelion_tt,q_au,eccentricity,arg_deg,node_deg,incl_deg,abs_mag,slope,utc,latitude,longitude,elevation,ra_deg,dec_deg,distance_au,heliocentric_au,magnitude"];
epochs.filter((_, i) => i % 3 === 0).forEach((ms, i) => {
  const site = sites[(i + 2) % sites.length];
  const observer = { latitudeDeg: site[0], longitudeDeg: site[1], elevationM: site[2] };
  for (const c of getCometObjects(ms, observer, picked)) {
    const e = picked.find((p) => p.id === c.id);
    cometOut.push([c.id, e.perihelionTt, e.qAu, e.eccentricity, e.argumentPerihelionDeg, e.ascendingNodeDeg,
      e.inclinationDeg, e.absoluteMagnitude ?? "", e.slope ?? "", iso(ms), ...site, c.raDeg, c.decDeg,
      c.distanceAu, c.heliocentricDistanceAu, c.magnitude ?? ""].join(","));
  }
});

const dir = path.resolve("../../crates/astrometry/tests/data");
mkdirSync(dir, { recursive: true });
writeFileSync(path.join(dir, "atlas_bodies.csv"), out.join("\n") + "\n");
writeFileSync(path.join(dir, "atlas_comets.csv"), cometOut.join("\n") + "\n");
// Bundled comet catalogue (tab separated) embedded by ferrosky_astrometry::ephem::catalog.
const TAB = String.fromCharCode(9);
const NL = String.fromCharCode(10);
const cell = (v) => (v === undefined || v === null ? "" : String(v));
const header = ["id", "name", "designation", "perihelion_tt", "q_au", "eccentricity", "arg_deg", "node_deg", "incl_deg", "abs_mag", "slope", "elements_epoch"];
const tsv = [header.join(TAB)];
for (const c of comets) {
  tsv.push([c.id, c.name, c.packedDesignation, c.perihelionTt, c.qAu, c.eccentricity, c.argumentPerihelionDeg,
    c.ascendingNodeDeg, c.inclinationDeg, c.absoluteMagnitude, c.slope, c.epochDate].map(cell).join(TAB));
}
writeFileSync(path.resolve("../../crates/astrometry/src/ephem/comets.tsv"), tsv.join(NL) + NL);
console.log(out.length - 1, "body rows;", cometOut.length - 1, "comet rows;", picked.length, "comets");
