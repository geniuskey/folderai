/**
 * Cells of a CSV or TSV file as a sheet: reading and writing the file, and
 * what Excel puts on the clipboard and takes from it. A sheet is never
 * changed in place, so that each version of it can be kept for undo, and a
 * row that is not edited keeps the bytes it was read from.
 */
export type Rows = readonly (readonly string[])[];

/** What a row was read from, kept while the row itself is unchanged. */
const sources = new WeakMap<readonly string[], string>();

/** RFC 4180 records. A line end after the last record adds none, and a stray quote is kept as text. */
export function parseDelimited(text: string, delimiter: string): string[][] {
  const rows: string[][] = [];
  const n = text.length;
  if (n === 0) return rows;
  let i = 0;
  let row: string[] = [];
  let start = 0;
  const until = (from: number) => {
    let j = from;
    while (j < n) {
      const ch = text.charCodeAt(j);
      if (ch === 10 || ch === 13 || text[j] === delimiter) break;
      j++;
    }
    return j;
  };
  for (;;) {
    let field: string;
    if (text[i] === '"') {
      let out = "";
      i++;
      for (;;) {
        const quote = text.indexOf('"', i);
        if (quote < 0) {
          out += text.slice(i);
          i = n;
          break;
        }
        out += text.slice(i, quote);
        if (text[quote + 1] === '"') i = quote + 2, out += '"';
        else {
          i = quote + 1;
          break;
        }
      }
      const end = until(i);
      field = out + text.slice(i, end);
      i = end;
    } else {
      const end = until(i);
      field = text.slice(i, end);
      i = end;
    }
    row.push(field);
    if (i < n && text[i] === delimiter) {
      i++;
      if (i < n) continue;
      row.push("");
    }
    sources.set(row, text.slice(start, i));
    rows.push(row);
    if (i >= n) break;
    i += text[i] === "\r" && text[i + 1] === "\n" ? 2 : 1;
    if (i >= n) break;
    row = [];
    start = i;
  }
  return rows;
}

const quoted = (value: string) => `"${value.replace(/"/g, '""')}"`;

