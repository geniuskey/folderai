import type { ComponentChildren, TargetedInputEvent, TargetedKeyboardEvent, TargetedMouseEvent } from "preact";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import {
  areaOf, cellsOf, columnName, columnWidths, fromClipboardText, inArea, summarize, toClipboardHtml, toClipboardText,
} from "../csvGrid";
import type { Area, Rows, Selection } from "../csvGrid";
import { number } from "../format";
import { t } from "../i18n";
import { shortcut } from "../os";
import { notify } from "../store";
import type { Item } from "./commands";
import { openAt } from "./Menu";

/** Every row is this tall, so that only the rows in view need to be drawn. */
const ROW = 26;
const OVERSCAN = 8;

export type GridEdit = {
  /** Puts values at a cell; a single value pasted over a selection fills it. */
  set: (top: number, left: number, block: Rows) => void;
  clear: (area: Area) => void;
  undo: () => void;
  redo: () => void;
  /** More items for the menu of a selection, such as inserting rows. */
  items: (area: Area) => Item[];
};

type Editing = { r: number; c: number; value: string; typed: boolean };

/**
 * Cells like a spreadsheet's: a range is selected with the mouse or the keys,
 * copied as Excel copies, and with `edit`, typed into, pasted over and cleared.
 * Keys go to a text box over the active cell, which is also where its value
 * is typed, so that an input method works from the first letter.
 */
