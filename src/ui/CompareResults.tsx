import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import { api, type ComparedFile, type CompareItem, type CompareResults, type CompareRows, type CompareState, type ResultItem } from "../api";
import {
  askSync, changeRoots, isArchive, lineUp, parentPath, refreshResults, setMirror, shownScope, trashCompared, type Lined, type LinedFilter,
} from "../folderCompare";
import { bytes, dateTime, number } from "../format";
import { errorText, t } from "../i18n";
import { WINDOWS } from "../os";
import { activeId, asError, busy, comparing, copyPath, dialog, fail, job, notify, openComparison, openLocation, selectTab, track, type ComparisonTab } from "../store";
import { Glyph, type GlyphName } from "./Icon";
import { openAt } from "./Menu";
import type { Item } from "./commands";

const FILTERS: [LinedFilter, GlyphName, "compareShowAll" | "compareShowDiffs" | "compareShowSame" | "compareShowOrphans"][] = [
  ["all", "list", "compareShowAll"], ["differences", "compact", "compareShowDiffs"],
  ["same", "check", "compareShowSame"], ["orphans", "splitView", "compareShowOrphans"],
];
/** How each side of a pair reads, as Beyond Compare colours it. */
const TONE: Record<CompareState, [string, string]> = {
  leftOnly: ["orphan", "none"], rightOnly: ["none", "orphan"], leftNewer: ["newer", "older"], rightNewer: ["older", "newer"],
  same: ["same", "same"], differs: ["differs", "differs"], inside: ["differs", "differs"], skipped: ["skipped", "skipped"],
  pending: ["pending", "pending"],
};
const CENTER: Record<CompareState, string> = {
  leftOnly: "◀", rightOnly: "▶", leftNewer: "◀", rightNewer: "▶", same: "=", differs: "≠", inside: "≠", skipped: "–", pending: "?",
};
const NONE: ReadonlyMap<number, CompareRows> = new Map();
/** The height of a row, which the list needs to draw only those in view. */
const ROW = 24;
/** A difference to step to: not a folder that only holds some, nor what is still to be read. */
const differs = (state: CompareState) => state !== "same" && state !== "inside" && state !== "pending";

const splitName = (name: string) => {
  const dot = name.lastIndexOf(".");
  return { name, ext: dot > 0 ? name.slice(dot + 1).toLowerCase() : "" };
};
const baseName = (item: Shown) => item.name.split(WINDOWS ? "\\" : "/").at(-1)!;
const asFile = (item: { modified: number | null; size: number | null }, path: string, name: string): ComparedFile =>
  ({ path, modified: item.modified, ...splitName(name), bytes: item.size ?? undefined });

/** A row of the list, of the folders lined up or of what a search found. */
type Line = {
  key: string; depth: number; state: CompareState; folder: boolean; open?: boolean; at: [number, number];
  items: [Shown | null, Shown | null]; lined?: Lined;
};
type Shown = { name: string; folder: boolean; size: number | null; modified: number | null; path: string; online: boolean };
type Found = CompareResults & { of: number };

const shownOf = (item: CompareItem | null, path: string | null): Shown | null => item && path ? { ...item, path } : null;
const fromResult = (item: ResultItem | null): Shown | null => item && {
  name: item.relative, folder: item.kind === "dir", size: item.kind === "file" ? item.size : null,
  modified: item.modified, path: item.path, online: item.online,
};
const isPair = (line: Line) => line.items.every(item => item && !item.folder && !item.online);
/** Two files picked that are each only on their side, as one renamed: left and right, to compare all the same. */
const strays = (lines: Line[]): [Shown, Shown] | null => {
  const [left, right] = [lines.find(l => l.state === "leftOnly")?.items[0], lines.find(l => l.state === "rightOnly")?.items[1]];
  return lines.length === 2 && left && right && !left.folder && !right.folder && !left.online && !right.online ? [left, right] : null;
};

