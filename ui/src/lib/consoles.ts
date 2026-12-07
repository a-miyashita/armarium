// Consoles: names, limits, and owners (10. Remote sources and extracts, sections 4 and 5).
import type { ConnectionInfo } from "../bindings/ConnectionInfo";
import type { ExtractOwner } from "../bindings/ExtractOwner";

/** "default" is the limit of the connection. */
export type RowLimit = number | "default" | "all";

/** An SQL editor that belongs to one data source. It is saved in `ui-state.json`. */
export interface Console {
  /** The extracts of a remote console have this ID as their owner. */
  id: string;
  /** `null` is Local. */
  connectionId: string | null;
  number: number;
  text: string;
  /** Only for a remote console. */
  extractName: string;
  rowLimit: RowLimit;
  /** The console shows a remote table after a double-click in the tree. */
  peek: { extractName: string; table: string } | null;
}

/** The number for a new console: the first free number of its data source. */
export function nextNumber(consoles: Console[], connectionId: string | null): number {
  const used = new Set(consoles.filter((c) => c.connectionId === connectionId && !c.peek).map((c) => c.number));
  let n = 1;
  while (used.has(n)) n++;
  return n;
}

/** Makes a part of an SQL name that needs no quotes: `pg-prod` becomes `pg_prod`. */
function nameFrom(text: string): string {
  const s = text.replace(/[^\p{L}\p{N}_]+/gu, "_");
  return /^\p{N}/u.test(s) ? `_${s}` : s;
}

/** `<connection>_extract_N` with the first free N. Names are not case-sensitive. */
export function defaultExtractName(connection: string, used: Iterable<string>): string {
  const names = new Set([...used].map((n) => n.toLowerCase()));
  const base = `${nameFrom(connection)}_extract_`;
  let n = 1;
  while (names.has(`${base}${n}`.toLowerCase())) n++;
  return `${base}${n}`;
}

export function peekName(connection: string, table: string): string {
  return nameFrom(`${connection}__${table}`);
}

/** A peek extract has its own owner, until the user gives it another name. */
export function ownerOf(c: Console): ExtractOwner {
  return c.peek && c.connectionId && c.peek.extractName === c.extractName
    ? { type: "peek", connectionId: c.connectionId }
    : { type: "console", id: c.id };
}

export function sameOwner(a: ExtractOwner | null | undefined, b: ExtractOwner): boolean {
  if (a?.type === "console" && b.type === "console") return a.id === b.id;
  return a?.type === "peek" && b.type === "peek" && a.connectionId === b.connectionId;
}

/** The limit for a run. `null` is "All rows". */
export function limitOf(c: Console, connection: ConnectionInfo | undefined): number | null {
  if (c.rowLimit === "all") return null;
  if (c.rowLimit === "default") return connection?.settings.rowLimit ?? 1000;
  return c.rowLimit;
}

/** PostgreSQL folds names without quotes to lower case, so other names need quotes. */
export function quotePostgres(name: string): string {
  return /^[a-z_][a-z0-9_]*$/.test(name) && !PG_RESERVED.has(name) ? name : `"${name.replace(/"/g, '""')}"`;
}

// The reserved key words of PostgreSQL 17, and the words that cannot be a table name.
const PG_RESERVED = new Set(
  "all analyse analyze and any array as asc asymmetric authorization binary both case cast check collate collation column concurrently constraint create cross current_catalog current_date current_role current_schema current_time current_timestamp current_user default deferrable desc distinct do else end except false fetch for foreign freeze from full grant group having ilike in initially inner intersect into is isnull join lateral leading left like limit localtime localtimestamp natural not notnull null offset on only or order outer overlaps placing primary references returning right select session_user similar some symmetric system_user table tablesample then to trailing true union unique user using variadic verbose when where window with".split(
    " ",
  ),
);

/** Reads the consoles of `ui-state.json`. Ignores entries that are not valid. */
export function parseConsoles(x: unknown): Console[] {
  if (!Array.isArray(x)) return [];
  const out: Console[] = [];
  for (const c of x as Partial<Console>[]) {
    if (!c || typeof c !== "object" || typeof c.id !== "string" || out.some((o) => o.id === c.id)) continue;
    const peek = c.peek;
    out.push({
      id: c.id,
      connectionId: typeof c.connectionId === "string" ? c.connectionId : null,
      number: typeof c.number === "number" ? c.number : 1,
      text: typeof c.text === "string" ? c.text : "",
      extractName: typeof c.extractName === "string" ? c.extractName : "",
      rowLimit: typeof c.rowLimit === "number" || c.rowLimit === "all" ? c.rowLimit : "default",
      peek: peek && typeof peek.extractName === "string" && typeof peek.table === "string" ? peek : null,
    });
  }
  return out;
}

/** The offset in UTF-16 code units of a character position (from 1) that PostgreSQL reports. */
export function utf16Offset(text: string, position: number): number {
  let offset = 0;
  let n = 1;
  for (const ch of text) {
    if (n++ >= position) break;
    offset += ch.length;
  }
  return offset;
}