export function DataGrid({ rows, columns, header, selection, onSelect, edit, label, headerRow, children }: {
  rows: Rows;
  columns: { name: string; type?: string }[];
  /** Copied above whole columns. */
  header?: readonly string[];
  selection: Selection;
  onSelect: (selection: Selection) => void;
  edit?: GridEdit;
  label: string;
  /** The first row holds the names of the columns. */
  headerRow?: boolean;
  /** More of the status bar, at its end. */
  children?: ComponentChildren;
}) {
  const scroller = useRef<HTMLDivElement>(null);
  const head = useRef<HTMLTableSectionElement>(null);
  const input = useRef<HTMLTextAreaElement>(null);
  const dragging = useRef<"cells" | "rows" | "cols" | null>(null);
  const [view, setView] = useState({ top: 0, height: 600 });
  const [headHeight, setHeadHeight] = useState(ROW);
  const [editing, setEditing] = useState<Editing | null>(null);
  // An editable sheet has a row and a column past its end to type into.
  const rowCount = rows.length + (edit ? 1 : 0);
  const colCount = columns.length + (edit ? 1 : 0);
  /** The row numbers' column, as wide as the last number. */
  const numbers = Math.max(40, String(rowCount).length * 8 + 16);
  const area = areaOf(selection, rows.length || 1, columns.length || 1);
  // A preview is sized once for its rows; an edited sheet only when its columns change, so that typing does not move them.
  const widths = useMemo(() => columnWidths(edit ? [] : columns.map((c) => c.name), rows, colCount), [colCount, edit ? null : rows]);
  const lefts = useMemo(() => widths.reduce<number[]>((at, w) => [...at, at[at.length - 1] + w], [0]), [widths]);
  const active = selection.focus;
  const stats = useMemo(() => summarize(rows, area), [rows, area.top, area.left, area.bottom, area.right]);

  useLayoutEffect(() => {
    const el = scroller.current!;
    const measure = () => {
      setView({ top: el.scrollTop, height: el.clientHeight });
      setHeadHeight(head.current?.offsetHeight ?? ROW);
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  /** Keeps keys and the clipboard with the sheet, without scrolling to the box. */
  const focus = () => {
    const box = input.current;
    if (!box || document.activeElement === box) return;
    box.focus({ preventScroll: true });
  };
  useEffect(() => {
    // Selected text lets the system's Copy reach the page.
    const box = input.current;
    if (box && !editing) {
      box.value = " ";
      if (document.activeElement === box) box.select();
    }
  }, [editing, selection]);

  const reveal = (r: number, c: number) => {
    const el = scroller.current!;
    const top = r * ROW;
    if (top < el.scrollTop) el.scrollTop = top;
    else if (headHeight + top + ROW > el.scrollTop + el.clientHeight) el.scrollTop = headHeight + top + ROW - el.clientHeight;
    const left = lefts[c] ?? 0;
    const width = widths[c] ?? 0;
    if (left < el.scrollLeft) el.scrollLeft = left;
    else if (numbers + left + width > el.scrollLeft + el.clientWidth) el.scrollLeft = numbers + left + width - el.clientWidth;
  };
  const clamp = (r: number, c: number) => ({ r: Math.max(0, Math.min(rowCount - 1, r)), c: Math.max(0, Math.min(colCount - 1, c)) });
  const select = (next: Selection) => {
    onSelect(next);
    reveal(next.focus.r, next.focus.c);
  };
  const moveTo = (r: number, c: number, extend = false) => {
    const focus = clamp(r, c);
    select(extend ? { ...selection, focus } : { anchor: focus, focus });
  };

  const commit = (then?: () => void) => {
    if (editing && edit) {
      const old = rows[editing.r]?.[editing.c] ?? "";
      if (editing.value !== old) edit.set(editing.r, editing.c, [[editing.value]]);
    }
    setEditing(null);
    then?.();
  };
  const startEditing = (typed: boolean, value?: string) => {
    if (!edit) return;
    const { r, c } = active;
    onSelect({ anchor: active, focus: active });
    setEditing({ r, c, value: value ?? rows[r]?.[c] ?? "", typed });
    // Typing goes on where it began, which may be in the middle of a letter of an input method.
    if (!typed) requestAnimationFrame(() => {
      const box = input.current;
      if (!box) return;
      box.focus({ preventScroll: true });
      box.setSelectionRange(box.value.length, box.value.length);
    });
    reveal(r, c);
  };

  /** With whole columns of a preview, their names come first. */
  const copied = (): Rows => {
    const cells = cellsOf(rows, area);
    return selection.cols && header ? [header.slice(area.left, area.right + 1), ...cells] : cells;
  };
  const write = (data: DataTransfer) => {
    const cells = copied();
    data.setData("text/plain", toClipboardText(cells));
    data.setData("text/html", toClipboardHtml(cells));
  };
  const paste = (text: string) => {
    if (!edit) return;
    const block = fromClipboardText(text);
    const single = block.length === 1 && block[0].length === 1;
    const whole = area.bottom > area.top || area.right > area.left;
    if (single && whole) {
      const filled = Array.from({ length: area.bottom - area.top + 1 }, () => Array.from({ length: area.right - area.left + 1 }, () => block[0][0]));
      edit.set(area.top, area.left, filled);
    } else {
      edit.set(area.top, area.left, block);
      const width = block.reduce((n, row) => Math.max(n, row.length), 1);
      onSelect({ anchor: { r: area.top, c: area.left }, focus: { r: area.top + block.length - 1, c: area.left + width - 1 } });
    }
  };

  const copyNow = async (cut: boolean) => {
    const cells = copied();
    try {
      await navigator.clipboard.write([new ClipboardItem({
        "text/plain": new Blob([toClipboardText(cells)], { type: "text/plain" }),
        "text/html": new Blob([toClipboardHtml(cells)], { type: "text/html" }),
      })]);
    } catch {
      await navigator.clipboard.writeText(toClipboardText(cells)).catch(() => {});
    }
    if (cut) edit?.clear(area);
  };
  const pasteNow = () => navigator.clipboard.readText().then(paste, () => notify(t("tablePasteKeys", shortcut("Ctrl+V"))));

  const menu = (e: MouseEvent) => {
    e.preventDefault();
    const items: Item[] = [
      ...(edit ? [{ label: t("cut"), icon: "cut", keys: "Ctrl+X", run: () => void copyNow(true) } satisfies Item] : []),
      { label: t("copy"), icon: "copy", keys: "Ctrl+C", run: () => void copyNow(false) },
      ...(edit ? [
        { label: t("paste"), icon: "paste", keys: "Ctrl+V", run: () => void pasteNow() },
        { label: t("tableClear"), keys: "Delete", run: () => edit.clear(area) },
        ...edit.items(area),
      ] satisfies Item[] : []),
    ];
    openAt(e.clientX, e.clientY, items, () => focus());
  };

  /** The cell under a point, also past the edges while dragging. */
  const cellAt = (x: number, y: number) => {
    const el = scroller.current!;
    const box = el.getBoundingClientRect();
    const r = Math.floor((y - box.top + el.scrollTop - headHeight) / ROW);
    const offset = x - box.left + el.scrollLeft - numbers;
    let c = 0;
    while (c < widths.length - 1 && lefts[c + 1] <= offset) c++;
    return clamp(r, c);
  };

  useEffect(() => {
    const move = (e: MouseEvent) => {
      const kind = dragging.current;
      if (!kind) return;
      const el = scroller.current!;
      const box = el.getBoundingClientRect();
      // Past an edge, the sheet scrolls along.
      if (e.clientY > box.bottom) el.scrollTop += e.clientY - box.bottom;
      else if (e.clientY < box.top + headHeight && kind !== "cols") el.scrollTop -= box.top + headHeight - e.clientY;
      if (e.clientX > box.right) el.scrollLeft += e.clientX - box.right;
      else if (e.clientX < box.left + numbers && kind !== "rows") el.scrollLeft -= box.left + numbers - e.clientX;
      const cell = cellAt(e.clientX, e.clientY);
      const focus = kind === "cols" ? { r: rowCount - 1, c: cell.c } : kind === "rows" ? { r: cell.r, c: colCount - 1 } : cell;
      onSelect({ ...selection, focus });
    };
    const up = () => (dragging.current = null);
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
    return () => {
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
    };
  });

  const down = (e: TargetedMouseEvent<HTMLDivElement>) => {
    const target = e.target as HTMLElement;
    if (target === input.current) return;
    const cell = target.closest<HTMLElement>("td[data-c], th[data-c], th[data-r], th.grid-corner");
    if (!cell) return;
    e.preventDefault();
    commit();
    focus();
    const r = Number(cell.dataset.r ?? 0);
    const c = Number(cell.dataset.c ?? 0);
    const right = e.button === 2;
    if (cell.classList.contains("grid-corner")) {
      onSelect({ anchor: { r: 0, c: 0 }, focus: { r: rowCount - 1, c: colCount - 1 }, rows: true, cols: true });
      return;
    }
    const kind = cell.tagName === "TD" ? "cells" : cell.dataset.c !== undefined ? "cols" : "rows";
    if (right && inArea(area, kind === "cols" ? area.top : r, kind === "rows" ? area.left : c)) return;
    const anchor = e.shiftKey ? selection.anchor : { r: kind === "cols" ? 0 : r, c: kind === "rows" ? 0 : c };
    const focusAt = kind === "cols" ? { r: rowCount - 1, c } : kind === "rows" ? { r, c: colCount - 1 } : { r, c };
    onSelect({ anchor, focus: focusAt, rows: kind === "rows" || undefined, cols: kind === "cols" || undefined });
    if (!right) dragging.current = kind;
  };

  const keys = (e: TargetedKeyboardEvent<HTMLTextAreaElement>) => {
    if (e.isComposing) return;
    const ctrl = e.ctrlKey || e.metaKey;
    const key = e.key;
    if (editing) {
      const done = (r: number, c: number) => {
        e.preventDefault();
        commit(() => moveTo(r, c));
      };
      if (key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        setEditing(null);
      } else if (key === "Enter" && e.altKey) {
        // A line break in the value, as in Excel.
        e.preventDefault();
        const box = e.currentTarget;
        const { selectionStart: s, selectionEnd: f, value } = box;
        const next = `${value.slice(0, s)}\n${value.slice(f)}`;
        setEditing({ ...editing, value: next });
        requestAnimationFrame(() => box.setSelectionRange(s + 1, s + 1));
      } else if (key === "Enter") done(editing.r + (e.shiftKey ? -1 : 1), editing.c);
      else if (key === "Tab") done(editing.r, editing.c + (e.shiftKey ? -1 : 1));
      else if (editing.typed && key.startsWith("Arrow")) {
        const [dr, dc] = ({ ArrowUp: [-1, 0], ArrowDown: [1, 0], ArrowLeft: [0, -1], ArrowRight: [0, 1] } as Record<string, number[]>)[key] ?? [0, 0];
        done(editing.r + dr, editing.c + dc);
      } else if (ctrl && key.toLowerCase() === "s") {
        // Saved with what is typed so far.
        commit();
        return;
      }
      e.stopPropagation();
      return;
    }
    const { r, c } = active;
    const page = Math.max(1, Math.floor((view.height - headHeight) / ROW) - 1);
    const lower = key.toLowerCase();
    let handled = true;
    switch (key) {
      case "ArrowUp": moveTo(ctrl ? 0 : r - 1, c, e.shiftKey); break;
      case "ArrowDown": moveTo(ctrl ? rowCount - 1 : r + 1, c, e.shiftKey); break;
      case "ArrowLeft": moveTo(r, ctrl ? 0 : c - 1, e.shiftKey); break;
      case "ArrowRight": moveTo(r, ctrl ? colCount - 1 : c + 1, e.shiftKey); break;
      case "Home": moveTo(ctrl ? 0 : r, 0, e.shiftKey); break;
      case "End": moveTo(ctrl ? rowCount - 1 : r, colCount - 1, e.shiftKey); break;
      case "PageUp": moveTo(r - page, c, e.shiftKey); break;
      case "PageDown": moveTo(r + page, c, e.shiftKey); break;
      case "Tab": if (edit) moveTo(r, c + (e.shiftKey ? -1 : 1)); else handled = false; break;
      case "Enter": moveTo(r + (e.shiftKey ? -1 : 1), c); break;
      case "F2": if (edit) startEditing(false); else handled = false; break;
      case "Delete":
      case "Backspace": if (edit) edit.clear(area); else handled = false; break;
      default:
        if (ctrl && !e.altKey && lower === "a") onSelect({ anchor: { r: 0, c: 0 }, focus: { r: rowCount - 1, c: colCount - 1 }, rows: true, cols: true });
        else if (ctrl && !e.altKey && lower === "z" && edit) e.shiftKey ? edit.redo() : edit.undo();
        else if (ctrl && !e.altKey && lower === "y" && edit) edit.redo();
        else if (ctrl && ["c", "x", "v"].includes(lower)) {
          // The system's copy, cut and paste come as events on this box.
          e.stopPropagation();
          return;
        } else handled = false;
    }
    if (handled) {
      e.preventDefault();
      e.stopPropagation();
    }
  };

  const typed = (e: TargetedInputEvent<HTMLTextAreaElement>) => {
    const value = e.currentTarget.value;
    if (editing) setEditing({ ...editing, value });
    // What is typed over the selection starts editing its cell, as in Excel.
    else if (edit && value !== " " && value !== "") startEditing(true, value.startsWith(" ") && value.length > 1 ? value.slice(1) : value);
  };

  const first = Math.max(0, Math.floor((view.top - headHeight) / ROW) - OVERSCAN);
  const last = Math.min(rowCount, Math.ceil((view.top + view.height) / ROW) + OVERSCAN);
  const shown: number[] = [];
  for (let r = first; r < last; r++) shown.push(r);
  const colsAll = Array.from({ length: colCount }, (_, c) => c);
  const total = numbers + lefts[lefts.length - 1];
  const box = editing ?? { r: active.r, c: active.c, value: "", typed: false };
  const lines = editing ? editing.value.split("\n").length : 1;
  const selectedCount = (area.bottom - area.top + 1) * (area.right - area.left + 1);

  return (
    <>
      <div
        ref={scroller} class={edit ? "data-grid structured-scroll editable" : "data-grid structured-scroll"}
        role="grid" aria-label={label} aria-rowcount={rowCount} aria-colcount={colCount}
        onScroll={(e) => setView({ top: e.currentTarget.scrollTop, height: e.currentTarget.clientHeight })}
        onMouseDown={down}
        onDblClick={(e) => {
          if ((e.target as HTMLElement).closest("td[data-c]")) startEditing(false);
        }}
        onContextMenu={menu}
      >
        <table style={{ width: `${total}px` }}>
          <colgroup>
            <col style={{ width: `${numbers}px` }} />
            {widths.map((w, i) => <col key={i} style={{ width: `${w}px` }} />)}
          </colgroup>
          <thead ref={head}>
            <tr>
              <th class="grid-corner" title={t("selectAll")} />
              {colsAll.map((c) => (
                <th key={c} data-c={c} scope="col" class={c >= area.left && c <= area.right ? "in" : undefined}
                  title={columns[c]?.name}>
                  {columns[c]?.name ?? (edit ? columnName(c) : "")}
                  {columns[c]?.type && <small>{columns[c].type}</small>}
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {first > 0 && <tr class="grid-gap"><td colSpan={colCount + 1} style={{ height: `${first * ROW}px` }} /></tr>}
            {shown.map((r) => {
              const row = rows[r];
              return (
                <tr key={r} class={headerRow && r === 0 ? "header-record" : undefined}>
                  <th data-r={r} scope="row" class={r >= area.top && r <= area.bottom ? "in" : undefined}>{r + 1}</th>
                  {colsAll.map((c) => {
                    const value = row?.[c] ?? "";
                    const selected = inArea(area, r, c);
                    const here = r === active.r && c === active.c;
                    return (
                      <td key={c} data-r={r} data-c={c} title={value.length > 20 ? value : undefined}
                        class={here ? "active" : selected && selectedCount > 1 ? "selected" : undefined}>
                        {value.includes("\n") || value.includes("\r") ? value.replace(/\r\n|[\r\n]/g, "↵") : value}
                      </td>
                    );
                  })}
                </tr>
              );
            })}
            {last < rowCount && <tr class="grid-gap"><td colSpan={colCount + 1} style={{ height: `${(rowCount - last) * ROW}px` }} /></tr>}
          </tbody>
        </table>
        <textarea
          ref={input} class={editing ? "grid-input editing" : "grid-input"} readOnly={!edit} spellcheck={false}
          aria-label={label} value={editing ? editing.value : undefined} rows={1}
          style={{
            top: `${headHeight + box.r * ROW}px`, left: `${numbers + (lefts[box.c] ?? 0)}px`,
            width: `${Math.max(widths[box.c] ?? 80, editing ? 160 : 0)}px`,
            height: `${editing ? Math.max(ROW, Math.min(lines, 8) * 18 + 8) : ROW}px`,
          }}
          onKeyDown={keys} onInput={typed}
          onBlur={() => editing && commit()}
          onCopy={(e) => { if (!editing && e.clipboardData) { e.preventDefault(); write(e.clipboardData); } }}
          onCut={(e) => {
            if (editing || !e.clipboardData) return;
            e.preventDefault();
            write(e.clipboardData);
            edit?.clear(area);
          }}
          onPaste={(e) => {
            if (editing || !e.clipboardData) return;
            e.preventDefault();
            paste(e.clipboardData.getData("text/plain"));
          }}
        />
      </div>
      <div class="grid-status text-editor-status">
        <span>{columnName(active.c)}{active.r + 1}</span>
        {selectedCount > 1 && <span>{t("tableSelection", number(area.bottom - area.top + 1), number(area.right - area.left + 1))}</span>}
        {stats && selectedCount > 1 && stats.count > 0 && <span>{t("tableCount", number(stats.count))}</span>}
        {stats && selectedCount > 1 && stats.numbers > 0 && <>
          <span>{t("tableSum", decimal(stats.sum))}</span>
          <span>{t("tableAverage", decimal(stats.sum / stats.numbers))}</span>
        </>}
        <span class="grow" />
        {children}
      </div>
    </>
  );
}

const decimal = (n: number) => n.toLocaleString(undefined, { maximumFractionDigits: 6 });
