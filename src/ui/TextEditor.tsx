import { signal } from "@preact/signals";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { useEffect, useRef, useState } from "preact/hooks";
import { api } from "../api";
import type { Row, TextEncoding } from "../api";
import { errorText, t } from "../i18n";
import { DEFAULTS, EDITOR_FONT, layout, setLayout } from "../layout";
import { MAC, shortcut, WINDOWS } from "../os";
import { activeId, asError, getTab, holdTabs, keepPageWhile, notify, openPreview, reload } from "../store";
import { ENCODINGS, ENDINGS, lineEnding, sameFormat, withEnding } from "../textEditing";
import type { Ending, Format } from "../textEditing";
import type { Item } from "./commands";
import { Glyph } from "./Icon";
import { dropDown } from "./Menu";
import type { Command, CommandName } from "./TextEditorEngine";

type Engine = typeof import("./TextEditorEngine");
type Session = ReturnType<Engine["createEditor"]>;
type Saved = { revision: string } & Format;

/** A file being edited in a tab's preview pane, which stays on it until editing ends. */
export type TextEdit = {
  tab: number;
  row: Row;
  /** What the preview was keyed by when editing began, so that saving does not start it over. */
  key: string;
  dirty: boolean;
  /** Unsaved text, and what it is to be saved as, kept while the pane is hidden. */
  draft?: Saved & { text: string; format: Format };
  /** Asks before editing ends, then goes on with what ended it, unless that was finishing. */
  confirm?: "done" | (() => void);
};
export const textEdit = signal<TextEdit | null>(null);

/** A file of a single line is given the system's line ends. */
const SYSTEM_ENDING: Ending = WINDOWS ? "\r\n" : "\n";

const patchEdit = (change: Partial<TextEdit>) => {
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

export function startTextEdit(tab: number, row: Row, key: string) {
  const edit = live();
  if (edit?.dirty) {
    activeId.value = edit.tab;
    return notify(t("textEditorUnsaved"));
  }
  guardWindow();
  textEdit.value = { tab, row, key, dirty: false };
}

type Cursor = { line: number; column: number; chars: number; lines: number; ranges: number; total: number };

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
  const [message, setMessage] = useState<{ error: boolean; text: string; utf8?: boolean } | null>(null);
  const { wrap, editorSymbols: symbols, editorMap: map, editorFont: font, editorWide: wide } = layout.value;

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
    const opening = draft ?? api.openTextEditor(row.path).then(({ text, revision, encoding }) =>
      ({ text, revision, encoding, ending: lineEnding(text, SYSTEM_ENDING), format: undefined }));
    Promise.all([opening, import("./TextEditorEngine")]).then(([{ text, format: kept, ...file }, loaded]) => {
      if (!alive) return;
      const { wrap, editorSymbols, editorMap, editorFont } = layout.peek();
      const current = loaded.createEditor(host.current!, row, text, { wrap, symbols: editorSymbols, map: editorMap, font: editorFont }, row.name);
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
          ranges: selections.filter((s) => !s.isEmpty()).length, total: current.model.getLineCount(),
        });
      };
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
      setMessage({ error: true, text: code === "unsupported" ? t("textEditorUnsupported")
        : code === "tooLarge" ? t("textEditorTooLarge") : errorText(code) });
    });
    return () => {
      alive = false;
      const current = session.current;
      if (current && textEdit.peek()?.dirty) {
        const { revision, encoding, ending } = saved.current;
        patchEdit({ draft: { revision, encoding, ending, text: current.model.getValue(), format: format.current } });
      }
      current?.dispose();
      session.current = null;
    };
  }, [row.path]);

  useEffect(() => {
    session.current?.setOptions({ wrap, symbols, map, font });
  }, [wrap, symbols, map, font]);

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
      setShownFormat(to);
      refreshDirty();
      setMessage({ error: false, text: t("textEditorSaved") });
      if (getTab(tab)) void reload(tab);
    } catch (error) {
      const code = asError(error).code;
      setMessage(code === "unsupported"
        ? { error: true, text: t("textEditorCannotEncode", ENCODINGS[to.encoding]), utf8: to.encoding !== "utf8" }
        : { error: true, text: code === "changed" ? t("textEditorChanged") : code === "tooLarge" ? t("textEditorTooLarge") : errorText(code) });
    } finally {
      saving.current = false;
      current.editor.updateOptions({ readOnly: false });
      setPending(false);
    }
  };

  const done = () => {
    if (saving.current) return;
    if (textEdit.peek()?.dirty) patchEdit({ confirm: "done" });
    else endTextEdit();
  };

  const run = (name: CommandName) => session.current?.run(name);
  const command = (name: CommandName, line?: boolean): Item => {
    const { label, keys }: Command = engine.current!.COMMANDS[name];
    return { label: t(label), keys, run: () => run(name), line };
  };
  const toggle = (label: string, checked: boolean, change: () => void, keys?: string): Item =>
    ({ label, checked, keys, run: () => { change(); session.current?.editor.focus(); } });
  const tools = (anchor: HTMLElement) => dropDown(anchor, [
    command("find"), command("replace"), command("goToLine"),
    { label: t("textLines"), line: true, sub: () => [
      command("duplicate"), command("deleteLine"), command("moveUp"), command("moveDown"), command("join"),
      command("sortUp", true), command("sortDown"), command("dedupe"), command("noBlank"),
    ] },
    { label: t("textCase"), sub: () => [command("upper"), command("lower"), command("title")] },
    { label: t("textSpaces"), sub: () => [command("trim"), command("toSpaces"), command("toTabs")] },
    command("comment"), command("bracket"),
    { label: t("textView"), line: true, sub: () => [
      toggle(t("wrapLines"), wrap, () => setLayout({ wrap: !wrap })),
      toggle(t("textShowSymbols"), symbols, () => setLayout({ editorSymbols: !symbols })),
      toggle(t("textShowMap"), map, () => setLayout({ editorMap: !map })),
      toggle(t("textWide"), wide, () => setLayout({ editorWide: !wide }), MAC ? undefined : "F11"),
      { label: t("textZoomIn"), keys: "Ctrl+=", run: () => zoomTo(font + 1), line: true },
      { label: t("textZoomOut"), keys: "Ctrl+-", run: () => zoomTo(font - 1) },
      { label: t("textZoomReset"), keys: "Ctrl+0", run: () => zoomTo(DEFAULTS.editorFont) },
    ] },
    command("palette", true),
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
      {!ready && !message && <p class="text-editor-notice muted" role="status">{t("loading")}</p>}
      {message && (
        <p class="text-editor-notice" role={message.error ? "alert" : "status"}>
          <span>{message.text}</span>
          {message.utf8 && (
            <button class="standard" onClick={() => void save({ ...format.current, encoding: "utf8" })}>{t("textEditorSaveUtf8")}</button>
          )}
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
          <span>{t("textLineCount", cursor.total)}</span>
          <span class="grow" />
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
            onChange={(e) => setFormat({ encoding: e.currentTarget.value as TextEncoding })}>
            {Object.entries(ENCODINGS).map(([id, name]) => <option key={id} value={id}>{name}</option>)}
          </select>
          <button class="plain" title={`${t("textZoomReset")} (${shortcut("Ctrl+0")})`} onClick={() => zoomTo(DEFAULTS.editorFont)}>
            {Math.round((font / DEFAULTS.editorFont) * 100)}%
          </button>
        </div>
      )}
    </div>
  );
}

/** The language as the editor names it, for its own id or one it does not list. */
function languageOf(engine: Engine, id: string) {
  return engine.languages().find((mode) => mode.id === id) ?? { id, name: id };
}
