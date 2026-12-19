import * as monaco from "monaco-editor";
import EditorWorker from "monaco-editor/esm/vs/editor/editor.worker?worker";
import CssWorker from "monaco-editor/esm/vs/language/css/css.worker?worker";
import HtmlWorker from "monaco-editor/esm/vs/language/html/html.worker?worker";
import JsonWorker from "monaco-editor/esm/vs/language/json/json.worker?worker";
import TypeScriptWorker from "monaco-editor/esm/vs/language/typescript/ts.worker?worker";
import type { ComparedFile, Row } from "../api";
import { guessLanguage, normalize } from "../highlight";
import { locale, t } from "../i18n";
import type { Key } from "../i18n";
import { MAC, WINDOWS } from "../os";
import {
  columnValues, compactJson, CONVERSIONS, endingOf, invertCase, lineEnding, removeDuplicates, sentenceCase, SORTS, tabsToSpaces, whereFrom, withEnding,
} from "../textEditing";
import CompareWorker from "../compare.worker?worker";
import { filters, type Mark, type Rules } from "../compareRules";
import { blockEdits, editEndings, lineRange, type Change, type Column as Side } from "../lineCompare";
import type { Column, Conversion } from "../textEditing";
import { adjust, chosen, initial, lineEdit, stateOf, type Choice, type Chunk, type Sources, type Span, type State } from "../threeWay";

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
type Model = monaco.editor.ITextModel;

/** What the editor shows beside the text: the panels below it and its messages. */
export type Ui = {
  panel: (kind: "find" | "column") => void;
  message: (text: string, error?: boolean) => void;
};

/** An editor with the marks it keeps on its text. */
export type Tools = { editor: Editor; model: Model; bookmarks: Bookmarks; highlights: Highlights; ui: Ui };

/** What the editor does, by name, for its menu, its keys and its command palette (F1). */
export type Command = {
  label: Key; keys?: string; run: (tools: Tools) => void;
  /** Other keys that do it too, which the menu does not show. */
  also?: string[];
  /** The editor has it already, with these keys and in its palette. */
  builtIn?: true;
  /** Whether it can do anything for this text, as formatting needs a formatter for its language. */
  available?: (tools: Tools) => boolean;
};

const trigger = (id: string) => ({ editor }: Tools) => editor.trigger("folderai", id, null);
const supported = (id: string) => ({ editor }: Tools) => editor.getAction(id)?.isSupported() ?? false;

/** Lines on the clipboard end as the system's do. */
const CLIP_ENDING = WINDOWS ? "\r\n" : "\n";

/** The lines a selection covers: one that ends at the start of a line leaves that line alone. */
function linesOf(selection: monaco.Selection) {
  const first = selection.startLineNumber;
  const last = selection.endColumn === 1 && selection.endLineNumber > first ? selection.endLineNumber - 1 : selection.endLineNumber;
  return [first, last] as const;
}

/**
 * Replaces the selected lines, or every line if nothing is selected, with what
 * `change` makes of them. The empty line after the text's last line end is
 * that line end, which stays where it is.
 */
function changeLines(change: (lines: string[], tools: Tools) => string[] | Moved) {
  return (tools: Tools) => {
    const { editor, model, bookmarks } = tools;
    const selection = editor.getSelection();
    if (!selection) return;
    const whole = selection.isEmpty();
    const [first, last] = whole ? [1, model.getLineCount()] : linesOf(selection);
    const range = new monaco.Range(first, 1, last, model.getLineMaxColumn(last));
    const before = model.getValueInRange(range).split("\n");
    const end = last === model.getLineCount() && before.length > 1 && before.at(-1) === "" ? 1 : 0;
    const lines = before.slice(0, before.length - end);
    const result = change(lines, tools);
    const changed = Array.isArray(result) ? result : result.lines;
    const after = [...changed, ...(end ? [""] : [])];
    if (after.length === before.length && after.every((line, i) => line === before[i])) return;
    const from = Array.isArray(result) ? whereFrom(lines, changed) : result.from;
    const marked = new Set(bookmarks.lines());
    bookmarks.keep();
    editor.pushUndoStop();
    editor.executeEdits("folderai", [{ range, text: after.join("\n") }]);
    editor.pushUndoStop();
    // The marks go with their lines, wherever these were put. The line end at the last line stays last.
    if (from) bookmarks.set([
      ...[...marked].flatMap((line) => line < first ? [line]
        : line > last ? [line + after.length - before.length]
        : line - first === lines.length ? [first + changed.length]
        : []),
      ...from.flatMap((was, i) => (marked.has(first + was) ? [first + i] : [])),
    ]);
    bookmarks.keep();
  };
}

/** Lines and, for each, the place among the lines it was at. */
type Moved = { lines: string[]; from: number[] };

/** Puts the lines in the order `order` puts their places in, with lines of the same text told apart. */
const moveLines = (order: (places: number[]) => number[]) => changeLines((lines): Moved => {
  const from = order(lines.map((_, i) => i));
  return { lines: from.map((i) => lines[i]), from };
});

/**
 * Replaces each selection with what `change` makes of its text. Without a
 * selection it takes the word at each cursor, or the whole text. A change that
 * throws leaves the text as it was and says so.
 */
function changeSelections(change: (text: string) => string, without: "word" | "all", failed?: Key) {
  return ({ editor, model, ui }: Tools) => {
    const selections = editor.getSelections() ?? [];
    const chosen = selections.filter((s) => !s.isEmpty());
    const ranges: monaco.IRange[] = chosen.length ? chosen
      : without === "all" ? [model.getFullModelRange()]
      : selections.flatMap((s) => {
        const word = model.getWordAtPosition(s.getPosition());
        return word ? [new monaco.Range(s.startLineNumber, word.startColumn, s.startLineNumber, word.endColumn)] : [];
      });
    let edits: monaco.editor.IIdentifiedSingleEditOperation[];
    try {
      edits = ranges.map((range) => ({ range, text: change(model.getValueInRange(range)) }));
    } catch {
      if (failed) ui.message(t(failed), true);
      return;
    }
    if (edits.every((edit) => edit.text === model.getValueInRange(edit.range))) return;
    editor.pushUndoStop();
    editor.executeEdits("folderai", edits, chosen.length ? (inverse) => inverse.map(({ range }) => monaco.Selection.fromRange(monaco.Range.lift(range), 0)) : undefined);
    editor.pushUndoStop();
  };
}

/** Removes whole lines, as few edits as there are runs of them. */
function deleteLines(editor: Editor, model: Model, lines: number[]) {
  if (!lines.length) return;
  const runs: [number, number][] = [];
  for (const line of lines) {
    const run = runs.at(-1);
    if (run && run[1] === line - 1) run[1] = line;
    else runs.push([line, line]);
  }
  const count = model.getLineCount();
  const edits = runs.map(([a, b]) => ({
    text: "",
    range: b < count ? new monaco.Range(a, 1, b + 1, 1)
      : a > 1 ? new monaco.Range(a - 1, model.getLineMaxColumn(a - 1), b, model.getLineMaxColumn(b))
      : new monaco.Range(1, 1, b, model.getLineMaxColumn(b)),
  }));
  editor.pushUndoStop();
  editor.executeEdits("folderai", edits);
  editor.pushUndoStop();
}

