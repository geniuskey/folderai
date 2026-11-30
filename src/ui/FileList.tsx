import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { api } from "../api";
import type { Row, SortBy } from "../api";
import { dateTime, sizeCell, typeName } from "../format";
import { errorText, t } from "../i18n";
import { clipboard, goBack, openRow, select, setSort, tick } from "../store";
import type { Tab } from "../store";
import { openMenu } from "./Menu";

const ROW = 30;
const PAGE = 100;
const px = (n: number) => `${n}px`;

export function FileList({ tab }: { tab: Tab }) {
  const box = useRef<HTMLDivElement>(null);
  const [top, setTop] = useState(0);
  const [height, setHeight] = useState(600);
  const [pages, setPages] = useState<ReadonlyMap<number, Row[]>>(new Map());
  const typed = useRef({ text: "", at: 0 });
  const { listing, total } = tab;
  const scan = tab.scan?.scan ?? null;
  const first = Math.max(0, Math.floor(top / ROW) - 6);
  const last = Math.min(total, Math.ceil((top + height) / ROW) + 6);
  const firstPage = Math.floor(first / PAGE);
  const lastPage = Math.floor(Math.max(first, last - 1) / PAGE);
  const live = tick.value;

  useLayoutEffect(() => {
    const el = box.current!;
    const observer = new ResizeObserver(() => setHeight(el.clientHeight));
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  useLayoutEffect(() => {
    setPages(new Map());
  }, [listing]);

  // Only the visible pages are kept, and folder totals follow a running scan.
  useEffect(() => {
    if (listing === null || total === 0) return;
    let dropped = false;
    const wanted = Array.from({ length: lastPage - firstPage + 1 }, (_, i) => firstPage + i);
    Promise.all(wanted.map(async (p) => [p, await api.listPage(listing, p * PAGE, PAGE, scan)] as const))
      .then((loaded) => {
        if (!dropped) setPages(new Map(loaded));
      })
      .catch(() => {
        // The listing was replaced; its successor loads on its own.
      });
    return () => {
      dropped = true;
    };
  }, [listing, total, firstPage, lastPage, scan, tab.scan?.status, live]);

  // Follow the cursor, including after a new listing arrives.
  useLayoutEffect(() => {
    const el = box.current!;
    const y = tab.cursor * ROW;
    if (y < el.scrollTop) el.scrollTop = y;
    else if (y + ROW > el.scrollTop + el.clientHeight) el.scrollTop = y + ROW - el.clientHeight;
  }, [tab.id, listing, tab.cursor]);

  const rowAt = (i: number) => pages.get(Math.floor(i / PAGE))?.[i % PAGE];

  function onKeyDown(e: KeyboardEvent) {
    if (e.altKey || total === 0) return;
    const perPage = Math.max(1, Math.floor(height / ROW) - 1);
    const steps: Record<string, number> = {
      ArrowDown: tab.cursor + 1, ArrowUp: tab.cursor - 1, PageDown: tab.cursor + perPage,
      PageUp: tab.cursor - perPage, Home: 0, End: total - 1,
    };
    if (e.key in steps) {
      e.preventDefault();
      // With nothing selected yet, the first arrow key selects the cursor row.
      const fresh = tab.selected.size === 0 && e.key.startsWith("Arrow") && !e.shiftKey && !e.ctrlKey;
      select(tab.id, fresh ? tab.cursor : steps[e.key], e.shiftKey ? "range" : e.ctrlKey ? "move" : "one");
    } else if (e.key === " " && (e.ctrlKey || !typed.current.text)) {
      e.preventDefault();
      select(tab.id, tab.cursor, e.ctrlKey ? "toggle" : "one");
    } else if (e.key === "Enter") {
      e.preventDefault();
      const row = rowAt(tab.cursor);
      if (row && tab.selected.has(tab.cursor)) void openRow(tab.id, row);
    } else if (e.key === "Backspace") {
      e.preventDefault();
      void goBack(tab.id);
    } else if (e.key.length === 1 && !e.ctrlKey && !e.metaKey && listing !== null) {
      e.preventDefault();
      const now = performance.now();
      const text = now - typed.current.at < 900 ? typed.current.text + e.key : e.key;
      typed.current = { text, at: now };
      window.setTimeout(() => {
        if (performance.now() - typed.current.at >= 900) typed.current.text = "";
      }, 950);
      // Repeating one letter moves on to the next match.
      const from = text.length === 1 ? tab.cursor + 1 : tab.cursor;
      void api.typeAhead(listing, text, from % total).then((hit) => {
        if (hit !== null) select(tab.id, hit, "one");
      }, () => {});
    }
  }

  function header(by: SortBy, label: string) {
    const on = tab.sort === by;
    return (
      <div
        class={`cell ${by}`}
        role="columnheader"
        aria-sort={on ? (tab.desc ? "descending" : "ascending") : "none"}
      >
        <button onClick={() => void setSort(tab.id, by)}>
          {label}
          <span aria-hidden="true">{on ? (tab.desc ? " ▾" : " ▴") : ""}</span>
        </button>
      </div>
    );
  }

  const cut = clipboard.value?.mode === "move" ? clipboard.value.paths : [];
  const rows = [];
  for (let i = first; i < last; i++) {
    const row = rowAt(i);
    const selected = tab.selected.has(i);
    const size = row ? sizeCell(row.size) : "";
    rows.push(
      <div
        key={i}
        id={`row-${i}`}
        role="row"
        aria-rowindex={i + 2}
        aria-selected={selected}
        data-name={row?.name}
        data-size={row?.size.state}
        class={`row${selected ? " selected" : ""}${i === tab.cursor ? " cursor" : ""}${
          i === tab.contains ? " contains" : ""
        }${row && cut.includes(row.path) ? " cut" : ""}`}
        style={{ top: px(i * ROW), height: px(ROW) }}
        onMouseDown={(e) => {
          if (e.button === 0) select(tab.id, i, e.shiftKey ? "range" : e.ctrlKey || e.metaKey ? "toggle" : "one");
          else if (e.button === 2 && !selected) select(tab.id, i, "one");
        }}
        onDblClick={() => row && void openRow(tab.id, row)}
        onContextMenu={(e) => {
          e.stopPropagation();
          if (row) openMenu(e, tab.id, row);
        }}
        onAuxClick={(e) => e.button === 1 && e.preventDefault()}
      >
        <span class="cell name" role="gridcell" title={row?.name}>
          <span class={`glyph ${row?.kind === "link" ? "link" : row?.folder ? "dir" : "file"}`} aria-hidden="true" />
          <span class="text">{row?.name ?? "…"}</span>
        </span>
        <span class="cell modified" role="gridcell">{row && dateTime(row.modified)}</span>
        <span class="cell type" role="gridcell">{row && typeName(row.kind, row.folder, row.ext)}</span>
        <span class={`cell size ${row?.size.state ?? ""}`} role="gridcell" title={size}>{size}</span>
      </div>,
    );
  }

  return (
    <section class="list" aria-label={tab.place?.name ?? ""}>
      <div class="head" role="row">
        {header("name", t("name"))}
        {header("modified", t("modified"))}
        {header("type", t("type"))}
        {header("size", t("size"))}
      </div>
      <div
        id="list"
        ref={box}
        class="rows"
        role="grid"
        tabIndex={0}
        aria-multiselectable="true"
        aria-rowcount={total + 1}
        aria-activedescendant={total > 0 ? `row-${tab.cursor}` : undefined}
        onScroll={(e) => setTop(e.currentTarget.scrollTop)}
        onKeyDown={onKeyDown}
        onContextMenu={(e) => openMenu(e, tab.id, null)}
      >
        {tab.error ? (
          <p class="empty" role="alert">
            {errorText(tab.error.code)}
            <small>{tab.error.detail}</small>
          </p>
        ) : total === 0 ? (
          <p class="empty">{tab.loading ? t("loading") : t("emptyFolder")}</p>
        ) : (
          <div style={{ height: px(total * ROW), position: "relative" }}>{rows}</div>
        )}
      </div>
    </section>
  );
}
