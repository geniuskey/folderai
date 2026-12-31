import type { ComponentChildren } from "preact";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import { api } from "../api";
import type { Cloud, PathKey, RecentSize, Row } from "../api";
import { dateTime, percent, signedBytes, sizeCell, splitName, typeName } from "../format";
import { dragFiles, follow, scrollNear } from "../drag";
import { GIT_LETTERS, type GitMark as Mark, gitMark } from "../git";
import { errorText, t } from "../i18n";
import { COLUMNS, layout, moveColumn, moveLine, setLayout, setWidths, SMALL_ICON_SIZE, widthsOf } from "../layout";
import type { AnalysisColumn, Column, ColumnWidths, View } from "../layout";
import {
  activeId, analyzing, chart, chartMatches, clearSelection, clipboard, endRename, fail, getTab, goBack, held, inFolder, isRecent, newTab,
  openNetwork, openRow, placeName, reload, serverOf, renameNext, renaming, select, selectAll, selectedPaths, selectWithin, setSort, settings, startRename, tabTitle,
  panes, tick, topRow, compareViews, lastChange, search, THIS_PC,
} from "../store";
import { shareRows } from "../network";
import { markOf } from "../folderCompare";
import { CompareBadge } from "./FolderCompare";
import type { Tab } from "../store";
import { touched } from "./band";
import type { Band } from "./band";
import type { Item } from "./commands";
import { stepView } from "./commands";
import { groupLabel, headersIn, itemsIn, joinsOf, linesOf, placeOf, stepLines, touchedIn } from "./groups";
import { dropOn, FileIcon, Glyph, rowIcon } from "./Icon";
import { openAt, openMenu } from "./Menu";
import { NameEditor } from "./NameEditor";
import { openQuickLook, quickLookOn } from "./QuickLook";
import { Spark } from "./Spark";
import { Splitter } from "./Splitter";
import { showsThumbnails } from "../thumbs";
import { RowThumb } from "./Thumb";
import { MemoMark, TagDots, TagNames } from "./Tags";
import { tagsChanged } from "../tags";
import { colorSlots } from "./sunburst";
import { WINDOWS } from "../os";
import { focusSearch, searchAllDrives } from "./SearchBox";
import { readFilters } from "./filterQuery";
import {
  animates, arrive, depart, enter, iconIn, leavingFrom, morph, showFolder, shutFolder, slide, wayBetween,
} from "../motion";
import type { IconSpots, Leaving, Way } from "../motion";

const ROW = 28;
const COMPACT_ROW = 22;
/** The height of a group's heading. */
const GROUP_HEAD = 34;
const COMPACT_GROUP_HEAD = 28;
/** Room beside a column's text when it is sized to fit. */
const FIT_ROOM = 12;

type Shape = {
  /** Views that share a class look the same, apart from their sizes. */
  look: "icons" | "names" | "table" | "cards" | "content";
  icon: number;
  /** Without a width, an item fills the whole row. */
  width?: number;
  /** Without a height, it is that of a line of text. */
  height?: number;
  /** Fills columns from top to bottom, and scrolls sideways. */
  down?: boolean;
};

/** Icons of any size, with room below for two lines of the name. */
const iconShape = (icon: number): Shape => ({ look: "icons", icon, width: Math.max(100, icon + 28), height: icon + 58 });

const SHAPES: Record<View, Shape> = {
  huge: iconShape(256),
  large: iconShape(96),
  medium: iconShape(48),
  small: { look: "names", icon: SMALL_ICON_SIZE, width: 240 },
  list: { look: "names", icon: 16, width: 240, down: true },
  details: { look: "table", icon: 16 },
  tiles: { look: "cards", icon: 48, width: 264, height: 66 },
  content: { look: "content", icon: 32, height: 52 },
};

function shapeOf(view: View, size: number | null): Shape {
  if (size === null) return SHAPES[view];
  // Small icons stay beside their names as the rows grow.
  return view === "small" ? { ...SHAPES.small, icon: size } : iconShape(size);
}

const PAGE = 100;
/** The listing each set of pages was read from. */
const pagesOf = new WeakMap<ReadonlyMap<number, Row[]>, number>();
/** How long after an operation its items are still shown coming and going, in milliseconds. */
const CHANGE_FRESH = 8000;
/** Items that move at once when the list is drawn again; the rest just appear. */
const MAX_MOVING = 150;
type Spot = { top: number; left: number; index: number };
/** What the list last drew: for which folder, from which listing, in which view, and where. */
type Drawn = { here: string; rowsFor: number | undefined; look: string; spots: Map<PathKey, Spot>; scrolled: { x: number; y: number } };
/** How long a folder's items may take to come and still be shown coming, in milliseconds. */
const ARRIVAL_WAIT = 800;
/** A folder left sooner than this after it was come to is gone through in a hurry, and the next one shown at once. */
const HURRIED = 250;
/** Space between the edge of the list and its items, as in the stylesheet. */
const MARGIN = { grid: { x: 0, y: 8 }, rows: { x: 8, y: 0 } };
/** A row's padding and border, around its columns. */
const TABLE_FRAME = 2 * 6 + 2;
/** The least an analysis leaves for the names. */
const ANALYSIS_NAME = 140;
/** The least each of an analysis's other columns keeps: the share its percent, the change its line. */
const ANALYSIS_MIN: Record<AnalysisColumn, number> = { share: 72, size: 72, trend: 90, modified: 100 };
/** How far the wheel turns before Ctrl changes the view. */
const WHEEL_STEP = 60;
/** A second click this long after the first one renames, as in Explorer. */
const RENAME_DELAY = 500;
/** With a single click to open, pointing at an item this long selects it. */
const HOVER_DELAY = 400;
/** What opens or drags an item, rather than starting a selection rectangle. */
const HANDLE = ".file-icon, .name .text";
const px = (n: number) => `${n}px`;

function EmptySearch({ tab }: { tab: Tab }) {
  const { query } = readFilters(tab.query);
  const filtered = query !== tab.query.trim();
  return (
    <div class="empty empty-search">
      <Glyph name="search" />
      <p role="status">{t("noResults")}</p>
      <small>{t(filtered ? "noResultsFiltered" : "noResultsHint")}</small>
      <div class="inline">
        {filtered && <button class="standard reset-filters" onClick={() => void search(tab.id, query)}>{t("filterReset")}</button>}
        <button class="standard edit-search" onClick={focusSearch}>{t("editSearch")}</button>
        {tab.path !== THIS_PC && (
          <button class="standard" onClick={() => void searchAllDrives(tab.id, tab.query).catch(fail)}>{t("allDrivesSearch")}</button>
        )}
      </div>
    </div>
  );
}

