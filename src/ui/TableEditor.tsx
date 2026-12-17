import { useEffect, useRef, useState } from "preact/hooks";
import { api } from "../api";
import type { TextEncoding } from "../api";
import {
  areaOf, at, clearArea, columnName, deleteColumns, deleteRows, endsWithLine, insertColumns, insertRows, parseDelimited,
  serializeDelimited, setBlock, widthOf,
} from "../csvGrid";
import type { Area, Rows, Selection } from "../csvGrid";
import { errorText, t } from "../i18n";
import { layout, setLayout } from "../layout";
import { MAC, shortcut } from "../os";
import { asError, getTab, reload, saveText } from "../store";
import { editorEncodingName, ENDINGS, lineEnding, UNICODE_ENCODINGS } from "../textEditing";
import type { Ending, Format } from "../textEditing";
import type { Item } from "./commands";
import { DataGrid } from "./DataGrid";
import { EncodingOptions, previewEncoding } from "./EncodingPicker";
import type { GridEdit } from "./DataGrid";
import { Glyph } from "./Icon";
import { dropDown } from "./Menu";
import { endTextEdit, patchEdit, SYSTEM_ENDING, textEdit } from "./TextEditor";
import type { TextEdit } from "./TextEditor";

type Saved = { revision: string; trailing: boolean; rows: Rows | null } & Format;
type Message = { error: boolean; text: string; utf8?: boolean; reload?: boolean };

/**
 * Enough undo for a session's edits. Each step shares the rows it did not
 * change but holds a list of all of them, so a long file keeps fewer.
 */
const HISTORY = 200;
const HISTORY_ROWS = 4_000_000;

/**
 * A CSV or TSV file edited as cells, in the text editor's place: saved in the
 * encoding and with the line ends it was read with, and only if the file has
 * not changed since. Rows that are not edited keep their bytes.
 */