function Cell({ item, tone, line, toggle, menu }: {
  item: Shown | null; tone: string; line: Line; toggle: () => void; menu: (e: MouseEvent) => void;
}) {
  if (!item) return <div class="fr-side fr-none" onContextMenu={menu} />;
  return <div class={`fr-side ${tone}`} onContextMenu={menu}>
    <span class="fr-name" style={{ paddingInlineStart: line.depth * 18 + 4 + "px" }}>
      {line.open !== undefined && line.lined?.entry.sub != null
        ? <button class="fr-twist" tabIndex={-1} aria-hidden="true" onClick={e => { e.stopPropagation(); toggle(); }}>
          <Glyph name={line.open ? "down" : "right"} />
        </button>
        : <span class="fr-twist" />}
      <Glyph name={item.folder ? "folder" : "textFile"} />
      <span class="text" title={item.name}>{item.name}</span>
    </span>
    <span class="fr-size" title={item.size === null ? undefined : bytes(item.size)}>{item.size === null ? "" : number(item.size)}</span>
    <span class="fr-date">{dateTime(item.modified)}</span>
  </div>;
}

/** Both roots, each a path to edit: Enter compares what they name now, Escape puts it back. */
function Roots({ roots, disabled, info }: { roots: readonly [string, string]; disabled: boolean; info: preact.ComponentChildren[] }) {
  const up = (i: number) => {
    const next = [...roots];
    next[i] = parentPath(roots[i]);
    if (next[i] !== roots[i]) void changeRoots(next[0], next[1]);
  };
  const [typed, setTyped] = useState<[string, string]>([...roots]);
  useEffect(() => setTyped([...roots]), [roots[0], roots[1]]);
  const changed = typed[0] !== roots[0] || typed[1] !== roots[1];
  return <form class="compare-heads fr-heads" onSubmit={e => {
    e.preventDefault();
    if (changed) void changeRoots(typed[0].trim(), typed[1].trim());
  }}>
    {typed.map((text, i) => <div key={i}>
      <label class="compare-path" title={text}>
        <Glyph name={isArchive(text) ? "archive" : "folder"} />
        <input class="path" value={text} spellcheck={false} aria-label={t(i ? "compareRightRoot" : "compareLeftRoot")} disabled={disabled}
          onInput={e => { const next = [...typed] as [string, string]; next[i] = e.currentTarget.value; setTyped(next); }}
          onKeyDown={e => { if (e.key === "Escape" && changed) { e.stopPropagation(); setTyped([...roots]); } }} />
        {typed[i] !== roots[i] && <button class="icon primary" type="submit" title={t("compareApplyRoots")} aria-label={t("compareApplyRoots")}>
          <Glyph name="check" />
        </button>}
        <button class="icon" type="button" disabled={disabled} title={t("compareUp")} aria-label={t("compareUp")} onClick={() => up(i)}>
          <Glyph name="up" />
        </button>
      </label>
      <div class="compare-info">{info[i]}</div>
    </div>)}
  </form>;
}

type Props = { tab: ComparisonTab };
/**
 * Both folders lined up as one list, after Beyond Compare: each item beside the
 * one of the same name, a gap where a side has none, folders that open in place,
 * and a sync of everything or only of the rows picked. The rows are there as
 * soon as names, sizes and times are read, and change as the contents are.
 */