function copyLines(model: Model, lines: number[], ui: Ui) {
  if (!lines.length) return ui.message(t("textNoBookmarks"), true);
  const text = lines.map((line) => model.getLineContent(line)).join(CLIP_ENDING);
  navigator.clipboard.writeText(text).then(() => ui.message(t("textCopiedLines", lines.length)), () => ui.message(t("err_io"), true));
}

const BOOKMARK: monaco.editor.IModelDecorationOptions = {
  isWholeLine: true,
  glyphMarginClassName: "text-editor-bookmark",
  overviewRuler: { color: "#2f7de1", position: monaco.editor.OverviewRulerLane.Left },
  minimap: { color: "#2f7de1", position: monaco.editor.MinimapPosition.Gutter },
  // Text typed at the start of the line, or a new line made there, pushes the mark along with the line.
  stickiness: monaco.editor.TrackedRangeStickiness.NeverGrowsWhenTypingAtEdges,
};

/** Lines marked in the margin, as Notepad++ does, which stay with their text as it is edited. */
function bookmarksOf(editor: Editor, model: Model) {
  const marks = editor.createDecorationsCollection();
  const lines = () => [...new Set(marks.getRanges().map((r) => r.startLineNumber))].sort((a, b) => a - b);
  /** The marked lines at the versions of the text around a change that moved lines, for undo and redo to put back. */
  const kept = new Map<number, number[]>();
  const set = (next: Iterable<number>) => {
    marks.set([...new Set(next)].map((line) => ({ range: new monaco.Range(line, 1, line, model.getLineMaxColumn(line)), options: BOOKMARK })));
    const version = model.getAlternativeVersionId();
    if (kept.has(version)) kept.set(version, lines());
  };
  const tidy = model.onDidChangeContent((e) => {
    const back = (e.isUndoing || e.isRedoing) && kept.get(model.getAlternativeVersionId());
    if (back) set(back);
    // A line split in two keeps its mark on its first part only.
    else if (marks.getRanges().some((r) => r.startLineNumber !== r.endLineNumber)) set(lines());
  });
  /** The lines that are not marked, but for the empty line after the last line end, which is that line end. */
  const others = () => {
    const now = new Set(lines());
    const count = model.getLineCount();
    const last = count > 1 && model.getLineLength(count) === 0 ? count - 1 : count;
    return Array.from({ length: last }, (_, i) => i + 1).filter((line) => !now.has(line));
  };
  const go = (forward: boolean) => {
    const all = lines();
    if (!all.length) return;
    const here = editor.getPosition()?.lineNumber ?? 1;
    const line = forward ? all.find((l) => l > here) ?? all[0] : all.findLast((l) => l < here) ?? all.at(-1)!;
    editor.setPosition({ lineNumber: line, column: 1 });
    editor.revealLineInCenterIfOutsideViewport(line);
  };
  return {
    lines, set,
    /** Remembers the marks at this version of the text, to be put back when undo or redo comes back to it. */
    keep: () => void kept.set(model.getAlternativeVersionId(), lines()),
    toggle(at: number[]) {
      const now = new Set(lines());
      for (const line of new Set(at)) if (!now.delete(line)) now.add(line);
      set(now);
    },
    next: () => go(true),
    previous: () => go(false),
    clear: () => set([]),
    invert: () => set(others()),
    others,
    dispose() {
      tidy.dispose();
      marks.clear();
    },
  };
}
export type Bookmarks = ReturnType<typeof bookmarksOf>;

/** Notepad++'s five colors for marking every place a word is used. */
export const HIGHLIGHTS = ["#22b8e0", "#f08c1a", "#e8c900", "#9d6cf0", "#2fb35c"] as const;

function highlightsOf(editor: Editor, model: Model) {
  const styles = HIGHLIGHTS.map(() => editor.createDecorationsCollection());
  return {
    /** Marks every place of the selected text, or of the word at the cursor as a whole word. */
    mark(style: number) {
      const selection = editor.getSelection();
      if (!selection) return;
      let text = model.getValueInRange(selection);
      let whole = false;
      if (!text) {
        text = model.getWordAtPosition(selection.getPosition())?.word ?? "";
        whole = true;
      }
      if (!text) return;
      const separators = editor.getOption(monaco.editor.EditorOption.wordSeparators);
      const found = model.findMatches(text, false, false, true, whole ? separators : null, false);
      styles[style].append(found.map(({ range }) => ({
        range,
        options: {
          inlineClassName: `text-editor-highlight-${style + 1}`,
          overviewRuler: { color: HIGHLIGHTS[style], position: monaco.editor.OverviewRulerLane.Center },
          stickiness: monaco.editor.TrackedRangeStickiness.NeverGrowsWhenTypingAtEdges,
        },
      })));
    },
    clear: () => styles.forEach((style) => style.clear()),
    dispose: () => styles.forEach((style) => style.clear()),
  };
}
export type Highlights = ReturnType<typeof highlightsOf>;

/** Where a cursor is, in columns as they are drawn, with tabs to their tab stops. */
function visibleColumn(line: string, column: number, tab: number) {
  let at = 0;
  for (let i = 0; i < column - 1 && i < line.length; i++) at = line[i] === "\t" ? at + tab - (at % tab) : at + 1;
  return at;
}

/** The column of a line at that drawn column, and the spaces to add where the line is shorter. */
function columnAt(line: string, visible: number, tab: number) {
  let at = 0;
  let i = 0;
  while (i < line.length && at < visible) at = line[i++] === "\t" ? at + tab - (at % tab) : at + 1;
  return { column: i + 1, pad: Math.max(0, visible - at) };
}

/**
 * Writes the column editor's values, as Notepad++ does: at each cursor of
 * several, in the column of the selection on each line it covers, or in the
 * cursor's column on each line from it to the end.
 */
function insertColumn({ editor, model }: Tools, column: Column) {
  const selections = (editor.getSelections() ?? []).slice()
    .sort((a, b) => a.startLineNumber - b.startLineNumber || a.startColumn - b.startColumn);
  if (!selections.length) return;
  const tab = model.getOptions().tabSize;
  let places: { line: number; column: number; pad: number }[];
  if (selections.length > 1) {
    places = selections.map((s) => ({ line: s.startLineNumber, column: s.startColumn, pad: 0 }));
  } else {
    const [selection] = selections;
    const visible = visibleColumn(model.getLineContent(selection.startLineNumber), selection.startColumn, tab);
    let [first, last] = linesOf(selection);
    if (first === last) {
      last = model.getLineCount();
      // The empty line after the last line end is not a line of the text.
      if (last > first && model.getLineContent(last) === "") last--;
    }
    places = Array.from({ length: last - first + 1 }, (_, i) => ({ line: first + i, ...columnAt(model.getLineContent(first + i), visible, tab) }));
  }
  const values = columnValues(column, places.length);
  editor.pushUndoStop();
  editor.executeEdits("folderai", places.map((place, i) => ({
    range: new monaco.Range(place.line, place.column, place.line, place.column),
    text: " ".repeat(place.pad) + values[i],
  })));
  editor.pushUndoStop();
}

