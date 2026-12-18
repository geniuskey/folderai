import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import { api, type ComparedFile, type CompareItem, type CompareResults, type CompareRows, type CompareState, type ResultItem } from "../api";
import {
  askSync, changeRoots, entryName, isArchive, lineUp, nameFilter, parentPath, refreshResults, setMirror, shownScope, type Lined, type LinedFilter,
} from "../folderCompare";
import { bytes, dateTime, number } from "../format";
import { errorText, t } from "../i18n";
import { WINDOWS } from "../os";
import { asError, busy, comparing, dialog, fail, job, openComparison, track, type ComparisonTab } from "../store";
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
};
const CENTER: Record<CompareState, string> = {
  leftOnly: "◀", rightOnly: "▶", leftNewer: "◀", rightNewer: "▶", same: "=", differs: "≠", inside: "≠", skipped: "–",
};
const ORPHANS = new Set<CompareState>(["leftOnly", "rightOnly"]);
const NONE: ReadonlyMap<number, CompareRows> = new Map();

const splitName = (name: string) => {
  const dot = name.lastIndexOf(".");
  return { name, ext: dot > 0 ? name.slice(dot + 1).toLowerCase() : "" };
};
const asFile = (item: { modified: number | null; size: number | null }, path: string, name: string): ComparedFile =>
  ({ path, modified: item.modified, ...splitName(name), bytes: item.size ?? undefined });

/** A row of the list, of the folders lined up or of what a search found. */
type Line = {
  key: string; depth: number; state: CompareState; folder: boolean; open?: boolean;
  items: [Shown | null, Shown | null]; lined?: Lined;
};
type Shown = { name: string; folder: boolean; size: number | null; modified: number | null; path: string; online: boolean };

const shownOf = (item: CompareItem | null, path: string | null): Shown | null => item && path ? { ...item, path } : null;
const fromResult = (item: ResultItem | null): Shown | null => item && {
  name: item.relative, folder: item.kind === "dir", size: item.kind === "file" ? item.size : null,
  modified: item.modified, path: item.path, online: item.online,
};
const isPair = (line: Line) => line.items.every(item => item && !item.folder && !item.online);
const relativeKey = (row: CompareResults["rows"][number]) => (row.sides[0] ?? row.sides[1])!.relative.toLowerCase().replace(/\\/g, "/");
/** A found item is shown if the name filter lets it and each folder it is in through. */
const passes = (row: CompareResults["rows"][number], pass: (name: string, folder: boolean) => boolean) => {
  const names = (row.sides[0] ?? row.sides[1])!.relative.split(/[\\/]/);
  const folder = row.sides.some(s => s?.kind === "dir");
  return names.every((name, i) => pass(name, i < names.length - 1 || folder));
};

