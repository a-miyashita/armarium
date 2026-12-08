// Finds the SQL statement at the cursor (10. Remote sources and extracts, section 4.1).
import { ensureSyntaxTree, syntaxTree } from "@codemirror/language";
import type { EditorState } from "@codemirror/state";

/**
 * The range of the statement at `pos`. Between two statements, it is the statement before `pos`
 * (for example, after the semicolon). Null if the text has no statement.
 */
export function statementAt(state: EditorState, pos: number): { from: number; to: number } | null {
  const tree = ensureSyntaxTree(state, state.doc.length, 1000) ?? syntaxTree(state);
  let found: { from: number; to: number } | null = null;
  for (let n = tree.topNode.firstChild; n; n = n.nextSibling) {
    if (n.name !== "Statement") continue;
    if (found && n.from > pos) break;
    found = { from: n.from, to: n.to };
  }
  return found;
}