const insert = (text: () => string) => ({ editor }: Tools) => editor.trigger("folderai", "type", { text: text() });

const pad2 = (n: number) => String(n).padStart(2, "0");
const timestamp = (d = new Date()) =>
  `${d.getFullYear()}-${pad2(d.getMonth() + 1)}-${pad2(d.getDate())} ${pad2(d.getHours())}:${pad2(d.getMinutes())}:${pad2(d.getSeconds())}`;
const dateText = (date: "short" | "full", time: "short" | "medium") =>
  new Date().toLocaleString(locale.peek(), { dateStyle: date, timeStyle: time });

const convert = (name: Conversion, decode?: boolean) => changeSelections(CONVERSIONS[name], "all", decode ? "textCannotDecode" : undefined);

/**
 * Notepad++'s keys where they do not take one that macOS or the editor needs
 * more: on a Mac, ⌘Q quits, ⌘⇧↑ selects to the top, ⌥⇧← selects a word and
 * ⌥ with a letter or a digit types a character.
 */
export const COMMANDS = {
  find: { label: "textFind", keys: "Ctrl+F", run: trigger("actions.find"), builtIn: true },
  replace: { label: "textReplace", keys: MAC ? "Ctrl+Alt+F" : "Ctrl+H", run: trigger("editor.action.startFindReplaceAction"), builtIn: true },
  findAll: { label: "textFindAll", keys: "Ctrl+Shift+F", run: ({ ui }) => ui.panel("find") },
  goToLine: { label: "textGoToLine", keys: "Ctrl+G", run: trigger("editor.action.gotoLine"), builtIn: true },
  goToSymbol: {
    label: "textGoToSymbol", keys: "Ctrl+Shift+O", run: trigger("editor.action.quickOutline"), builtIn: true,
    available: supported("editor.action.quickOutline"),
  },
  palette: { label: "textCommands", keys: "F1", run: trigger("editor.action.quickCommand"), builtIn: true },

  // A Mac's function keys need fn, so it has the keys of VS Code's Bookmarks there as well.
  bookmark: {
    label: "textBookmarkToggle", keys: MAC ? "Ctrl+Alt+K" : "Ctrl+F2", also: MAC ? ["Ctrl+F2"] : undefined,
    run: ({ editor, bookmarks }) => bookmarks.toggle((editor.getSelections() ?? []).map((s) => s.positionLineNumber)),
  },
  nextBookmark: {
    label: "textBookmarkNext", keys: MAC ? "Ctrl+Alt+L" : "F2", also: MAC ? ["F2"] : undefined, run: ({ bookmarks }) => bookmarks.next(),
  },
  previousBookmark: {
    label: "textBookmarkPrevious", keys: MAC ? "Ctrl+Alt+J" : "Shift+F2", also: MAC ? ["Shift+F2"] : undefined,
    run: ({ bookmarks }) => bookmarks.previous(),
  },
  clearBookmarks: { label: "textBookmarkClear", run: ({ bookmarks }) => bookmarks.clear() },
  invertBookmarks: { label: "textBookmarkInverse", run: ({ bookmarks }) => bookmarks.invert() },
  copyBookmarked: { label: "textBookmarkCopy", run: ({ model, bookmarks, ui }) => copyLines(model, bookmarks.lines(), ui) },
  cutBookmarked: {
    label: "textBookmarkCut",
    run: ({ editor, model, bookmarks, ui }) => {
      const lines = bookmarks.lines();
      copyLines(model, lines, ui);
      deleteLines(editor, model, lines);
    },
  },
  deleteBookmarked: { label: "textBookmarkDelete", run: ({ editor, model, bookmarks }) => deleteLines(editor, model, bookmarks.lines()) },
  deleteUnbookmarked: {
    label: "textBookmarkKeep",
    run: ({ editor, model, bookmarks, ui }) => (bookmarks.lines().length
      ? deleteLines(editor, model, bookmarks.others()) : ui.message(t("textNoBookmarks"), true)),
  },
  clearHighlights: { label: "textHighlightClear", run: ({ highlights }) => highlights.clear() },

  selectNext: { label: "textSelectNext", keys: "Ctrl+Shift+D", run: trigger("editor.action.addSelectionToNextFindMatch") },
  selectAll: { label: "textSelectAll", keys: "Ctrl+Shift+L", run: trigger("editor.action.selectHighlights"), builtIn: true },
  cursorsAtEnds: { label: "textCursorsAtEnds", keys: "Alt+Shift+I", run: trigger("editor.action.insertCursorAtEndOfEachLineSelected"), builtIn: true },
  columnEditor: { label: "textColumnEditor", keys: MAC ? undefined : "Alt+C", run: ({ ui }) => ui.panel("column") },

  duplicate: { label: "textDuplicateLine", keys: "Ctrl+D", run: trigger("editor.action.copyLinesDownAction") },
  deleteLine: { label: "textDeleteLine", keys: "Ctrl+L", run: trigger("editor.action.deleteLines") },
  moveUp: { label: "textMoveLineUp", keys: MAC ? "Alt+Up" : "Ctrl+Shift+Up", run: trigger("editor.action.moveLinesUpAction") },
  moveDown: { label: "textMoveLineDown", keys: MAC ? "Alt+Down" : "Ctrl+Shift+Down", run: trigger("editor.action.moveLinesDownAction") },
  join: { label: "textJoinLines", keys: "Ctrl+J", run: trigger("editor.action.joinLines") },
  lineAbove: { label: "textInsertAbove", keys: "Ctrl+Shift+Enter", run: trigger("editor.action.insertLineBefore"), builtIn: true },
  lineBelow: { label: "textInsertBelow", keys: "Ctrl+Enter", run: trigger("editor.action.insertLineAfter"), builtIn: true },
  sortUp: { label: "textSortAscending", run: changeLines(SORTS.ascending) },
  sortDown: { label: "textSortDescending", run: changeLines(SORTS.descending) },
  sortNoCase: { label: "textSortIgnoringCase", run: changeLines(SORTS.ignoringCase) },
  sortNumber: { label: "textSortByNumber", run: changeLines(SORTS.byNumber) },
  sortLength: { label: "textSortByLength", run: changeLines(SORTS.byLength) },
  reverse: { label: "textReverseLines", run: moveLines(SORTS.reverse) },
  shuffle: { label: "textShuffleLines", run: moveLines((places) => SORTS.shuffle(places)) },
  dedupe: { label: "textRemoveDuplicates", run: changeLines((lines) => removeDuplicates(lines)) },
  dedupeNext: { label: "textRemoveConsecutive", run: changeLines((lines) => removeDuplicates(lines, true)) },
  noBlank: { label: "textRemoveBlankLines", run: changeLines((lines) => lines.filter((line) => line.trim() !== "")) },

  upper: { label: "textUppercase", keys: "Ctrl+Shift+U", run: trigger("editor.action.transformToUppercase") },
  lower: { label: "textLowercase", keys: "Ctrl+U", run: trigger("editor.action.transformToLowercase") },
  title: { label: "textTitlecase", run: trigger("editor.action.transformToTitlecase") },
  sentence: { label: "textSentencecase", run: changeSelections(sentenceCase, "word") },
  invert: { label: "textInvertCase", run: changeSelections(invertCase, "word") },
  camel: { label: "textCamelcase", run: trigger("editor.action.transformToCamelcase") },
  pascal: { label: "textPascalcase", run: trigger("editor.action.transformToPascalcase") },
  snake: { label: "textSnakecase", run: trigger("editor.action.transformToSnakecase") },
  kebab: { label: "textKebabcase", run: trigger("editor.action.transformToKebabcase") },

  trim: { label: "textTrimTrailing", run: changeLines((lines) => lines.map((line) => line.trimEnd())) },
  trimStart: { label: "textTrimLeading", run: changeLines((lines) => lines.map((line) => line.trimStart())) },
  trimBoth: { label: "textTrimBoth", run: changeLines((lines) => lines.map((line) => line.trim())) },
  tabsToSpaces: {
    label: "textTabsToSpaces",
    run: changeLines((lines, { model }) => lines.map((line) => tabsToSpaces(line, model.getOptions().tabSize))),
  },
  toSpaces: { label: "textIndentToSpaces", run: trigger("editor.action.indentationToSpaces") },
  toTabs: { label: "textIndentToTabs", run: trigger("editor.action.indentationToTabs") },

  dateShort: { label: "textDateShort", run: insert(() => dateText("short", "short")) },
  dateLong: { label: "textDateLong", run: insert(() => dateText("full", "medium")) },
  timestamp: { label: "textTimestamp", run: insert(() => timestamp()) },

  base64Encode: { label: "textBase64Encode", run: convert("base64Encode") },
  base64Decode: { label: "textBase64Decode", run: convert("base64Decode", true) },
  urlEncode: { label: "textUrlEncode", run: convert("urlEncode") },
  urlDecode: { label: "textUrlDecode", run: convert("urlDecode", true) },
  htmlEscape: { label: "textHtmlEscape", run: convert("htmlEscape") },
  htmlUnescape: { label: "textHtmlUnescape", run: convert("htmlUnescape") },
  format: {
    label: "textFormatDocument", keys: "Alt+Shift+F", run: trigger("editor.action.formatDocument"), builtIn: true,
    available: supported("editor.action.formatDocument"),
  },
  compactJson: {
    label: "textCompactJson",
    available: ({ model }) => model.getLanguageId() === "json",
    run: changeSelections((text) => {
      const compact = compactJson(text);
      if (compact === null) throw new Error("comments");
      return compact;
    }, "all", "textJsonComments"),
  },

  comment: { label: "textToggleComment", keys: MAC ? "Ctrl+/" : "Ctrl+Q", run: trigger("editor.action.commentLine") },
  bracket: { label: "textMatchingBracket", keys: "Ctrl+B", run: trigger("editor.action.jumpToBracket") },
  foldAll: { label: "textFoldAll", keys: MAC ? undefined : "Alt+0", run: trigger("editor.foldAll") },
  unfoldAll: { label: "textUnfoldAll", keys: MAC ? undefined : "Alt+Shift+0", run: trigger("editor.unfoldAll") },
  fold: { label: "textFold", keys: MAC ? undefined : "Ctrl+Alt+F", run: trigger("editor.fold") },
  unfold: { label: "textUnfold", keys: MAC ? undefined : "Ctrl+Alt+Shift+F", run: trigger("editor.unfold") },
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
  const codes = monaco.KeyCode as unknown as Record<string, number>;
  const code = KEYS[key] ?? codes[`Key${key}`] ?? codes[`Digit${key}`] ?? codes[key];
  if (code === undefined) throw new Error(`No key code for ${keys}`);
  return parts.reduce((all, part) => all | ({ Ctrl: monaco.KeyMod.CtrlCmd, Shift: monaco.KeyMod.Shift, Alt: monaco.KeyMod.Alt })[part]!, code);
}

