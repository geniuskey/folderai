import type { JSX, RefObject } from "preact";
import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import { api } from "../api";
import type { ArchiveContents, PathKey, Report, Row } from "../api";
import { dragFiles, follow } from "../drag";
import { bytes, dateTime, number, sizeCell, splitName } from "../format";
import { errorText, t } from "../i18n";
import { buildTree, choose, everything, extOf, moveTo, NOTHING, onScreen, topmost, visibleLines } from "../previewList";
import type { Node, Selection } from "../previewList";
import { asError, dialog, fail, foldersChanged, newTab, openRow, settings, toClipboard, track } from "../store";
import type { Item } from "./commands";
import { dropOn, FileIcon, Glyph, rowIcon } from "./Icon";
import { openAt } from "./Menu";

const LINE = 24;
const PAGE = 100;
/** Pages kept on each side of those in view, so that scrolling back finds them. */
const KEEP_PAGES = 2;

/** Draws only the rows that are on screen. */
function useWindow(total: number) {
  const box = useRef<HTMLDivElement>(null);
  const [view, setView] = useState({ scroll: 0, height: 480 });
  useEffect(() => {
    const el = box.current;
    if (!el) return;
    const seen = new ResizeObserver(() => setView({ scroll: el.scrollTop, height: el.clientHeight }));
    seen.observe(el);
    return () => seen.disconnect();
  }, []);
  const reveal = (i: number) => {
    const el = box.current;
    if (!el || i < 0) return;
    if (i * LINE < el.scrollTop) el.scrollTop = i * LINE;
    else if ((i + 1) * LINE > el.scrollTop + el.clientHeight) el.scrollTop = (i + 1) * LINE - el.clientHeight;
  };
  const onScroll = (e: Event) => {
    const el = e.currentTarget as HTMLDivElement;
    setView({ scroll: el.scrollTop, height: el.clientHeight });
  };
  return { box, onScroll, reveal, ...onScreen(view.scroll, view.height, LINE, total) };
}

/**
 * Like the file list: pressing a selected item may start dragging all of
 * them, so the selection only changes on release.
 */
function press(e: MouseEvent, s: Selection, index: number, select: (s: Selection) => void, drag: () => void) {
  if ((e.button !== 0 && e.button !== 2) || (e.target as HTMLElement).closest(".pl-twist")) return;
  const left = e.button === 0;
  const toggle = e.ctrlKey || e.metaKey;
  let onRelease = () => {};
  if (left && e.shiftKey) select(choose(s, index, "range"));
  else if (!s.selected.has(index)) select(choose(s, index, left && toggle ? "toggle" : "one"));
  else if (left) onRelease = () => select(choose(s, index, toggle ? "toggle" : "one"));
  follow(e, {
    drag() {
      drag();
      return false;
    },
    end: (dragged) => !dragged && onRelease(),
  });
}

/** Arrow keys, Home and End. `true` if the key was one of them. */
function moveKey(e: KeyboardEvent, s: Selection, total: number, select: (s: Selection) => void, page: number) {
  const to: Record<string, number> = {
    ArrowDown: s.cursor + 1, ArrowUp: Math.max(0, s.cursor - 1), Home: 0, End: total - 1,
    PageDown: s.cursor + page, PageUp: s.cursor - page,
  };
  if (!(e.key in to)) return false;
  select(moveTo(s, to[e.key], total, e.shiftKey));
  return true;
}

function List({ label, total, box, onScroll, onKeyDown, drop, children }: {
  label: string;
  total: number;
  box: RefObject<HTMLDivElement | null>;
  onScroll: (e: Event) => void;
  onKeyDown: (e: KeyboardEvent) => void;
  drop?: ReturnType<typeof dropOn>;
  children: JSX.Element[];
}) {
  return (
    <div
      ref={box} class="pl-rows" role="listbox" aria-label={label} aria-multiselectable="true" tabIndex={0}
      onScroll={onScroll} onKeyDown={onKeyDown} {...drop}
    >
      <div class="pl-space" style={{ height: `${total * LINE}px` }}>{children}</div>
    </div>
  );
}

// ---- Folders

