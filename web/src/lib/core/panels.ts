// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Panels of plugins as data (API.md section 22, `crates/plugin-meta/src/panel.rs`): reading the
// description, JSON pointers, chart lines and form fields. Nothing here touches the network.

export type Placement = "rigTab" | "imagingSide" | "toolsPage";
export type Method = "POST" | "PUT" | "DELETE";

export type Source =
  | { route: string; pointer: string; everyS: number }
  | { event: string; pointer: string };

export interface Series {
  label: string;
  source: Source;
}

export interface Column {
  title: string;
  pointer: string;
}

export type Schema = Record<string, unknown>;

export type Item =
  | { type: "text"; text: string }
  | { type: "value"; label: string; source: Source; unit?: string; decimals?: number }
  | { type: "chart"; title: string; series: Series[]; unit?: string; points: number }
  | { type: "table"; title?: string; source: Source; columns: Column[] }
  | { type: "image"; label: string; route: string; everyS?: number }
  | { type: "button"; label: string; route: string; method: Method; body: unknown; confirm?: string }
  | { type: "form"; title?: string; schema: Schema; route: string; method: Method; submit: string }
  | { type: "unknown"; kind: string };

export interface Panel {
  id: string;
  title: string;
  placement: Placement;
  items: Item[];
}

export const MAX_ROWS = 200;
export const MAX_CELL = 200;
const DEFAULT_EVERY_S = 5;
const DEFAULT_POINTS = 120;