/** The languages the editor colors, by the name it shows, for choosing another. */
export const languages = () =>
  monaco.languages.getLanguages()
    .map((mode) => ({ id: mode.id, name: mode.aliases?.[0] ?? mode.id }))
    .sort((a, b) => a.name.localeCompare(b.name));

export type Options = { wrap: boolean; symbols: boolean; map: boolean; font: number; lineNumbers: boolean; guides: boolean };

const viewOptions = ({ wrap, symbols, map, font, lineNumbers, guides }: Options): monaco.editor.IEditorOptions => ({
  wordWrap: wrap ? "on" : "off",
  renderWhitespace: symbols ? "all" : "selection",
  renderControlCharacters: true,
  minimap: { enabled: map, renderCharacters: false },
  fontSize: font,
  lineNumbers: lineNumbers ? "on" : "off",
  guides: { indentation: guides, bracketPairs: guides ? "active" : false },
});

/** What "Find all" looks for. */
export type Query = { text: string; matchCase: boolean; wholeWord: boolean; regex: boolean };
/** A line with what was found on it, in its columns. */
export type FoundLine = { line: number; text: string; ranges: [number, number][] };
export type Found = { lines: FoundLine[]; count: number; capped: boolean; invalid: boolean };

/** At most this many matches are listed and marked. */
export const FIND_LIMIT = 5000;

const FOUND: monaco.editor.IModelDecorationOptions = {
  className: "text-editor-found",
  overviewRuler: { color: "#e0a000", position: monaco.editor.OverviewRulerLane.Right },
  stickiness: monaco.editor.TrackedRangeStickiness.NeverGrowsWhenTypingAtEdges,
};

function languageOf(row: ComparedFile, contents: string) {
  const guessed = guessLanguage(row.name, row.ext, contents).lang;
  const modes = monaco.languages.getLanguages();
  const filename = row.name.toLowerCase();
  return modes.find((mode) => mode.filenames?.some((name) => name.toLowerCase() === filename))
    ?? modes.find((mode) => mode.extensions?.includes(`.${row.ext}`))
    ?? modes.find((mode) => mode.id === guessed || mode.aliases?.some((name) => name.toLowerCase() === guessed));
}