/** The file's text. Rows that were not edited are written as they were read. */
export function serializeDelimited(rows: Rows, delimiter: string, ending: string, trailing: boolean): string {
  const out = rows.map((row) => sources.get(row) ?? row.map((value) =>
    (value.includes(delimiter) || /["\r\n]/.test(value) ? quoted(value) : value)).join(delimiter));
  return out.join(ending) + (trailing && rows.length ? ending : "");
}

export const endsWithLine = (text: string) => /[\r\n]$/.test(text);

/** Tab-separated, as Excel copies: a value with a tab, a line break or a quote is quoted. */
export function toClipboardText(cells: Rows): string {
  return cells.map((row) => row.map((value) => (/[\t\r\n"]/.test(value) ? quoted(value) : value)).join("\t")).join("\r\n") + "\r\n";
}

const escape = (value: string) => value.replace(/[&<>"]/g, (ch) => `&#${ch.charCodeAt(0)};`);

/** A table, so that line breaks in a value stay in its cell when pasted into a spreadsheet. */
export function toClipboardHtml(cells: Rows): string {
  const body = cells.map((row) => `<tr>${row.map((value) =>
    `<td>${escape(value).replace(/\r\n|[\r\n]/g, '<br style="mso-data-placement:same-cell">')}</td>`).join("")}</tr>`).join("");
  return `<meta charset="utf-8"><table>${body}</table>`;
}

/** What Excel or another sheet copied; plain text is one cell per line. */
export function fromClipboardText(text: string): string[][] {
  const rows = parseDelimited(text, "\t");
  return rows.length ? rows : [[""]];
}

export type Cell = { r: number; c: number };
/** From `anchor`, where it started, to `focus`. Whole rows or columns follow the sheet's size. */
export type Selection = { anchor: Cell; focus: Cell; rows?: boolean; cols?: boolean };
export type Area = { top: number; left: number; bottom: number; right: number };

export const at = (r: number, c: number): Selection => ({ anchor: { r, c }, focus: { r, c } });

export function areaOf(selection: Selection, rowCount: number, colCount: number): Area {
  const { anchor, focus } = selection;
  return {
    top: selection.cols ? 0 : Math.min(anchor.r, focus.r),
    bottom: selection.cols ? Math.max(0, rowCount - 1) : Math.max(anchor.r, focus.r),
    left: selection.rows ? 0 : Math.min(anchor.c, focus.c),
    right: selection.rows ? Math.max(0, colCount - 1) : Math.max(anchor.c, focus.c),
  };
}

export const inArea = (a: Area, r: number, c: number) => r >= a.top && r <= a.bottom && c >= a.left && c <= a.right;

/** The cells of an area, as many as the sheet has; a short row gives empty values. */
export function cellsOf(rows: Rows, a: Area): string[][] {
  const out: string[][] = [];
  for (let r = a.top; r <= Math.min(a.bottom, rows.length - 1); r++) {
    const row = rows[r];
    const cells: string[] = [];
    for (let c = a.left; c <= a.right; c++) cells.push(row[c] ?? "");
    out.push(cells);
  }
  return out;
}

export const widthOf = (rows: Rows) => rows.reduce((most, row) => Math.max(most, row.length), 0);

const blank = (width: number) => Array.from({ length: width }, () => "");

/** Puts a block of values at a cell, growing the sheet as needed. */
export function setBlock(rows: Rows, top: number, left: number, block: Rows): Rows {
  const out = rows.slice();
  while (out.length < top + block.length) out.push([]);
  block.forEach((values, i) => {
    const row = out[top + i].slice();
    while (row.length < left) row.push("");
    values.forEach((value, j) => (row[left + j] = value));
    out[top + i] = row;
  });
  return out;
}

/** Excel's paste: one value fills the selection, and a block that fits it evenly is repeated across it. */
export function pasteBlock(block: Rows, a: Area): Rows {
  const height = block.length;
  const width = widthOf(block);
  const rows = a.bottom - a.top + 1;
  const cols = a.right - a.left + 1;
  if (!height || !width || rows % height || cols % width || rows * cols > 1_000_000) return block;
  return Array.from({ length: rows }, (_, r) => Array.from({ length: cols }, (_, c) => block[r % height][c % width] ?? ""));
}

/** Empties the cells of an area that the sheet has, without lengthening short rows. */
export function clearArea(rows: Rows, a: Area): Rows {
  const out = rows.slice();
  for (let r = a.top; r <= Math.min(a.bottom, rows.length - 1); r++) {
    const row = rows[r];
    if (a.left >= row.length || row.slice(a.left, a.right + 1).every((v) => v === "")) continue;
    const next = row.slice();
    for (let c = a.left; c <= Math.min(a.right, row.length - 1); c++) next[c] = "";
    out[r] = next;
  }
  return out;
}

export function insertRows(rows: Rows, at: number, count: number, width: number): Rows {
  const out = rows.slice();
  out.splice(at, 0, ...Array.from({ length: count }, () => blank(width)));
  return out;
}

export function deleteRows(rows: Rows, top: number, bottom: number): Rows {
  const out = rows.slice();
  out.splice(top, bottom - top + 1);
  return out;
}

export function insertColumns(rows: Rows, at: number, count: number): Rows {
  return rows.map((row) => (row.length < at ? row : [...row.slice(0, at), ...blank(count), ...row.slice(at)]));
}

export function deleteColumns(rows: Rows, left: number, right: number): Rows {
  return rows.map((row) => (row.length <= left ? row : [...row.slice(0, left), ...row.slice(right + 1)]));
}

/** Excel's column names: A to Z, then AA. */
export function columnName(index: number): string {
  let name = "";
  for (let n = index + 1; n > 0; n = Math.floor((n - 1) / 26)) name = String.fromCharCode(65 + ((n - 1) % 26)) + name;
  return name;
}

/** What the status bar shows of a selection: its values, and the sum and average of its numbers. */
export function summarize(rows: Rows, a: Area): { count: number; numbers: number; sum: number } | null {
  if ((a.bottom - a.top + 1) * (a.right - a.left + 1) > 2_000_000) return null;
  let count = 0, numbers = 0, sum = 0;
  for (let r = a.top; r <= Math.min(a.bottom, rows.length - 1); r++) {
    const row = rows[r];
    for (let c = a.left; c <= Math.min(a.right, row.length - 1); c++) {
      const value = row[c].trim();
      if (!value) continue;
      count++;
      const n = /^[-+]?(\d{1,3}(,\d{3})+|\d*)(\.\d+)?(e[-+]?\d+)?$/i.test(value) && /\d/.test(value) ? Number(value.replace(/,/g, "")) : NaN;
      if (Number.isFinite(n)) numbers++, sum += n;
    }
  }
  return { count, numbers, sum };
}

/** Wide enough for the longest of the first rows' values, within limits; wide letters count twice. */
export function columnWidths(header: readonly string[], rows: Rows, count: number): number[] {
  const widths = Array.from({ length: count }, (_, c) => length(header[c] ?? ""));
  for (let r = 0; r < Math.min(rows.length, 500); r++) {
    const row = rows[r];
    for (let c = 0; c < Math.min(row.length, count); c++) if (row[c].length > widths[c] / 2) widths[c] = Math.max(widths[c], length(row[c]));
  }
  return widths.map((chars) => Math.round(Math.min(320, Math.max(56, chars * 7.5 + 22))));
}

function length(value: string) {
  let n = 0;
  for (let i = 0; i < value.length && n < 60; i++) n += value.charCodeAt(i) >= 0x1100 ? 2 : 1;
  return n;
}
