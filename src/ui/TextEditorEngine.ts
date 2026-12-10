import * as monaco from "monaco-editor";
import EditorWorker from "monaco-editor/esm/vs/editor/editor.worker?worker";
import CssWorker from "monaco-editor/esm/vs/language/css/css.worker?worker";
import HtmlWorker from "monaco-editor/esm/vs/language/html/html.worker?worker";
import JsonWorker from "monaco-editor/esm/vs/language/json/json.worker?worker";
import TypeScriptWorker from "monaco-editor/esm/vs/language/typescript/ts.worker?worker";
import type { Row } from "../api";
import { guessLanguage, normalize } from "../highlight";
import { t } from "../i18n";
import type { Key } from "../i18n";
import { MAC } from "../os";

self.MonacoEnvironment = {
  getWorker(_id, language) {
    switch (language) {
      case "css": case "less": case "scss": return new CssWorker();
      case "html": case "handlebars": case "razor": return new HtmlWorker();
      case "json": return new JsonWorker();
      case "typescript": case "javascript": return new TypeScriptWorker();
      default: return new EditorWorker();
    }
  },
};

type Editor = monaco.editor.IStandaloneCodeEditor;

/** What the editor does, by name, for its menu, its keys and its command palette (F1). */
export type Command = {
  label: Key; keys?: string; run: (editor: Editor) => void;
  /** The editor has it already, with these keys and in its palette. */
  builtIn?: true;
};

const trigger = (id: string) => (editor: Editor) => editor.trigger("folderai", id, null);

/**
 * Replaces the selected lines, or every line if nothing is selected, with what
 * `change` makes of them. `last` says that they run to the end of the text.
 */
function changeLines(change: (lines: string[], last: boolean) => string[]) {
  return (editor: Editor) => {
    const model = editor.getModel();
    const selection = editor.getSelection();
    if (!model || !selection) return;
    const whole = selection.isEmpty();
    const first = whole ? 1 : selection.startLineNumber;
    // A selection that ends at the start of a line leaves that line alone.
    const last = whole ? model.getLineCount()
      : selection.endColumn === 1 && selection.endLineNumber > first ? selection.endLineNumber - 1 : selection.endLineNumber;
    const range = new monaco.Range(first, 1, last, model.getLineMaxColumn(last));
    const before = model.getValueInRange(range).split("\n");
    const after = change(before, last === model.getLineCount());
    if (after.length === before.length && after.every((line, i) => line === before[i])) return;
    editor.pushUndoStop();
    editor.executeEdits("folderai", [{ range, text: after.join("\n") }]);
    editor.pushUndoStop();
  };
}

/**
 * Notepad++'s keys where they do not take one that macOS or the editor needs
 * more: on a Mac, ⌘Q quits, ⌘⇧↑ selects to the top and ⌥⇧← selects a word.
 */
export const COMMANDS = {
  find: { label: "textFind", keys: "Ctrl+F", run: trigger("actions.find"), builtIn: true },
  replace: { label: "textReplace", keys: MAC ? "Ctrl+Alt+F" : "Ctrl+H", run: trigger("editor.action.startFindReplaceAction"), builtIn: true },
  goToLine: { label: "textGoToLine", keys: "Ctrl+G", run: trigger("editor.action.gotoLine"), builtIn: true },
  palette: { label: "textCommands", keys: "F1", run: trigger("editor.action.quickCommand"), builtIn: true },
  duplicate: { label: "textDuplicateLine", keys: "Ctrl+D", run: trigger("editor.action.copyLinesDownAction") },
  deleteLine: { label: "textDeleteLine", keys: "Ctrl+L", run: trigger("editor.action.deleteLines") },
  moveUp: { label: "textMoveLineUp", keys: MAC ? "Alt+Up" : "Ctrl+Shift+Up", run: trigger("editor.action.moveLinesUpAction") },
  moveDown: { label: "textMoveLineDown", keys: MAC ? "Alt+Down" : "Ctrl+Shift+Down", run: trigger("editor.action.moveLinesDownAction") },
  join: { label: "textJoinLines", keys: "Ctrl+J", run: trigger("editor.action.joinLines") },
  sortUp: { label: "textSortAscending", run: trigger("editor.action.sortLinesAscending") },
  sortDown: { label: "textSortDescending", run: trigger("editor.action.sortLinesDescending") },
  dedupe: { label: "textRemoveDuplicates", run: trigger("editor.action.removeDuplicateLines") },
  // The empty line after the text's last line end is that line end, which stays.
  noBlank: {
    label: "textRemoveBlankLines",
    run: changeLines((lines, last) => {
      const end = last && lines.at(-1) === "" ? 1 : 0;
      return [...lines.slice(0, lines.length - end).filter((line) => line.trim() !== ""), ...(end ? [""] : [])];
    }),
  },
  upper: { label: "textUppercase", keys: "Ctrl+Shift+U", run: trigger("editor.action.transformToUppercase") },
  lower: { label: "textLowercase", keys: "Ctrl+U", run: trigger("editor.action.transformToLowercase") },
  title: { label: "textTitlecase", run: trigger("editor.action.transformToTitlecase") },
  trim: { label: "textTrimTrailing", run: changeLines((lines) => lines.map((line) => line.trimEnd())) },
  toSpaces: { label: "textIndentToSpaces", run: trigger("editor.action.indentationToSpaces") },
  toTabs: { label: "textIndentToTabs", run: trigger("editor.action.indentationToTabs") },
  comment: { label: "textToggleComment", keys: MAC ? "Ctrl+/" : "Ctrl+Q", run: trigger("editor.action.commentLine") },
  bracket: { label: "textMatchingBracket", keys: "Ctrl+B", run: trigger("editor.action.jumpToBracket") },
} satisfies Record<string, Command>;
export type CommandName = keyof typeof COMMANDS;

