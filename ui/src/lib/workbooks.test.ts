import { describe, expect, it } from "vitest";
import { cellSql, clock, leading, newTarget, validValue } from "./workbooks";

describe("workbooks", () => {
  it("normalizes SQL like the engine", () => {
    expect(cellSql("\n  \n  SELECT 1\n\nFROM t;\n\n")).toBe("  SELECT 1\n\nFROM t;");
    expect(cellSql("")).toBe("");
    expect(leading(" \n\n  x")).toBe(3);
    expect(leading("x\n\n")).toBe(0);
  });

  it("finds a free name", () => {
    expect(newTarget(["Result_1", "result_3"])).toBe("result_2");
  });

  it("checks values", () => {
    const ok = (paramType: "text" | "date" | "integer", value: string) => validValue({ paramType, value });
    expect([ok("date", "2026-02-28"), ok("date", "2026-02-30"), ok("date", "2026-2-1")]).toEqual([true, false, false]);
    expect([ok("integer", "-5"), ok("integer", "1.5"), ok("integer", "")]).toEqual([true, false, false]);
    expect(ok("text", "")).toBe(true);
  });

  it("shows the time of a run", () => {
    expect([clock(7400), clock(61_000)]).toEqual(["0:07", "1:01"]);
  });
});
