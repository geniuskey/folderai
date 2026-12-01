import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import { api } from "../api";
import type { Row, SortBy } from "../api";
import { dateTime, percent, sizeCell, typeName } from "../format";
import { dragFiles, follow, scrollNear } from "../drag";
import { errorText, t } from "../i18n";
import { layout } from "../layout";
import {
  activeId, chart, chartMatches, clearSelection, clipboard, endRename, getTab, goBack, held, openRow, placeName, renaming, select,
  selectedPaths, selectWithin, setSort, startRename, tick,
  topRow,
} from "../store";
import type { Tab } from "../store";
import { touched } from "./band";
import type { Band } from "./band";
import { dropOn, FileIcon, Glyph, rowIcon } from "./Icon";
import { openMenu } from "./Menu";
import { Splitter } from "./Splitter";
import { colorSlots } from "./sunburst";

const ROW = 28;
const TILE = { width: 124, height: 154, icon: 96 };
const PAGE = 100;
/** Space between the edge of the list and its rows, as in the stylesheet. */
const MARGIN = { tiles: { x: 0, y: 8 }, rows: { x: 8, y: 0 } };
/** A second click this long after the first one renames, as in Explorer. */
const RENAME_DELAY = 500;
const px = (n: number) => `${n}px`;

export function FileList({ tab }: { tab: Tab }) {
  const box = useRef<HTMLDivElement>(null);
  const [top, setTop] = useState(0);
  const [{ width, height }, setBox] = useState({ width: 800, height: 600 });
  const [pages, setPages] = useState<ReadonlyMap<number, Row[]>>(new Map());
  const [band, setBand] = useState<Band | null>(null);
  const typed = useRef({ text: "", at: 0 });
  const renameTimer = useRef(0);
  const { listing, total } = tab;
  const scan = tab.scan?.scan ?? null;
  // Tiles have no room for sizes, which an analysis is all about.
  const tiles = layout.value.view === "icons" && !tab.analysis;
  const rowHeight = tiles ? TILE.height : ROW;
  const columns = tiles ? Math.max(1, Math.floor(width / TILE.width)) : 1;
  const spare = tiles ? 2 : 6;
  const first = Math.max(0, Math.floor(top / rowHeight) - spare) * columns;
  const last = Math.min(total, (Math.ceil((top + height) / rowHeight) + spare) * columns);
  const firstPage = Math.floor(first / PAGE);
  const lastPage = Math.floor(Math.max(first, last - 1) / PAGE);
  const live = tick.value;

  useLayoutEffect(() => {
    const el = box.current!;
    const observer = new ResizeObserver(() => setBox({ width: el.clientWidth, height: el.clientHeight }));
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  // A refresh in place keeps the old rows until the new ones are here.
  useLayoutEffect(() => {
    if (!tab.still) setPages(new Map());
  }, [listing]);

  useEffect(() => () => clearTimeout(renameTimer.current), []);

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
    if (tab.still) return;
    const el = box.current!;
    const y = Math.floor(tab.cursor / columns) * rowHeight;
    if (y < el.scrollTop) el.scrollTop = y;
    else if (y + rowHeight > el.scrollTop + el.clientHeight) el.scrollTop = y + rowHeight - el.clientHeight;
  }, [tab.id, listing, tab.cursor, columns, rowHeight]);

  const jump = topRow.value;
  useLayoutEffect(() => {
    if (jump?.tab !== tab.id) return;
    box.current!.scrollTop = Math.floor(jump.row / columns) * rowHeight;
    topRow.value = null;
  }, [jump]);

  // The chart's colors, so that the list also serves as its legend.
  const shown = chartMatches(tab, chart.value) ? chart.value : null;
  const slots = useMemo(() => {
    const byId = colorSlots(shown);
    return new Map(shown?.arcs.filter((a) => a.depth === 1 && a.id !== null).map((a) => [a.name, byId.get(a.id!)]));
  }, [shown]);
  const whole = tab.analysis && tab.focus?.scan === scan ? tab.focus.size : null;

  const rowAt = (i: number) => pages.get(Math.floor(i / PAGE))?.[i % PAGE];

  /** Draws a selection rectangle until the button is released. */
  function selectByRectangle(start: MouseEvent, base: ReadonlySet<number>, toggle: boolean) {
    const el = box.current!;
    const margin = tiles ? MARGIN.tiles : MARGIN.rows;
    const bottom = () => Math.max(el.clientHeight, Math.ceil(total / columns) * rowHeight + margin.y);
    const limit = (n: number, max: number) => Math.max(0, Math.min(max, n));
    const place = (e: MouseEvent) => {
      const { left, top } = el.getBoundingClientRect();
      return {
        x: limit(e.clientX - left, el.clientWidth) - margin.x,
        y: limit(e.clientY - top + el.scrollTop, bottom()) - margin.y,
      };
    };
    const origin = place(start);
    const cell = tiles ? TILE : { width: el.clientWidth - 2 * margin.x, height: ROW };
    let last = start;
    const draw = () => {
      const to = place(last);
      const next = { ...origin, toX: to.x, toY: to.y };
      setBand(next);
      // Another listing may have arrived meanwhile.
      if (getTab(tab.id)?.listing === listing) selectWithin(tab.id, touched(next, cell, columns, total), base, toggle);
    };
    const timer = setInterval(() => {
      const before = el.scrollTop;
      scrollNear(el, last.clientY);
      if (el.scrollTop !== before) draw();
    }, 30);
    held.value = true;
    return {
      move(e: MouseEvent) {
        last = e;
        draw();
      },
      end() {
        clearInterval(timer);
        held.value = false;
        setBand(null);
      },
    };
  }

  function onMouseDown(e: MouseEvent) {
    clearTimeout(renameTimer.current);
    const el = box.current!;
    const target = e.target as HTMLElement;
    const scrollbar = target === el && e.offsetX >= el.clientWidth;
    if (scrollbar || target.closest("input") || (e.button !== 0 && e.button !== 2)) return;
    const on = target.closest<HTMLElement>("[data-row]");
    const i = on ? Number(on.dataset.row) : null;
    const toggle = e.ctrlKey || e.metaKey;
    const before = tab.selected;
    const was = i !== null && before.has(i);
    const left = e.button === 0;
    // Pressing a selected item may start a drag of all selected items, so the
    // selection only changes on release.
    let onRelease = () => {};
    if (i === null) {
      if (!toggle && !e.shiftKey) clearSelection(tab.id);
    } else if (left && e.shiftKey) {
      select(tab.id, i, "range");
    } else if (left && was) {
      onRelease = () => select(tab.id, i, toggle ? "toggle" : "one");
      const again = before.size === 1 && !toggle && document.activeElement === el && target.matches(".name .text");
      if (again) {
        onRelease = () => {
          renameTimer.current = window.setTimeout(() => {
            const now = getTab(tab.id);
            if (activeId.peek() === tab.id && now?.selected === before && document.hasFocus()) void startRename(tab.id);
          }, RENAME_DELAY);
        };
      }
    } else if (!was) {
      select(tab.id, i, left && toggle ? "toggle" : "one");
    }

    // Only the icon, the name or a selected row can be dragged. Anywhere else
    // starts a selection rectangle.
    const grabbed = i !== null && (was || !left || target.closest(".file-icon, .name .text") !== null);
    let rectangle: ReturnType<typeof selectByRectangle> | null = null;
    follow(e, {
      drag() {
        if (grabbed) {
          void dragFiles(selectedPaths(tab.id));
          return false;
        }
        if (!left || held.peek()) return false;
        rectangle = selectByRectangle(e, toggle || e.shiftKey ? before : new Set(), toggle);
        return true;
      },
      move: (now) => rectangle?.move(now),
      end(dragged) {
        rectangle?.end();
        if (!dragged) onRelease();
      },
    });
  }

  function onKeyDown(e: KeyboardEvent) {
    clearTimeout(renameTimer.current);
    if (e.altKey || total === 0 || e.target instanceof HTMLInputElement) return;
    const perPage = Math.max(1, Math.floor(height / rowHeight) - 1) * columns;
    const steps: Record<string, number> = {
      ArrowDown: tab.cursor + columns, ArrowUp: tab.cursor - columns, PageDown: tab.cursor + perPage,
      PageUp: tab.cursor - perPage, Home: 0, End: total - 1,
      ...(tiles ? { ArrowRight: tab.cursor + 1, ArrowLeft: tab.cursor - 1 } : {}),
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
          {on && <Glyph name={tab.desc ? "down" : "ascending"} />}
          <span class="text">{label}</span>
        </button>
        {by !== "size" && <Splitter size={by} />}
      </div>
    );
  }

  const edit = renaming.value?.tab === tab.id ? renaming.value : null;
  const cut = clipboard.value?.mode === "move" ? clipboard.value.paths : [];
  const rows = [];
  for (let i = first; i < last; i++) {
    const row = rowAt(i);
    const selected = tab.selected.has(i);
    const size = row ? sizeCell(row.size) : "";
    const known = row && "bytes" in row.size ? row.size.bytes : null;
    const share = known === null || !whole ? null : Math.min(1, known / whole);
    const slot = row && slots.get(row.name);
    // Without an analysis every folder is uncomputed. Explorer leaves those
    // cells empty, so only screen readers and the tooltip say it.
    const quiet = scan === null && row?.size.state === "uncomputed";
    const place = tiles
      ? {
          top: px(Math.floor(i / columns) * rowHeight), left: px((i % columns) * TILE.width),
          width: px(TILE.width), height: px(rowHeight),
        }
      : { top: px(i * ROW), height: px(ROW) };
    rows.push(
      <div
        key={i}
        id={`row-${i}`}
        data-row={i}
        role="row"
        aria-rowindex={i + 2}
        aria-selected={selected}
        data-name={row?.name}
        data-size={row?.size.state}
        data-bytes={known ?? undefined}
        class={`row${selected ? " selected" : ""}${i === tab.cursor ? " cursor" : ""}${
          i === tab.contains ? " contains" : ""
        }${row && cut.includes(row.path) ? " cut" : ""}`}
        style={place}
        {...(row?.folder ? dropOn(row.path, row.name) : {})}
        onDblClick={(e) => {
          if (row && !(e.target instanceof HTMLInputElement)) void openRow(tab.id, row);
        }}
        onContextMenu={(e) => {
          e.stopPropagation();
          if (row && !(e.target instanceof HTMLInputElement)) openMenu(e, tab.id, row);
        }}
        onAuxClick={(e) => e.button === 1 && e.preventDefault()}
      >
        <span class="cell name" role="gridcell" title={row?.name}>
          {row && <FileIcon icon={rowIcon(row)} size={tiles ? TILE.icon : 16} />}
          {row && edit?.row.path === row.path ? (
            <NameEditor key={edit.text} text={edit.text} folder={row.folder} />
          ) : (
            <span class="text">{row?.name ?? "…"}</span>
          )}
        </span>
        <span class="cell modified" role="gridcell">{row && dateTime(row.modified)}</span>
        <span class="cell type" role="gridcell">{row && typeName(row)}</span>
        {tab.analysis && (
          <span class={`cell share${slot ? ` s${slot}` : ""}`} role="gridcell">
            {share !== null && (
              <>
                <span class="bar" aria-hidden="true"><i style={{ width: `${share * 100}%` }} /></span>
                <span class="pct">{percent(share)}</span>
              </>
            )}
          </span>
        )}
        <span class={`cell size ${row?.size.state ?? ""}`} role="gridcell" title={size}>
          <span class={quiet ? "sr-only" : ""}>{size}</span>
        </span>
      </div>,
    );
  }

  return (
    <section class={tiles ? "list tiles" : "list"} aria-label={tab.place ? placeName(tab.place) : ""}>
      <div class="head" role="row">
        {header("name", t("name"))}
        {header("modified", t("modified"))}
        {header("type", t("type"))}
        {tab.analysis && <div class="cell share" role="columnheader"><span>{t("shareColumn")}</span></div>}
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
        {...(tab.place && !tab.error ? dropOn(tab.path, placeName(tab.place)) : {})}
        onScroll={(e) => setTop(e.currentTarget.scrollTop)}
        onKeyDown={onKeyDown}
        onMouseDown={onMouseDown}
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
          <div class="space" style={{ height: px(Math.ceil(total / columns) * rowHeight) }}>
            {rows}
            {band && (
              <div
                class="band"
                style={{
                  left: px(Math.min(band.x, band.toX)), top: px(Math.min(band.y, band.toY)),
                  width: px(Math.abs(band.toX - band.x)), height: px(Math.abs(band.toY - band.y)),
                }}
              />
            )}
          </div>
        )}
      </div>
      {tab.analysis && <Splitter size="files" />}
    </section>
  );
}

/** Edits a name in its row. Leaving the field keeps the new name. */
function NameEditor({ text, folder }: { text: string; folder: boolean }) {
  const input = useRef<HTMLInputElement>(null);
  useLayoutEffect(() => {
    const el = input.current!;
    el.focus();
    // Like Explorer, leave a file's extension out of the selection.
    const dot = folder ? -1 : text.lastIndexOf(".");
    el.setSelectionRange(0, dot > 0 ? dot : text.length);
  }, []);
  return (
    <input
      id="name-input"
      ref={input}
      aria-label={t("rename")}
      defaultValue={text}
      spellcheck={false}
      onBlur={(e) => void endRename(e.currentTarget.value)}
      onKeyDown={(e) => {
        // Enter also confirms text that is still being composed.
        if (e.isComposing || (e.key !== "Enter" && e.key !== "Escape")) return;
        e.preventDefault();
        e.stopPropagation();
        void endRename(e.key === "Enter" ? e.currentTarget.value : null, true);
        document.getElementById("list")?.focus();
      }}
    />
  );
}