/** Monaco's themes, with changed lines pink on both sides and what changed in them deeper, as Beyond Compare draws them. */
let themed = false;
function appTheme(dark: boolean) {
  if (!themed) {
    themed = true;
    const diff = (line: string, text: string, ruler: string) => ({
      "diffEditor.insertedLineBackground": line, "diffEditor.removedLineBackground": line,
      "diffEditor.insertedTextBackground": text, "diffEditor.removedTextBackground": text,
      "diffEditorGutter.insertedLineBackground": line, "diffEditorGutter.removedLineBackground": line,
      "diffEditorOverview.insertedForeground": ruler, "diffEditorOverview.removedForeground": ruler,
    });
    monaco.editor.defineTheme("folderai", { base: "vs", inherit: true, rules: [], colors: diff("#ff8c8c2e", "#ff3b3b47", "#e0505099") });
    monaco.editor.defineTheme("folderai-dark", { base: "vs-dark", inherit: true, rules: [], colors: diff("#ff6b6b24", "#ff6b6b5c", "#ff6b6b99") });
  }
  monaco.editor.setTheme(dark ? "folderai-dark" : "folderai");
}

export function createEditor(host: HTMLElement, row: Row, contents: string, options: Options, label: string, ui: Ui) {
  const language = languageOf(row, contents);
  const model = monaco.editor.createModel(normalize(contents), language?.id ?? "plaintext");
  model.setEOL(monaco.editor.EndOfLineSequence.LF);
  const dark = matchMedia("(prefers-color-scheme: dark)");
  const syncTheme = () => appTheme(dark.matches);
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
    // Where bookmarks are drawn, and a click sets or clears one.
    glyphMargin: true,
    overviewRulerLanes: 3,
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
  const bookmarks = bookmarksOf(editor, model);
  const highlights = highlightsOf(editor, model);
  const found = editor.createDecorationsCollection();
  const tools: Tools = { editor, model, bookmarks, highlights, ui };
  const margin = editor.onMouseDown((e) => {
    if (e.target.type === monaco.editor.MouseTargetType.GUTTER_GLYPH_MARGIN && e.target.position && e.event.leftButton) {
      bookmarks.toggle([e.target.position.lineNumber]);
    }
  });
  const disposables = [
    margin,
    ...Object.entries(COMMANDS).filter(([, command]: [string, Command]) => !command.builtIn).map(([id, command]: [string, Command]) => editor.addAction({
      id: `folderai.${id}`,
      label: t(command.label),
      keybindings: command.keys ? [command.keys, ...command.also ?? []].map(keybinding) : undefined,
      run: () => command.run(tools),
    })),
    ...COLUMN_SELECT.map(([keys, id]) => editor.addAction({
      id: `folderai.${id}`, label: id, keybindings: [keybinding(keys)], run: () => trigger(id)(tools),
    })),
    ...HIGHLIGHTS.map((_, style) => editor.addAction({
      id: `folderai.highlight${style + 1}`, label: t("textHighlightStyle", style + 1), run: () => highlights.mark(style),
    })),
  ];
  return {
    editor, model, bookmarks, highlights, language: language?.aliases?.[0] ?? language?.id ?? "Plain Text", languageId: model.getLanguageId(),
    setOptions: (next: Options) => editor.updateOptions(viewOptions(next)),
    setLanguage: (id: string) => monaco.editor.setModelLanguage(model, id),
    run(name: CommandName) {
      editor.focus();
      COMMANDS[name].run(tools);
    },
    available: (name: CommandName) => (COMMANDS[name] as Command).available?.(tools) ?? true,
    highlight(style: number) {
      editor.focus();
      highlights.mark(style);
    },
    insertColumn(column: Column) {
      editor.focus();
      insertColumn(tools, column);
    },
    /** Lists and marks every match, or marks nothing for an empty query. */
    findAll(query: Query): Found {
      let invalid = false;
      if (query.regex && query.text) {
        try {
          new RegExp(query.text);
        } catch {
          invalid = true;
        }
      }
      if (!query.text || invalid) {
        found.clear();
        return { lines: [], count: 0, capped: false, invalid };
      }
      const separators = editor.getOption(monaco.editor.EditorOption.wordSeparators);
      const matches = model.findMatches(query.text, false, query.regex, query.matchCase, query.wholeWord ? separators : null, false, FIND_LIMIT + 1);
      const capped = matches.length > FIND_LIMIT;
      if (capped) matches.length = FIND_LIMIT;
      found.set(matches.map(({ range }) => ({ range, options: FOUND })));
      const lines: FoundLine[] = [];
      for (const { range } of matches) {
        const line = range.startLineNumber;
        const end = range.endLineNumber === line ? range.endColumn : model.getLineMaxColumn(line);
        const last = lines.at(-1);
        if (last?.line === line) last.ranges.push([range.startColumn, end]);
        else lines.push({ line, text: model.getLineContent(line), ranges: [[range.startColumn, end]] });
      }
      return { lines, count: matches.length, capped, invalid };
    },
    clearFound: () => found.clear(),
    /** Selects a range and brings it into view. */
    reveal(range: monaco.IRange) {
      editor.setSelection(range);
      editor.revealRangeInCenterIfOutsideViewport(range);
    },
    /** Puts other text in place, changing only what differs so that marks elsewhere stay; it can be undone. */
    replaceText(next: string) {
      const text = normalize(next);
      const now = model.getValue();
      if (text === now) return;
      let start = 0;
      while (start < now.length && start < text.length && now[start] === text[start]) start++;
      // Neither end falls inside a character of two code units.
      if (start > 0 && /[\ud800-\udbff]/.test(now[start - 1])) start--;
      let end = 0;
      while (end < now.length - start && end < text.length - start && now[now.length - 1 - end] === text[text.length - 1 - end]) end++;
      if (end > 0 && /[\udc00-\udfff]/.test(now[now.length - end])) end--;
      const range = monaco.Range.fromPositions(model.getPositionAt(start), model.getPositionAt(now.length - end));
      editor.pushUndoStop();
      editor.executeEdits("folderai", [{ range, text: text.slice(start, text.length - end) }]);
      editor.pushUndoStop();
    },
    dispose() {
      dark.removeEventListener("change", syncTheme);
      for (const disposable of disposables) disposable.dispose();
      bookmarks.dispose();
      highlights.dispose();
      found.clear();
      editor.dispose();
      model.dispose();
    },
  };
}

/** Keep mixed line endings outside Monaco's LF-only buffer, including across undo. */
function compareDocument(file: ComparedFile, contents: string, other: string) {
  const model = monaco.editor.createModel(normalize(contents), languageOf(file, contents)?.id ?? "plaintext");
  model.setEOL(monaco.editor.EndOfLineSequence.LF);
  const ending = lineEnding(contents, lineEnding(other, "\n"));
  const token = (value: string) => value === "\r\n" ? "W" : value;
  let separators = endingOf(contents) === "mixed" ? contents.match(/\r\n?|\n/g)!.map(token).join("") : undefined;
  let baseline = separators;
  let saved = model.getAlternativeVersionId();
  const history = new Map<number, string>();
  if (separators !== undefined) history.set(saved, separators);
  model.onDidChangeContent(e => {
    if (separators === undefined) return;
    const version = model.getAlternativeVersionId();
    separators = history.get(version) ?? editEndings(separators, e.changes, token(ending));
    history.set(version, separators);
  });
  return {
    model,
    dirty: () => saved !== model.getAlternativeVersionId(),
    remember() {
      saved = model.getAlternativeVersionId();
      baseline = separators;
    },
    reset() {
      separators = baseline;
      if (baseline !== undefined) history.set(model.getAlternativeVersionId(), baseline);
      saved = model.getAlternativeVersionId();
    },
    text() {
      const text = model.getValue();
      if (separators === undefined) return withEnding(text, ending);
      let i = 0;
      return text.replace(/\n/g, () => {
        const code = separators![i++];
        return code === "W" ? "\r\n" : code ?? ending;
      });
    },
  };
}

