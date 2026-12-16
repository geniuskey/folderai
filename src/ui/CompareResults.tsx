import { useEffect, useState } from "preact/hooks";
import { api, type ComparedFile, type CompareResults, type CompareSummary, type ResultItem } from "../api";
import { refreshResults } from "../folderCompare";
import { bytes, dateTime, number } from "../format";
import { errorText, t, type Key } from "../i18n";
import { WINDOWS } from "../os";
import { asError, comparing, openComparison } from "../store";
import { Modal } from "./Modal";

type Filter = keyof CompareSummary | "all" | "differences";
const labels: Record<Filter, Key> = {
  all: "compareAll", differences: "differencesOnly", leftOnly: "compareLeftOnly", rightOnly: "compareRightOnly",
  leftNewer: "compareLeftNewer", rightNewer: "compareRightNewer", differs: "compare_differs", same: "compare_same", skipped: "compare_skipped",
};

function file(item: ResultItem): ComparedFile {
  const name = item.relative.split(WINDOWS ? "\\" : "/").at(-1)!;
  const ext = name.lastIndexOf(".") > 0 ? name.slice(name.lastIndexOf(".") + 1).toLowerCase() : "";
  return { path: item.path, modified: item.modified, name, ext };
}

function Cell({ item }: { item: ResultItem | null }) {
  if (!item) return <span class="comparison-empty" />;
  const size = item.kind === "dir" ? t("folder") : item.kind === "link" ? t("link") : bytes(item.size);
  return <span class="comparison-cell" title={item.relative}>
    <span class="path">{item.relative}</span>
    <small>{size} · {dateTime(item.modified)}</small>
  </span>;
}

// Opening several files from the same result set should keep the search and page.
let resume: { roots: readonly [string, string]; filter: Filter; query: string; offset: number } | undefined;

type Props = { id: number; roots: readonly [string, string]; close: () => void };
export function FolderResults({ id, roots, close }: Props) {
  const kept = resume?.roots === roots ? resume : undefined;
  const [filter, setFilter] = useState<Filter>(() => kept?.filter ?? (comparing.peek()?.differencesOnly ? "differences" : "all"));
  const [query, setQuery] = useState(kept?.query ?? "");
  const [offset, setOffset] = useState(kept?.offset ?? 0);
  const [page, setPage] = useState<CompareResults>();
  const [error, setError] = useState("");
  useEffect(() => {
    let live = true;
    setPage(undefined);
    setError("");
    const timer = setTimeout(() => {
      void api.compareResults(id, {
        state: filter === "all" || filter === "differences" ? null : filter, differences: filter === "differences", query, offset,
      }).then(data => {
        if (!live) return;
        if (offset && offset >= data.total) setOffset(Math.max(0, Math.floor((data.total - 1) / 200) * 200));
        else setPage(data);
      }, e => { if (live) setError(errorText(asError(e).code)); });
    }, query ? 140 : 0);
    return () => { live = false; clearTimeout(timer); };
  }, [id, filter, query, offset]);

  const cancel = () => { resume = undefined; close(); };
  const end = offset + (page?.rows.length ?? 0);
  return <Modal title={t("compareResults")} class="comparison" onCancel={cancel} actions={<>
    {page && page.total > 0 && <span class="grow">{number(offset + 1)}–{number(end)} / {number(page.total)}</span>}
    <button class="standard" disabled={!offset} onClick={() => setOffset(Math.max(0, offset - 200))}>{t("viewPrev")}</button>
    <button class="standard" disabled={!page || end >= page.total} onClick={() => setOffset(end)}>{t("viewNext")}</button>
    <button class="standard" onClick={cancel}>{t("close")}</button>
  </>}>
    <div class="comparison-tools">
      <input type="search" class="grow" aria-label={t("compareSearch")} placeholder={t("compareSearch")} value={query}
        onInput={e => { setOffset(0); setQuery(e.currentTarget.value); }} />
      <select aria-label={t("compareFilter")} value={filter}
        onChange={e => { setOffset(0); setFilter(e.currentTarget.value as Filter); }}>
        {Object.entries(labels).map(([value, label]) => <option key={value} value={value}>{t(label)}</option>)}
      </select>
      <select aria-label={t("compareBy")} value={comparing.value?.options.by}
        onChange={e => void refreshResults(e.currentTarget.value === "content" ? "content" : "time")}>
        <option value="content">{t("compareByContent")}</option>
        <option value="time">{t("compareByTime")}</option>
      </select>
    </div>
    <div class="comparison-names">{roots.map(root => <strong class="path" title={root} key={root}>{root.startsWith("\0") ? "…" : root}</strong>)}</div>
    <div class="comparison-rows">
      {error ? <p role="alert">{error}</p> : !page ? <p role="status">{t("loading")}</p> :
        !page.total ? <p role="status">{t("noResults")}</p> : page.rows.map(({ state, sides: [a, b] }) => {
          const open = a?.kind === "file" && b?.kind === "file" && !a.online && !b.online
            ? () => { resume = { roots, filter, query, offset }; close(); openComparison([file(a), file(b)]); } : undefined;
          const content = <><Cell item={a} /><b class={state}>{t(labels[state])}</b><Cell item={b} /></>;
          const key = a?.path ?? b?.path;
          return open ? <button class="comparison-row" key={key} onClick={open} title={t("compareFiles")}>{content}</button> :
            <div class="comparison-row" key={key}>{content}</div>;
        })}
    </div>
  </Modal>;
}