/** Alt with Shift and an arrow selects a block, as in Notepad++. */
const COLUMN_SELECT: [string, string][] = MAC ? [] : [
  ["Alt+Shift+Up", "cursorColumnSelectUp"], ["Alt+Shift+Down", "cursorColumnSelectDown"],
  ["Alt+Shift+Left", "cursorColumnSelectLeft"], ["Alt+Shift+Right", "cursorColumnSelectRight"],
];

const KEYS: Record<string, monaco.KeyCode> = {
  Up: monaco.KeyCode.UpArrow, Down: monaco.KeyCode.DownArrow, Left: monaco.KeyCode.LeftArrow, Right: monaco.KeyCode.RightArrow,
  "/": monaco.KeyCode.Slash,
};

/** "Ctrl+Shift+U" as Monaco's key code, with Ctrl as ⌘ on a Mac as everywhere in the app. */
export function keybinding(keys: string): number {
  const parts = keys.split("+");
  const key = parts.pop()!;
  const code = KEYS[key] ?? (monaco.KeyCode as unknown as Record<string, number>)[`Key${key}`];
  if (code === undefined) throw new Error(`No key code for ${keys}`);
  return parts.reduce((all, part) => all | ({ Ctrl: monaco.KeyMod.CtrlCmd, Shift: monaco.KeyMod.Shift, Alt: monaco.KeyMod.Alt })[part]!, code);
}

/** The languages the editor colors, by the name it shows, for choosing another. */
export const languages = () =>
  monaco.languages.getLanguages()
    .map((mode) => ({ id: mode.id, name: mode.aliases?.[0] ?? mode.id }))
    .sort((a, b) => a.name.localeCompare(b.name));

export type Options = { wrap: boolean; symbols: boolean; map: boolean; font: number };

const viewOptions = ({ wrap, symbols, map, font }: Options): monaco.editor.IEditorOptions => ({
  wordWrap: wrap ? "on" : "off",
  renderWhitespace: symbols ? "all" : "selection",
  renderControlCharacters: true,
  minimap: { enabled: map, renderCharacters: false },
  fontSize: font,
});

export function createEditor(host: HTMLElement, row: Row, contents: string, options: Options, label: string) {
  const guessed = guessLanguage(row.name, row.ext, contents).lang;
  const modes = monaco.languages.getLanguages();
  const filename = row.name.toLowerCase();
  const language = modes.find((mode) => mode.filenames?.some((name) => name.toLowerCase() === filename))
    ?? modes.find((mode) => mode.extensions?.includes(`.${row.ext}`))
    ?? modes.find((mode) => mode.id === guessed || mode.aliases?.some((name) => name.toLowerCase() === guessed));
  const model = monaco.editor.createModel(normalize(contents), language?.id ?? "plaintext");
  model.setEOL(monaco.editor.EndOfLineSequence.LF);
  const dark = matchMedia("(prefers-color-scheme: dark)");
  const syncTheme = () => monaco.editor.setTheme(dark.matches ? "vs-dark" : "vs");
  syncTheme();
  dark.addEventListener("change", syncTheme);
  const editor = monaco.editor.create(host, {
    model,
    ariaLabel: label,
    automaticLayout: true,
    fontFamily: "Cascadia Mono, Consolas, Menlo, monospace",
    lineNumbersMinChars: 3,
    lineDecorationsWidth: 6,
    folding: true,
    showFoldingControls: "mouseover",
    glyphMargin: false,
    overviewRulerLanes: 2,
    // The font size is the app's, and kept: Ctrl with the wheel changes it below.
    mouseWheelZoom: false,
    // Ctrl with a click adds a cursor, and Alt with a drag selects a block, as in Notepad++.
    multiCursorModifier: "ctrlCmd",
    scrollBeyondLastLine: false,
    smoothScrolling: true,
    tabCompletion: "on",
    fixedOverflowWidgets: true,
    ...viewOptions(options),
  });
  const actions = [
    ...Object.entries(COMMANDS).filter(([, command]: [string, Command]) => !command.builtIn).map(([id, command]: [string, Command]) => editor.addAction({
      id: `folderai.${id}`,
      label: t(command.label),
      keybindings: command.keys ? [keybinding(command.keys)] : undefined,
      run: () => command.run(editor),
    })),
    ...COLUMN_SELECT.map(([keys, id]) => editor.addAction({
      id: `folderai.${id}`, label: id, keybindings: [keybinding(keys)], run: trigger(id),
    })),
  ];
  return {
    editor, model, language: language?.aliases?.[0] ?? language?.id ?? "Plain Text", languageId: model.getLanguageId(),
    setOptions: (next: Options) => editor.updateOptions(viewOptions(next)),
    setLanguage: (id: string) => monaco.editor.setModelLanguage(model, id),
    run(name: CommandName) {
      editor.focus();
      COMMANDS[name].run(editor);
    },
    dispose() {
      dark.removeEventListener("change", syncTheme);
      for (const action of actions) action.dispose();
      editor.dispose();
      model.dispose();
    },
  };
}
