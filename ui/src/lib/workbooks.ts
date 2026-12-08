// Small functions for workbooks (11. Workbooks).
import type { CellSpec } from "../bindings/CellSpec";
import type { ParamValue } from "../bindings/ParamValue";

/** The SQL as the engine keeps it: without blank lines at the start and without spaces at the end. */
export function cellSql(text: string): string {
  return text.slice(leading(text)).trimEnd();
}

/** The length of the blank lines at the start. */
export function leading(text: string): number {
  return /^(?:[ \t]*\n)*/.exec(text)![0].length;
}

/** The name that a cell makes, or null. */
export function targetOf(spec: CellSpec): string | null {
  return spec.kind === "remote" || spec.kind === "local" ? spec.target : null;
}

/** `result_N` with the first free N. Names are not case-sensitive. */
export function newTarget(used: Iterable<string>): string {
  const names = new Set([...used].map((n) => n.toLowerCase()));
  let n = 1;
  while (names.has(`result_${n}`)) n++;
  return `result_${n}`;
}

/** False if the value does not match the type of the parameter. The engine checks it again before a run. */
export function validValue({ paramType, value }: Pick<ParamValue, "paramType" | "value">): boolean {
  if (paramType === "integer") return /^[+-]?\d+$/.test(value.trim());
  if (paramType !== "date") return true;
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(value.trim());
  if (!m) return false;
  const d = new Date(`${m[0]}T00:00:00Z`);
  return !Number.isNaN(d.getTime()) && d.toISOString().startsWith(m[0]);
}

/** `0:07` */
export function clock(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}