/** `other` is the right pane of a split view, whose columns have widths of their own. */
export function FileList({ tab, other = false }: { tab: Tab; other?: boolean }) {
  const box = useRef<HTMLDivElement>(null);
  const [scroll, setScroll] = useState({ x: 0, y: 0 });
  const [{ width, height, gutter }, setBox] = useState({ width: 800, height: 600, gutter: 0 });
  const [pages, setPages] = useState<ReadonlyMap<number, Row[]>>(new Map());
  const [band, setBand] = useState<Band | null>(null);
  const typed = useRef({ text: "", at: 0 });
  const renameTimer = useRef(0);
  const hoverTimer = useRef(0);
  const wheel = useRef(0);
  const headerDragged = useRef(false);
  const [moving, setMoving] = useState<{ column: string; by: number; mark: number } | null>(null);
  const { listing, total } = tab;
  const server = serverOf(tab) !== null;
  const shares = useMemo(() => tab.shares && shareRows(tab.shares, tab.desc), [tab.shares, tab.desc]);
  const analysis = analyzing(tab);
  const { singleClick, typeToSearch, tooltips, colorSpecial, spaceQuickLook } = settings.value!;
  const scan = inFolder(tab) ? (tab.scan?.scan ?? null) : null;
  const { compact, checkboxes } = layout.value;
  const { view } = tab;
  // Only the details have room for sizes, which an analysis is all about.
  const shape = analysis ? SHAPES.details : shapeOf(view, tab.iconSize);
  // A split view shows another tab beside the active one, under other names.
  const own = activeId.value === tab.id;
  const rowId = (i: number) => (own ? `row-${i}` : `row-${tab.id}-${i}`);
  const thumbnails = !server && !analysis && showsThumbnails(view, settings.value?.iconsOnly ?? false);
  const down = shape.down ?? false;
  const grid = shape.width !== undefined;
  const table = shape.look === "table";
  const { hiddenColumns } = layout.value;
  // Only the details have room for every column.
  const shownColumns = (table ? layout.value.columns.filter((c) => !hiddenColumns.includes(c)) : COLUMNS)
    .filter((c) => (analysis ? c === "name" || c === "size" : c !== "location" || (tab.query && !server)))
    .filter((c) => c !== "tags" || (table && layout.value.tagColumn))
    .filter((c) => (c !== "created" && c !== "status") || table)
    .filter((c) => c !== "git" || (table && tab.git));
  const tagDots = !shownColumns.includes("tags");
  const cloudMark = !shownColumns.includes("status");
  const gitInName = !shownColumns.includes("git");
  const compared = !tab.query && panes.value?.includes(tab.id) ? compareViews.value.get(tab.id) : undefined;
  // Daily size records of the folders in it, if there are any.
  const trendWanted = analysis && layout.value.trendColumn;
  const [recent, setRecent] = useState<Map<string, RecentSize> | null>(null);
  useEffect(() => {
    setRecent(null);
    if (!trendWanted) return;
    let dropped = false;
    api.trendRecent(tab.path)
      .then((found) => {
        // One day's record has nothing to compare with yet.
        const told = found.some((r) => r.sizes.filter((s) => s !== null).length > 1);
        if (!dropped && told) setRecent(new Map(found.map((r) => [r.name.toLowerCase(), r])));
      })
      .catch(() => {
        // Without records there is no column.
      });
    return () => {
      dropped = true;
    };
  }, [trendWanted, tab.path]);

  // The change has no column until there are records to show.
  const analysisOrder = layout.value.analysisColumns.filter((c) =>
    (c !== "trend" || recent) && (c !== "modified" || layout.value.analysisModified));

  const margin = grid ? MARGIN.grid : MARGIN.rows;
  // Each column keeps the width it was given, and the list scrolls sideways when they need more room than it has.
  // In an analysis the name takes what the others leave, down to its least.
  const saved = widthsOf(other);
  const widths = !analysis ? saved : {
    ...saved,
    share: Math.max(ANALYSIS_MIN.share, saved.share), size: Math.max(ANALYSIS_MIN.size, saved.size), trend: Math.max(ANALYSIS_MIN.trend, saved.trend),
    modified: Math.max(ANALYSIS_MIN.modified, saved.modified),
  };
  const tableWidth = !table ? 0 : TABLE_FRAME + (analysis
    ? ANALYSIS_NAME + analysisOrder.reduce((sum, c) => sum + widths[c], 0)
    : shownColumns.reduce((sum, c) => sum + widths[c], 0));
  const cell = {
    width: shape.width ?? Math.max(1, width - 2 * margin.x, tableWidth),
    height: shape.height ?? Math.max(shape.icon + 6, compact ? COMPACT_ROW : ROW),
  };
  // A line is a row, or a column if items run down.
  const across = down ? Math.floor((height - margin.y) / cell.height) : grid ? Math.floor(width / cell.width) : 1;
  const perLine = Math.max(1, across);
  const line = down ? cell.width : cell.height;
  // Items that run down have no room for headings; they keep the groups' order.
  const grouping = !down && tab.group !== null ? tab.group : null;
  const lines = linesOf(grouping ? tab.groups : [], total, perLine, line, compact ? COMPACT_GROUP_HEAD : GROUP_HEAD);
  const [from, extent] = down ? [scroll.x, width] : [scroll.y, height];
  const spare = (line > ROW ? 2 : 6) * line;
  const [first, last] = itemsIn(lines, from - spare, from + extent + spare);
  const heads = headersIn(lines, from - spare, from + extent + spare);
  const firstPage = Math.floor(first / PAGE);
  const lastPage = Math.floor(Math.max(first, last - 1) / PAGE);
  const live = tick.value;

  useLayoutEffect(() => {
    const el = box.current!;
    // The heading stops where the rows do, short of their scroll bar.
    const observer = new ResizeObserver(() =>
      setBox({ width: el.clientWidth, height: el.clientHeight, gutter: el.offsetWidth - el.clientWidth }));
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  // A refresh in place keeps the old rows until the new ones are here.
  useLayoutEffect(() => {
    if (!tab.still) setPages(new Map());
  }, [listing]);

  useEffect(() => () => {
    clearTimeout(renameTimer.current);
    clearTimeout(hoverTimer.current);
    clearTimeout(arrivalTimer.current);
  }, []);

  // A folder's items fade in as it is shown. They come a moment after its
  // address, so they are waited for.
  const loadedFor = useRef<number | null>(null);
  const drawn = useRef<Drawn>({ here: "", rowsFor: undefined, look: "", spots: new Map(), scrolled: { x: 0, y: 0 } });
  /** Whether the rows last drawn were real ones, rather than ones still to come. */
  const rowsShown = useRef(false);
  /** Copies of the rows of what was taken away, to fly off once the new rows come. */
  const taken = useRef(new Map<PathKey, Leaving>());
  const went = useRef({ path: tab.path, query: tab.query });
  const arriving = useRef<{ way: Way; from: PathKey; since: number } | null>(null);
  /** When the folder shown was last changed, and the fade it came in with. */
  const lastMove = useRef(-Infinity);
  const fading = useRef<Animation | null>(null);
  const arrivalTimer = useRef<ReturnType<typeof setTimeout>>(undefined);
  useLayoutEffect(() => {
    const el = box.current!;
    const before = went.current;
    const now = performance.now();
    // Until its items come, the list is kept out of sight rather than showing
    // rows still to come that would vanish again as the items fade in.
    const reveal = () => {
      clearTimeout(arrivalTimer.current);
      el.style.opacity = "";
    };
    if (before.path !== tab.path || before.query !== tab.query) {
      arriving.current = null;
      fading.current?.cancel();
      fading.current = null;
      reveal();
      const hurried = now - lastMove.current < HURRIED;
      lastMove.current = now;
      if (!tab.query && !before.query && !hurried && animates()) {
        arriving.current = { way: wayBetween(before.path, tab.path), from: before.path, since: now };
        el.style.opacity = "0";
        // Too late, it would only hold up what is already late.
        arrivalTimer.current = setTimeout(() => {
          arriving.current = null;
          el.style.opacity = "";
        }, ARRIVAL_WAIT);
      }
    }
    const come = arriving.current;
    if (come && (tab.error || (listing !== null && (total === 0 || loadedFor.current === listing)))) {
      arriving.current = null;
      reveal();
      const left = come.way === "out" && rowAt(tab.cursor)?.path === come.from ? iconIn(document.getElementById(rowId(tab.cursor))) : null;
      fading.current = showFolder(el);
      shutFolder(left);
    }
    went.current = { path: tab.path, query: tab.query };
  });

  // Only the visible pages are kept, and folder totals follow a running scan.
  useEffect(() => {
    if (listing === null || total === 0) return;
    let dropped = false;
    const wanted = Array.from({ length: lastPage - firstPage + 1 }, (_, i) => firstPage + i);
    Promise.all(wanted.map(async (p) => [p, await api.listPage(listing, p * PAGE, PAGE, scan)] as const))
      .then((loaded) => {
        if (dropped) return;
        loadedFor.current = listing;
        const next = new Map(loaded);
        pagesOf.set(next, listing);
        setPages(next);
      })
      .catch(() => {
        // The listing was replaced; its successor loads on its own.
      });
    return () => {
      dropped = true;
    };
  }, [listing, total, firstPage, lastPage, scan, tab.scan?.status, live, tagsChanged.value]);

  // Follow the cursor, including after a new listing arrives.
  useLayoutEffect(() => {
    if (tab.still) return;
    const el = box.current!;
    const side = down ? "scrollLeft" : "scrollTop";
    const room = down ? el.clientWidth : el.clientHeight;
    const { head, start, end } = reach(tab.cursor);
    const above = down ? 0 : margin.y;
    // An item in view stays where it is, or a double click could miss it.
    if (start < el[side]) el[side] = head;
    else if (end + above > el[side] + room) el[side] = Math.min(head, end + above - room);
  }, [tab.id, listing, tab.cursor, down, perLine, line, tab.groups]);

  const jump = topRow.value;
  useLayoutEffect(() => {
    if (jump?.tab !== tab.id) return;
    box.current![down ? "scrollLeft" : "scrollTop"] = reach(jump.row).head;
    topRow.value = null;
  }, [jump]);

  // The chart's colors, so that the list also serves as its legend.
  const shown = chartMatches(tab, chart.value) ? chart.value : null;
  const slots = useMemo(() => {
    const byId = colorSlots(shown);
    return new Map(shown?.arcs.filter((a) => a.depth === 1 && a.id !== null).map((a) => [a.name, byId.get(a.id!)]));
  }, [shown]);
  const whole = analysis && tab.focus?.scan === scan ? tab.focus.size : null;

  const rowAt = (i: number) => server ? shares?.[i] : pages.get(Math.floor(i / PAGE))?.[i % PAGE];

  /** Where an item's line starts and ends along the list, and `head` where its group's heading starts if it is the first line. */
  function reach(i: number) {
    const { at: start, first: opens } = placeOf(lines, i);
    return { head: opens ? start - lines.header : start, start, end: start + line };
  }

  /** Draws a selection rectangle until the button is released. */
  function selectByRectangle(start: MouseEvent, base: ReadonlySet<number>, toggle: boolean) {
    const el = box.current!;
    const right = () => Math.max(el.clientWidth, down ? lines.extent : el.scrollWidth);
    const bottom = () => Math.max(el.clientHeight, down ? 0 : lines.extent + margin.y);
    const limit = (n: number, max: number) => Math.max(0, Math.min(max, n));
    const place = (e: MouseEvent) => {
      const { left, top } = el.getBoundingClientRect();
      return {
        x: limit(e.clientX - left + el.scrollLeft, right()) - margin.x,
        y: limit(e.clientY - top + el.scrollTop, bottom()) - margin.y,
      };
    };
    const origin = place(start);
    let last = start;
    const draw = () => {
      const to = place(last);
      const next = { ...origin, toX: to.x, toY: to.y };
      setBand(next);
      // Another listing may have arrived meanwhile.
      if (getTab(tab.id)?.listing !== listing) return;
      const hits = down ? touched(next, cell, perLine, total, true) : touchedIn(lines, next, cell.width);
      selectWithin(tab.id, hits, base, toggle);
    };
    const timer = setInterval(() => {
      const { scrollLeft, scrollTop } = el;
      scrollNear(el, last.clientX, last.clientY);
      if (el.scrollLeft !== scrollLeft || el.scrollTop !== scrollTop) draw();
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
    clearTimeout(hoverTimer.current);
    const el = box.current!;
    const target = e.target as HTMLElement;
    const scrollbar = target === el && (e.offsetX >= el.clientWidth || e.offsetY >= el.clientHeight);
    // The middle button opens folders in new tabs, and must not start scrolling.
    if (e.button === 1) e.preventDefault();
    if (scrollbar || target.closest("input, button") || (e.button !== 0 && e.button !== 2)) return;
    const head = target.closest<HTMLElement>("[data-group]");
    if (head && e.button === 0) {
      e.preventDefault();
      el.focus();
      return selectGroup(Number(head.dataset.group), e.ctrlKey || e.metaKey);
    }
    const on = target.closest<HTMLElement>("[data-row]");
    const i = on ? Number(on.dataset.row) : null;
    const toggle = e.ctrlKey || e.metaKey;
    const before = tab.selected;
    const was = i !== null && before.has(i);
    const left = e.button === 0;
    if (i !== null && left && target.closest(".checkbox")) return select(tab.id, i, "toggle");
    // Pressing a selected item may start a drag of all selected items, so the
    // selection only changes on release.
    let onRelease = () => {};
    if (i === null) {
      if (!toggle && !e.shiftKey) clearSelection(tab.id);
    } else if (left && e.shiftKey) {
      select(tab.id, i, "range");
    } else if (left && was) {
      onRelease = () => select(tab.id, i, toggle ? "toggle" : "one");
      // The second press of a double click opens the item rather than renaming it.
      const again = !server && before.size === 1 && !toggle && !singleClick && e.detail === 1
        && document.activeElement === el && target.matches(".name .text");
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
    const handle = target.closest(HANDLE) !== null;
    if (singleClick && i !== null && left && handle && !toggle && !e.shiftKey) {
      onRelease = () => {
        const row = rowAt(i);
        // The rest of a double click could hit whatever has just opened.
        if (row && e.detail === 1) void openRow(tab.id, row);
      };
    }

    // Only the icon, the name or a selected row can be dragged. Anywhere else
    // starts a selection rectangle.
    const grabbed = i !== null && (was || !left || handle);
    let rectangle: ReturnType<typeof selectByRectangle> | null = null;
    follow(e, {
      drag() {
        if (grabbed) {
          if (!server) void dragFiles(selectedPaths(tab.id));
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
    clearTimeout(hoverTimer.current);
    if (e.altKey || e.target instanceof HTMLInputElement) return;
    if (e.key === "Backspace") {
      e.preventDefault();
      return void goBack(tab.id);
    }
    if (total === 0) return;
    const page = Math.max(1, Math.floor(extent / line) - 1);
    const { cursor } = tab;
    // Lines run across groups, which may leave the last one short.
    const steps: Record<string, number> = down
      ? {
        ArrowDown: cursor + 1, ArrowUp: cursor - 1, PageDown: cursor + page * perLine, PageUp: cursor - page * perLine,
        ArrowRight: cursor + perLine, ArrowLeft: cursor - perLine, Home: 0, End: total - 1,
      }
      : {
        ArrowDown: stepLines(lines, cursor, 1), ArrowUp: stepLines(lines, cursor, -1), PageDown: stepLines(lines, cursor, page, true),
        PageUp: stepLines(lines, cursor, -page, true), Home: 0, End: total - 1,
        ...(grid ? { ArrowRight: cursor + 1, ArrowLeft: cursor - 1 } : {}),
        // Quick Look flips through files with every arrow key.
        ...(!grid && quickLookOn(tab.id)
          ? { ArrowRight: stepLines(lines, cursor, 1), ArrowLeft: stepLines(lines, cursor, -1) }
          : {}),
      };
    if (e.key in steps) {
      e.preventDefault();
      // With nothing selected yet, the first arrow key selects the cursor row.
      const fresh = tab.selected.size === 0 && e.key.startsWith("Arrow") && !e.shiftKey && !e.ctrlKey;
      select(tab.id, fresh ? tab.cursor : steps[e.key], e.shiftKey ? "range" : e.ctrlKey ? "move" : "one");
    } else if (e.key === " " && (e.ctrlKey || !typed.current.text)) {
      e.preventDefault();
      if (!server && spaceQuickLook && !e.ctrlKey && !e.shiftKey) openQuickLook(tab.id, e.currentTarget as HTMLElement);
      else select(tab.id, tab.cursor, e.ctrlKey ? "toggle" : "one");
    } else if (e.key === "Enter") {
      e.preventDefault();
      const row = rowAt(tab.cursor);
      if (row && tab.selected.has(tab.cursor)) void openRow(tab.id, row);
    } else if (e.key.length === 1 && !e.ctrlKey && !e.metaKey && typeToSearch) {
      // The key itself then arrives there.
      document.getElementById("search")?.focus();
    } else if (e.key.length === 1 && !e.ctrlKey && !e.metaKey && (listing !== null || shares)) {
      e.preventDefault();
      const now = performance.now();
      const text = now - typed.current.at < 900 ? typed.current.text + e.key : e.key;
      typed.current = { text, at: now };
      window.setTimeout(() => {
        if (performance.now() - typed.current.at >= 900) typed.current.text = "";
      }, 950);
      // Repeating one letter moves on to the next match.
      const from = text.length === 1 ? tab.cursor + 1 : tab.cursor;
      if (shares) {
        for (let i = 0; i < total; i++) {
          const at = (from + i) % total;
          if (shares[at].name.toLowerCase().startsWith(text.toLowerCase())) return select(tab.id, at, "one");
        }
      } else if (listing !== null) void api.typeAhead(listing, text, from % total).then((hit) => {
        if (hit !== null) select(tab.id, hit, "one");
      }, () => {});
    }
  }

  function onWheel(e: WheelEvent) {
    if (e.ctrlKey) {
      e.preventDefault();
      wheel.current += e.deltaY;
      if (Math.abs(wheel.current) < WHEEL_STEP) return;
      stepView(Math.sign(wheel.current));
      wheel.current = 0;
    } else if (down && !e.shiftKey) {
      box.current!.scrollLeft += e.deltaY;
    }
  }

  /** A header can be dragged to another place. In an analysis the names stay first. */
  function onHeaderDown(e: MouseEvent, column: string) {
    headerDragged.current = false;
    if (e.button !== 0 || (analysis && column === "name")) return;
    const head = (e.currentTarget as HTMLElement).closest<HTMLElement>(".head")!;
    const start = head.getBoundingClientRect().left;
    const order: readonly string[] = analysis ? analysisOrder : shownColumns;
    const places = order.map((c) => ({ c, box: head.querySelector(`:scope > .${c}`)!.getBoundingClientRect() }));
    let before: string | null | undefined;
    follow(e, {
      drag: () => (headerDragged.current = true),
      move(now) {
        const next = places.find(({ box }) => now.clientX < box.left + box.width / 2);
        before = next?.c ?? null;
        // The heading's cells are moved along with the rows, but not the mark.
        const mark = (next ? next.box.left : places.at(-1)!.box.right) - start;
        setMoving({ column, by: now.clientX - e.clientX, mark });
      },
      end() {
        setMoving(null);
        if (before === undefined) return;
        if (analysis) {
          const all = layout.peek().analysisColumns;
          const at = (c: string | null) => c as AnalysisColumn | null;
          setLayout({ analysisColumns: moveColumn(all, column as AnalysisColumn, at(before), at(order.at(-1)!)!) });
        } else {
          setLayout({ columns: moveColumn(layout.peek().columns, column as Column, before as Column | null, shownColumns.at(-1)!) });
        }
      },
    });
  }

  /** Selects the items of a group, as clicking its heading does in Explorer. */
  function selectGroup(k: number, add: boolean) {
    const run = lines.runs[k];
    if (!run) return;
    const items = Array.from({ length: run.count }, (_, i) => run.start + i);
    selectWithin(tab.id, items, add ? tab.selected : new Set(), false);
  }

  /** The width that shows the whole of what the column holds, in the items now in view. */
  function fitWidth(column: Column): number | null {
    const head = box.current?.parentElement?.querySelector<HTMLElement>(`.head .cell.${column}`);
    const cells = [...(box.current?.querySelectorAll<HTMLElement>(`.row .cell.${column}`) ?? [])];
    if (!head) return null;
    const range = document.createRange();
    const need = (cell: HTMLElement, content: Node) => {
      range.selectNodeContents(content);
      const { paddingRight } = getComputedStyle(cell);
      return range.getBoundingClientRect().right - cell.getBoundingClientRect().left + parseFloat(paddingRight) + FIT_ROOM;
    };
    const widths = [need(head, head.querySelector("button") ?? head), ...cells.map((c) => need(c, c))];
    return Math.ceil(Math.max(...widths));
  }

  function fit(columns: readonly Column[]) {
    const fitted: Partial<ColumnWidths> = {};
    for (const c of columns) {
      const w = fitWidth(c);
      if (w !== null) fitted[c] = Math.max(60, Math.min(innerWidth, w));
    }
    setWidths(other, fitted);
  }

  /** As in Explorer: which columns to show, and sizing them to fit. */
  function onHeaderMenu(e: MouseEvent, column: Column | null) {
    e.preventDefault();
    e.stopPropagation();
    if (analysis) {
      const { trendColumn, analysisModified } = layout.peek();
      openAt(e.clientX, e.clientY, [
        { label: t("modified"), checked: analysisModified, run: () => setLayout({ analysisModified: !analysisModified }) },
        { label: t("trendColumn"), checked: trendColumn, run: () => setLayout({ trendColumn: !trendColumn }) },
      ]);
      return;
    }
    if (!table) return;
    const { hiddenColumns: hidden, tagColumn } = layout.peek();
    const toggle = (c: Column): Item => {
      if (c === "tags") {
        return { label: t("tags"), checked: tagColumn, run: () => setLayout({ tagColumn: !tagColumn }) };
      }
      const shown = !hidden.includes(c);
      return {
        label: t(c), checked: shown, disabled: c === "name",
        run: () => setLayout({ hiddenColumns: shown ? [...hidden, c] : hidden.filter((x) => x !== c) }),
      };
    };
    const choices = COLUMNS.filter((c) => (c !== "location" || (tab.query && !server)) && (c !== "git" || tab.git)).map(toggle);
    openAt(e.clientX, e.clientY, [
      ...(column ? [{ label: t("fitColumn"), icon: "fit" as const, run: () => fit([column]) }] : []),
      { label: t("fitColumns"), icon: "fit", run: () => fit(shownColumns) },
      ...choices.map((item, i) => ({ ...item, line: i === 0 })),
    ]);
  }

  const allSelected = total > 0 && tab.selected.size === total;

  /** Sizes a column of this pane only. */
  const columnEdge = (column: Column) => (
    <Splitter
      size={column} onFit={table ? () => fit([column]) : undefined}
      value={widths[column]} onResize={(w) => setWidths(other, { [column]: w })}
    />
  );

  /**
   * In an analysis the name takes what the other columns leave, so a line
   * between columns follows the pointer, pushing the columns on the side it
   * moves toward, down to their least, the name last on the left.
   */
  const analysisEdge = (line: number) => (
    <ColumnLine value={widths[analysisOrder[line]]} onMove={(from, by) => {
      const least = [ANALYSIS_NAME, ...analysisOrder.map((c) => ANALYSIS_MIN[c])];
      const to = moveLine(from, least, line, by);
      setWidths(other, Object.fromEntries(analysisOrder.map((c, i) => [c, Math.round(to[i + 1])])));
    }} />
  );

  /** The share sorts as the size does, since every share is of the same whole. The change does not sort. */
  function analysisHeader(column: AnalysisColumn, i: number) {
    if (column === "size" || column === "modified") {
      return header(column, i < analysisOrder.length - 1 ? analysisEdge(i + 1) : null);
    }
    const sorts = column === "share";
    const moved = moving?.column === column;
    return (
      <div
        key={column}
        class={`cell ${column}${moved ? " moving" : ""}`}
        style={{ transform: moved ? `translateX(${moving.by}px)` : "" }}
        role="columnheader"
        aria-sort={sorts && tab.sort === "size" ? (tab.desc ? "descending" : "ascending") : "none"}
      >
        <button
          onMouseDown={(e) => onHeaderDown(e, column)}
          onClick={() => {
            if (!headerDragged.current && sorts) void setSort(tab.id, "size");
            headerDragged.current = false;
          }}
        >
          {sorts && tab.sort === "size" && <Glyph name={tab.desc ? "down" : "ascending"} />}
          <span class="text">{t(sorts ? "shareColumn" : "trendColumn")}</span>
        </button>
        {i < analysisOrder.length - 1 && analysisEdge(i + 1)}
      </div>
    );
  }

  function header(column: Column, edge: ComponentChildren = columnEdge(column)) {
    const on = tab.sort === column;
    const moved = moving?.column === column;
    return (
      <div
        key={column}
        class={`cell ${column}${moved ? " moving" : ""}`}
        style={{ transform: moved ? `translateX(${moving.by}px)` : "" }}
        role="columnheader"
        aria-sort={on ? (tab.desc ? "descending" : "ascending") : "none"}
        onContextMenu={(e) => onHeaderMenu(e, column)}
      >
        {column === "name" && checkboxes && !analysis && (
          <span
            class={`checkbox all${allSelected ? " on" : ""}`} role="checkbox" aria-checked={allSelected}
            aria-label={t("selectAll")} title={t("selectAll")}
            onMouseDown={(e) => e.stopPropagation()}
            onClick={() => (allSelected ? clearSelection(tab.id) : selectAll(tab.id))}
          >
            {allSelected && <Glyph name="check" />}
          </span>
        )}
        <button
          onMouseDown={(e) => onHeaderDown(e, column)}
          onClick={() => {
            // The click that ends a drag.
            if (!headerDragged.current && column !== "tags" && column !== "status" && column !== "git") void setSort(tab.id, column);
            headerDragged.current = false;
          }}
        >
          {on && <Glyph name={tab.desc ? "down" : "ascending"} />}
          <span class="text">{t(column)}</span>
        </button>
        {edge}
      </div>
    );
  }

  const edit = renaming.value?.tab === tab.id ? renaming.value : null;
  const cut = clipboard.value?.mode === "move" ? clipboard.value.paths : [];
  const rows = [];
  // Where each item is drawn along the list, by its path, to see where it was when the list is drawn again.
  const animating = animates();
  const spots = new Map<PathKey, Spot>();
  for (let i = first; i < last; i++) {
    const row = rowAt(i);
    const selected = tab.selected.has(i);
    const size = row ? sizeCell(row.size) : "";
    const modified = row ? dateTime(row.modified) : "";
    const known = row && "bytes" in row.size ? row.size.bytes : null;
    const share = known === null || !whole ? null : Math.min(1, known / whole);
    const slot = row && slots.get(row.name);
    // Without an analysis every folder is uncomputed. Explorer leaves those
    // cells empty, so only screen readers and the tooltip say it.
    const quiet = scan === null && row?.size.state === "uncomputed";
    const spot = down
      ? { top: (i % perLine) * cell.height, left: Math.floor(i / perLine) * cell.width }
      : (({ at: top, column }) => ({ top, left: column * cell.width }))(placeOf(lines, i));
    if (row && animating) spots.set(row.path, { ...spot, index: i });
    const place = {
      top: px(spot.top), height: px(cell.height),
      ...(grid ? { left: px(spot.left), width: px(cell.width) } : {}),
    };
    const git = row && tab.git ? gitMark(tab.git, row.name, row.folder) : null;
    const versus = row ? markOf(compared, row.name) : null;
    const tip = server ? row?.path : row && [
      row.name, `${t("type")}: ${typeName(row)}`, `${t("modified")}: ${modified}`,
      ...(quiet ? [] : [`${t("size")}: ${size}`]), ...(row.cloud ? [`${t("status")}: ${t(`cloud_${row.cloud}`)}`] : []),
      ...(git ? [`${t("git")}: ${gitLabel(git)}`] : []), ...(versus ? [`${t("compareFolders")}: ${t(`compare_${versus}`)}`] : []),
      ...(row.note ? [row.note] : []),
      ...(row.memo ? [`${t("memo")}: ${row.memo}`] : []),
    ].join("\n");
    const cells: Record<Column, ComponentChildren> = {
      name: (
        <span key="name" class="cell name" role="gridcell" title={tooltips ? tip : undefined}>
          {row && (thumbnails ? <RowThumb row={row} size={shape.icon} /> : <FileIcon icon={rowIcon(row)} size={shape.icon} />)}
          {row && edit?.row.path === row.path ? (
            <NameEditor
              key={edit.text} text={edit.text} whole={row.folder || edit.hidden !== ""} done={endRename} next={renameNext}
            />
          ) : (
            <span class="text">{row ? splitName(row)[0] : "…"}</span>
          )}
          {table && row?.note && <span class="note">{row.note}</span>}
          {cloudMark && row?.cloud && <CloudState cloud={row.cloud} />}
          {gitInName && git && git.state !== "ignored" && <GitMark {...git} />}
          {versus && <CompareBadge mark={versus} />}
          {tagDots && <TagDots names={row?.tags} />}
          <MemoMark memo={row?.memo} />
        </span>
      ),
      status: <span key="status" class="cell status" role="gridcell">{row?.cloud && <CloudState cloud={row.cloud} named />}</span>,
      git: <span key="git" class="cell git" role="gridcell">{git && <GitMark {...git} named />}</span>,
      tags: <span key="tags" class="cell tags" role="gridcell"><TagNames names={row?.tags} /></span>,
      location: (
        <span key="location" class="cell location" role="gridcell" title={row?.location ?? ""}>{row?.location}</span>
      ),
      modified: <span key="modified" class="cell modified" role="gridcell" title={tooltips ? modified : undefined}>{modified}</span>,
      type: <span key="type" class="cell type" role="gridcell">{row && typeName(row)}</span>,
      created: <span key="created" class="cell created" role="gridcell">{row && dateTime(row.created)}</span>,
      size: (
        <span key="size" class={`cell size ${row?.size.state ?? ""}`} role="gridcell" title={size}>
          <span class={quiet ? "sr-only" : ""}>{size}</span>
        </span>
      ),
    };
    const shareCell = (
      <span key="share" class={`cell share${slot ? ` s${slot}` : ""}`} role="gridcell">
        {share !== null && (
          <>
            <span class="bar" aria-hidden="true"><i style={{ width: `${share * 100}%` }} /></span>
            <span class="pct">{percent(share)}</span>
          </>
        )}
      </span>
    );
    const change = row?.folder ? recent?.get(row.name.toLowerCase()) : undefined;
    // A week without change is left blank, like Explorer's empty cells.
    const week = change?.week || null;
    const trendCell = recent && (
      <span
        key="trend" class={`cell trend${week === null ? "" : week > 0 ? " up" : week < 0 ? " down" : ""}`} role="gridcell"
        title={week === null ? undefined : t("weekChange", signedBytes(week))}
      >
        {change && <Spark sizes={change.sizes} days={change.days} />}
        {change && <span class="delta">{week !== null && signedBytes(week)}</span>}
      </span>
    );
    rows.push(
      <div
        key={i}
        id={rowId(i)}
        data-row={i}
        role="row"
        aria-rowindex={i + 2}
        aria-selected={selected}
        data-join={(selected && joinsOf(lines, i, !!down, tab.selected)) || undefined}
        data-name={row?.name}
        data-size={row?.size.state}
        data-bytes={known ?? undefined}
        class={`row${selected ? " selected" : ""}${i === tab.cursor ? " cursor" : ""}${
          i === tab.contains ? " contains" : ""
        }${versus ? ` compare-${versus}` : ""}${row && cut.includes(row.path) ? " cut" : ""}${git?.state === "ignored" ? " ignored" : ""}${colorSpecial && row?.mark ? ` ${row.mark}` : ""}`}
        style={place}
        {...(!server && row?.folder ? dropOn(row.path, row.name) : {})}
        onDblClick={(e) => {
          clearTimeout(renameTimer.current);
          const target = e.target as HTMLElement;
          if (singleClick && target.closest(HANDLE)) return;
          if (row && !target.closest("input, .checkbox")) void openRow(tab.id, row, e);
        }}
        onMouseEnter={(e) => {
          clearTimeout(hoverTimer.current);
          if (!singleClick || e.buttons || e.ctrlKey || e.shiftKey) return;
          hoverTimer.current = window.setTimeout(() => {
            if (!held.peek() && !renaming.peek() && getTab(tab.id)?.listing === listing) select(tab.id, i, "one");
          }, HOVER_DELAY);
        }}
        onMouseLeave={() => clearTimeout(hoverTimer.current)}
        onContextMenu={(e) => {
          e.stopPropagation();
          if (row && !(e.target instanceof HTMLInputElement)) openMenu(e, tab.id, row);
        }}
        onAuxClick={(e) => {
          if (e.button !== 1) return;
          e.preventDefault();
          if (row?.folder) void (server ? openNetwork(tab.id, row.path, "tab") : newTab(row.path));
        }}
      >
        {checkboxes && <span class="checkbox" aria-hidden="true">{selected && <Glyph name="check" />}</span>}
        {analysis
          ? [cells.name, ...analysisOrder.map((c) => (c === "share" ? shareCell : c === "trend" ? trendCell : cells[c]))]
          : shownColumns.map((c) => cells[c])}
      </div>,
    );
  }

  // When the same folder is listed again, as after a change or in another
  // order, its items slide from where they were to where they are, new ones
  // pop in and those taken away fly off. When the view changes, the icons
  // grow or shrink into their new places. What was drawn is read now, before
  // it is drawn over.
  const rowsFor = pagesOf.get(pages);
  const here = `${tab.path}\n${tab.query}`;
  const look = `${view}:${tab.iconSize}:${compact}:${analysis}`;
  const was = drawn.current;
  const sameFolder = animating && was.here === here && rowsFor !== undefined && was.spots.size > 0;
  // Results that keep coming, or sizes that keep growing, would only jostle.
  const relisted = sameFolder && was.rowsFor !== rowsFor && !tab.search?.running && !(analysis && tab.scan?.status === "running");
  const viewChanged = sameFolder && was.look !== look;
  const changed = performance.now() - lastChange.at < CHANGE_FRESH;
  const drawnRow = (index: number) => document.getElementById(rowId(index));
  // The rows of what was taken away are copied while they are still drawn,
  // which may be a moment before the new rows come.
  if (animating && changed && was.here === here && rowsShown.current && rowsFor !== was.rowsFor && lastChange.removed.size) {
    taken.current = new Map([...was.spots].flatMap(([path, at]) => {
      const copy = lastChange.removed.has(path) ? leavingFrom(drawnRow(at.index)) : null;
      return copy ? [[path, copy] as const] : [];
    }));
  }
  const leaving = relisted ? [...taken.current].flatMap(([path, copy]) => (spots.has(path) ? [] : [copy])) : [];
  const iconsWere: IconSpots | null = viewChanged
    ? new Map([...was.spots].flatMap(([path, at]) => {
      const rect = iconIn(drawnRow(at.index))?.getBoundingClientRect();
      return rect ? [[path, rect] as const] : [];
    }))
    : null;
  useLayoutEffect(() => {
    const el = box.current!;
    const scrolled = { x: el.scrollLeft, y: el.scrollTop };
    if (relisted && !viewChanged) {
      let n = 0;
      let arrived = 0;
      for (const [path, now] of spots) {
        const row = drawnRow(now.index);
        if (!row || ++n > MAX_MOVING) break;
        const old = was.spots.get(path);
        if (old) slide(row, old.left - was.scrolled.x - (now.left - scrolled.x), old.top - was.scrolled.y - (now.top - scrolled.y));
        else if (changed && lastChange.added.has(path)) arrive(row, arrived++ * 40);
        else enter(row, Math.min(n, 20) * 8);
      }
      depart(leaving, lastChange.trash ? document.getElementById("trash") : null);
    }
    if (iconsWere) {
      morph(iconsWere, [...spots].flatMap(([path, at]) => {
        const row = drawnRow(at.index);
        return row ? [{ path, row }] : [];
      }));
    }
    if (relisted || was.here !== here) taken.current = new Map();
    rowsShown.current = rowsFor !== undefined;
    // Rows still to come leave what was drawn as it was.
    if (rowsFor !== undefined || was.here !== here) drawn.current = { here, rowsFor, look, spots, scrolled };
  });

  return (
    <section
      class={`list ${shape.look}${recent ? " trended" : ""}${down ? " columns" : ""}${grid ? " grid" : ""}${checkboxes ? " checkable" : ""}${
        singleClick ? " single" : ""
      }`}
      style={{
        "--columns": analysis
          ? [`minmax(${ANALYSIS_NAME}px, 1fr)`, ...analysisOrder.map((c) => `${widths[c]}px`)].join(" ")
          : shownColumns.map((c) => `${widths[c]}px`).join(" "),
        ...(table ? { "--table": px(tableWidth), "--scrolled": px(scroll.x), "--gutter": px(gutter) } : {}),
      }}
      aria-label={tab.place ? tabTitle(tab) : ""}
    >
      <div class="head" role="row" onContextMenu={(e) => onHeaderMenu(e, null)}>
        {analysis ? (
          <>
            {header("name", analysisEdge(0))}
            {analysisOrder.map(analysisHeader)}
          </>
        ) : (
          shownColumns.map((c) => header(c))
        )}
        {moving && <div class="column-mark" style={{ left: px(moving.mark) }} />}
      </div>
      <div
        id={own ? "list" : undefined}
        ref={box}
        class="rows"
        role="grid"
        tabIndex={0}
        aria-multiselectable="true"
        aria-rowcount={total + 1}
        aria-activedescendant={total > 0 ? rowId(tab.cursor) : undefined}
        {...(tab.place && inFolder(tab) && !tab.error ? dropOn(tab.path, placeName(tab.place)) : {})}
        onScroll={(e) => setScroll({ x: e.currentTarget.scrollLeft, y: e.currentTarget.scrollTop })}
        onWheel={onWheel}
        onKeyDown={onKeyDown}
        onMouseDown={onMouseDown}
        onContextMenu={(e) => openMenu(e, tab.id, null)}
      >
        {tab.error ? (
          <p class="empty" role="alert">
            {errorText(tab.error.code)}
            <small>{tab.error.detail}</small>
            {server && <button class="standard" onClick={() => void reload(tab.id)}>{t("tryAgain")}</button>}
          </p>
        ) : total === 0 && isRecent(tab.query) && !tab.search?.running && !tab.loading ? (
          <div class="empty" role="status">
            <p>{t("noRecent")}</p>
            <small>{t(WINDOWS ? "noRecentHelp" : "noRecentHelpApp")}</small>
            {WINDOWS && (
              <button id="recent-settings" class="standard" onClick={() => void api.openRecentSettings().catch(fail)}>
                {t("openRecentSettings")}
              </button>
            )}
          </div>
        ) : total === 0 && tab.query && !server && !tab.search?.running && !tab.loading ? (
          <EmptySearch tab={tab} />
        ) : total === 0 ? (
          <p class={tab.loading && !tab.search?.running ? "empty wait" : "empty"}>
            {t(tab.search?.running ? "searching" : tab.loading ? "loading" : server ? "noShares" : "emptyFolder")}
          </p>
        ) : (
          <div class="space" style={down ? { width: px(lines.extent) } : { height: px(lines.extent) }}>
            {grouping && heads.map((k) => {
              const run = lines.runs[k];
              const group = tab.groups[k];
              const label = group ? groupLabel(grouping, group) : "";
              return (
                <div
                  key={`g${k}`} class="group-head" data-group={k} aria-hidden="true"
                  style={{ top: px(run.top - lines.header), height: px(lines.header) }}
                  title={t("selectGroup", label)}
                >
                  <span class="group-name">{label}</span>
                  <span class="count">{run.count.toLocaleString()}</span>
                  <span class="rule" />
                </div>
              );
            })}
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
      {analysis && panes.value && <Splitter size="files" />}
    </section>
  );
}

const CLOUD_GLYPHS = { online: "cloud", local: "onDevice", pinned: "keepOnDevice" } as const;

/** As Explorer's "Status" column: in the cloud only, on this device, or always kept on it. */
function CloudState({ cloud, named = false }: { cloud: Cloud; named?: boolean }) {
  const label = t(`cloud_${cloud}`);
  return (
    <span class={`cloud ${cloud}`} title={label}>
      <Glyph name={CLOUD_GLYPHS[cloud]} />
      <span class={named ? "text" : "sr-only"}>{label}</span>
    </span>
  );
}

const gitLabel = ({ state, below }: Mark) =>
  below ? t(state === "conflict" ? "gitInsideConflict" : "gitInside", below.toLocaleString()) : t(`git_${state}`);

/** As VS Code marks items: a letter, or a dot for a folder with changes further down, in the color of the state. */
function GitMark({ state, below, named = false }: Mark & { named?: boolean }) {
  const label = gitLabel({ state, below });
  return (
    <span class={`git-mark ${state}`} title={label}>
      <span class="letter" aria-hidden="true">{below ? "•" : GIT_LETTERS[state]}</span>
      <span class={named ? "text" : "sr-only"}>{label}</span>
    </span>
  );
}

/** The line at the right of its column, moved by `by` pixels from the widths of all the columns in its heading. */
function ColumnLine({ value, onMove }: { value: number; onMove: (from: number[], by: number) => void }) {
  const drag = useRef<{ x: number; widths: number[] } | null>(null);
  // CSS may be limiting the saved widths, so always start from the real ones.
  const widths = (el: HTMLElement) =>
    [...el.parentElement!.parentElement!.querySelectorAll<HTMLElement>(":scope > .cell")].map((c) => c.getBoundingClientRect().width);
  return (
    <div
      class="splitter"
      role="separator"
      aria-orientation="vertical"
      aria-label={t("resize")}
      aria-valuenow={value}
      tabIndex={0}
      onPointerDown={(e) => {
        if (e.button !== 0) return;
        e.preventDefault();
        e.currentTarget.setPointerCapture(e.pointerId);
        drag.current = { x: e.clientX, widths: widths(e.currentTarget) };
      }}
      onPointerMove={(e) => drag.current && onMove(drag.current.widths, e.clientX - drag.current.x)}
      onLostPointerCapture={() => (drag.current = null)}
      onKeyDown={(e) => {
        if ((e.key !== "ArrowLeft" && e.key !== "ArrowRight") || e.altKey || e.ctrlKey) return;
        e.preventDefault();
        e.stopPropagation();
        onMove(widths(e.currentTarget), e.key === "ArrowLeft" ? -10 : 10);
      }}
    />
  );
}
