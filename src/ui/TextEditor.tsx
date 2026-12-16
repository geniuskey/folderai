import { signal } from "@preact/signals";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { api } from "../api";
import type { Row, TextEncoding } from "../api";
import { errorText, t } from "../i18n";
import { DEFAULTS, EDITOR_FONT, layout, setLayout } from "../layout";
import { MAC, shortcut, WINDOWS } from "../os";
import { activeId, asError, getTab, holdTabs, keepPageWhile, notify, openPreview, reload } from "../store";
import { editorEncodingName, ENDINGS, lineEnding, PREVIEW_ENCODINGS, sameFormat, UNICODE_ENCODINGS, withEnding } from "../textEditing";
import type { Column, Ending, Format } from "../textEditing";
import type { Item } from "./commands";
import { Glyph } from "./Icon";
import { dropDown } from "./Menu";
import type { Command, CommandName, Found, Query } from "./TextEditorEngine";

type Engine = typeof import("./TextEditorEngine");
type Session = ReturnType<Engine["createEditor"]>;
type Saved = { revision: string } & Format;

/** A file being edited in a tab's preview pane, which stays on it until editing ends. */
export type TextEdit = {
  tab: number;
  row: Row;
  /** What the preview was keyed by when editing began, so that saving does not start it over. */
  key: string;
  /** A CSV or TSV file edited as a table rather than as text. */
  table?: boolean;
  /** What the preview was read in when the user chose it, rather than the one the file looks to be in. */
  encoding?: TextEncoding;
  dirty: boolean;
  /** Unsaved text, what it is to be saved as and its bookmarks, kept while the pane is hidden. */
  draft?: Saved & { text: string; format: Format; bookmarks: number[] };
  /** Asks before editing ends, then goes on with what ended it, unless that was finishing. */
  confirm?: "done" | (() => void);
};
export const textEdit = signal<TextEdit | null>(null);

/** The encoding the user chose to preview a file in, kept while it is edited; WHATWG names, or `system`. */
export const previewEncoding = signal<{ path: string; name: string } | null>(null);

/** A file of a single line is given the system's line ends. */
export const SYSTEM_ENDING: Ending = WINDOWS ? "\r\n" : "\n";

export const patchEdit = (change: Partial<TextEdit>) => {
  const edit = textEdit.peek();
  if (edit) textEdit.value = { ...edit, ...change };
};

let unguard: (() => void) | null = null;

export function endTextEdit() {
  textEdit.value = null;
  unguard?.();
  unguard = null;
}

/** The edit, unless its tab has closed. */
function live() {
  const edit = textEdit.peek();
  if (edit && !getTab(edit.tab)) endTextEdit();
  return textEdit.peek();
}

/** Shows the edit's tab with the question. */
function ask(tab: number, then: NonNullable<TextEdit["confirm"]>) {
  activeId.value = tab;
  if (!layout.peek().previewPane) openPreview();
  patchEdit({ confirm: then });
}

keepPageWhile(() => textEdit.peek() !== null);

holdTabs((id, then) => {
  const edit = live();
  if (edit?.tab !== id || !edit.dirty) return false;
  ask(id, then ?? "done");
  return true;
});

/** Closing the window asks first while there are unsaved changes. */
function guardWindow() {
  if (unguard) return;
  const unload = (event: BeforeUnloadEvent) => {
    if (!live()?.dirty) return;
    event.preventDefault();
    event.returnValue = "";
  };
  window.addEventListener("beforeunload", unload);
  const closing = getCurrentWindow().onCloseRequested((event) => {
    const edit = live();
    if (!edit?.dirty) return;
    event.preventDefault();
    ask(edit.tab, () => void getCurrentWindow().destroy());
  }).catch(() => undefined);
  unguard = () => {
    window.removeEventListener("beforeunload", unload);
    void closing.then((unlisten) => unlisten?.());
  };
}

export function startTextEdit(tab: number, row: Row, key: string, table = false, encoding?: TextEncoding) {
  const edit = live();
  if (edit?.dirty) {
    activeId.value = edit.tab;
    return notify(t("textEditorUnsaved"));
  }
  guardWindow();
  textEdit.value = { tab, row, key, table, encoding, dirty: false };
}

type Cursor = { line: number; column: number; chars: number; lines: number; ranges: number; total: number; length: number };
type Indent = { tabSize: number; insertSpaces: boolean };
type Panel = "find" | "column";

const zoomTo = (font: number) => setLayout({ editorFont: Math.min(EDITOR_FONT.max, Math.max(EDITOR_FONT.min, font)) });

