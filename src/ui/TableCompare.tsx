import { useMemo, useState } from "preact/hooks";
import { columnName, parseDelimited, widthOf } from "../csvGrid";
import { number } from "../format";
import { t } from "../i18n";
import { alignRecords, columnsByName, reorder } from "../tableCompare";
import type { ComparedFile } from "../api";

const PAGE = 80;
const COLUMNS = 24;

/** Read-only view of the two editor buffers, including their unsaved changes. */
export function TableCompare({ files, texts }: { files: ComparedFile[]; texts: string[] }) {
  const [column, setColumn] = useState(-1);
  const [only, setOnly] = useState(true);
  const [offset, setOffset] = useState(0);
  const [first, setFirst] = useState(0);
  const [named, setNamed] = useState(true);
  const [left, read] = useMemo(() => texts.map((text, i) => parseDelimited(text, files[i].ext === "tsv" ? "\t" : ",")), [files, texts]);
  const order = useMemo(() => columnsByName(left, read), [left, read]);
  const right = useMemo(() => (order && named ? reorder(read, order) : read), [read, order, named]);
  const width = useMemo(() => Math.max(widthOf(left), widthOf(right)), [left, right]);
  const pairs = useMemo(() => alignRecords(left, right, column), [left, right, column]);
  const changes = useMemo(() => pairs.filter(p => p.different), [pairs]);
  const rows = only ? changes : pairs;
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
      <span class="grow" />
      {width > COLUMNS && <>
        <button class="standard" disabled={!first} onClick={() => setFirst(first - COLUMNS)}>←</button>
        {columnName(first)} – {columnName(columns.at(-1)!)}
        <button class="standard" disabled={first + COLUMNS >= width} onClick={() => setFirst(first + COLUMNS)}>→</button>
      </>}
      <button class="standard" disabled={!offset} onClick={() => setOffset(offset - PAGE)}>↑ {t("viewPrev")}</button>
      {rows.length > 0 && <span>{number(offset + 1)}–{number(Math.min(rows.length, offset + PAGE))} / {number(rows.length)}</span>}
      <button class="standard" disabled={offset + PAGE >= rows.length} onClick={() => setOffset(offset + PAGE)}>{t("viewNext")} ↓</button>
    </div>
    <div class="compare-table" key={offset + "/" + first} tabIndex={0}>
      <table>
        <thead><tr><th>#</th><th>{t("compareFilter")}</th>{columns.map(i => <th key={i}>{columnName(i)}</th>)}</tr></thead>
        <tbody>{rows.slice(offset, offset + PAGE).map(({ left: a, right: b, different }, index) => {
          const l = a === undefined ? undefined : left[a];
          const r = b === undefined ? undefined : right[b];
          return <tr key={index}>
            <td><div>{a === undefined ? "—" : number(a + 1)}</div><div>{b === undefined ? "—" : number(b + 1)}</div></td>
            <td>{t(!l ? "compareRightOnly" : !r ? "compareLeftOnly" : different ? "compare_differs" : "compare_same")}</td>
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
