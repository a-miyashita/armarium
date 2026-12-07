import { PostgreSQL, sql } from "@codemirror/lang-sql";
import { EditorState } from "@codemirror/state";
import { describe, expect, it } from "vitest";
import { statementAt } from "./statement";

/** `|` is the cursor. */
function at(text: string): string | null {
  const pos = text.indexOf("|");
  const doc = text.replace("|", "");
  const s = statementAt(EditorState.create({ doc, extensions: sql({ dialect: PostgreSQL }) }), pos);
  return s && doc.slice(s.from, s.to);
}

describe("statementAt", () => {
  it("finds the statement at the cursor", () => {
    expect(at("SELECT 1; SEL|ECT 2; SELECT 3")).toBe("SELECT 2;");
    expect(at("|SELECT 1; SELECT 2")).toBe("SELECT 1;");
    expect(at("SELECT 1;|\n\nSELECT 2")).toBe("SELECT 1;");
    expect(at("SELECT 1;\n|\nSELECT 2")).toBe("SELECT 1;");
    expect(at("SELECT 1;\nSELECT 2\n\n|")).toBe("SELECT 2");
  });
  it("ignores semicolons in strings and comments", () => {
    expect(at("SELECT ';', $$a;b$$ /* ; */ FROM t -- ;\n WHERE |x; SELECT 2")).toBe(
      "SELECT ';', $$a;b$$ /* ; */ FROM t -- ;\n WHERE x;",
    );
  });
  it("returns null without a statement", () => {
    expect(at("|")).toBeNull();
    expect(at("-- only a comment|")).toBeNull();
  });
});
