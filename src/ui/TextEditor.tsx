import { signal } from "@preact/signals";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { useEffect, useRef, useState } from "preact/hooks";
import { api } from "../api";
import type { Row, TextEncoding } from "../api";
import { errorText, t } from "../i18n";
import { layout, setLayout } from "../layout";
import { activeId, asError, getTab, holdTabs, keepPageWhile, notify, openPreview, reload } from "../store";
import { Glyph } from "./Icon";
import type { createEditor } from "./TextEditorEngine";

type Session = ReturnType<typeof createEditor>;
type Ending = "\r\n" | "\n" | "\r";
type Saved = { revision: string; encoding: TextEncoding; ending: Ending };

/** A file being edited in a tab's preview pane, which stays on it until editing ends. */
export type TextEdit = {
  tab: number;
  row: Row;
  /** What the preview was keyed by when editing began, so that saving does not start it over. */
  key: string;
  dirty: boolean;
  /** Unsaved text, kept while the pane is hidden. */
  draft?: Saved & { text: string };
  /** Asks before editing ends, then goes on with what ended it, unless that was finishing. */
  confirm?: "done" | (() => void);
};
export const textEdit = signal<TextEdit | null>(null);

const ENCODINGS: Record<TextEncoding, string> = {
  utf8: "UTF-8", utf8Bom: "UTF-8 BOM", utf16Le: "UTF-16 LE", utf16Be: "UTF-16 BE",
  cp949: "CP949", windows1252: "Windows-1252",
};

/** The most frequent one, as a file can mix them. */
function lineEnding(text: string): Ending {
  const counts = new Map<Ending, number>();
  for (const found of text.match(/\r\n|[\r\n]/g) ?? []) counts.set(found as Ending, (counts.get(found as Ending) ?? 0) + 1);
  let best: Ending = "\r\n";
  for (const [ending, n] of counts) if (n > (counts.get(best) ?? 0)) best = ending;
  return best;
}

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

/** Takes the place of the text preview while its file is being edited. */
export function TextEditor({ edit }: { edit: TextEdit }) {
  const { row, tab, dirty, confirm } = edit;
  const host = useRef<HTMLDivElement>(null);
  const keepEditing = useRef<HTMLButtonElement>(null);
  const session = useRef<Session | null>(null);
  const saved = useRef<Saved & { version: number }>({ revision: "", encoding: "utf8", ending: "\r\n", version: 0 });
  const saving = useRef(false);
  const [language, setLanguage] = useState<string | null>(null);
  const [ready, setReady] = useState(false);
  const [pending, setPending] = useState(false);
  const [message, setMessage] = useState<{ error: boolean; text: string; utf8?: boolean } | null>(null);
  const { wrap } = layout.value;

  useEffect(() => {
    let alive = true;
    const draft = textEdit.peek()?.draft;
    const opening = draft ?? api.openTextEditor(row.path).then(({ text, revision, encoding }) =>
      ({ text, revision, encoding, ending: lineEnding(text) }));
    Promise.all([opening, import("./TextEditorEngine")]).then(([{ text, ...file }, engine]) => {
      if (!alive) return;
      const current = engine.createEditor(host.current!, row, text, layout.peek().wrap, row.name);
      session.current = current;
      saved.current = { ...file, version: draft ? -1 : current.model.getAlternativeVersionId() };
      if (draft) patchEdit({ draft: undefined });
      current.editor.onDidChangeModelContent(() => {
        const changed = current.model.getAlternativeVersionId() !== saved.current.version;
        if (textEdit.peek()?.dirty !== changed) patchEdit({ dirty: changed });
        setMessage(null);
      });
      setLanguage(current.language ?? null);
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
        patchEdit({ draft: { revision, encoding, ending, text: current.model.getValue() } });
      }
      current?.dispose();
      session.current = null;
    };
  }, [row.path]);

  useEffect(() => {
    session.current?.editor.updateOptions({ wordWrap: wrap ? "on" : "off" });
  }, [wrap]);

  useEffect(() => {
    if (confirm) keepEditing.current?.focus();
  }, [confirm]);

  const save = async (encoding = saved.current.encoding) => {
    const current = session.current;
    if (!current || saving.current || confirm) return;
    if (!textEdit.peek()?.dirty && encoding === saved.current.encoding) return;
    const { ending } = saved.current;
    const version = current.model.getAlternativeVersionId();
    const value = current.model.getValue();
    saving.current = true;
    current.editor.updateOptions({ readOnly: true });
    setPending(true);
    setMessage(null);
    try {
      const content = ending === "\n" ? value : value.replace(/\n/g, ending);
      const revision = await api.saveTextEditor(row.path, saved.current.revision, content, encoding);
      saved.current = { revision, encoding, ending, version };
      patchEdit({ dirty: false });
      setMessage({ error: false, text: t("textEditorSaved") });
      if (getTab(tab)) void reload(tab);
    } catch (error) {
      const code = asError(error).code;
      setMessage(code === "unsupported"
        ? { error: true, text: t("textEditorCannotEncode", ENCODINGS[encoding]), utf8: encoding !== "utf8" }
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

  return (
    <div
      class="preview-text text-editing"
      onKeyDown={(e) => {
        // The editor keeps its keys from the window's shortcuts.
        e.stopPropagation();
        if (!e.isComposing && (e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "s") {
          e.preventDefault();
          void save();
        }
      }}
    >
      <div class="preview-bar">
        {language && <span id="preview-language" class="muted">{language}</span>}
        <span class="grow" />
        <button
          class="text-edit-button primary" disabled={!ready || !dirty || pending || !!confirm}
          title={`${t("save")} (Ctrl+S)`} onClick={() => void save()}
        >
          <Glyph name="save" /> {t("save")}
        </button>
        <button class="text-edit-button" disabled={pending} onClick={done}>
          <Glyph name="check" /> {t("textEditorDone")}
        </button>
        <button
          id="preview-wrap" class="icon" aria-pressed={wrap} aria-label={t("wrapLines")} title={t("wrapLines")}
          onClick={() => setLayout({ wrap: !wrap })}
        >
          <Glyph name="wrap" />
        </button>
      </div>
      <div ref={host} class="text-editor-host" />
      {!ready && !message && <p class="text-editor-notice muted" role="status">{t("loading")}</p>}
      {message && (
        <p class="text-editor-notice" role={message.error ? "alert" : "status"}>
          <span>{message.text}</span>
          {message.utf8 && <button class="standard" onClick={() => void save("utf8")}>{t("textEditorSaveUtf8")}</button>}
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
    </div>
  );
}
