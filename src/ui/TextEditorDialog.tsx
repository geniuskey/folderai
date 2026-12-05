import { signal } from "@preact/signals";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { api } from "../api";
import type { Row, TextEncoding } from "../api";
import { errorText, t } from "../i18n";
import { layout, setLayout } from "../layout";
import { asError, getTab, reload } from "../store";
import { Glyph } from "./Icon";
import type { createEditor } from "./TextEditorEngine";

type Request = { row: Row; tab: number };
type Session = ReturnType<typeof createEditor>;
type LineEnding = "crlf" | "lf" | "cr" | "mixed";
const EOL = { crlf: "\r\n", lf: "\n", cr: "\r" };
const ENCODINGS: Record<TextEncoding, string> = {
  utf8: "UTF-8", utf8Bom: "UTF-8 BOM", utf16Le: "UTF-16 LE", utf16Be: "UTF-16 BE",
  cp949: "CP949", windows1252: "Windows-1252",
};
export const textEditor = signal<Request | null>(null);

function lineEnding(text: string): LineEnding {
  const endings = new Set(text.match(/\r\n|[\r\n]/g));
  if (endings.size > 1) return "mixed";
  if (endings.has("\n")) return "lf";
  if (endings.has("\r")) return "cr";
  return "crlf";
}