export function TableEditor({ edit, ext }: { edit: TextEdit; ext: string }) {
  const { row, tab, dirty, confirm } = edit;
  const delimiter = ext === "tsv" ? "\t" : ",";
  const [rows, setRows] = useState<Rows | null>(null);
  const current = useRef<Rows>([]);
  const past = useRef<Rows[]>([]);
  const future = useRef<Rows[]>([]);
  const saved = useRef<Saved>({ revision: "", encoding: "utf8", ending: "\r\n", trailing: true, rows: null });
  /** What the next save is in, if the user chose another than the file is in. */
  const [target, setTarget] = useState<TextEncoding | null>(null);
  const encoding = target ?? saved.current.encoding;
  const [selection, setSelection] = useState<Selection>(at(0, 0));
  const [message, setMessage] = useState<Message | null>(null);
  const [pending, setPending] = useState(false);
  const [, redraw] = useState(0);
  const saving = useRef(false);
  const keepEditing = useRef<HTMLButtonElement>(null);
  const wide = layout.value.editorWide;

  const show = (next: Rows, to: TextEncoding | null = target) => {
    current.current = next;
    setRows(next);
    const changed = next !== saved.current.rows || (to !== null && to !== saved.current.encoding);
    if (textEdit.peek()?.dirty !== changed) patchEdit({ dirty: changed });
  };
  /** A change that can be undone. */
  const apply = (next: Rows) => {
    if (next === current.current || saving.current || confirm) return;
    past.current.push(current.current);
    const most = Math.max(20, Math.min(HISTORY, Math.floor(HISTORY_ROWS / Math.max(1, next.length))));
    while (past.current.length > most) past.current.shift();
    future.current = [];
    setMessage(null);
    show(next);
  };
  const step = (from: Rows[], to: Rows[]) => {
    const next = from.pop();
    if (next === undefined || saving.current) return;
    to.push(current.current);
    show(next);
    redraw((n) => n + 1);
  };

  /** In `chosen`, or else in what the file looks to be in. */
  const open = async (chosen: TextEncoding | null = edit.encoding ?? null) => {
    const { text, revision, encoding } = await api.openTextEditor(row.path, chosen ?? undefined);
    const ending: Ending = lineEnding(text, SYSTEM_ENDING);
    const parsed = parseDelimited(text, delimiter);
    saved.current = { revision, encoding, ending, trailing: endsWithLine(text) || !text, rows: parsed };
    return parsed;
  };
  const failed = (error: unknown) => {
    const code = asError(error).code;
    setMessage({ error: true, text: code === "unsupported" ? (edit.encoding ? t("textEditorCannotDecode", editorEncodingName(edit.encoding)) : t("textEditorUnsupported"))
      : code === "tooLarge" ? t("textEditorTooLarge") : errorText(code) });
  };

  useEffect(() => {
    let alive = true;
    const draft = edit.draft;
    if (draft) {
      saved.current = { revision: draft.revision, encoding: draft.encoding, ending: draft.ending, trailing: endsWithLine(draft.text), rows: null };
      patchEdit({ draft: undefined });
      show(parseDelimited(draft.text, delimiter));
    } else {
      open().then((parsed) => alive && show(parsed), (error) => alive && failed(error));
    }
    return () => {
      alive = false;
      // Kept while the pane is hidden, as the text editor keeps its text.
      if (current.current !== saved.current.rows && saved.current.revision) {
        const { revision, encoding, ending, trailing } = saved.current;
        const text = serializeDelimited(current.current, delimiter, ending, trailing);
        patchEdit({ draft: { revision, encoding, ending, text, format: { encoding, ending }, bookmarks: [] } });
      }
    };
  }, [row.path]);

  useEffect(() => {
    if (confirm) keepEditing.current?.focus();
  }, [confirm]);

  const save = async (encoding = target ?? saved.current.encoding) => {
    if (saving.current || confirm || !rows) return;
    const now = current.current;
    if (now === saved.current.rows && encoding === saved.current.encoding) return;
    const { ending, trailing, revision } = saved.current;
    saving.current = true;
    setPending(true);
    setMessage(null);
    try {
      const next = await saveText(row.path, revision, serializeDelimited(now, delimiter, ending, trailing), encoding);
      saved.current = { ...saved.current, revision: next, encoding, rows: now };
      setTarget(null);
      show(current.current, null);
      // A preview read in a chosen encoding goes on in the one saved in.
      if (previewEncoding.peek()?.path === row.path) {
        previewEncoding.value = UNICODE_ENCODINGS.includes(encoding) ? null : { path: row.path, name: encoding };
      }
      setMessage({ error: false, text: t("textEditorSaved") });
      if (getTab(tab)) void reload(tab);
    } catch (error) {
      const code = asError(error).code;
      setMessage(code === "unsupported"
        ? { error: true, text: t("textEditorCannotEncode", editorEncodingName(encoding)), utf8: encoding !== "utf8" }
        : code === "changed" ? { error: true, text: t("textEditorChanged"), reload: true }
        : { error: true, text: code === "tooLarge" ? t("textEditorTooLarge") : errorText(code) });
    } finally {
      saving.current = false;
      setPending(false);
    }
  };

  /** What is on disk, as a change that undo takes back, so that no edit is lost. */
  const reloadFromDisk = async () => {
    if (saving.current || confirm) return;
    setPending(true);
    setMessage(null);
    try {
      // In what it was last read or saved in, unless the file is no longer in it.
      const parsed = await open(saved.current.encoding)
        .catch((error) => asError(error).code === "unsupported" ? open(null) : Promise.reject(error));
      past.current.push(current.current);
      future.current = [];
      show(parsed);
      setMessage({ error: false, text: t("textReloaded") });
    } catch (error) {
      failed(error);
    } finally {
      setPending(false);
    }
  };

  const done = () => {
    if (saving.current) return;
    if (textEdit.peek()?.dirty) patchEdit({ confirm: "done" });
    else endTextEdit();
  };

  const width = () => Math.max(1, widthOf(current.current));
  const structure = (area: Area): Item[] => {
    const rowsIn = area.bottom - area.top + 1;
    const colsIn = area.right - area.left + 1;
    const now = () => current.current;
    return [
      { label: t("tableInsertRowsAbove", rowsIn), line: true, run: () => apply(insertRows(now(), area.top, rowsIn, width())) },
      { label: t("tableInsertRowsBelow", rowsIn), run: () => {
        apply(insertRows(now(), Math.min(area.bottom + 1, now().length), rowsIn, width()));
        setSelection({ anchor: { r: area.bottom + 1, c: area.left }, focus: { r: area.bottom + rowsIn, c: area.right } });
      } },
      { label: t("tableDeleteRows", rowsIn), disabled: area.top >= now().length, run: () => {
        apply(deleteRows(now(), area.top, area.bottom));
        setSelection(at(Math.max(0, Math.min(area.top, now().length - 1)), area.left));
      } },
      { label: t("tableInsertColumnsLeft", colsIn), line: true, run: () => apply(insertColumns(now(), area.left, colsIn)) },
      { label: t("tableInsertColumnsRight", colsIn), run: () => {
        apply(insertColumns(now(), area.right + 1, colsIn));
        setSelection({ anchor: { r: area.top, c: area.right + 1 }, focus: { r: area.bottom, c: area.right + colsIn } });
      } },
      { label: t("tableDeleteColumns", colsIn), disabled: area.left >= width(), run: () => {
        apply(deleteColumns(now(), area.left, area.right));
        setSelection(at(area.top, Math.max(0, Math.min(area.left, width() - 1))));
      } },
    ];
  };

  const gridEdit: GridEdit = {
    set: (top, left, block) => apply(setBlock(current.current, top, left, block)),
    clear: (area) => apply(clearArea(current.current, area)),
    undo: () => step(past.current, future.current),
    redo: () => step(future.current, past.current),
    items: structure,
  };

  const columns = Array.from({ length: rows ? widthOf(rows) : 0 }, (_, c) => ({ name: columnName(c) }));
  const area = areaOf(selection, rows?.length || 1, columns.length || 1);

  return (
    <div
      class="preview-text table-editing"
      onKeyDown={(e) => {
        if (e.isComposing) return;
        const ctrl = e.ctrlKey || e.metaKey;
        const key = e.key.toLowerCase();
        if (ctrl && !e.altKey && key === "s") {
          e.preventDefault();
          e.stopPropagation();
          void save();
        } else if (!MAC && e.key === "F11" && !ctrl) {
          e.preventDefault();
          setLayout({ editorWide: !wide });
        }
      }}
    >
      <div class="preview-bar">
        <button
          class="text-edit-button primary" disabled={!rows || !dirty || pending || !!confirm}
          title={`${t("save")} (${shortcut("Ctrl+S")})`} onClick={() => void save()}
        >
          <Glyph name="save" /> {t("save")}
        </button>
        <button class="text-edit-button" disabled={pending} onClick={done}>
          <Glyph name="check" /> {t("textEditorDone")}
        </button>
        <span class="grow" />
        <button class="icon" disabled={!past.current.length || pending} aria-label={t("undo")} title={`${t("undo")} (${shortcut("Ctrl+Z")})`}
          onClick={gridEdit.undo}>
          <Glyph name="undo" />
        </button>
        <button class="icon" disabled={!future.current.length || pending} aria-label={t("redo")} title={`${t("redo")} (${shortcut("Ctrl+Y")})`}
          onClick={gridEdit.redo}>
          <Glyph name="redo" />
        </button>
        <button
          id="table-editor-tools" class="icon" disabled={!rows} aria-label={t("textTools")} title={t("textTools")}
          onClick={(e) => dropDown(e.currentTarget, [
            ...structure(area).map((item, i) => ({ ...item, line: i > 0 && item.line })),
            { label: t("textReload"), line: true, disabled: pending, run: () => void reloadFromDisk() },
          ])}
        >
          <Glyph name="more" />
        </button>
        <button
          id="text-editor-wide" class="icon" aria-pressed={wide} aria-label={t("textWide")}
          title={MAC ? t("textWide") : `${t("textWide")} (F11)`} onClick={() => setLayout({ editorWide: !wide })}
        >
          <Glyph name="fullscreen" />
        </button>
      </div>
      {rows && (
        <DataGrid
          rows={rows} columns={columns} selection={selection} onSelect={setSelection}
          edit={gridEdit} label={row.name} headerRow
        >
          <span>{t("tableSize", rows.length.toLocaleString(), widthOf(rows).toLocaleString())}</span>
          <span>{delimiter === "\t" ? "TSV" : "CSV"}</span>
          <span>{ENDINGS.find(([ending]) => ending === saved.current.ending)?.[1]}</span>
          <select id="table-editor-encoding" aria-label={t("textEncoding")} title={t("textEncoding")}
            value={encoding} disabled={pending} onChange={(e) => {
              // Keep Ctrl+S in the editor even when changing the selection
              // did not give the dropdown keyboard focus.
              e.currentTarget.focus({ preventScroll: true });
              const to = e.currentTarget.value === saved.current.encoding ? null : e.currentTarget.value;
              setTarget(to);
              show(current.current, to);
            }}>
            <EncodingOptions current={encoding} />
          </select>
        </DataGrid>
      )}
      {!rows && !message && <p class="text-editor-notice muted" role="status">{t("loading")}</p>}
      {message && (
        <p class="text-editor-notice" role={message.error ? "alert" : "status"}>
          <span>{message.text}</span>
          {message.utf8 && <button class="standard" onClick={() => void save("utf8")}>{t("textEditorSaveUtf8")}</button>}
          {message.reload && <button class="standard" onClick={() => void reloadFromDisk()}>{t("textReload")}</button>}
        </p>
      )}
      {confirm && (
        <div class="text-editor-confirm">
          <span role="alert">{t("textEditorUnsaved")}</span>
          <button class="standard" ref={keepEditing} onClick={() => patchEdit({ confirm: undefined })}>{t("cancel")}</button>
          <button class="danger" onClick={() => {
            endTextEdit();
            if (confirm !== "done") confirm();
          }}>{t("textEditorDiscard")}</button>
        </div>
      )}
    </div>
  );
}