type CompareEvents = {
  update: (changes: Change[] | undefined, limited?: boolean) => void;
  edit: (dirty: boolean[]) => void;
  pick: (side: Side, line: number) => void;
  focus: (side: Side) => void;
  cursor: (side: Side, line: number, column: number) => void;
};
const sides = [0, 1] as const;

export function createComparison(host: HTMLElement, fontSize: number, files: ComparedFile[], texts: string[], events: CompareEvents) {
  const dark = matchMedia("(prefers-color-scheme: dark)");
  const theme = () => appTheme(dark.matches);
  theme();
  dark.addEventListener("change", theme);
  const diff = monaco.editor.createDiffEditor(host, {
    automaticLayout: true, originalEditable: true, renderSideBySide: true, useInlineViewWhenSpaceIsLimited: false,
    renderMarginRevertIcon: false, renderGutterMenu: false, renderIndicators: false, ignoreTrimWhitespace: false, enableSplitViewResizing: false, glyphMargin: true,
    fontSize, fontFamily: "Cascadia Mono, Consolas, Menlo, monospace", lineNumbersMinChars: 3,
    scrollBeyondLastLine: false, minimap: { enabled: false }, folding: false, renderControlCharacters: true,
    maxFileSize: 32, maxComputationTime: 10000, renderOverviewRuler: true, renderValidationDecorations: "off",
  });
  const docs = sides.map(i => compareDocument(files[i], texts[i], texts[1 - i]));
  const views = [diff.getOriginalEditor(), diff.getModifiedEditor()];
  const marks = views.map(view => view.createDecorationsCollection());
  // One frame around the whole current difference, however many rows its wrapped lines take, as Beyond Compare draws it.
  const framed: ([number, number] | null)[] = [null, null];
  const frames = views.map(view => {
    const frame = document.createElement("div");
    frame.className = "compare-frame";
    frame.hidden = true;
    return frame;
  });
  const drawFrame = (i: Side) => {
    const view = views[i];
    const lines = framed[i];
    const frame = frames[i];
    // The editor builds its own elements only once it is laid out.
    if (!frame.isConnected) (view.getDomNode()?.querySelector(".overflow-guard") ?? view.getDomNode())?.appendChild(frame);
    frame.hidden = !lines;
    if (!lines) return;
    const [start, end] = lines;
    const layout = view.getLayoutInfo();
    // An empty side is framed across its gap, between the lines around it.
    const top = start < end ? view.getTopForLineNumber(start + 1) : start ? view.getBottomForLineNumber(start) : 0;
    const bottom = start < end ? view.getBottomForLineNumber(end) : view.getTopForLineNumber(start + 1);
    frame.style.top = `${top - view.getScrollTop()}px`;
    frame.style.height = `${Math.max(2, bottom - top)}px`;
    frame.style.left = `${layout.contentLeft}px`;
    frame.style.width = `${layout.contentWidth - layout.verticalScrollbarWidth}px`;
  };
  sides.forEach(i => {
    const view = views[i];
    const redraw = () => drawFrame(i);
    view.onDidScrollChange(redraw);
    view.onDidLayoutChange(redraw);
    view.onDidContentSizeChange(redraw);
  });
  const important = views.map(view => view.createDecorationsCollection());
  // Under rules of its own the editor's marks within lines are hidden, as they follow other rules: these take their place.
  const within = views.map(view => view.createDecorationsCollection());
  // An arrow beside each difference copies it to the other side, as Beyond Compare's do.
  const arrows = views.map(view => view.createDecorationsCollection());
  let locked = false;
  let rules: Rules | undefined;
  let worker: Worker | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let available: Change[] | undefined;
  const start = (c: Change, i: Side) => Math.max(1, Math.min(lineRange(c, i)[0] + 1, docs[i].model.getLineCount()));
  const drawArrows = () => sides.forEach(i => arrows[i].set(locked || !available ? [] : available.map(c => ({
    range: new monaco.Range(start(c, i), 1, start(c, i), 1),
    options: {
      glyphMarginClassName: i ? "compare-copy to-left" : "compare-copy to-right",
      glyphMarginHoverMessage: { value: t(i ? "compareCopyLeft" : "compareCopyRight") },
    },
  }))));
  const update = (list?: Change[], limited = false, inline: Mark[] = []) => {
    available = list;
    events.update(list, limited);
    drawArrows();
    sides.forEach(i => {
      marks[i].clear();
      within[i].set(rules ? inline.filter(([side]) => side === i).map(([, line, from, to]) => ({
        range: new monaco.Range(line, from, line, to),
        options: { inlineClassName: i ? "compare-char-insert" : "compare-char-remove" },
      })) : []);
      important[i].set(rules && list ? list.flatMap(c => {
        const [a, b] = lineRange(c, i);
        return a === b ? [] : [{
          range: new monaco.Range(a + 1, 1, b, 1),
          options: { isWholeLine: true, className: i ? "compare-insert" : "compare-remove" },
        }];
      }) : []);
    });
  };
  const stop = () => {
    clearTimeout(timer);
    worker?.terminate();
    worker = undefined;
  };
  const recompute = () => {
    stop();
    update();
    if (!rules) return;
    timer = setTimeout(() => {
      const task = worker = new CompareWorker();
      task.onmessage = e => {
        if (worker !== task) return;
        stop();
        update(e.data?.changes, !e.data, e.data?.marks);
      };
      task.onerror = () => {
        if (worker !== task) return;
        stop();
        update(undefined, true);
      };
      task.postMessage({ texts: docs.map(d => d.model.getValue()), rules });
    }, 160);
  };
  const dirty = () => events.edit(docs.map(d => d.dirty()));
  sides.forEach(i => {
    const view = views[i];
    view.onDidFocusEditorText(() => {
      events.focus(i);
      const at = view.getPosition();
      if (at) events.cursor(i, at.lineNumber, at.column);
    });
    view.onDidChangeCursorPosition(e => events.cursor(i, e.position.lineNumber, e.position.column));
    view.onMouseDown(e => {
      const line = e.target.position?.lineNumber;
      if (!line) return;
      events.pick(i, line);
      if (e.target.type !== monaco.editor.MouseTargetType.GUTTER_GLYPH_MARGIN || locked || !available) return;
      const change = available.find(c => start(c, i) === line);
      if (!change) return;
      const lines = docs.map(doc => doc.model.getLinesContent()) as [string[], string[]];
      apply(1 - i as Side, blockEdits(lines, [change], 1 - i as Side));
    });
    docs[i].model.onDidChangeContent(() => { dirty(); recompute(); });
  });
  diff.onDidUpdateDiff(() => {
    if (rules) return;
    const changes = diff.getLineChanges();
    if (!changes) return;
    // A background result for the version before a multiline edit can
    // arrive while the next diff is being calculated.
    const last = changes.at(-1);
    const remaining = sides.map(i => docs[i].model.getLineCount() - (last ? lineRange(last, i)[1] : 0));
    if (remaining[0] >= 0 && remaining[0] === remaining[1]) update(changes);
  });
  const attach = () => diff.setModel({ original: docs[0].model, modified: docs[1].model });
  attach();
  const apply = (i: Side, edits: monaco.editor.IIdentifiedSingleEditOperation[]) => {
    const view = views[i];
    view.pushUndoStop();
    view.executeEdits("folderai", edits);
    view.pushUndoStop();
    view.focus();
  };
  return {
    configure(next: Rules) {
      rules = filters(next) ? next : undefined;
      diff.setModel(null);
      recompute();
      diff.updateOptions({
        ignoreTrimWhitespace: next.spaces !== "exact", renderOverviewRuler: !rules,
      });
      attach();
      host.classList.toggle("compare-filtered", !!rules);
    },
    display(fold: boolean, symbols: boolean, wrap: boolean, moves: boolean, readOnly: boolean) {
      locked = readOnly;
      drawArrows();
      diff.updateOptions({
        hideUnchangedRegions: { enabled: fold }, renderWhitespace: symbols ? "all" : "selection",
        diffWordWrap: wrap ? "on" : "off", experimental: { showMoves: moves },
        readOnly, originalEditable: !readOnly,
      });
    },
    swap() {
      diff.setModel(null);
      docs.reverse();
      recompute();
      attach();
      dirty();
    },
    text: (i: Side) => docs[i].text(),
    lines: (i: Side) => docs[i].model.getLineCount(),
    line: (i: Side, n: number) => docs[i].model.getLineContent(n),
    remember(i: Side) {
      views[i].pushUndoStop();
      docs[i].remember();
      dirty();
    },
    reset(i: Side, text: string) {
      apply(i, [{ range: docs[i].model.getFullModelRange(), text: normalize(text) }]);
      docs[i].reset();
      dirty();
    },
    /** One edit that undo takes back: only the stretch between what the old and new text begin and end with alike. */
    replace(i: Side, text: string) {
      const model = docs[i].model;
      const [before, after] = [model.getValue(), normalize(text)];
      let start = 0;
      while (start < before.length && start < after.length && before[start] === after[start]) start++;
      let end = 0;
      while (end < before.length - start && end < after.length - start && before[before.length - 1 - end] === after[after.length - 1 - end]) end++;
      if (start === before.length && start === after.length) return;
      // Not between the two halves of a character outside the BMP.
      const low = (text: string, at: number) => /[\uDC00-\uDFFF]/.test(text[at] ?? "");
      if (low(before, start)) start--;
      if (end && low(before, before.length - end)) end--;
      const from = model.getPositionAt(start), to = model.getPositionAt(before.length - end);
      apply(i, [{ range: new monaco.Range(from.lineNumber, from.column, to.lineNumber, to.column), text: after.slice(start, after.length - end) }]);
    },
    run(i: Side, id: string) {
      views[i].focus();
      views[i].trigger("folderai", id, null);
    },
    merge(i: Side, changes: Change[], selected: Change[]) {
      if (changes !== available || !changes.length) return;
      const lines = docs.map(doc => doc.model.getLinesContent()) as [string[], string[]];
      apply(i, blockEdits(lines, selected, i));
    },
    highlight(change: Change | undefined, reveal: boolean) {
      if (!change) {
        marks.forEach(mark => mark.clear());
        sides.forEach(i => { framed[i] = null; drawFrame(i); });
        return;
      }
      sides.forEach(i => {
        const [start, end] = lineRange(change, i);
        const first = Math.min(start + 1, docs[i].model.getLineCount());
        marks[i].set([{
          range: new monaco.Range(first, 1, Math.max(first, end), 1),
          options: { isWholeLine: true, linesDecorationsClassName: start < end ? "compare-current" : undefined },
        }]);
        framed[i] = [start, end];
        drawFrame(i);
        if (!reveal) return;
        // The cursor goes along, so that the next difference is the one after this.
        views[i].setPosition({ lineNumber: first, column: 1 });
        views[i].revealLineInCenterIfOutsideViewport(first);
      });
    },
    dispose() {
      stop();
      dark.removeEventListener("change", theme);
      frames.forEach(frame => frame.remove());
      diff.setModel(null);
      diff.dispose();
      docs.forEach(doc => doc.model.dispose());
    },
  };
}

