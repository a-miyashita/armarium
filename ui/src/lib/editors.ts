// The SQL editors of the consoles and the workbooks. Only the active tab is in the page. The state of the
// others (text, cursor, undo) stays here.
import { autocompletion } from "@codemirror/autocomplete";
import { PostgreSQL, sql, SQLite, type SQLNamespace } from "@codemirror/lang-sql";
import { Compartment, EditorState, Prec } from "@codemirror/state";
import { EditorView, keymap } from "@codemirror/view";
import { basicSetup } from "codemirror";
import { editorTheme } from "./editorTheme";
import { statementAt } from "./statement";

const language = new Compartment();
const states = new Map<string, EditorState>();
const views = new Map<string, EditorView>();

export interface EditorHandlers {
  onChange: (text: string) => void;
  onRun: () => void;
}

function languageFor(remote: boolean, schema: SQLNamespace) {
  return remote
    ? sql({ dialect: PostgreSQL, upperCaseKeywords: true, schema, defaultSchema: "public" })
    : sql({ dialect: SQLite, upperCaseKeywords: true, schema });
}

/** Shows an editor. Returns a function that removes it and keeps its state. */
export function mountEditor(id: string, parent: HTMLElement, text: string, remote: boolean, handlers: EditorHandlers) {
  const state =
    states.get(id) ??
    EditorState.create({
      doc: text,
      extensions: [
        basicSetup,
        editorTheme,
        language.of(languageFor(remote, {})),
        autocompletion({ activateOnTyping: true }),
        Prec.highest(
          keymap.of([
            {
              key: "Mod-Enter",
              run: () => {
                handlers.onRun();
                return true;
              },
            },
          ]),
        ),
        EditorView.updateListener.of((u) => {
          if (u.docChanged) handlers.onChange(u.state.doc.toString());
        }),
        EditorView.lineWrapping,
      ],
    });
  const view = new EditorView({ state, parent });
  views.set(id, view);
  return () => {
    states.set(id, view.state);
    views.delete(id);
    view.destroy();
  };
}

export function setCompletion(id: string, remote: boolean, schema: SQLNamespace) {
  views.get(id)?.dispatch({ effects: language.reconfigure(languageFor(remote, schema)) });
}

/** Replaces the selection. Returns false if the editor was not open yet: the caller changes the text. */
export function insertText(id: string, text: string): boolean {
  const view = views.get(id);
  const state = view?.state ?? states.get(id);
  if (!state) return false;
  const sel = state.selection.main;
  const spec = { changes: { from: sel.from, to: sel.to, insert: text }, selection: { anchor: sel.from + text.length } };
  if (view) {
    view.dispatch(spec);
    view.focus();
    return true;
  }
  states.set(id, state.update(spec).state);
  return true;
}

/** Replaces the whole text. */
export function replaceText(id: string, text: string, focus = true) {
  const view = views.get(id);
  if (view) {
    view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: text } });
    if (focus) view.focus();
    return;
  }
  const state = states.get(id);
  if (state) states.set(id, state.update({ changes: { from: 0, to: state.doc.length, insert: text } }).state);
}

/** The text of an editor that is not in the page, or undefined. */
export function editorText(id: string): string | undefined {
  return (views.get(id)?.state ?? states.get(id))?.doc.toString();
}

/** The text to run: the selection, or the statement at the cursor (`single`), or all the text. */
export function textToRun(id: string, single: boolean): { text: string; from: number } | null {
  const state = views.get(id)?.state ?? states.get(id);
  if (!state) return null;
  const sel = state.selection.main;
  if (!sel.empty) return { text: state.sliceDoc(sel.from, sel.to), from: sel.from };
  if (!single) return { text: state.doc.toString(), from: 0 };
  const s = statementAt(state, sel.head);
  return s && { text: state.sliceDoc(s.from, s.to), from: s.from };
}

/** Moves the cursor to an error. */
export function showPosition(id: string, offset: number) {
  const view = views.get(id);
  view?.dispatch({ selection: { anchor: Math.min(offset, view.state.doc.length) }, scrollIntoView: true });
}

export function forgetEditor(id: string) {
  states.delete(id);
}

/** Forgets all editors of a workbook. */
export function forgetEditors(prefix: string) {
  for (const id of states.keys()) if (id.startsWith(prefix)) states.delete(id);
}