/** The items directly in a folder, which can be opened, copied and dragged like those in the file list. */
export function FolderList({ folder, tab }: { folder: Row; tab: number }) {
  const [opened, setOpened] = useState<{ listing: number; total: number } | "cloud" | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [rows, setRows] = useState<ReadonlyMap<number, Row>>(new Map());
  const [sel, setSel] = useState<Selection>(NOTHING);
  const latest = useRef(sel);
  const asked = useRef(new Set<number>());
  const near = useRef({ from: 0, to: 0 });
  const changed = foldersChanged.value;
  const s = settings.value;
  const shown = `${s?.showHidden}|${s?.showSystem}`;

  useEffect(() => {
    let dropped = false;
    let listing: number | null = null;
    setOpened(null);
    setError(null);
    setRows(new Map());
    select(NOTHING);
    asked.current = new Set();
    api.previewFolder(folder.path).then(
      (found) => {
        if (dropped) {
          if (found) void api.listClose(found.listing);
          return;
        }
        listing = found?.listing ?? null;
        setOpened(found ?? "cloud");
      },
      (e) => !dropped && setError(errorText(asError(e).code)),
    );
    return () => {
      dropped = true;
      if (listing !== null) void api.listClose(listing);
    };
  }, [folder.path, changed, shown]);

  const listing = opened && opened !== "cloud" ? opened.listing : null;
  const total = opened && opened !== "cloud" ? opened.total : 0;
  const { box, onScroll, reveal, start, end } = useWindow(total);

  useEffect(() => {
    if (listing === null) return;
    const first = Math.floor(start / PAGE) * PAGE;
    near.current = { from: first - KEEP_PAGES * PAGE, to: (Math.ceil(end / PAGE) + KEEP_PAGES) * PAGE };
    const kept = (at: number) => at >= near.current.from && at < near.current.to;
    for (const at of asked.current) if (!kept(at)) asked.current.delete(at);
    for (let at = first; at < end; at += PAGE) {
      if (asked.current.has(at)) continue;
      asked.current.add(at);
      api.listPage(listing, at, PAGE, null).then(
        (page) =>
          setRows((before) => {
            const next = new Map([...before].filter(([i]) => kept(i)));
            for (const row of page) next.set(row.index, row);
            return next;
          }),
        () => asked.current.delete(at),
      );
    }
  }, [listing, start, end]);

  function select(next: Selection) {
    latest.current = next;
    setSel(next);
    reveal(next.cursor);
  }
  const paths = () =>
    listing === null ? Promise.resolve([]) : api.listPaths(listing, [...latest.current.selected].sort((a, b) => a - b));
  const toClip = (mode: "copy" | "move") => void paths().then((p) => toClipboard(tab, mode, p), fail);
  const open = (i: number) => {
    const row = rows.get(i);
    if (row) void openRow(tab, row);
  };

  function onKeyDown(e: KeyboardEvent) {
    const ctrl = e.ctrlKey || e.metaKey;
    const key = e.key.length === 1 ? e.key.toLowerCase() : e.key;
    if (moveKey(e, latest.current, total, select, Math.floor((box.current?.clientHeight ?? 0) / LINE))) {
      // Handled.
    } else if (key === "Enter") open(latest.current.cursor);
    else if (ctrl && key === "a") select(everything(total));
    else if (ctrl && key === "c") toClip("copy");
    else if (ctrl && key === "x") toClip("move");
    else if (key === "Escape" && latest.current.selected.size) select(NOTHING);
    else return;
    e.preventDefault();
    e.stopPropagation();
  }

  function menu(e: MouseEvent, i: number) {
    e.preventDefault();
    e.stopPropagation();
    const row = rows.get(i);
    if (!row) return;
    const one = latest.current.selected.size <= 1;
    const items: Item[] = [{ label: t("open"), icon: "open", main: true, run: () => open(i), disabled: !one }];
    if (row.folder && one) items.push({ label: t("openNewTab"), icon: "newTab", run: () => newTab(row.path) });
    items.push(
      { label: t("cut"), icon: "cut", keys: "Ctrl+X", run: () => toClip("move"), line: true },
      { label: t("copy"), icon: "copy", keys: "Ctrl+C", run: () => toClip("copy") },
    );
    openAt(e.clientX, e.clientY, items, undefined, e.currentTarget as HTMLElement);
  }

  if (error) return <p class="preview-empty muted">{error}</p>;
  if (opened === "cloud") return <p class="preview-empty muted">{t("previewCloud")}</p>;
  if (!opened) return <p class="preview-empty muted">{t("loading")}</p>;
  if (!total) return <p class="preview-empty muted">{t("emptyFolder")}</p>;

  const lines: JSX.Element[] = [];
  for (let i = start; i < end; i++) {
    const row = rows.get(i);
    const selected = sel.selected.has(i);
    lines.push(
      <div
        key={i} role="option" aria-selected={selected} data-name={row?.name}
        class={`pl-row${selected ? " selected" : ""}${i === sel.cursor ? " cursor" : ""}`}
        style={{ top: `${i * LINE}px` }}
        {...(row?.folder ? dropOn(row.path, row.name) : {})}
        onMouseDown={(e) => {
          box.current?.focus();
          press(e, latest.current, i, select, () => void dragFiles(paths()));
        }}
        onDblClick={() => open(i)}
        onContextMenu={(e) => menu(e, i)}
      >
        {row && (
          <>
            <span class="pl-name">
              <FileIcon icon={rowIcon(row)} />
              <span class="text" title={row.name}>{splitName(row)[0]}</span>
            </span>
            <span class="pl-size">{row.folder ? "" : sizeCell(row.size)}</span>
            <span class="pl-date">{dateTime(row.modified)}</span>
          </>
        )}
      </div>,
    );
  }
  return (
    <div class="preview-list">
      <List
        label={t("previewContents", folder.name)} total={total} box={box} onScroll={onScroll} onKeyDown={onKeyDown}
        drop={dropOn(folder.path, folder.name)}
      >
        {lines}
      </List>
      <footer class="pl-status muted">
        {t("itemCount", number(total))}
        {sel.selected.size > 0 && ` · ${t("selectedCount", number(sel.selected.size))}`}
      </footer>
    </div>
  );
}