/**
 * Takes the place of the text preview while its file is being edited: an
 * editor much like Notepad++, with its keys, its line and case tools and its
 * status bar, where the encoding and the line ends to save with are chosen.
 */
export function TextEditor({ edit }: { edit: TextEdit }) {
  const { row, tab, dirty, confirm } = edit;
  const host = useRef<HTMLDivElement>(null);
  const keepEditing = useRef<HTMLButtonElement>(null);
  const engine = useRef<Engine | null>(null);
  const session = useRef<Session | null>(null);
  const saved = useRef<Saved & { version: number }>({ revision: "", encoding: "utf8", ending: "\r\n", version: 0 });
  const format = useRef<Format>({ encoding: "utf8", ending: "\r\n" });
  const saving = useRef(false);
  const [shownFormat, setShownFormat] = useState<Format>(format.current);
  const [language, setLanguage] = useState<{ id: string; name: string } | null>(null);
  const [cursor, setCursor] = useState<Cursor | null>(null);
  const [ready, setReady] = useState(false);
  const [pending, setPending] = useState(false);
  const [message, setMessage] = useState<{ error: boolean; text: string; utf8?: boolean; reload?: boolean } | null>(null);
  const [indent, setIndent] = useState<Indent | null>(null);
  const [panel, setPanel] = useState<Panel | null>(null);
  const {
    wrap, editorSymbols: symbols, editorMap: map, editorFont: font, editorWide: wide, editorLineNumbers: lineNumbers, editorGuides: guides,
  } = layout.value;

  /** Unsaved if the text or what it is saved as has changed since it was saved. */
  const refreshDirty = () => {
    const current = session.current;
    if (!current) return;
    const changed = current.model.getAlternativeVersionId() !== saved.current.version || !sameFormat(format.current, saved.current);
    if (textEdit.peek()?.dirty !== changed) patchEdit({ dirty: changed });
  };

  const setFormat = (change: Partial<Format>) => {
    format.current = { ...format.current, ...change };
    setShownFormat(format.current);
    setMessage(null);
    refreshDirty();
    session.current?.editor.focus();
  };

  useEffect(() => {
    let alive = true;
    const draft = textEdit.peek()?.draft;
    const chosen = textEdit.peek()?.encoding;
    const opening = draft ?? api.openTextEditor(row.path, chosen).then(({ text, revision, encoding }) =>
      ({ text, revision, encoding, ending: lineEnding(text, SYSTEM_ENDING), format: undefined, bookmarks: [] }));
    Promise.all([opening, import("./TextEditorEngine")]).then(([{ text, format: kept, bookmarks, ...file }, loaded]) => {
      if (!alive) return;
      const current = loaded.createEditor(host.current!, row, text, viewOf(layout.peek()), row.name, {
        panel: setPanel,
        message: (text, error) => setMessage({ error: !!error, text }),
      });
      current.bookmarks.set(bookmarks);
      engine.current = loaded;
      session.current = current;
      saved.current = { ...file, version: draft ? -1 : current.model.getAlternativeVersionId() };
      format.current = kept ?? { encoding: file.encoding, ending: file.ending };
      setShownFormat(format.current);
      if (draft) patchEdit({ draft: undefined });
      const where = () => {
        const selections = current.editor.getSelections() ?? [];
        const position = current.editor.getPosition();
        const chars = selections.reduce((n, s) => n + current.model.getValueLengthInRange(s), 0);
        const lines = selections.reduce((n, s) => n + (s.isEmpty() ? 0 : s.endLineNumber - s.startLineNumber + 1), 0);
        setCursor({
          line: position?.lineNumber ?? 1, column: position?.column ?? 1, chars, lines,
          ranges: selections.filter((s) => !s.isEmpty()).length, total: current.model.getLineCount(), length: current.model.getValueLength(),
        });
      };
      const indentation = () => {
        const { tabSize, insertSpaces } = current.model.getOptions();
        setIndent({ tabSize, insertSpaces });
      };
      current.model.onDidChangeOptions(indentation);
      indentation();
      current.editor.onDidChangeCursorSelection(where);
      current.editor.onDidChangeModelContent(() => {
        refreshDirty();
        setMessage(null);
        where();
      });
      current.model.onDidChangeLanguage(() => setLanguage(languageOf(loaded, current.model.getLanguageId())));
      setLanguage(languageOf(loaded, current.model.getLanguageId()));
      where();
      setReady(true);
      current.editor.focus();
    }).catch((error) => {
      if (!alive) return;
      const code = asError(error).code;
      setMessage({ error: true, text: code === "unsupported" ? (chosen ? t("textEditorCannotDecode", editorEncodingName(chosen)) : t("textEditorUnsupported"))
        : code === "tooLarge" ? t("textEditorTooLarge") : errorText(code) });
    });
    return () => {
      alive = false;
      const current = session.current;
      if (current && textEdit.peek()?.dirty) {
        const { revision, encoding, ending } = saved.current;
        patchEdit({ draft: { revision, encoding, ending, text: current.model.getValue(), format: format.current, bookmarks: current.bookmarks.lines() } });
      }
      current?.dispose();
      session.current = null;
    };
  }, [row.path]);

  useEffect(() => {
    session.current?.setOptions({ wrap, symbols, map, font, lineNumbers, guides });
  }, [wrap, symbols, map, font, lineNumbers, guides]);

  useEffect(() => {
    if (confirm) keepEditing.current?.focus();
  }, [confirm]);

  // Ctrl with the wheel, or a pinch, changes the font size. Monaco would scroll otherwise.
  useEffect(() => {
    const el = host.current;
    if (!el) return;
    const wheel = (e: WheelEvent) => {
      if (!e.ctrlKey && !e.metaKey) return;
      e.preventDefault();
      e.stopPropagation();
      zoomTo(layout.peek().editorFont + (e.deltaY < 0 ? 1 : -1));
    };
    el.addEventListener("wheel", wheel, { capture: true, passive: false });
    return () => el.removeEventListener("wheel", wheel, { capture: true });
  }, []);

  const save = async (to: Format = format.current) => {
    const current = session.current;
    if (!current || saving.current || confirm) return;
    if (!textEdit.peek()?.dirty && sameFormat(to, saved.current)) return;
    const version = current.model.getAlternativeVersionId();
    const value = current.model.getValue();
    saving.current = true;
    current.editor.updateOptions({ readOnly: true });
    setPending(true);
    setMessage(null);
    try {
      const revision = await api.saveTextEditor(row.path, saved.current.revision, withEnding(value, to.ending), to.encoding);
      saved.current = { revision, ...to, version };
      format.current = to;
      // A preview read in a chosen encoding goes on in the one saved in.
      if (previewEncoding.peek()?.path === row.path) {
        previewEncoding.value = UNICODE_ENCODINGS.includes(to.encoding) ? null : { path: row.path, name: to.encoding };
      }
      setShownFormat(to);
      refreshDirty();
      setMessage({ error: false, text: t("textEditorSaved") });
      if (getTab(tab)) void reload(tab);
    } catch (error) {
      const code = asError(error).code;
      setMessage(code === "unsupported"
        ? { error: true, text: t("textEditorCannotEncode", editorEncodingName(to.encoding)), utf8: to.encoding !== "utf8" }
        : code === "changed" ? { error: true, text: t("textEditorChanged"), reload: true }
        : { error: true, text: code === "tooLarge" ? t("textEditorTooLarge") : errorText(code) });
    } finally {
      saving.current = false;
      current.editor.updateOptions({ readOnly: false });
      setPending(false);
    }
  };

  /**
   * Puts what is on disk in place of the text, as an edit that can be undone,
   * so that nothing typed is lost: undoing it brings the edits back to save.
   */
  const reloadFromDisk = async () => {
    const current = session.current;
    if (!current || saving.current || confirm) return;
    setPending(true);
    setMessage(null);
    try {
      // In what it was last read or saved in, unless the file is no longer in it.
      const { text, revision, encoding } = await api.openTextEditor(row.path, saved.current.encoding)
        .catch((error) => asError(error).code === "unsupported" ? api.openTextEditor(row.path) : Promise.reject(error));
      if (session.current !== current) return;
      current.replaceText(text);
      const ending = lineEnding(text, SYSTEM_ENDING);
      saved.current = { revision, encoding, ending, version: current.model.getAlternativeVersionId() };
      format.current = { encoding, ending };
      setShownFormat(format.current);
      refreshDirty();
      setMessage({ error: false, text: t("textReloaded") });
    } catch (error) {
      const code = asError(error).code;
      setMessage({ error: true, text: code === "unsupported" ? t("textEditorUnsupported")
        : code === "tooLarge" ? t("textEditorTooLarge") : errorText(code) });
    } finally {
      setPending(false);
      current.editor.focus();
    }
  };

  const closePanel = () => {
    setPanel(null);
    session.current?.clearFound();
    session.current?.editor.focus();
  };

  const done = () => {
    if (saving.current) return;
    if (textEdit.peek()?.dirty) patchEdit({ confirm: "done" });
    else endTextEdit();
  };

  const run = (name: CommandName) => session.current?.run(name);
  const command = (name: CommandName, line?: boolean): Item => {
    const { label, keys }: Command = engine.current!.COMMANDS[name];
    return { label: t(label), keys, run: () => run(name), line, disabled: !session.current?.available(name) };
  };
  const commands = (...names: (CommandName | "|")[]) =>
    names.flatMap((name, i) => (name === "|" ? [] : [command(name, names[i - 1] === "|")]));
  const toggle = (label: string, checked: boolean, change: () => void, keys?: string, line?: boolean): Item =>
    ({ label, checked, keys, line, run: () => { change(); session.current?.editor.focus(); } });
  const tools = (anchor: HTMLElement) => dropDown(anchor, [
    ...commands("find", "replace", "findAll", "goToLine", "goToSymbol"),
    { label: t("textBookmarks"), line: true, sub: () => commands(
      "bookmark", "nextBookmark", "previousBookmark", "|", "clearBookmarks", "invertBookmarks",
      "|", "copyBookmarked", "cutBookmarked", "deleteBookmarked", "deleteUnbookmarked",
    ) },
    { label: t("textHighlight"), sub: () => [
      ...engine.current!.HIGHLIGHTS.map((color, i): Item =>
        ({ label: t("textHighlightStyle", i + 1), dot: color, run: () => session.current?.highlight(i) })),
      command("clearHighlights", true),
    ] },
    { label: t("textMulti"), sub: () => commands("selectNext", "selectAll", "cursorsAtEnds", "|", "columnEditor") },
    { label: t("textLines"), line: true, sub: () => commands(
      "duplicate", "deleteLine", "moveUp", "moveDown", "join", "lineAbove", "lineBelow",
      "|", "sortUp", "sortDown", "sortNoCase", "sortNumber", "sortLength", "reverse", "shuffle",
      "|", "dedupe", "dedupeNext", "noBlank",
    ) },
    { label: t("textCase"), sub: () => commands("upper", "lower", "title", "sentence", "invert", "|", "camel", "pascal", "snake", "kebab") },
    { label: t("textSpaces"), sub: () => commands("trim", "trimStart", "trimBoth", "|", "tabsToSpaces", "toSpaces", "toTabs") },
    { label: t("textInsert"), sub: () => commands("dateShort", "dateLong", "timestamp", "|", "columnEditor") },
    { label: t("textConvert"), sub: () => commands(
      "base64Encode", "base64Decode", "|", "urlEncode", "urlDecode", "|", "htmlEscape", "htmlUnescape", "|", "format", "compactJson",
    ) },
    ...commands("comment", "bracket"),
    { label: t("textView"), line: true, sub: () => [
      toggle(t("wrapLines"), wrap, () => setLayout({ wrap: !wrap })),
      toggle(t("textShowSymbols"), symbols, () => setLayout({ editorSymbols: !symbols })),
      toggle(t("textLineNumbers"), lineNumbers, () => setLayout({ editorLineNumbers: !lineNumbers })),
      toggle(t("textIndentGuides"), guides, () => setLayout({ editorGuides: !guides })),
      toggle(t("textShowMap"), map, () => setLayout({ editorMap: !map })),
      toggle(t("textWide"), wide, () => setLayout({ editorWide: !wide }), MAC ? undefined : "F11"),
      ...commands("|", "foldAll", "unfoldAll", "fold", "unfold"),
      { label: t("textZoomIn"), keys: "Ctrl+=", run: () => zoomTo(font + 1), line: true },
      { label: t("textZoomOut"), keys: "Ctrl+-", run: () => zoomTo(font - 1) },
      { label: t("textZoomReset"), keys: "Ctrl+0", run: () => zoomTo(DEFAULTS.editorFont) },
    ] },
    { label: t("textReload"), line: true, disabled: pending, run: () => void reloadFromDisk() },
    command("palette"),
  ]);

  return (
    <div
      class="preview-text text-editing"
      onKeyDown={(e) => {
        // The editor keeps its keys from the window's shortcuts.
        e.stopPropagation();
        if (e.isComposing) return;
        const ctrl = e.ctrlKey || e.metaKey;
        const key = e.key.toLowerCase();
        const handled = ctrl && !e.altKey && key === "s" ? void save()
          : ctrl && !e.altKey && (key === "=" || key === "+") ? zoomTo(font + 1)
          : ctrl && !e.altKey && key === "-" ? zoomTo(font - 1)
          : ctrl && !e.altKey && key === "0" ? zoomTo(DEFAULTS.editorFont)
          : !MAC && e.key === "F11" && !ctrl ? setLayout({ editorWide: !wide })
          : false;
        if (handled !== false) e.preventDefault();
      }}
    >
      <div class="preview-bar">
        <button
          class="text-edit-button primary" disabled={!ready || !dirty || pending || !!confirm}
          title={`${t("save")} (${shortcut("Ctrl+S")})`} onClick={() => void save()}
        >
          <Glyph name="save" /> {t("save")}
        </button>
        <button class="text-edit-button" disabled={pending} onClick={done}>
          <Glyph name="check" /> {t("textEditorDone")}
        </button>
        <span class="grow" />
        <button
          id="text-editor-tools" class="icon" disabled={!ready} aria-label={t("textTools")} title={t("textTools")}
          onClick={(e) => tools(e.currentTarget)}
        >
          <Glyph name="more" />
        </button>
        <button
          id="preview-wrap" class="icon" aria-pressed={wrap} aria-label={t("wrapLines")} title={t("wrapLines")}
          onClick={() => setLayout({ wrap: !wrap })}
        >
          <Glyph name="wrap" />
        </button>
        <button
          id="text-editor-wide" class="icon" aria-pressed={wide} aria-label={t("textWide")}
          title={MAC ? t("textWide") : `${t("textWide")} (F11)`} onClick={() => setLayout({ editorWide: !wide })}
        >
          <Glyph name="fullscreen" />
        </button>
      </div>
      <div ref={host} class="text-editor-host" />
      {ready && panel === "find" && session.current && <FindAll session={session.current} close={closePanel} />}
      {ready && panel === "column" && session.current && (
        <ColumnEditor insert={(column) => { session.current?.insertColumn(column); setPanel(null); }} close={closePanel} />
      )}
      {!ready && !message && <p class="text-editor-notice muted" role="status">{t("loading")}</p>}
      {message && (
        <p class="text-editor-notice" role={message.error ? "alert" : "status"}>
          <span>{message.text}</span>
          {message.utf8 && (
            <button class="standard" onClick={() => void save({ ...format.current, encoding: "utf8" })}>{t("textEditorSaveUtf8")}</button>
          )}
          {message.reload && <button class="standard" onClick={() => void reloadFromDisk()}>{t("textReload")}</button>}
        </p>
      )}
      {confirm && (
        <div class="text-editor-confirm">
          <span role="alert">{t("textEditorUnsaved")}</span>
          <button class="standard" ref={keepEditing} onClick={() => {
            patchEdit({ confirm: undefined });
            session.current?.editor.focus();
          }}>{t("cancel")}</button>
          <button class="danger" onClick={() => {
            endTextEdit();
            if (confirm !== "done") confirm();
          }}>{t("textEditorDiscard")}</button>
        </div>
      )}
      {ready && cursor && (
        <div class="text-editor-status" id="text-editor-status">
          <button class="plain" title={`${t("textGoToLine")} (${shortcut("Ctrl+G")})`} onClick={() => run("goToLine")}>
            {t("textPosition", cursor.line, cursor.column)}
          </button>
          {cursor.chars > 0 && (
            <span>{cursor.ranges > 1 ? t("textSelectedRanges", cursor.chars, cursor.lines, cursor.ranges) : t("textSelected", cursor.chars, cursor.lines)}</span>
          )}
          <span>{t("textLineCount", cursor.total.toLocaleString())}</span>
          <span>{t("textLength", cursor.length.toLocaleString())}</span>
          <span class="grow" />
          {indent && (
            <select id="text-editor-indent" aria-label={t("textIndent")} title={t("textIndent")} value={indentValue(indent)}
              onChange={(e) => {
                const [kind, size] = [e.currentTarget.value[0], Number(e.currentTarget.value.slice(1))];
                session.current?.model.updateOptions({ insertSpaces: kind === "s", tabSize: size, indentSize: size });
                session.current?.editor.focus();
              }}>
              {indentChoices(indent).map((choice) => (
                <option key={indentValue(choice)} value={indentValue(choice)}>
                  {t(choice.insertSpaces ? "textIndentSpaces" : "textIndentTabs", choice.tabSize)}
                </option>
              ))}
            </select>
          )}
          {language && engine.current && (
            <select id="text-editor-language" aria-label={t("textLanguage")} title={t("textLanguage")} value={language.id}
              onChange={(e) => { session.current?.setLanguage(e.currentTarget.value); session.current?.editor.focus(); }}>
              {engine.current.languages().map((mode) => <option key={mode.id} value={mode.id}>{mode.name}</option>)}
            </select>
          )}
          <select id="text-editor-ending" aria-label={t("textLineEnding")} title={t("textLineEnding")} value={shownFormat.ending}
            onChange={(e) => setFormat({ ending: e.currentTarget.value as Ending })}>
            {ENDINGS.map(([ending, name]) => <option key={name} value={ending}>{name}</option>)}
          </select>
          <select id="text-editor-encoding" aria-label={t("textEncoding")} title={t("textEncoding")} value={shownFormat.encoding}
            onChange={(e) => setFormat({ encoding: e.currentTarget.value })}>
            <EncodingOptions current={shownFormat.encoding} />
          </select>
          <button class="plain" title={`${t("textZoomReset")} (${shortcut("Ctrl+0")})`} onClick={() => zoomTo(DEFAULTS.editorFont)}>
            {Math.round((font / DEFAULTS.editorFont) * 100)}%
          </button>
        </div>
      )}
    </div>
  );
}