export function FolderResults({ tab }: Props) {
  const { id, roots } = tab.folders!;
  const now = comparing.value;
  const [filter, setFilter] = useState<LinedFilter>(now?.differencesOnly ? "differences" : "all");
  // Rows of the comparison they were listed for, never of another.
  const [listed, setListed] = useState<{ of: number; rows: ReadonlyMap<number, CompareRows> }>({ of: id, rows: NONE });
  const rows = listed.of === id ? listed.rows : NONE;
  const shownId = useRef(id);
  shownId.current = id;
  const [open, setOpen] = useState<ReadonlySet<string>>(new Set());
  const [picked, setPicked] = useState<ReadonlySet<string>>(new Set());
  const [cursor, setCursor] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [found, setFound] = useState<Found>();
  const [error, setError] = useState("");
  const [view, setView] = useState({ top: 0, height: 600 });
  const list = useRef<HTMLDivElement>(null);
  const idle = !busy.value && !job.value;
  const options = now?.options;
  const reading = now?.job != null;
  const revision = now?.id === id ? now.revision : undefined;

  // A new comparison, after a sync or with other options, keeps what was open and picked.
  useEffect(() => setError(""), [id]);
  const [names, setNames] = useState(options?.names ?? "");
  useEffect(() => setNames(options?.names ?? ""), [options?.names]);
  const applyNames = (text: string) => {
    if (text.trim() !== (options?.names ?? "")) void refreshResults({ names: text.trim() });
  };
  const lined = useMemo(() => lineUp(rows, open, filter), [rows, open, filter]);
  useEffect(() => {
    if (!lined.missing.length) return;
    let live = true;
    void Promise.all(lined.missing.map(folder => api.compareRows(id, folder).then(r => [folder, r] as const))).then(got => {
      if (!live) return;
      setListed(old => {
        const next = new Map(old.of === id ? old.rows : NONE);
        for (const [folder, r] of got) if (r) next.set(folder, r);
        return { of: id, rows: next };
      });
    }, e => { if (live) setError(errorText(asError(e).code)); });
    return () => { live = false; };
  }, [id, lined.missing.join()]);

  // As the contents are read, the folders whose states changed are listed again.
  const seen = useRef({ of: id, revision: revision ?? 0 });
  if (seen.current.of !== id) seen.current = { of: id, revision: revision ?? 0 };
  const loaded = useRef(rows);
  loaded.current = rows;
  useEffect(() => {
    if (revision === undefined || revision === seen.current.revision) return;
    let live = true;
    void api.compareStatus(id, seen.current.revision).then(async status => {
      const changed = status.changed.filter(folder => loaded.current.has(folder));
      const got = await Promise.all(changed.map(folder => api.compareRows(id, folder).then(r => [folder, r] as const)));
      if (!live) return;
      seen.current = { of: id, revision: status.revision };
      if (got.length) setListed(old => {
        if (old.of !== id) return old;
        const next = new Map(old.rows);
        for (const [folder, r] of got) if (r) next.set(folder, r);
        return { of: id, rows: next };
      });
    }).catch(() => {});
    return () => { live = false; };
  }, [id, revision]);

  const asked = { state: filter === "same" ? "same" as const : null, differences: filter === "differences", orphans: filter === "orphans", query };
  useEffect(() => {
    if (!query) return setFound(undefined);
    let live = true;
    const timer = setTimeout(() => void api.compareResults(id, { ...asked, offset: 0 })
      .then(data => { if (live) setFound({ ...data, of: id }); }, e => { if (live) setError(errorText(asError(e).code)); }), 140);
    return () => { live = false; clearTimeout(timer); };
  }, [id, query, filter, reading]);

  // After the same folders are compared again, the list before stays until the new one is all there.
  const complete = rows.has(0) && !lined.missing.length;
  const settled = useRef<number | null>(null);
  if (complete) settled.current = id;
  const ready = settled.current === id;
  const fresh: Line[] = useMemo(() => found
    ? found.rows.map(row => ({
      key: row.key, depth: 0, state: row.state, at: row.at,
      folder: row.sides.some(s => s?.kind === "dir"), items: row.sides.map(fromResult) as Line["items"],
    }))
    : lined.lines.map(l => ({
      key: l.key, depth: l.depth, state: l.entry.state, at: l.entry.at, folder: l.entry.sub !== null || l.entry.items.some(i => i?.folder),
      open: l.open, lined: l, items: l.entry.items.map((item, i) => shownOf(item, l.paths[i])) as Line["items"],
    })), [found, lined]);
  const kept = useRef<{ roots: string; lines: Line[] } | undefined>(undefined);
  const where = roots.join("\n");
  if (ready) kept.current = { roots: where, lines: fresh };
  const lines = ready || kept.current?.roots !== where ? fresh : kept.current.lines;

  const indexOf = useMemo(() => new Map(lines.map((line, i) => [line.key, i])), [lines]);
  const at = cursor === null ? -1 : indexOf.get(cursor) ?? -1;
  const chosen = useMemo(() => lines.filter(line => picked.has(line.key)), [lines, picked]);
  const differing = useMemo(() => lines.flatMap((line, i) => (differs(line.state) ? [i] : [])), [lines]);
  const rank = useMemo(() => new Map(differing.map((i, n) => [i, n])), [differing]);
  // "Differences" hides only what a sync leaves alone, so only the other filters narrow it.
  const narrowed = filter === "same" || filter === "orphans" || !!query || !!found;

  useLayoutEffect(() => {
    const box = list.current;
    if (!box) return;
    const measure = () => setView(old => (old.height === box.clientHeight ? old : { ...old, height: box.clientHeight }));
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(box);
    return () => observer.disconnect();
  }, []);
  const first = Math.max(0, Math.floor(view.top / ROW) - 8);
  const last = Math.min(lines.length, Math.ceil((view.top + view.height) / ROW) + 8);

  // A search lists two hundred at a time: the next come once the list is scrolled to its end.
  const more = !!found && found.of === id && found.rows.length < found.total && last >= lines.length;
  useEffect(() => {
    if (!more || !found) return;
    let live = true;
    void api.compareResults(id, { ...asked, offset: found.rows.length }).then(page => {
      if (live && page.rows.length) setFound(old => (old === found ? { ...found, rows: [...found.rows, ...page.rows] } : old));
    }, () => {});
    return () => { live = false; };
  }, [more, found]);

  const toggle = (line: Line) => {
    if (line.lined?.entry.sub == null) return;
    const next = new Set(open);
    if (!next.delete(line.key)) next.add(line.key);
    setOpen(next);
  };
  const range = (from: number, to: number) => new Set(lines.slice(Math.min(from, to), Math.max(from, to) + 1).map(l => l.key));
  const go = (i: number, add = false) => {
    const to = Math.max(0, Math.min(lines.length - 1, i));
    const line = lines[to];
    if (!line) return;
    setCursor(line.key);
    setPicked(add && at >= 0 ? range(at, to) : new Set([line.key]));
    const box = list.current;
    if (!box) return;
    if (to * ROW < box.scrollTop) box.scrollTop = to * ROW;
    else if ((to + 1) * ROW > box.scrollTop + box.clientHeight) box.scrollTop = (to + 1) * ROW - box.clientHeight;
  };
  const step = (by: 1 | -1) => {
    const next = by > 0 ? differing.find(i => i > at) : differing.findLast(i => i < at);
    if (next !== undefined) go(next);
  };
  const expand = async () => {
    const loaded = new Map(rows);
    const opened: string[] = [];
    const walk = async (folder: number, prefix: string): Promise<void> => {
      let listed = loaded.get(folder);
      if (!listed) {
        listed = (await api.compareRows(id, folder)) ?? undefined;
        if (!listed) return;
        loaded.set(folder, listed);
      }
      await Promise.all(listed.entries.filter(e => e.state === "inside" && e.sub !== null).map(e => {
        const key = prefix + e.key;
        opened.push(key);
        return walk(e.sub!, key + "/");
      }));
    };
    try {
      await walk(0, "");
      if (shownId.current !== id) return;
      setListed(old => ({ of: id, rows: new Map([...loaded, ...(old.of === id ? old.rows : NONE)]) }));
      setOpen(old => new Set([...old, ...opened]));
    } catch (e) {
      if (shownId.current === id) setError(errorText(asError(e).code));
    }
  };
  /** A file in an archive is extracted to a private folder first, to be read like any other. */
  const local = async (item: Shown, side: number): Promise<ComparedFile | null> => {
    const archive = now?.archives?.[side];
    if (!archive) return asFile(item, item.path, baseName(item));
    const entry = item.path.slice(archive.length).replace(/^[\\/]+/, "").replace(/\\/g, "/");
    const staging = await api.agentStart();
    const report = await track(staging, "extract", () => api.archiveStage(staging, archive, [entry]));
    const path = report.cancelled ? undefined : report.created[0];
    if (!path && report.failures.length) dialog.value = { type: "report", report };
    return path ? asFile(item, path, baseName(item)) : null;
  };
  const openPair = (pair: [Shown, Shown]) =>
    void Promise.all(pair.map((item, i) => local(item, i))).then(([a, b]) => a && b && openComparison([a, b]), fail);
  const activate = (line: Line) => {
    if (line.lined?.entry.sub != null) return toggle(line);
    if (isPair(line)) return openPair(line.items as [Shown, Shown]);
    // A file only on one side has nothing to compare with: it opens as it would from its folder.
    const [only, side] = line.items[0] ? [line.items[0], 0] : [line.items[1], 1];
    if (only && !only.folder && !only.online && !now?.archives?.[side] && line.items.filter(Boolean).length === 1) {
      void api.openFile(only.path).catch(fail);
    }
  };
  const click = (e: MouseEvent, line: Line) => {
    setCursor(line.key);
    if (e.ctrlKey || e.metaKey) {
      const next = new Set(picked);
      if (!next.delete(line.key)) next.add(line.key);
      setPicked(next);
    } else if (e.shiftKey && at >= 0) setPicked(range(at, indexOf.get(line.key)!));
    else setPicked(new Set([line.key]));
  };
  const onKey = (e: KeyboardEvent) => {
    const line = lines[at];
    const page = Math.max(1, Math.floor(view.height / ROW) - 1);
    const keys: Record<string, (() => void) | undefined> = {
      ArrowDown: () => (e.altKey ? step(1) : go(at + 1, e.shiftKey)),
      ArrowUp: () => (e.altKey ? step(-1) : go(at - 1, e.shiftKey)),
      PageDown: () => go(at + page, e.shiftKey),
      PageUp: () => go(Math.max(0, at - page), e.shiftKey),
      Home: () => go(0, e.shiftKey),
      End: () => go(lines.length - 1, e.shiftKey),
      ArrowRight: () => line && !line.open && toggle(line),
      ArrowLeft: () => {
        if (line?.open) return toggle(line);
        const parent = line ? line.key.lastIndexOf("/") : -1;
        if (parent > 0) go(indexOf.get(line!.key.slice(0, parent)) ?? at);
      },
      Enter: () => line && activate(line),
      F7: () => step(e.shiftKey ? -1 : 1),
      a: (e.ctrlKey || e.metaKey) ? () => setPicked(new Set(lines.map(l => l.key))) : undefined,
    };
    const run = keys[e.key];
    if (!run || e.target !== list.current) return;
    e.preventDefault();
    run();
  };

  /** What is shown, or of it the rows `of`: a picked folder takes only what the filters show below it. */
  const scope = (of: Line[]) => {
    if (!narrowed) return of.length ? of.map(line => line.at) : null;
    const load = (folder: number) => Promise.resolve(rows.get(folder) ?? api.compareRows(id, folder));
    return () => shownScope(load, filter, query, of.length ? new Set(of.map(line => line.key)) : null);
  };
  const packed = !!now?.archives?.some(Boolean);
  const sync = (direction: "toRight" | "toLeft" | "both", glyph: GlyphName) => {
    const short = chosen.length ? `syncPicked_${direction}` as const : narrowed ? `syncShown_${direction}` as const : null;
    return <button class="compare-tool" disabled={!ready || !idle || packed}
      title={packed ? t("compareArchiveReadOnly") : t(short ?? `sync${direction === "both" ? "Both" : direction === "toRight" ? "ToRight" : "ToLeft"}`)}
      onClick={() => void askSync(direction, scope(chosen), id)}><Glyph name={glyph} /><span>{t(short ?? `syncShort_${direction}`)}</span></button>;
  };
  /** What can be done with a row, or with those picked if it is one of them, from the side that was clicked. */
  const rowMenu = (e: MouseEvent, line: Line, side: 0 | 1) => {
    e.preventDefault();
    const of = picked.has(line.key) ? chosen : [line];
    if (!picked.has(line.key)) setPicked(new Set([line.key]));
    setCursor(line.key);
    const item = line.items[side];
    const here = of.flatMap(l => (l.items[side] ? [l.items[side].path] : []));
    const pair = strays(of);
    const can = ready && idle && !packed;
    const items: Item[] = [];
    if (line.lined?.entry.sub != null) items.push({ label: t(line.open ? "compareCollapse" : "compareExpand"), main: true, run: () => toggle(line) });
    else if (isPair(line)) items.push({ label: t("compareContents"), icon: "compare", main: true, run: () => activate(line) });
    if (pair) items.push({ label: t("compareSelected"), icon: "compare", run: () => openPair(pair) });
    if (item && !now?.archives?.[side]) {
      if (!item.folder) items.push({ label: t("open"), run: () => void api.openFile(item.path).catch(fail) });
      items.push({ label: t("openLocation"), icon: "folder", run: () => {
        selectTab(activeId.peek());
        void openLocation(activeId.peek(), item.path).catch(fail);
      } });
      items.push({ label: t("copyPath"), icon: "copy", run: () => void copyPath({ display: item.path }) });
    }
    items.push(
      { label: t("syncToRight"), icon: "forward", line: true, disabled: !can, run: () => void askSync("toRight", scope(of), id) },
      { label: t("syncToLeft"), icon: "back", disabled: !can, run: () => void askSync("toLeft", scope(of), id) },
    );
    if (here.length) items.push({ label: t(side ? "compareTrashRight" : "compareTrashLeft", number(here.length)), icon: "trash", disabled: !can,
      run: () => void trashCompared(here) });
    const name = (line.items[0] ?? line.items[1])!;
    const pattern = "-" + baseName(name) + (name.folder ? "/" : "");
    // A name with a space or a separator of patterns cannot be written as one.
    if (!/[\s;,]/.test(pattern)) items.push({ label: t("compareExclude", baseName(name)), line: true, disabled: !idle,
      run: () => applyNames(`${options?.names ?? ""} ${pattern}`) });
    openAt(e.clientX, e.clientY, items);
  };
  const report = async () => {
    try {
      const out = [[t("compareFilter"), t("name"), t("size"), t("modified"), t("size"), t("modified")].join("\t")];
      for (let offset = 0; ;) {
        const page = await api.compareResults(id, { state: null, differences: true, orphans: false, query: "", offset });
        for (const row of page.rows) {
          const cells = row.sides.flatMap(s => (s ? [s.kind === "file" ? String(s.size) : "", dateTime(s.modified)] : ["", ""]));
          out.push([t(`compareState_${row.state}`), (row.sides[0] ?? row.sides[1])!.relative, ...cells].join("\t"));
        }
        offset += page.rows.length;
        if (!page.rows.length || offset >= page.total) break;
      }
      await navigator.clipboard.writeText([roots.join("\t"), ...out].join("\n") + "\n");
      notify(t("viewCopied"));
    } catch (e) {
      fail(e);
    }
  };
  const s = now?.summary;
  const counts: [string, number, string][] = s ? [
    [t("compare_differs"), s.differs, "differs"], [t("compareLeftNewer"), s.leftNewer, "newer"], [t("compareRightNewer"), s.rightNewer, "newer"],
    [t("compareLeftOnly"), s.leftOnly, "orphan"], [t("compareRightOnly"), s.rightOnly, "orphan"], [t("compare_same"), s.same, "same"],
    [t("compare_skipped"), s.skipped, "skipped"], [t("compare_pending"), s.pending, "pending"],
  ] : [];
  const position = rank.get(at);
  const status = reading && s?.pending ? t("compareReading", number(s.pending)) : reading ? t("comparing")
    : !ready && !lines.length ? t("loading") : !differing.length ? t(s?.pending ? "compareUnread" : "compareNoDifferences", number(s?.pending ?? 0))
    : t("comparePosition", position !== undefined ? number(position + 1) : "–", number(differing.length));
  const menu = (e: MouseEvent, items: Item[]) => {
    const box = (e.currentTarget as HTMLElement).getBoundingClientRect();
    openAt(box.left, box.bottom + 2, items, undefined, e.currentTarget as HTMLElement);
  };
  const ruleItems = (): Item[] => [
    { label: t("compareByContent"), checked: options?.by === "content", disabled: !idle, run: () => void refreshResults({ by: "content" }) },
    { label: t("compareByTime"), checked: options?.by === "time", disabled: !idle, run: () => void refreshResults({ by: "time" }) },
    { label: t("compareText"), checked: !!options?.text, disabled: !idle || options?.by !== "content" || packed, line: true,
      run: () => void refreshResults({ text: !options?.text }) },
    { label: t("compareIgnoreHour"), checked: !!options?.ignoreHour, disabled: !idle,
      run: () => void refreshResults({ ignoreHour: !options?.ignoreHour }) },
  ];
  const ruled = options?.by === "time" || !!options?.ignoreHour || !!options?.text;
  const sides = useMemo(() => [0, 1].map(i => {
    const files = (chosen.length ? chosen : lines).flatMap(line => (line.items[i] && !line.items[i].folder ? [line.items[i]] : []));
    return { files: files.length, size: files.reduce((sum, x) => sum + (x.size ?? 0), 0) };
  }), [lines, chosen]);
  const side = (i: 0 | 1) => {
    const orphans = s ? (i ? s.rightOnly : s.leftOnly) : 0;
    const newer = s ? (i ? s.rightNewer : s.leftNewer) : 0;
    return <>
      <span>{t(chosen.length ? "compareSidePicked" : "compareSideShown", number(sides[i].files), bytes(sides[i].size))}</span>
      {newer > 0 && <span class="newer">{t(i ? "compareRightNewer" : "compareLeftNewer")} {number(newer)}</span>}
      {orphans > 0 && <span>{t(i ? "compareRightOnly" : "compareLeftOnly")} {number(orphans)}</span>}
    </>;
  };

  return <>
    <div class="compare-toolbar" role="toolbar" aria-label={t("compareFolders")}>
      <button class="compare-tool" disabled={!differing.length} title={`${t("comparePrevDiff")} (Shift+F7)`} onClick={() => step(-1)}>
        <Glyph name="up" /><span>{t("viewPrev")}</span>
      </button>
      <button class="compare-tool" disabled={!differing.length} title={`${t("compareNextDiff")} (F7)`} onClick={() => step(1)}>
        <Glyph name="down" /><span>{t("viewNext")}</span>
      </button>
      <strong class="compare-status" role="status">{status}</strong>
      <span class="compare-sep" />
      <div class="segmented" role="group" aria-label={t("compareShowLines")}>
        {FILTERS.map(([f, glyph, label]) => <button key={f} class="compare-tool" aria-pressed={filter === f} onClick={() => setFilter(f)}>
          <Glyph name={glyph} /><span>{t(label)}</span>
        </button>)}
      </div>
      <span class="compare-sep" />
      <button class="compare-tool" aria-pressed={ruled} aria-haspopup="menu" onClick={e => menu(e, ruleItems())}>
        <Glyph name="settings" /><span>{t("compareRules")} ▾</span>
      </button>
      <button class="compare-tool" disabled={!ready || !!found} onClick={() => void expand()} title={t("compareExpandHelp")}>
        <Glyph name="add" /><span>{t("compareExpand")}</span>
      </button>
      <button class="compare-tool" disabled={!open.size || !!found} onClick={() => setOpen(new Set())}>
        <Glyph name="minimize" /><span>{t("compareCollapse")}</span>
      </button>
      <span class="compare-sep" />
      {sync("toRight", "forward")}
      {sync("toLeft", "back")}
      {sync("both", "compare")}
      <label class="check" title={t("syncMirrorHelp")}>
        <input type="checkbox" checked={now?.mirror ?? false} onChange={e => setMirror(e.currentTarget.checked)} />
        {t("syncMirror")}
      </label>
      <span class="grow" />
      <div class="fr-finds">
        <input type="search" class="fr-search" aria-label={t("compareSearch")} placeholder={t("compareSearch")} value={query}
          onInput={e => setQuery(e.currentTarget.value)} />
        <form onSubmit={e => { e.preventDefault(); applyNames(names); }}>
          <input class={names.trim() === (options?.names ?? "") ? "fr-search" : "fr-search unapplied"} aria-label={t("compareNameFilter")}
            placeholder={t("compareNameFilterHint")} title={t("compareNameFilterHelp")} value={names} spellcheck={false} disabled={!idle}
            onInput={e => setNames(e.currentTarget.value)} onChange={e => applyNames(e.currentTarget.value)}
            onKeyDown={e => { if (e.key === "Escape" && names !== (options?.names ?? "")) { e.stopPropagation(); setNames(options?.names ?? ""); } }} />
        </form>
      </div>
      <button class="compare-tool" disabled={!ready || !differing.length} onClick={() => void report()}>
        <Glyph name="copy" /><span>{t("compareReportList")}</span>
      </button>
      <button class="compare-tool" disabled={!idle} onClick={() => void changeRoots(roots[1], roots[0])}>
        <Glyph name="invert" /><span>{t("compareSwapShort")}</span>
      </button>
      {reading
        ? <button class="compare-tool" onClick={() => void api.jobCancel(now.job!)}><Glyph name="stop" /><span>{t("compareStop")}</span></button>
        // What a stop left unread is read; otherwise every file is read again.
        : <button class="compare-tool" title={t("compareAgain")} disabled={!idle} onClick={() => void refreshResults(undefined, !s?.pending)}>
          <Glyph name="refresh" /><span>{t("compareAgainShort")}</span>
        </button>}
    </div>
    <Roots roots={roots} disabled={!idle} info={[side(0), side(1)]} />
    <div class="fr-work">
    <div class="fr-columns" aria-hidden="true">
      {[0, 1].map(i => <div key={i}><span>{t("name")}</span><span>{t("size")}</span><span>{t("modified")}</span></div>)}
    </div>
    <div ref={list} class="fr-list" role="tree" tabIndex={0} aria-multiselectable="true" onKeyDown={onKey}
      onScroll={e => { const top = e.currentTarget.scrollTop; setView(old => (old.top === top ? old : { ...old, top })); }}
      aria-activedescendant={at >= first && at < last ? `fr-${at}` : undefined}>
      {now && now.id === null && reading ? <p role="status">{t("comparing")}</p>
        : now && now.id === null ? <p role="status">{t("compareStopped")}</p>
        : error ? <p role="alert">{error}</p>
        : !lines.length && (!ready || (query && !found)) ? <p role="status">{t("loading")}</p>
        : !lines.length ? <p role="status">{t(filter === "differences" ? "compareNoDifferences" : "noResults")}</p>
        : <div class="fr-rows" style={{ height: lines.length * ROW + "px" }}>
          <div style={{ transform: `translateY(${first * ROW}px)` }}>
            {lines.slice(first, last).map((line, n) => {
              const i = first + n;
              const tone = TONE[line.state];
              return <div key={line.key} id={`fr-${i}`} class={`fr-row ${line.state}`} role="treeitem"
                aria-selected={picked.has(line.key)} aria-level={line.depth + 1} aria-posinset={i + 1} aria-setsize={lines.length}
                aria-expanded={line.lined?.entry.sub != null ? line.open : undefined}
                data-cursor={i === at ? "" : undefined} title={isPair(line) ? t("compareOpenPair") : undefined}
                onMouseDown={e => { if (e.shiftKey) e.preventDefault(); }}
                onClick={e => click(e, line)} onDblClick={() => activate(line)}>
                <Cell item={line.items[0]} tone={tone[0]} line={line} toggle={() => toggle(line)} menu={e => rowMenu(e, line, 0)} />
                <span class={`fr-center ${line.state}`} title={t(`compareState_${line.state}`)}
                  onContextMenu={e => rowMenu(e, line, line.items[0] ? 0 : 1)}>{CENTER[line.state]}</span>
                <Cell item={line.items[1]} tone={tone[1]} line={line} toggle={() => toggle(line)} menu={e => rowMenu(e, line, 1)} />
              </div>;
            })}
          </div>
        </div>}
    </div>
    </div>
    <div class="compare-statusbar" role="status">
      {counts.filter(([, n]) => n > 0).map(([label, n, tone]) => <span key={label} class={tone}>{label} {number(n)}</span>)}
      {found && found.total > found.rows.length && <span>{number(found.rows.length)} / {number(found.total)}</span>}
      {now?.took !== undefined && now.id !== null && !reading && <span>{t("compareTook", (now.took / 1000).toFixed(2))}</span>}
    </div>
  </>;
}
