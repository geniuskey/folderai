import { useMemo, useState } from "preact/hooks";
import { columnName, endsWithLine, parseDelimited, serializeDelimited, widthOf } from "../csvGrid";
import { number } from "../format";
import { t } from "../i18n";
import { alignRecords, columnMap, columnsByName, reorder, rowFor, takeRows, type RecordPair, type Side } from "../tableCompare";
import { lineEnding } from "../textEditing";
import type { ComparedFile } from "../api";

const PAGE = 80;
const COLUMNS = 24;

/**
 * The two editor buffers as tables, including their unsaved changes. With `apply`, rows are copied
 * from one to the other, and the side's new text goes back to its editor.
 */
export function TableCompare({ files, texts, apply }: {
  files: ComparedFile[]; texts: string[]; apply?: (side: Side, text: string) => void;
}) {
  const [column, setColumn] = useState(-1);
  const [only, setOnly] = useState(true);
  const [offset, setOffset] = useState(0);
  const [first, setFirst] = useState(0);
  const [named, setNamed] = useState(true);
  const delimiters = files.map(file => (file.ext === "tsv" ? "\t" : ","));
  const [left, read] = useMemo(() => texts.map((text, i) => parseDelimited(text, delimiters[i])), [files, texts]);
  const order = useMemo(() => columnsByName(left, read), [left, read]);
  const right = useMemo(() => (order && named ? reorder(read, order) : read), [read, order, named]);
  const width = useMemo(() => Math.max(widthOf(left), widthOf(right)), [left, right]);
  const pairs = useMemo(() => alignRecords(left, right, column), [left, right, column]);
  const changes = useMemo(() => pairs.filter(p => p.different), [pairs]);
  const rows = only ? changes : pairs;
  // Copying rows can leave fewer than the page began at.
  const start = offset < rows.length ? offset : Math.max(0, Math.ceil(rows.length / PAGE) - 1) * PAGE;
  /** The side's rows where the picked pairs have the other side's, as its editor's text. */
  const take = (side: Side, picked: readonly RecordPair[]) => {
    if (!apply || !picked.length) return;
    const [own, other] = side ? [read, left] : [left, read];
    const map = order && named ? columnMap(order, [left[0]?.length ?? 0, read[0]?.length ?? 0], side) : null;
    const next = takeRows(own, pairs, new Set(picked), side, pair => {
      const from = other[(side ? pair.left : pair.right)!];
      const mine = side ? pair.right : pair.left;
      if (map) return rowFor(from, mine === undefined ? undefined : own[mine], map);
      // A row of a table with the same delimiter is written as it was read there.
      return delimiters[0] === delimiters[1] ? from : [...from];
    });
    const text = texts[side];
    apply(side, serializeDelimited(next, delimiters[side], lineEnding(text, lineEnding(texts[1 - side], "\r\n")), endsWithLine(text) || !text));
  };
  const columns = Array.from({ length: Math.min(COLUMNS, width - first) }, (_, i) => first + i);
  const keyOptions = column < 0 || columns.includes(column) ? columns : [column, ...columns];
  return <>
    <div class="comparison-tools">
      <label>{t("compareKey")}
        <select value={column} onChange={e => { setColumn(Number(e.currentTarget.value)); setOffset(0); }}>
          <option value={-1}>{t("compareOrdinal")}</option>
          {keyOptions.map(i => <option key={i} value={i}>
            {columnName(i)} · {(left[0]?.[i] ?? right[0]?.[i] ?? "").slice(0, 40)}
          </option>)}
        </select>
      </label>
      <label><input type="checkbox" checked={only} onChange={() => { setOnly(!only); setOffset(0); }} />{t("differencesOnly")}</label>
      {order && <label title={t("compareColumnsHelp")}><input type="checkbox" checked={named} onChange={() => setNamed(!named)} />{t("compareColumns")}</label>}
      <strong role="status">{t("compareRows", number(changes.length), number(pairs.length))}</strong>
      {apply && <>
        <button class="standard" disabled={!changes.length} onClick={() => take(0, changes)}>{t("compareAllLeft", number(changes.length))}</button>
        <button class="standard" disabled={!changes.length} onClick={() => take(1, changes)}>{t("compareAllRight", number(changes.length))}</button>
      </>}
      <span class="grow" />
      {width > COLUMNS && <>
        <button class="standard" disabled={!first} onClick={() => setFirst(first - COLUMNS)}>←</button>
        {columnName(first)} – {columnName(columns.at(-1)!)}
        <button class="standard" disabled={first + COLUMNS >= width} onClick={() => setFirst(first + COLUMNS)}>→</button>
      </>}
      <button class="standard" disabled={!start} onClick={() => setOffset(start - PAGE)}>↑ {t("viewPrev")}</button>
      {rows.length > 0 && <span>{number(start + 1)}–{number(Math.min(rows.length, start + PAGE))} / {number(rows.length)}</span>}
      <button class="standard" disabled={start + PAGE >= rows.length} onClick={() => setOffset(start + PAGE)}>{t("viewNext")} ↓</button>
    </div>
    <div class="compare-table" key={start + "/" + first} tabIndex={0}>
      <table>
        <thead><tr><th>#</th><th>{t("compareFilter")}</th>{columns.map(i => <th key={i}>{columnName(i)}</th>)}</tr></thead>
        <tbody>{rows.slice(start, start + PAGE).map((pair, index) => {
          const { left: a, right: b, different } = pair;
          const l = a === undefined ? undefined : left[a];
          const r = b === undefined ? undefined : right[b];
          return <tr key={index}>
            <td><div>{a === undefined ? "—" : number(a + 1)}</div><div>{b === undefined ? "—" : number(b + 1)}</div></td>
            <td>{t(!l ? "compareRightOnly" : !r ? "compareLeftOnly" : different ? "compare_differs" : "compare_same")}
              {apply && different && <div class="table-copy">
                <button class="link" title={t("compareCopyLeft")} aria-label={t("compareCopyLeft")} onClick={() => take(0, [pair])}>←</button>
                <button class="link" title={t("compareCopyRight")} aria-label={t("compareCopyRight")} onClick={() => take(1, [pair])}>→</button>
              </div>}
            </td>
            {columns.map(i => <td key={i} class={l?.[i] !== r?.[i] ? "changed" : ""}>
              <div title={l?.[i]}>{l?.[i] ?? "—"}</div>
              <div title={r?.[i]}>{r?.[i] ?? "—"}</div>
            </td>)}
          </tr>;
        })}</tbody>
      </table>
    </div>
  </>;
}