type MergeEvents = {
  /** What each stretch that is not the same in all three versions holds in the result now. */
  update: (states: State[]) => void;
  edit: (dirty: boolean) => void;
  /** The cursor went into the stretch at this place among those that changed. */
  pick: (index: number) => void;
};
const versions = ["left", "base", "right"] as const;

/**
 * Three versions of a text side by side, with gaps so that every stretch is level in all
 * three, and under them the result of merging them, which can be edited. `hosts` are for
 * the left, the base, the right and the result; `changed` are the stretches that are not the
 * same in all three, in order.
 */
export function createMerge(hosts: HTMLElement[], fontSize: number, files: ComparedFile[], sources: Sources, chunks: Chunk[],
  names: [string, string], events: MergeEvents) {
  const dark = matchMedia("(prefers-color-scheme: dark)");
  const theme = () => appTheme(dark.matches);
  theme();
  dark.addEventListener("change", theme);
  const options: monaco.editor.IStandaloneEditorConstructionOptions = {
    automaticLayout: true, fontSize, fontFamily: "Cascadia Mono, Consolas, Menlo, monospace", lineNumbersMinChars: 3,
    scrollBeyondLastLine: false, minimap: { enabled: false }, folding: false, renderControlCharacters: true,
    wordWrap: "off", renderValidationDecorations: "off", glyphMargin: false,
  };
  const document = (file: ComparedFile, lines: string[]) => {
    const model = monaco.editor.createModel(lines.join("\n"), languageOf(file, lines.slice(0, 200).join("\n"))?.id ?? "plaintext");
    model.setEOL(monaco.editor.EndOfLineSequence.LF);
    return model;
  };
  const models = versions.map((version, i) => document(files[i], sources[version]));
  const views = models.map((model, i) => monaco.editor.create(hosts[i], { ...options, model, readOnly: true, domReadOnly: true }));
  const changed = chunks.filter(chunk => chunk.kind !== "same");

  // Where each stretch that changed is in the result, which starts as every stretch's own lines one after the other.
  let spans: Span[] = [];
  const start: string[] = [];
  for (const chunk of chunks) {
    const lines = initial(chunk, sources, names);
    if (chunk.kind !== "same") spans.push([start.length, start.length + lines.length]);
    start.push(...lines);
  }
  const result = document(files[0], start);
  const output = monaco.editor.create(hosts[3], { ...options, model: result });

  const tone = (chunk: Chunk, state?: State) =>
    state === undefined || (chunk.kind === "both" && state === "left") ? chunk.kind : state;
  views.forEach((view, i) => {
    const version = versions[i];
    view.changeViewZones(zones => {
      for (const chunk of changed) {
        const lines = versions.map(v => chunk[v][1] - chunk[v][0]);
        const missing = Math.max(...lines) - lines[i];
        if (!missing) continue;
        const gap = window.document.createElement("div");
        gap.className = `merge-gap ${chunk.kind}`;
        zones.addZone({ afterLineNumber: chunk[version][1], heightInLines: missing, domNode: gap });
      }
    });
    // A change one side made shows on that side and against the base; what both touched, on all three.
    view.createDecorationsCollection(changed.flatMap(chunk => {
      const [from, to] = chunk[version];
      const shown = chunk.kind === "both" || chunk.kind === "conflict" || version === "base" || version === chunk.kind;
      return shown && to > from ? [{ range: new monaco.Range(from + 1, 1, to, 1), options: { isWholeLine: true, className: `merge-line ${chunk.kind}` } }] : [];
    }));
  });
  let syncing = false;
  views.forEach((view, i) => view.onDidScrollChange(e => {
    if (syncing) return;
    syncing = true;
    views.forEach((other, k) => { if (k !== i) other.setScrollPosition({ scrollTop: e.scrollTop, scrollLeft: e.scrollLeft }); });
    syncing = false;
  }));

  const marks = output.createDecorationsCollection();
  const current = [...views, output].map(view => view.createDecorationsCollection());
  let saved = result.getAlternativeVersionId();
  let scheduled = 0;
  const refresh = () => {
    scheduled = 0;
    const lines = result.getLinesContent();
    const states = changed.map((chunk, j) => stateOf(chunk, lines.slice(...spans[j]), sources, names));
    marks.set(changed.flatMap((chunk, j) => {
      const [from, to] = spans[j];
      const kind = tone(chunk, states[j]);
      if (to > from) return [{ range: new monaco.Range(from + 1, 1, to, 1), options: { isWholeLine: true, className: `merge-line ${kind}` } }];
      // Nothing of it is in the result: a line across where it would be.
      return from < lines.length ? [{ range: new monaco.Range(from + 1, 1, from + 1, 1), options: { isWholeLine: true, className: `merge-none ${kind}` } }] : [];
    }));
    events.update(states);
    events.edit(result.getAlternativeVersionId() !== saved);
  };
  // The spans as they were at each state the result has been in, so that undo and redo bring them back as they were.
  const history = new Map<number, Span[]>([[result.getAlternativeVersionId(), spans]]);
  let applying: Span[] | undefined;
  result.onDidChangeContent(e => {
    const version = result.getAlternativeVersionId();
    const known = history.get(version);
    if (applying) spans = applying;
    else if (known) spans = known;
    else {
      const below = [...e.changes].sort((a, b) => b.range.startLineNumber - a.range.startLineNumber || b.range.startColumn - a.range.startColumn);
      for (const change of below) spans = adjust(spans, lineEdit(change));
    }
    history.set(version, spans);
    if (history.size > 500) history.delete(history.keys().next().value!);
    scheduled ||= requestAnimationFrame(refresh);
  });
  const within = ([from, to]: Span, line: number) => (from < to ? from <= line && line < to : line === from);
  views.forEach((view, i) => view.onDidChangeCursorPosition(e => {
    const j = changed.findIndex(chunk => within(chunk[versions[i]], e.position.lineNumber - 1));
    if (j >= 0) events.pick(j);
  }));
  output.onDidChangeCursorPosition(e => {
    if (applying || e.reason === monaco.editor.CursorChangeReason.ContentFlush) return;
    const j = spans.findIndex(span => span[0] < span[1] && within(span, e.position.lineNumber - 1));
    if (j >= 0) events.pick(j);
  });
  refresh();

  return {
    /** The stretches that changed, in order. */
    changed,
    /** Puts one version of a stretch, or both sides one after the other, into the result in place of what is there. */
    take(index: number, choice: Choice) {
      const chunk = changed[index];
      if (!chunk) return;
      const lines = chosen(chunk, sources, choice);
      const [from, to] = spans[index];
      const count = result.getLineCount();
      const end = (line: number) => result.getLineMaxColumn(line);
      let range: monaco.Range;
      let text = lines.join("\n");
      if (to > from && lines.length) range = new monaco.Range(from + 1, 1, to, end(to));
      else if (lines.length && from < count) [range, text] = [new monaco.Range(from + 1, 1, from + 1, 1), text + "\n"];
      else if (lines.length) [range, text] = [new monaco.Range(count, end(count), count, end(count)), "\n" + text];
      else if (to === from) return;
      else if (to < count) range = new monaco.Range(from + 1, 1, to + 1, 1);
      else if (from > 0) range = new monaco.Range(from, end(from), to, end(to));
      else range = new monaco.Range(1, 1, to, end(to));
      const delta = lines.length - (to - from);
      applying = spans.map((span, k): Span => (k === index ? [from, from + lines.length] : k > index ? [span[0] + delta, span[1] + delta] : span));
      output.pushUndoStop();
      output.executeEdits("merge", [{ range, text }]);
      output.pushUndoStop();
      applying = undefined;
    },
    /** Shows a stretch in all four, and marks it as the one at hand. */
    show(index: number, reveal: boolean) {
      const chunk = changed[index];
      const lined = (from: number, to: number, last: number) => {
        const first = Math.min(from + 1, last);
        return { range: new monaco.Range(first, 1, Math.max(first, to), 1), options: { isWholeLine: true, linesDecorationsClassName: "compare-current" } };
      };
      versions.forEach((version, i) => current[i].set(chunk ? [lined(...chunk[version], models[i].getLineCount())] : []));
      current[3].set(chunk ? [lined(...spans[index], result.getLineCount())] : []);
      if (!chunk || !reveal) return;
      views[1].revealLineInCenterIfOutsideViewport(Math.min(chunk.base[0] + 1, models[1].getLineCount()));
      output.revealLineInCenterIfOutsideViewport(Math.min(spans[index][0] + 1, result.getLineCount()));
    },
    text: () => result.getValue(),
    remember() {
      output.pushUndoStop();
      saved = result.getAlternativeVersionId();
      events.edit(false);
    },
    lock: (readOnly: boolean) => output.updateOptions({ readOnly }),
    /** Runs one of the result's own commands, such as `undo`. */
    run: (id: "undo" | "redo") => output.trigger("folderai", id, null),
    find() {
      output.focus();
      output.trigger("folderai", "actions.find", null);
    },
    dispose() {
      if (scheduled) cancelAnimationFrame(scheduled);
      dark.removeEventListener("change", theme);
      [...views, output].forEach(view => view.dispose());
      [...models, result].forEach(model => model.dispose());
    },
  };
}