// ---- Archives

/** Extracts entries to a private folder, to be handed on like any other files. */
async function stage(archive: PathKey, picks: string[]): Promise<{ paths: PathKey[]; report: Report | null }> {
  if (!picks.length) return { paths: [], report: null };
  const job = await api.agentStart();
  const report = await track(job, "extract", () => api.archiveStage(job, archive, picks));
  return { paths: report.cancelled ? [] : report.created, report };
}

function explain(report: Report | null) {
  if (report?.failures.length) dialog.value = { type: "report", report };
}

type Picked = { keys: ReadonlySet<string>; anchor: string | null; cursor: string | null };

/** What is in a ZIP, 7z or RAR file. Picked entries come out when dragged, or copied and pasted. */
export function ArchiveList({ file, tab }: { file: Row; tab: number }) {
  const [contents, setContents] = useState<ArchiveContents | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [open, setOpen] = useState<ReadonlySet<string>>(new Set());
  const [picked, setPicked] = useState<Picked>({ keys: new Set(), anchor: null, cursor: null });

  useEffect(() => {
    let dropped = false;
    api.archiveList(file.path).then(
      (found) => {
        if (dropped) return;
        setContents(found);
        // A single folder at the top is opened, as there is nothing else to see.
        const tops = new Set(found.entries.map((e) => e.path.split("/")[0]));
        if (tops.size === 1 && found.entries.length > 1) setOpen(new Set(tops));
      },
      (e) => !dropped && setError(errorText(asError(e).code)),
    );
    return () => {
      dropped = true;
    };
  }, [file.path]);

  const tree = useMemo(() => (contents ? buildTree(contents.entries) : []), [contents]);
  const lines = useMemo(() => visibleLines(tree, open), [tree, open]);
  const at = useMemo(() => new Map(lines.map((l, i) => [l.node.key, i])), [lines]);
  const { box, onScroll, reveal, start, end } = useWindow(lines.length);
  const position = (key: string | null) => (key === null ? -1 : (at.get(key) ?? -1));
  const sel: Selection = {
    selected: new Set([...picked.keys].map(position).filter((i) => i >= 0)),
    anchor: position(picked.anchor),
    cursor: position(picked.cursor),
  };
  const latest = useRef(sel);
  latest.current = sel;

  function select(next: Selection) {
    latest.current = next;
    const key = (i: number) => lines[i]?.node.key ?? null;
    setPicked({ keys: new Set([...next.selected].map((i) => lines[i].node.key)), anchor: key(next.anchor), cursor: key(next.cursor) });
    reveal(next.cursor);
  }
  const nodes = () => [...latest.current.selected].sort((a, b) => a - b).map((i) => lines[i].node);
  const picks = () => topmost(nodes().flatMap((n) => (n.path ? [n.path] : [])));
  const toggle = (node: Node) => {
    const next = new Set(open);
    if (!next.delete(node.key)) next.add(node.key);
    setOpen(next);
  };

  const copy = () =>
    void stage(file.path, picks()).then(async ({ paths, report }) => {
      explain(report);
      if (paths.length) await toClipboard(tab, "copy", paths);
    }, fail);
  const drag = () => {
    const staged = stage(file.path, picks());
    void dragFiles(staged.then((s) => s.paths)).then(() => staged.then((s) => explain(s.report)), fail);
  };
  const run = (node: Node) => {
    if (node.dir) return toggle(node);
    if (!node.path) return;
    void stage(file.path, [node.path]).then(async ({ paths: [path], report }) => {
      explain(report);
      if (path !== undefined) await api.openFile(path);
    }).catch(fail);
  };

  function onKeyDown(e: KeyboardEvent) {
    const ctrl = e.ctrlKey || e.metaKey;
    const key = e.key.length === 1 ? e.key.toLowerCase() : e.key;
    const s = latest.current;
    const node = lines[s.cursor]?.node;
    if (moveKey(e, s, lines.length, select, Math.floor((box.current?.clientHeight ?? 0) / LINE))) {
      // Handled.
    } else if (key === "Enter" && node) run(node);
    else if (key === "ArrowRight" && node?.dir && !open.has(node.key)) toggle(node);
    else if (key === "ArrowLeft" && node?.dir && open.has(node.key)) toggle(node);
    else if (ctrl && key === "a") select(everything(lines.length));
    else if (ctrl && key === "c") copy();
    else if (key === "Escape" && s.selected.size) select(NOTHING);
    else return;
    e.preventDefault();
    e.stopPropagation();
  }

  function menu(e: MouseEvent, node: Node) {
    e.preventDefault();
    e.stopPropagation();
    const one = latest.current.selected.size <= 1;
    const items: Item[] = [
      { label: t("open"), icon: "open", main: true, run: () => run(node), disabled: !one || !node.path },
      { label: t("copy"), icon: "copy", keys: "Ctrl+C", run: copy, line: true, disabled: !picks().length },
    ];
    openAt(e.clientX, e.clientY, items, undefined, e.currentTarget as HTMLElement);
  }

  if (error) return <p class="preview-empty muted">{error}</p>;
  if (!contents) return <p class="preview-empty muted">{t("loading")}</p>;
  if (!lines.length) return <p class="preview-empty muted">{t("emptyFolder")}</p>;

  const rows: JSX.Element[] = [];
  for (let i = start; i < end; i++) {
    const { node, depth } = lines[i];
    const selected = sel.selected.has(i);
    const why = node.problem ? t(`problem_${node.problem}`) : node.encrypted ? t("err_encrypted") : "";
    rows.push(
      <div
        key={node.key} role="option" aria-selected={selected} aria-expanded={node.dir ? open.has(node.key) : undefined}
        data-name={node.name}
        class={`pl-row${selected ? " selected" : ""}${i === sel.cursor ? " cursor" : ""}${why ? " problem" : ""}`}
        style={{ top: `${i * LINE}px` }}
        onMouseDown={(e) => {
          box.current?.focus();
          press(e, latest.current, i, select, drag);
        }}
        onDblClick={(e) => !(e.target as HTMLElement).closest(".pl-twist") && run(node)}
        onContextMenu={(e) => menu(e, node)}
      >
        <span class="pl-name" style={{ paddingLeft: `${depth * 14}px` }}>
          <span class="pl-twist" onClick={() => node.dir && toggle(node)}>
            {node.dir && node.children.length > 0 && <Glyph name={open.has(node.key) ? "down" : "right"} />}
          </span>
          <FileIcon icon={node.dir ? { kind: "folder" } : { kind: "file", value: extOf(node.name) }} />
          <span class="text" title={why ? `${node.name}\n${why}` : node.name}>{node.name}</span>
          {node.encrypted && !node.dir && <span class="pl-badge">{t("archiveLocked")}</span>}
        </span>
        <span class="pl-size" title={`${t("archivePacked")}: ${bytes(node.packed)}`}>{bytes(node.size)}</span>
        <span class="pl-date">{dateTime(node.modified)}</span>
      </div>,
    );
  }
  return (
    <div class="preview-list">
      <div class="pl-summary">
        <span>{t("archiveCounts", number(contents.files), number(contents.folders))}</span>
        <span class="muted">{t("archiveSizes", bytes(contents.size), bytes(contents.packed))}</span>
        {contents.truncated && <span class="note">{t("archiveTruncated", number(contents.entries.length))}</span>}
        {contents.encrypted > 0 && <span class="note">{t("archiveEncrypted", number(contents.encrypted))}</span>}
        {contents.problems > 0 && <span class="note">{t("archiveProblems", number(contents.problems))}</span>}
      </div>
      <List label={t("previewContents", file.name)} total={lines.length} box={box} onScroll={onScroll} onKeyDown={onKeyDown}>
        {rows}
      </List>
      <footer class="pl-status muted">
        {sel.selected.size > 0 ? t("selectedCount", number(sel.selected.size)) : t("archiveHint")}
      </footer>
    </div>
  );
}