export function TextEditorDialog({ request: { row, tab } }: { request: Request }) {
  const modal = useRef<HTMLDialogElement>(null);
  const host = useRef<HTMLDivElement>(null);
  const keepEditing = useRef<HTMLButtonElement>(null);
  const session = useRef<Session | null>(null);
  const saved = useRef({ revision: "", version: 0, encoding: "utf8" as TextEncoding, ending: "crlf" as LineEnding });
  const wrote = useRef(false);
  const saving = useRef(false);
  const dirtyNow = useRef(false);
  const [ready, setReady] = useState(false);
  const [documentChanged, setDocumentChanged] = useState(false);
  const [encoding, setEncoding] = useState<TextEncoding>("utf8");
  const [ending, setEnding] = useState<LineEnding>("crlf");
  const [pending, setPending] = useState(false);
  const [message, setMessage] = useState<{ error: boolean; text: string } | null>(null);
  const [confirm, setConfirm] = useState<"editor" | "window" | null>(null);
  const [position, setPosition] = useState({ line: 1, column: 1, lines: 1 });
  const [whitespace, setWhitespace] = useState(false);
  const { wrap } = layout.value;
  const dirty = ready && (documentChanged || encoding !== saved.current.encoding || ending !== saved.current.ending);
  dirtyNow.current = dirty;

  const closeEditor = () => {
    textEditor.value = null;
    if (wrote.current && getTab(tab)) void reload(tab, [row.path]);
  };
  const requestClose = () => {
    if (saving.current) return;
    if (dirtyNow.current) setConfirm("editor");
    else closeEditor();
  };

  useLayoutEffect(() => {
    const el = modal.current!;
    el.showModal();
    return () => el.close();
  }, []);

  useEffect(() => {
    let alive = true;
    const win = getCurrentWindow();
    const remove = win.onCloseRequested((event) => {
      if (saving.current || dirtyNow.current) event.preventDefault();
      if (!saving.current && dirtyNow.current) setConfirm("window");
    }).catch(() => undefined);
    const unload = (event: BeforeUnloadEvent) => {
      if (saving.current || dirtyNow.current) {
        event.preventDefault();
        event.returnValue = "";
      }
    };
    window.addEventListener("beforeunload", unload);
    Promise.all([api.openTextEditor(row.path), import("./TextEditorEngine")]).then(([doc, engine]) => {
      if (!alive) return;
      const current = engine.createEditor(host.current!, row, doc.text, layout.peek().wrap, row.name);
      session.current = current;
      const initialEnding = lineEnding(doc.text);
      saved.current = { revision: doc.revision, version: current.model.getAlternativeVersionId(), encoding: doc.encoding, ending: initialEnding };
      setEncoding(doc.encoding);
      setEnding(initialEnding);
      const updatePosition = () => {
        const cursor = current.editor.getPosition();
        setPosition({ line: cursor?.lineNumber ?? 1, column: cursor?.column ?? 1, lines: current.model.getLineCount() });
      };
      current.editor.onDidChangeCursorPosition(updatePosition);
      current.editor.onDidChangeModelContent(() => {
        setDocumentChanged(current.model.getAlternativeVersionId() !== saved.current.version);
        setMessage(null);
        updatePosition();
      });
      updatePosition();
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
      window.removeEventListener("beforeunload", unload);
      void remove.then((unlisten) => unlisten?.());
      session.current?.dispose();
      session.current = null;
    };
  }, [row]);

  useEffect(() => { if (confirm) keepEditing.current?.focus(); }, [confirm]);

  const run = (action: string) => {
    const editor = session.current?.editor;
    editor?.focus();
    const command = editor?.getAction(action);
    if (command) void command.run();
    else editor?.trigger("toolbar", action, null);
  };

  const save = async () => {
    const current = session.current;
    if (!current || !dirty || saving.current || confirm) return;
    if (ending === "mixed") {
      setMessage({ error: true, text: t("textEditorMixedChoose") });
      return;
    }
    const value = current.model.getValue();
    const version = current.model.getAlternativeVersionId();
    const content = ending === "lf" ? value : value.replace(/\n/g, EOL[ending]);
    saving.current = true;
    current.editor.updateOptions({ readOnly: true });
    setPending(true);
    setMessage(null);
    try {
      const revision = await api.saveTextEditor(row.path, saved.current.revision, content, encoding);
      saved.current = { revision, version, encoding, ending };
      wrote.current = true;
      dirtyNow.current = false;
      setDocumentChanged(false);
      setMessage({ error: false, text: t("textEditorSaved") });
    } catch (error) {
      const code = asError(error).code;
      setMessage({ error: true, text: code === "changed" ? t("textEditorChanged")
        : code === "unsupported" ? t("textEditorCannotEncode", ENCODINGS[encoding])
        : code === "tooLarge" ? t("textEditorTooLarge") : errorText(code) });
    } finally {
      saving.current = false;
      current.editor.updateOptions({ readOnly: false });
      setPending(false);
    }
  };

  return (
    <dialog ref={modal} class="text-editor-dialog" aria-labelledby="text-editor-title"
      onCancel={(e) => { e.preventDefault(); if (confirm) setConfirm(null); else requestClose(); }}
      onKeyDown={(e) => {
        e.stopPropagation();
        if (!e.isComposing && (e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "s") {
          e.preventDefault();
          void save();
        }
      }}
    >
      <header class="text-editor-header">
        <Glyph name="textFile" />
        <div class="grow text">
          <h2 id="text-editor-title" class="text">{dirty ? "● " : ""}{row.name}</h2>
          {!row.path.startsWith("\0") && <p class="text muted" title={row.path}>{row.path}</p>}
        </div>
        <button class="icon" aria-label={t("close")} title={t("close")} disabled={pending} onClick={requestClose}><Glyph name="close" /></button>
      </header>
      <div class="text-editor-toolbar">
        <button class="primary" disabled={!dirty || pending || !!confirm} title={`${t("save")} (Ctrl+S)`} onClick={() => void save()}>
          <Glyph name="save" /> {t("save")}
        </button>
        <div class="text-editor-tools">
          <button class="icon" disabled={!ready || pending} aria-label={t("undo")} title={`${t("undo")} (Ctrl+Z)`} onClick={() => run("undo")}><Glyph name="undo" /></button>
          <button class="icon" disabled={!ready || pending} aria-label={t("redo")} title={`${t("redo")} (Ctrl+Y)`} onClick={() => run("redo")}><Glyph name="redo" /></button>
        </div>
        <div class="text-editor-tools">
          <button disabled={!ready} title={`${t("textEditorFind")} (Ctrl+F)`} onClick={() => run("actions.find")}><Glyph name="search" /> {t("textEditorFind")}</button>
          <button disabled={!ready || pending} title={`${t("textEditorReplace")} (Ctrl+H)`} onClick={() => run("editor.action.startFindReplaceAction")}>{t("textEditorReplace")}</button>
          <button disabled={!ready} title={`${t("textEditorGoTo")} (Ctrl+G)`} onClick={() => run("editor.action.gotoLine")}>{t("textEditorGoTo")}</button>
        </div>
        <div class="text-editor-tools">
          <button disabled={!ready} aria-pressed={wrap} onClick={() => {
            setLayout({ wrap: !wrap });
            session.current?.editor.updateOptions({ wordWrap: wrap ? "off" : "on" });
          }}><Glyph name="wrap" /> {t("wrapLines")}</button>
          <button disabled={!ready} aria-pressed={whitespace} onClick={() => {
            setWhitespace(!whitespace);
            session.current?.editor.updateOptions({ renderWhitespace: whitespace ? "none" : "all" });
          }}>{t("textEditorWhitespace")}</button>
        </div>
      </div>
      <div ref={host} class="text-editor-host" />
      {!ready && !message && <p class="text-editor-notice muted" role="status">{t("loading")}</p>}
      {message && <p class="text-editor-notice" role={message.error ? "alert" : "status"}>{message.text}</p>}
      {confirm && (
        <div class="text-editor-confirm">
          <span role="alert">{t("textEditorUnsaved")}</span>
          <button class="standard" ref={keepEditing} onClick={() => { setConfirm(null); session.current?.editor.focus(); }}>{t("cancel")}</button>
          <button class="danger" onClick={() => {
            if (confirm === "editor") closeEditor();
            else {
              dirtyNow.current = false;
              void getCurrentWindow().destroy().catch(() => { dirtyNow.current = dirty; });
            }
          }}>{t("textEditorDiscard")}</button>
        </div>
      )}
      {ready && (
        <footer class="text-editor-status">
          <span>{t("textEditorPosition", position.line, position.column, position.lines)}</span>
          <span class="grow" />
          <span>{session.current?.language ?? t("textEditorPlain")}</span>
          <select aria-label={t("textEditorEncoding")} title={t("textEditorEncoding")} value={encoding} disabled={pending}
            onChange={(e) => setEncoding(e.currentTarget.value as TextEncoding)}>
            {Object.entries(ENCODINGS).map(([id, name]) => <option key={id} value={id}>{name}</option>)}
          </select>
          <select aria-label={t("textEditorEol")} title={t("textEditorEol")} value={ending} disabled={pending}
            onChange={(e) => setEnding(e.currentTarget.value as LineEnding)}>
            {saved.current.ending === "mixed" && <option value="mixed">{t("textEditorMixed")}</option>}
            <option value="crlf">CRLF (Windows)</option><option value="lf">LF (Unix)</option><option value="cr">CR</option>
          </select>
        </footer>
      )}
    </dialog>
  );
}