/** Unicode first, then the other encodings by script; one not among them is kept, so it shows. */
function EncodingOptions({ current }: { current: TextEncoding }) {
  const legacy = PREVIEW_ENCODINGS.filter(([group]) => group !== "unicode");
  const listed = UNICODE_ENCODINGS.includes(current) || legacy.some(([, names]) => (names as readonly string[]).includes(current));
  return <>
    {!listed && <option value={current}>{editorEncodingName(current)}</option>}
    <optgroup label={t("enc_unicode")}>
      {UNICODE_ENCODINGS.map((id) => <option key={id} value={id}>{editorEncodingName(id)}</option>)}
    </optgroup>
    {legacy.map(([group, names]) => (
      <optgroup key={group} label={t(`enc_${group}`)}>
        {names.map((name) => <option key={name} value={name}>{editorEncodingName(name)}</option>)}
      </optgroup>
    ))}
  </>;
}

const viewOf = (now: typeof layout.value) => ({
  wrap: now.wrap, symbols: now.editorSymbols, map: now.editorMap, font: now.editorFont, lineNumbers: now.editorLineNumbers, guides: now.editorGuides,
});

const indentValue = ({ tabSize, insertSpaces }: Indent) => `${insertSpaces ? "s" : "t"}${tabSize}`;
/** Spaces or tabs, 2, 4 or 8 wide, and what the file has if it is something else. */
function indentChoices(now: Indent): Indent[] {
  const choices = [true, false].flatMap((insertSpaces) => [2, 4, 8].map((tabSize) => ({ tabSize, insertSpaces })));
  return choices.some((c) => indentValue(c) === indentValue(now)) ? choices : [now, ...choices];
}