export function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** Whether a route stays below `/plugins/{id}/api` (the rule of the manifest). */
export function safeRoute(route: unknown): route is string {
  if (typeof route !== "string" || route.length > 200 || !route.startsWith("/")) return false;
  if (!/^[\x21-\x7e]+$/.test(route) || /[\\#%"]/.test(route)) return false;
  const path = route.split("?")[0] ?? "";
  return path
    .slice(1)
    .split("/")
    .every((part) => part !== "" && part !== "." && part !== "..");
}

/** A description that breaks a rule. */
class Invalid extends Error {}

function text(value: unknown): string {
  if (typeof value !== "string") throw new Invalid();
  return value;
}

const optional = <K extends string>(key: K, value: unknown) =>
  (value === undefined || value === null ? {} : { [key]: text(value) }) as { [P in K]?: string };

function route(value: unknown): string {
  if (!safeRoute(value)) throw new Invalid();
  return value;
}

function seconds(value: unknown, fallback: number): number {
  const every = value ?? fallback;
  if (typeof every !== "number" || every < 1 || every > 3600) throw new Invalid();
  return every;
}

function method(value: unknown): Method {
  const name = value ?? "POST";
  if (name !== "POST" && name !== "PUT" && name !== "DELETE") throw new Invalid();
  return name;
}

function source(value: unknown): Source {
  if (!isObject(value)) throw new Invalid();
  const at = text(value.pointer ?? "");
  if (value.route !== undefined) {
    return { route: route(value.route), pointer: at, everyS: seconds(value.everyS, DEFAULT_EVERY_S) };
  }
  return { event: text(value.event), pointer: at };
}

function list(value: unknown): Record<string, unknown>[] {
  if (!Array.isArray(value) || !value.every(isObject)) throw new Invalid();
  return value;
}

function item(raw: unknown): Item {
  if (!isObject(raw)) throw new Invalid();
  const kind = text(raw.type);
  switch (kind) {
    case "text":
      return { type: kind, text: text(raw.text) };
    case "value":
      return {
        type: kind,
        label: text(raw.label),
        source: source(raw.source),
        ...optional("unit", raw.unit),
        ...(typeof raw.decimals === "number" ? { decimals: Math.min(6, Math.max(0, raw.decimals)) } : {}),
      };
    case "chart":
      return {
        type: kind,
        title: text(raw.title),
        series: list(raw.series).map((s) => ({ label: text(s.label), source: source(s.source) })),
        ...optional("unit", raw.unit),
        points: typeof raw.points === "number" ? Math.min(2000, Math.max(2, raw.points)) : DEFAULT_POINTS,
      };
    case "table":
      return {
        type: kind,
        ...optional("title", raw.title),
        source: source(raw.source),
        columns: list(raw.columns).map((c) => ({ title: text(c.title), pointer: text(c.pointer ?? "") })),
      };
    case "image":
      return {
        type: kind,
        label: text(raw.label),
        route: route(raw.route),
        ...(raw.everyS === undefined || raw.everyS === null ? {} : { everyS: seconds(raw.everyS, 0) }),
      };
    case "button":
      return {
        type: kind,
        label: text(raw.label),
        route: route(raw.route),
        method: method(raw.method),
        body: raw.body ?? null,
        ...optional("confirm", raw.confirm),
      };
    case "form":
      if (!isObject(raw.schema)) throw new Invalid();
      return {
        type: kind,
        ...optional("title", raw.title),
        schema: raw.schema,
        route: route(raw.route),
        method: method(raw.method),
        submit: text(raw.submit),
      };
    default:
      return { type: "unknown", kind };
  }
}

function panel(raw: unknown): Panel {
  if (!isObject(raw)) throw new Invalid();
  const placement = raw.placement;
  if (placement !== "rigTab" && placement !== "imagingSide" && placement !== "toolsPage") throw new Invalid();
  if (!Array.isArray(raw.items)) throw new Invalid();
  return { id: text(raw.id), title: text(raw.title), placement, items: raw.items.map(item) };
}

/** The panels of one plugin; none when this version cannot read one of them. */
export function parsePanels(raw: readonly unknown[]): Panel[] {
  try {
    return raw.map(panel);
  } catch (error) {
    if (error instanceof Invalid) return [];
    throw error;
  }
}

/** The sources an item reads. */
export function sources(entry: Item): Source[] {
  if (entry.type === "value" || entry.type === "table") return [entry.source];
  if (entry.type === "chart") return entry.series.map((s) => s.source);
  return [];
}

/** RFC 6901: the value at `path`, or `undefined` when there is none. */
export function pointer(value: unknown, path: string): unknown {
  if (path === "") return value;
  if (!path.startsWith("/")) return undefined;
  let at = value;
  for (const token of path.slice(1).split("/")) {
    const key = token.replaceAll("~1", "/").replaceAll("~0", "~");
    if (Array.isArray(at)) at = /^(0|[1-9]\d*)$/.test(key) ? at[Number(key)] : undefined;
    else if (isObject(at) && Object.hasOwn(at, key)) at = at[key];
    else return undefined;
  }
  return at;
}

export type Point = readonly [number, number];

const finite = (value: unknown): value is number => typeof value === "number" && Number.isFinite(value);

/** A point of a list: a number at its index, or an `[x, y]` pair. */
function point(entry: unknown, index: number): Point | null {
  if (Array.isArray(entry)) {
    const [x, y] = entry as unknown[];
    return finite(x) && finite(y) ? [x, y] : null;
  }
  return finite(entry) ? [index, entry] : null;
}

/** A list replaces the line, a number is added at time `now`; anything else changes nothing. */
export function extendLine(line: readonly Point[], value: unknown, now: number, limit: number): readonly Point[] {
  if (Array.isArray(value)) {
    return value
      .map(point)
      .filter((p): p is Point => p !== null)
      .slice(0, limit);
  }
  return finite(value) ? [...line, [now, value] as const].slice(-limit) : line;
}

/** Lines with their own x positions as one x axis (ascending) and one value list per line. */
export function chartData(lines: ReadonlyArray<readonly Point[]>): { x: number[]; values: (number | null)[][] } {
  const x = [...new Set(lines.flatMap((line) => line.map((p) => p[0])))].sort((a, b) => a - b);
  const values = lines.map((line) => {
    const at = new Map(line);
    return x.map((position) => at.get(position) ?? null);
  });
  return { x, values };
}

/** Cut long text. */
export function short(value: string): string {
  const characters = Array.from(value.slice(0, MAX_CELL * 2 + 2));
  return characters.length > MAX_CELL ? `${characters.slice(0, MAX_CELL).join("")}...` : value;
}

// Forms: the JSON Schema subset of `crates/plugin-meta/src/schema.rs`.

export type FieldKind = "choice" | "check" | "text" | "integer" | "number" | "json";

export interface FormField {
  path: string[];
  title: string;
  help?: string;
  kind: FieldKind;
  /** The schema of the value, without its `null` alternative. */
  schema: Schema;
}

/** The schema's defaults, filled into `value`. */
export function withDefaults(schema: unknown, value: unknown): unknown {
  if (!isObject(value) || !isObject(schema) || !isObject(schema.properties)) return value;
  const out: Record<string, unknown> = { ...value };
  for (const [name, definition] of Object.entries(schema.properties)) {
    if (!isObject(definition)) continue;
    if (Object.hasOwn(value, name)) out[name] = withDefaults(definition, value[name]);
    else if (definition.default !== undefined) out[name] = withDefaults(definition, definition.default);
    else if (definition.properties !== undefined) {
      const filled = withDefaults(definition, {}) as Record<string, unknown>;
      const required = Array.isArray(definition.required) ? (definition.required as string[]) : [];
      if (Object.keys(filled).length > 0 && required.every((key) => Object.hasOwn(filled, key))) out[name] = filled;
    }
  }
  return out;
}

function hasType(schema: Schema, name: string): boolean {
  return schema.type === name || (Array.isArray(schema.type) && schema.type.includes(name));
}

/** `x or null` as `x`. */
function withoutNull(schema: Schema): Schema {
  const parts = (schema.oneOf ?? schema.anyOf) as unknown;
  if (Array.isArray(parts) && parts.every(isObject)) {
    const rest = parts.filter((part) => !hasType(part, "null"));
    if (rest.length === 1 && parts.length <= 2) {
      const { oneOf: _one, anyOf: _any, ...own } = schema;
      return { ...own, ...rest[0] };
    }
  }
  return schema;
}

function kindOf(schema: Schema): FieldKind {
  if (Array.isArray(schema.enum)) return "choice";
  if (hasType(schema, "boolean")) return "check";
  if (hasType(schema, "string")) return "text";
  if (hasType(schema, "integer")) return "integer";
  if (hasType(schema, "number")) return "number";
  return "json";
}

/** `maxAttempts` as "Max Attempts", like the desktop app. */
function labelOf(key: string): string {
  const spaced = key.replace(/[-_]/g, " ").replace(/(\p{Ll})(\p{Lu})/gu, "$1 $2");
  return spaced.charAt(0).toUpperCase() + spaced.slice(1);
}

/** The members in the order that the author gives in `x-ferrosky-order`; the others follow. */
function ordered(schema: Schema): [string, unknown][] {
  const properties = Object.entries(isObject(schema.properties) ? schema.properties : {});
  const order = schema["x-ferrosky-order"];
  if (!Array.isArray(order)) return properties;
  const place = (name: string) => (order.includes(name) ? order.indexOf(name) : order.length);
  return properties.sort(([a], [b]) => place(a) - place(b));
}

/** One flat list of fields; members of nested objects are named "Parent / Child". */
export function formFields(schema: Schema, path: string[] = [], titles: string[] = []): FormField[] {
  return ordered(schema).flatMap(([key, raw]) => {
    if (!isObject(raw) || raw.readOnly === true || path.length > 12) return [];
    const definition = withoutNull(raw);
    const title = typeof definition.title === "string" ? definition.title : labelOf(key);
    const at = [...path, key];
    const names = [...titles, title];
    if (isObject(definition.properties)) return formFields(definition, at, names);
    return [
      {
        path: at,
        title: names.join(" / "),
        ...(typeof definition.description === "string" ? { help: definition.description } : {}),
        kind: kindOf(definition),
        schema: definition,
      },
    ];
  });
}

export function valueAt(values: unknown, path: readonly string[]): unknown {
  return path.reduce<unknown>((at, key) => (isObject(at) ? at[key] : undefined), values);
}

/** A copy with the member at `path` set, or removed for `undefined`. */
export function setAt(
  values: Record<string, unknown>,
  path: readonly string[],
  value: unknown,
): Record<string, unknown> {
  const [key, ...rest] = path;
  if (key === undefined) return values;
  const out = { ...values };
  if (rest.length === 0) {
    if (value === undefined) delete out[key];
    else out[key] = value;
    return out;
  }
  const child = setAt(isObject(out[key]) ? out[key] : {}, rest, value);
  if (Object.keys(child).length === 0) delete out[key];
  else out[key] = child;
  return out;
}
