import { describe, expect, it } from "vitest";
import {
  defaultExtractName,
  limitOf,
  nextNumber,
  ownerOf,
  parseConsoles,
  peekName,
  quotePostgres,
  sameOwner,
  utf16Offset,
  type Console,
} from "./consoles";

const base: Console = { id: "a", connectionId: "c", number: 1, text: "", extractName: "x", rowLimit: "default", peek: null };

describe("consoles", () => {
  it("uses the first free number of the data source", () => {
    const list = [base, { ...base, id: "b", number: 3 }, { ...base, id: "d", connectionId: null, number: 2 }];
    expect(nextNumber(list, "c")).toBe(2);
    expect(nextNumber(list, null)).toBe(1);
  });

  it("makes extract names that need no quotes", () => {
    expect(defaultExtractName("pg-prod", ["PG_prod_extract_1", "sales"])).toBe("pg_prod_extract_2");
    expect(peekName("pg-prod", "order items")).toBe("pg_prod__order_items");
    expect(peekName("1pg", "売上")).toBe("_1pg__売上");
  });

  it("gives a peek its own owner until the name changes", () => {
    const peek = { ...base, peek: { extractName: "x", table: "t" } };
    expect(ownerOf(peek)).toEqual({ type: "peek", connectionId: "c" });
    expect(ownerOf({ ...peek, extractName: "y" })).toEqual({ type: "console", id: "a" });
    expect(sameOwner(ownerOf(peek), ownerOf({ ...peek, id: "b" }))).toBe(true);
    expect(sameOwner(ownerOf(base), ownerOf({ ...base, id: "b" }))).toBe(false);
    expect(sameOwner(null, ownerOf(base))).toBe(false);
  });

  it("finds the row limit", () => {
    expect(limitOf(base, undefined)).toBe(1000);
    expect(limitOf({ ...base, rowLimit: "all" }, undefined)).toBeNull();
    expect(limitOf({ ...base, rowLimit: 10000 }, undefined)).toBe(10000);
  });

  it("quotes PostgreSQL names", () => {
    expect(["orders", "Orders", "order", 'a"b'].map(quotePostgres)).toEqual(["orders", '"Orders"', '"order"', '"a""b"']);
  });

  it("ignores saved consoles that are not valid", () => {
    expect(parseConsoles(undefined)).toEqual([]);
    expect(parseConsoles([null, 3, { text: "no id" }, base, base])).toEqual([base]);
    expect(parseConsoles([{ id: "z", rowLimit: "x", peek: {} }])[0]).toMatchObject({ rowLimit: "default", peek: null, connectionId: null });
  });

  it("converts a character position to UTF-16", () => {
    expect(utf16Offset("SELECT '😀', x", 1)).toBe(0);
    expect(utf16Offset("SELECT '😀', x", 13)).toBe(13);
    expect(utf16Offset("ab", 99)).toBe(2);
  });
});