/** The last search and column, kept for the next time in any file. */
let lastQuery: Query = { text: "", matchCase: false, wholeWord: false, regex: false };
let lastColumn: Column & { kind: "number" } = { kind: "number", start: 1, step: 1, repeat: 1, base: 10, pad: "none" };
let lastColumnText = "";
let lastColumnKind: Column["kind"] = "text";

/** At most this much of a long line is shown in the list, from a little before its first match. */
const SHOWN = 240;

/**
 * Notepad++'s "Find All in Current Document": every line with a match, listed
 * below the text and marked in it, which can be bookmarked or copied.
 */
function FindAll({ session, close }: { session: Session; close: () => void }) {
  const input = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const [query, setQuery] = useState<Query>(() => {
    const { editor, model } = session;
    const selection = editor.getSelection();
    const selected = selection && !selection.isEmpty() && selection.startLineNumber === selection.endLineNumber
      ? model.getValueInRange(selection) : "";
    return { ...lastQuery, text: selected || lastQuery.text };
  });
  const [found, setFound] = useState<Found>({ lines: [], count: 0, capped: false, invalid: false });
  const [version, setVersion] = useState(0);

  // At once, so that what is typed next goes into the field.
  useLayoutEffect(() => {
    input.current?.focus();
    input.current?.select();
  }, [session]);

  useEffect(() => {
    let timer = 0;
    const changed = session.model.onDidChangeContent(() => {
      clearTimeout(timer);
      timer = window.setTimeout(() => setVersion((v) => v + 1), 250);
    });
    return () => {
      clearTimeout(timer);
      changed.dispose();
    };
  }, [session]);

  useEffect(() => {
    lastQuery = query;
    const timer = setTimeout(() => setFound(session.findAll(query)), 120);
    return () => clearTimeout(timer);
  }, [session, query, version]);

  const set = (change: Partial<Query>) => setQuery((now) => ({ ...now, ...change }));
  const option = (key: "matchCase" | "wholeWord" | "regex", label: string, text: string) => (
    <button class="icon find-option" aria-pressed={query[key]} aria-label={label} title={label} onClick={() => set({ [key]: !query[key] })}>
      {text}
    </button>
  );
  /** Goes to the next match after the cursor, or the one before it. */
  const step = (forward: boolean) => {
    const places = found.lines.flatMap(({ line, ranges }) => ranges.map(([start, end]) => ({ line, start, end })));
    if (!places.length) return;
    const at = session.editor.getSelection();
    const line = at?.startLineNumber ?? 1;
    const column = at?.startColumn ?? 1;
    const next = forward
      ? places.find((p) => p.line > line || (p.line === line && p.start > column)) ?? places[0]
      : places.findLast((p) => p.line < line || (p.line === line && p.start < column)) ?? places.at(-1)!;
    session.reveal({ startLineNumber: next.line, startColumn: next.start, endLineNumber: next.line, endColumn: next.end });
  };
  const go = ({ line, ranges }: { line: number; ranges: [number, number][] }) =>
    session.reveal({ startLineNumber: line, startColumn: ranges[0][0], endLineNumber: line, endColumn: ranges[0][1] });
  const copy = () => {
    const text = found.lines.map(({ text }) => text).join(SYSTEM_ENDING);
    navigator.clipboard.writeText(text).then(() => notify(t("textCopiedLines", found.lines.length)), () => undefined);
  };
  const summary = !query.text ? "" : found.invalid ? t("textBadRegex") : !found.count ? t("textNotFound")
    : t(found.capped ? "textFoundCapped" : "textFoundCount", found.count.toLocaleString(), found.lines.length.toLocaleString());

  return (
    // Focusable, because WebKit on macOS does not focus a button that is
    // clicked: the keys would go to the window, where F2 renames a file.
    <section
      class="text-editor-panel find-all" aria-label={t("textFindAll")} tabIndex={-1}
      onKeyDown={(e) => {
        if (e.key === "Escape") {
          e.preventDefault();
          close();
        }
      }}
    >
      <div class="text-editor-panel-bar">
        <input
          ref={input} id="text-editor-find-all" type="search" spellcheck={false} value={query.text}
          placeholder={t("textFindAllPlaceholder")} aria-label={t("textFindAll")} aria-invalid={found.invalid}
          onInput={(e) => set({ text: e.currentTarget.value })}
          onKeyDown={(e) => {
            if (e.key === "Enter") {
              e.preventDefault();
              step(!e.shiftKey);
            } else if (e.key === "ArrowDown") {
              e.preventDefault();
              list.current?.querySelector<HTMLButtonElement>("button")?.focus();
            }
          }}
        />
        {option("matchCase", t("textMatchCase"), "Aa")}
        {option("wholeWord", t("textWholeWord"), "ab")}
        {option("regex", t("textRegex"), ".*")}
        <span class="find-summary muted" role="status">{summary}</span>
        <span class="grow" />
        <button class="text-edit-button" disabled={!found.lines.length}
          onClick={() => session.bookmarks.set([...session.bookmarks.lines(), ...found.lines.map(({ line }) => line)])}>
          {t("textBookmarkFound")}
        </button>
        <button class="text-edit-button" disabled={!found.lines.length} onClick={copy}>{t("textCopyFound")}</button>
        <button class="icon" aria-label={t("close")} title={t("close")} onClick={close}><Glyph name="close" /></button>
      </div>
      <div
        ref={list} class="find-results" role="list"
        onKeyDown={(e) => {
          if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
          e.preventDefault();
          const target = e.target as HTMLElement;
          const next = (e.key === "ArrowDown" ? target.parentElement?.nextElementSibling : target.parentElement?.previousElementSibling)
            ?.querySelector<HTMLButtonElement>("button");
          if (next) next.focus();
          else if (e.key === "ArrowUp") input.current?.focus();
        }}
      >
        {found.lines.map((found) => (
          <div role="listitem" key={found.line}>
            <button
              class="find-result" onFocus={() => go(found)}
              onClick={(e) => {
                // WebKit does not focus it, and the arrows go from the result in focus.
                e.currentTarget.focus();
                go(found);
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  e.preventDefault();
                  go(found);
                  session.editor.focus();
                }
              }}
              onDblClick={() => session.editor.focus()}
            >
              <span class="find-line">{found.line}</span>
              <FoundText found={found} />
            </button>
          </div>
        ))}
      </div>
    </section>
  );
}

