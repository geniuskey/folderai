import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import { diffLines } from "diff";
import { api, type Row, type TextPreview } from "../api";
import { chooseMerge, comparePair } from "../folderCompare";
import { bytes, dateTime, number, sizeCell } from "../format";
import { t } from "../i18n";
import { isArchive, previewKind, previewSource, TEXT_LIMIT } from "../preview";
import { selectedRows } from "../selectedRows";
import { settings, type Tab } from "../store";
import { Pictures } from "./Pictures";
import { openQuickLookList } from "./QuickLook";
import { useDocumentFind } from "./PreviewTools";

const LIMIT = 1000;
export default function SelectionPreview({ tab }: { tab: Tab }) {
  const { listing, selected } = tab;
  const [rows, setRows] = useState<Row[]>();
  useEffect(() => {
    setRows(undefined);
    if (listing === null) return;
    let live = true;
    const timer = setTimeout(async () => {
      try {
        const found = await selectedRows([...selected].slice(0, LIMIT), (at, n) =>
          live ? api.listPage(listing, at, n, null) : Promise.resolve([]));
        if (live) setRows(found);
      } catch { if (live) setRows([]); }
    }, 90);
    return () => { live = false; clearTimeout(timer); };
  }, [listing, selected]);
  if (!rows?.length) return <p role="status">{t(rows ? "previewUnavailable" : "loading")}</p>;
  const prefs = settings.value?.preview;
  const kinds = rows.map(row => row.folder || isArchive(row.ext, prefs) ? "none" : previewKind(row.ext, prefs));
  const images = kinds.every(kind => kind === "image");
  const compare = rows.length === 2 && kinds.every(kind => ["text", "markdown", "json", "html", "auto"].includes(kind));
  const groups = new Map<string, number>();
  let total = 0;
  let known = true;
  const dates: number[] = [];
  for (const row of rows) {
    const group = row.folder ? t("folder") : row.ext ? "." + row.ext : "—";
    groups.set(group, (groups.get(group) ?? 0) + 1);
    if (!row.folder && row.size.state === "known") total += row.size.bytes;
    else if (!row.folder) known = false;
    if (row.modified !== null) dates.push(row.modified);
  }
  return <div class="preview-view structured-preview">
    <div class="view-actions"><strong>{t("selectedCount", number(selected.size))}</strong>
      {rows.length === 2 && rows[0].kind === rows[1].kind && rows[0].kind !== "link" &&
        <button class="standard" onClick={() => void comparePair(rows[0], rows[1])}>{t("compareSelected")}</button>}
      {rows.length === 3 && rows.every(row => row.kind === "file" && !row.path.startsWith("\0")) &&
        <button class="standard" onClick={() => void chooseMerge(tab)}>{t("mergeThree")}</button>}
      {selected.size > LIMIT && <span>{t("viewLimitRows", number(LIMIT))}</span>}
      {known && <span>{t("viewSize")} · {bytes(total)}</span>}</div>
    {images && rows.length === 2 ? <Pictures rows={rows} /> :
      compare ? <TextDiff rows={rows} /> :
      <div class="view-doc">
        {!!dates.length && <small class="muted">{t("viewDates")} · {dateTime(Math.min(...dates))} – {dateTime(Math.max(...dates))}</small>}
        <div class="view-groups">{[...groups].sort((a, b) => b[1] - a[1]).map(([name, count]) =>
          <span key={name}>{name} <b>{number(count)}</b></span>)}</div>
        <div class={images ? "view-grid" : "view-list"}>{rows.map((row, i) =>
          <button key={row.path} title={row.path} onClick={e => openQuickLookList(tab.id, rows, i, e.currentTarget)}>
            {images && <img alt="" loading="lazy" src={previewSource("thumbnail", row.path, String(row.modified), 256)}
              onError={e => {
                const fallback = previewSource("image", row.path, String(row.modified));
                if (e.currentTarget.getAttribute("src") !== fallback) e.currentTarget.src = fallback;
              }} />}
            <span class="text">{row.name}</span>{!images && <small>{sizeCell(row.size)}</small>}
          </button>)}</div>
      </div>}
  </div>;
}

function TextDiff({ rows }: { rows: Row[] }) {
  const [pair, setPair] = useState<TextPreview[]>();
  useEffect(() => {
    let live = true;
    void Promise.all(rows.map(row => api.previewText(row.path, false))).then(
      data => { if (live) setPair(data.some(item => item.binary) ? [] : data); },
      () => { if (live) setPair([]); },
    );
    return () => { live = false; };
  }, [rows]);
  const changes = useMemo(() => pair?.length ?
    diffLines(pair[0].text, pair[1].text, { stripTrailingCr: true, timeout: 100, maxEditLength: 2500 }) : undefined, [pair]);
  const root = useRef<HTMLPreElement>(null);
  const find = useDocumentFind(root, pair);
  return <>
    <div class="preview-bar view-actions">{find.button}
      {rows.map((row, i) => <span key={row.path} title={row.path} class={i ? "view-added text" : "view-removed text"}>
        {i ? "+ " : "− "}{row.name} · {sizeCell(row.size)}</span>)}
    </div>
    {find.bar}
    {!pair ? <p>{t("loading")}</p> : !pair.length ? <p>{t("previewUnavailable")}</p> : <>
      {pair.some(item => item.truncated) && <small>{t("previewTruncated", bytes(TEXT_LIMIT))}</small>}
      {!changes ? <small>{t("viewDiffLimit")}</small> :
        changes.every(change => !change.added && !change.removed) && <small>{t("viewSame")}</small>}
      <pre class="view-diff structured-scroll" tabIndex={0} ref={root}>{changes
        ? changes.map((change, i) => <span key={i} class={change.added ? "view-added" : change.removed ? "view-removed" : ""}>{change.value}</span>)
        : pair.map((item, i) => <span key={i} class={i ? "view-added" : "view-removed"}>{item.text}</span>)}</pre>
    </>}
  </>;
}