function Cell({ item, tone, line, toggle }: { item: Shown | null; tone: string; line: Line; toggle: () => void }) {
  if (!item) return <div class="fr-side fr-none" />;
  return <div class={`fr-side ${tone}`}>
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
 * and a sync of everything or only of the rows picked.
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
  const [found, setFound] = useState<CompareResults>();
  const [error, setError] = useState("");
  const list = useRef<HTMLDivElement>(null);
  const idle = !busy.value && !job.value;

  // A new comparison, after a sync or with other options, keeps what was open and picked.
  useEffect(() => setError(""), [id]);
  const [names, setNames] = useState("");
  const pass = useMemo(() => nameFilter(names), [names]);
  const lined = useMemo(() => lineUp(rows, open, filter, pass), [rows, open, filter, pass]);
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

  useEffect(() => {
    if (!query) return setFound(undefined);
    let live = true;
    const timer = setTimeout(() => void api.compareResults(id, {
      state: filter === "same" ? "same" : null, differences: filter !== "all" && filter !== "same", query, offset: 0,
    }).then(data => { if (live) setFound(data); }, e => { if (live) setError(errorText(asError(e).code)); }), 140);
    return () => { live = false; clearTimeout(timer); };
  }, [id, query, filter]);

  const lines: Line[] = useMemo(() => found
    ? found.rows.filter(row => (filter !== "orphans" || ORPHANS.has(row.state)) && (!pass || passes(row, pass))).map(row => ({
      key: relativeKey(row), depth: 0, state: row.state,
      folder: row.sides.some(s => s?.kind === "dir"), items: row.sides.map(fromResult) as Line["items"],
    }))
    : lined.lines.map(l => ({
      key: l.key, depth: l.depth, state: l.entry.state, folder: l.entry.sub !== null || l.entry.items.some(i => i?.folder),
      open: l.open, lined: l, items: l.entry.items.map((item, i) => shownOf(item, l.paths[i])) as Line["items"],
    })), [found, lined, filter, pass]);

  const at = lines.findIndex(line => line.key === cursor);
  const chosen = lines.filter(line => picked.has(line.key));
  // "Differences" hides only what a sync leaves alone, so only the other filters narrow it.
  const narrowed = filter === "same" || filter === "orphans" || !!pass || !!query || !!found;
  const ready = rows.has(0);

  const toggle = (line: Line) => {
    if (line.lined?.entry.sub == null) return;
    const next = new Set(open);
    if (!next.delete(line.key)) next.add(line.key);
    setOpen(next);
  };
  const go = (i: number, add = false) => {
    const line = lines[Math.max(0, Math.min(lines.length - 1, i))];
    if (!line) return;
    setCursor(line.key);
    if (add && at >= 0) {
      const to = lines.indexOf(line);
      setPicked(new Set(lines.slice(Math.min(at, to), Math.max(at, to) + 1).map(l => l.key)));
    } else setPicked(new Set([line.key]));
    list.current?.querySelector(`[data-key="${CSS.escape(line.key)}"]`)?.scrollIntoView({ block: "nearest" });
  };
  const step = (by: 1 | -1) => {
    for (let i = at + by; i >= 0 && i < lines.length; i += by) {
      if (lines[i].state !== "same" && lines[i].state !== "inside") return go(i);
    }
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
        const key = prefix + entryName(e).toLowerCase();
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
  const activate = (line: Line) => {
    if (line.lined?.entry.sub != null) return toggle(line);
    if (!isPair(line)) return;
    const name = (item: Shown) => item.name.split(WINDOWS ? "\\" : "/").at(-1)!;
    void Promise.all((line.items as [Shown, Shown]).map((item, i) => local(item, i)))
      .then(([a, b]) => a && b && openComparison([a, b]), fail);
    /** A file in an archive is extracted to a private folder first, to be read like any other. */
    async function local(item: Shown, side: number): Promise<ComparedFile | null> {
      const archive = now?.archives?.[side];
      if (!archive) return asFile(item, item.path, name(item));
      const entry = item.path.slice(archive.length).replace(/^[\\/]+/, "").replace(/\\/g, "/");
      const staging = await api.agentStart();
      const report = await track(staging, "extract", () => api.archiveStage(staging, archive, [entry]));
      const path = report.cancelled ? undefined : report.created[0];
      if (!path && report.failures.length) dialog.value = { type: "report", report };
      return path ? asFile(item, path, name(item)) : null;
    }
  };
  const click = (e: MouseEvent, line: Line) => {
    setCursor(line.key);
    if (e.ctrlKey || e.metaKey) {
      const next = new Set(picked);
      if (!next.delete(line.key)) next.add(line.key);
      setPicked(next);
    } else if (e.shiftKey && at >= 0) {
      const to = lines.indexOf(line);
      setPicked(new Set(lines.slice(Math.min(at, to), Math.max(at, to) + 1).map(l => l.key)));
    } else setPicked(new Set([line.key]));
  };
  const onKey = (e: KeyboardEvent) => {
    const line = lines[at];
    const keys: Record<string, (() => void) | undefined> = {
      ArrowDown: () => (e.altKey ? step(1) : go(at + 1, e.shiftKey)),
      ArrowUp: () => (e.altKey ? step(-1) : go(at - 1, e.shiftKey)),
      Home: () => go(0),
      End: () => go(lines.length - 1),
      ArrowRight: () => line && !line.open && toggle(line),
      ArrowLeft: () => {
        if (line?.open) return toggle(line);
        const parent = line ? line.key.lastIndexOf("/") : -1;
        if (parent > 0) go(lines.findIndex(l => l.key === line!.key.slice(0, parent)));
      },
      Enter: () => line && activate(line),
      F7: () => step(e.shiftKey ? -1 : 1),
    };
    const run = keys[e.key];
    if (!run || e.target !== list.current) return;
    e.preventDefault();
    run();
  };

  /** What is shown, or of it what is picked: a picked folder takes only what the filters show below it. */
  const scope = () => {
    if (!narrowed) return chosen.length ? chosen.map(line => line.lined!.entry.at) : null;
    const load = (folder: number) => Promise.resolve(rows.get(folder) ?? api.compareRows(id, folder));
    return () => shownScope(load, filter, pass, query, chosen.length ? new Set(chosen.map(line => line.key)) : null);
  };
  const sync = (direction: "toRight" | "toLeft" | "both", glyph: GlyphName) => {
    const short = chosen.length ? `syncPicked_${direction}` as const : narrowed ? `syncShown_${direction}` as const : null;
    const packed = now?.archives?.some(Boolean);
    return <button class="compare-tool" disabled={!ready || !idle || packed}
      title={packed ? t("compareArchiveReadOnly") : t(short ?? `sync${direction === "both" ? "Both" : direction === "toRight" ? "ToRight" : "ToLeft"}`)}
      onClick={() => void askSync(direction, scope(), id, pass && names)}><Glyph name={glyph} /><span>{t(short ?? `syncShort_${direction}`)}</span></button>;
  };
  const s = now?.summary;
  const counts: [string, number, string][] = s ? [
    [t("compare_differs"), s.differs, "differs"], [t("compareLeftNewer"), s.leftNewer, "newer"], [t("compareRightNewer"), s.rightNewer, "newer"],
    [t("compareLeftOnly"), s.leftOnly, "orphan"], [t("compareRightOnly"), s.rightOnly, "orphan"], [t("compare_same"), s.same, "same"],
    [t("compare_skipped"), s.skipped, "skipped"],
  ] : [];
  const differing = lines.filter(line => line.state !== "same" && line.state !== "inside");
  const position = at >= 0 ? differing.indexOf(lines[at]) : -1;
  const status = now?.job != null ? t("comparing") : !ready ? t("loading") : !differing.length ? t("compareNoDifferences")
    : t("comparePosition", position >= 0 ? number(position + 1) : "–", number(differing.length));
  const menu = (e: MouseEvent, items: Item[]) => {
    const box = (e.currentTarget as HTMLElement).getBoundingClientRect();
    openAt(box.left, box.bottom + 2, items, undefined, e.currentTarget as HTMLElement);
  };
  const options = now?.options;
  const ruleItems = (): Item[] => [
    { label: t("compareByContent"), checked: options?.by === "content", disabled: !idle, run: () => void refreshResults({ by: "content" }) },
    { label: t("compareByTime"), checked: options?.by === "time", disabled: !idle, run: () => void refreshResults({ by: "time" }) },
    { label: t("compareIgnoreHour"), checked: !!options?.ignoreHour, disabled: !idle, line: true,
      run: () => void refreshResults({ ignoreHour: !options?.ignoreHour }) },
  ];
  const ruled = options?.by === "time" || !!options?.ignoreHour;
  const side = (i: 0 | 1) => {
    const shown = (chosen.length ? chosen : lines).map(line => line.items[i]).filter((x): x is Shown => !!x);
    const files = shown.filter(x => !x.folder);
    const size = files.reduce((sum, x) => sum + (x.size ?? 0), 0);
    const orphans = s ? (i ? s.rightOnly : s.leftOnly) : 0;
    const newer = s ? (i ? s.rightNewer : s.leftNewer) : 0;
    return <>
      <span>{t(chosen.length ? "compareSidePicked" : "compareSideShown", number(files.length), bytes(size))}</span>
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
        <input class="fr-search" aria-label={t("compareNameFilter")} placeholder={t("compareNameFilterHint")} title={t("compareNameFilterHelp")}
          value={names} spellcheck={false} onInput={e => setNames(e.currentTarget.value)} />
      </div>
      <button class="compare-tool" disabled={!idle} onClick={() => void changeRoots(roots[1], roots[0])}>
        <Glyph name="invert" /><span>{t("compareSwapShort")}</span>
      </button>
      {now?.job != null
        ? <button class="compare-tool" onClick={() => void api.jobCancel(now.job!)}><Glyph name="stop" /><span>{t("compareStop")}</span></button>
        : <button class="compare-tool" title={t("compareAgain")} disabled={!idle} onClick={() => void refreshResults()}>
          <Glyph name="refresh" /><span>{t("compareAgainShort")}</span>
        </button>}
    </div>
    <Roots roots={roots} disabled={!idle} info={[side(0), side(1)]} />
    <div class="fr-work">
    <div class="fr-columns" aria-hidden="true">
      {[0, 1].map(i => <div key={i}><span>{t("name")}</span><span>{t("size")}</span><span>{t("modified")}</span></div>)}
    </div>
    <div ref={list} class="fr-list" role="tree" tabIndex={0} aria-multiselectable="true" onKeyDown={onKey}
      aria-activedescendant={at >= 0 ? `fr-${at}` : undefined}>
      {now?.job != null ? <p role="status">{t("comparing")}</p>
        : now && now.id === null ? <p role="status">{t("compareStopped")}</p>
        : error ? <p role="alert">{error}</p>
        : !ready || (query && !found) ? <p role="status">{t("loading")}</p>
        : !lines.length ? <p role="status">{t(filter === "differences" ? "compareNoDifferences" : "noResults")}</p>
        : lines.map((line, i) => {
          const tone = TONE[line.state];
          return <div key={line.key} id={`fr-${i}`} data-key={line.key} class={`fr-row ${line.state}`} role="treeitem"
            aria-selected={picked.has(line.key)} aria-level={line.depth + 1}
            aria-expanded={line.lined?.entry.sub != null ? line.open : undefined}
            data-cursor={i === at ? "" : undefined} title={isPair(line) ? t("compareOpenPair") : undefined}
            onMouseDown={e => { if (e.shiftKey) e.preventDefault(); }}
            onClick={e => click(e, line)} onDblClick={() => activate(line)}>
            <Cell item={line.items[0]} tone={tone[0]} line={line} toggle={() => toggle(line)} />
            <span class={`fr-center ${line.state}`} title={t(`compareState_${line.state}`)}>{CENTER[line.state]}</span>
            <Cell item={line.items[1]} tone={tone[1]} line={line} toggle={() => toggle(line)} />
          </div>;
        })}
    </div>
    </div>
    <div class="compare-statusbar" role="status">
      {counts.filter(([, n]) => n > 0).map(([label, n, tone]) => <span key={label} class={tone}>{label} {number(n)}</span>)}
      {found && found.total > found.rows.length && <span>{number(found.rows.length)} / {number(found.total)}</span>}
      {now?.took !== undefined && now.id !== null && <span>{t("compareTook", (now.took / 1000).toFixed(2))}</span>}
    </div>
  </>;
}