/** The line, cut short if it is long, with what was found on it marked. */
function FoundText({ found: { text, ranges } }: { found: { text: string; ranges: [number, number][] } }) {
  const from = text.length > SHOWN ? Math.max(0, ranges[0][0] - 1 - 40) : 0;
  const to = Math.min(text.length, from + SHOWN);
  const parts = [];
  let at = from;
  for (const [start, end] of ranges) {
    const a = Math.max(start - 1, at);
    const b = Math.min(end - 1, to);
    if (a >= to) break;
    if (b < a) continue;
    parts.push(text.slice(at, a), <mark>{text.slice(a, b)}</mark>);
    at = b;
  }
  parts.push(text.slice(at, to));
  return <span class="find-text">{from > 0 && "…"}{parts}{to < text.length && "…"}</span>;
}

/**
 * Notepad++'s column editor: the same text, or counted numbers, at the same
 * column on each line from the cursor down or of the selection.
 */
function ColumnEditor({ insert, close }: { insert: (column: Column) => void; close: () => void }) {
  const first = useRef<HTMLInputElement>(null);
  const [kind, setKind] = useState(lastColumnKind);
  const [text, setText] = useState(lastColumnText);
  const [number, setNumber] = useState(lastColumn);
  useLayoutEffect(() => {
    first.current?.focus();
    first.current?.select();
  }, [kind]);
  const submit = (e: Event) => {
    e.preventDefault();
    lastColumnKind = kind;
    lastColumnText = text;
    lastColumn = number;
    insert(kind === "text" ? { kind, text } : number);
  };
  const field = (key: "start" | "step" | "repeat", label: string, min?: number) => (
    <label>
      {label}
      <input
        ref={key === "start" ? first : undefined} type="number" required min={min} step={1} value={number[key]}
        onInput={(e) => {
          const value = e.currentTarget.valueAsNumber;
          if (Number.isFinite(value)) setNumber({ ...number, [key]: Math.trunc(value) });
        }}
      />
    </label>
  );
  return (
    <form
      class="text-editor-panel column-editor" aria-label={t("textColumnEditor")} tabIndex={-1} onSubmit={submit}
      onKeyDown={(e) => {
        if (e.key === "Escape") {
          e.preventDefault();
          close();
        }
      }}
    >
      <div class="text-editor-panel-bar">
        <strong>{t("textColumnEditor")}</strong>
        <label><input type="radio" name="column-kind" checked={kind === "text"} onChange={() => setKind("text")} /> {t("textColumnText")}</label>
        <label><input type="radio" name="column-kind" checked={kind === "number"} onChange={() => setKind("number")} /> {t("textColumnNumbers")}</label>
        <span class="grow" />
        <button class="icon" type="button" aria-label={t("close")} title={t("close")} onClick={close}><Glyph name="close" /></button>
      </div>
      <div class="text-editor-panel-bar wrap">
        {kind === "text" ? (
          <input ref={first} id="text-editor-column-text" type="text" spellcheck={false} value={text} aria-label={t("textColumnText")}
            onInput={(e) => setText(e.currentTarget.value)} />
        ) : (
          <>
            {field("start", t("textColumnStart"))}
            {field("step", t("textColumnStep"))}
            {field("repeat", t("textColumnRepeat"), 1)}
            <label>
              {t("textColumnBase")}
              <select value={number.base} onChange={(e) => setNumber({ ...number, base: Number(e.currentTarget.value) as 2 | 8 | 10 | 16 })}>
                <option value={10}>{t("textBase10")}</option>
                <option value={16}>{t("textBase16")}</option>
                <option value={8}>{t("textBase8")}</option>
                <option value={2}>{t("textBase2")}</option>
              </select>
            </label>
            <label>
              {t("textColumnPad")}
              <select value={number.pad} onChange={(e) => setNumber({ ...number, pad: e.currentTarget.value as typeof number.pad })}>
                <option value="none">{t("textPadNone")}</option>
                <option value="zeros">{t("textPadZeros")}</option>
                <option value="spaces">{t("textPadSpaces")}</option>
              </select>
            </label>
          </>
        )}
        <button class="text-edit-button primary" type="submit" disabled={kind === "text" && !text}>{t("textColumnInsert")}</button>
      </div>
      <p class="muted">{t("textColumnHelp")}</p>
    </form>
  );
}

/** The language as the editor names it, for its own id or one it does not list. */
function languageOf(engine: Engine, id: string) {
  return engine.languages().find((mode) => mode.id === id) ?? { id, name: id };
}
