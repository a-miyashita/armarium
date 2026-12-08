// The colors of the SQL editors. CodeMirror has fixed light and dark colors, and it uses the light ones
// by default. Here, all colors are CSS variables (`styles.css`), so the editors follow the theme of the
// application without a new configuration.
import { HighlightStyle, syntaxHighlighting } from "@codemirror/language";
import { EditorView } from "@codemirror/view";
import { tags } from "@lezer/highlight";

const highlight = HighlightStyle.define([
  { tag: tags.keyword, color: "var(--sql-keyword)" },
  { tag: tags.bool, color: "var(--sql-bool)" },
  { tag: tags.number, color: "var(--sql-number)" },
  { tag: tags.string, color: "var(--sql-string)" },
  { tag: tags.special(tags.string), color: "var(--sql-quoted-name)" },
  { tag: tags.typeName, color: "var(--sql-type)" },
  { tag: tags.comment, color: "var(--sql-comment)" },
]);

const theme = EditorView.theme({
  ".cm-content": { caretColor: "var(--fg)" },
  ".cm-cursor, .cm-dropCursor": { borderLeftColor: "var(--fg)" },
  ".cm-selectionBackground": { background: "var(--editor-sel)" },
  // The same selector as in CodeMirror. A shorter one does not win.
  "&.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground": { background: "var(--editor-sel)" },
  ".cm-selectionMatch": { backgroundColor: "var(--editor-match)" },
  ".cm-searchMatch": { backgroundColor: "var(--editor-search)" },
  ".cm-searchMatch-selected": { backgroundColor: "var(--editor-search-sel)" },
  ".cm-foldPlaceholder": { background: "var(--bg-3)", borderColor: "var(--border)", color: "var(--fg-2)" },
  ".cm-tooltip": { background: "var(--bg-2)", color: "var(--fg)", border: "1px solid var(--border)" },
  ".cm-tooltip-autocomplete ul li[aria-selected]": { background: "var(--accent)", color: "var(--accent-fg)" },
  ".cm-panels": { background: "var(--bg-2)", color: "var(--fg)" },
  ".cm-panels-top": { borderBottom: "1px solid var(--border)" },
  ".cm-panels-bottom": { borderTop: "1px solid var(--border)" },
  ".cm-button": { background: "var(--bg-3)", border: "1px solid var(--border)" },
  ".cm-textfield": { background: "var(--bg)", border: "1px solid var(--border)" },
});

export const editorTheme = [theme, syntaxHighlighting(highlight)];
