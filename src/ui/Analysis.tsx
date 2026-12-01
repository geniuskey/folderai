import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import { api } from "../api";
import type { ArcData, ChartData, Coverage, NodeView, TreePage } from "../api";
import { bytes, dateTime, number, percent } from "../format";
import { t } from "../i18n";
import { cancelScan, chartMatches, dialog, enterNode, navigate, selectNode, startScan, tick } from "../store";
import type { Tab } from "../store";
import { AiPanel } from "./AiPanel";
import { FileIcon, Glyph, nameIcon } from "./Icon";
import { arcPath, CENTER, colorSlots, RING } from "./sunburst";

const STEP = 100;

/** Like `scrollIntoView`, but never scrolls anything around the tree. */
function reveal(key: string): boolean {
  const el = document.getElementById(`tree-${key}`);
  const box = document.getElementById("tree");
  if (!el || !box) return false;
  const row = el.getBoundingClientRect();
  const view = box.getBoundingClientRect();
  if (row.top < view.top) box.scrollTop -= view.top - row.top;
  else if (row.bottom > view.bottom) box.scrollTop += row.bottom - view.bottom;
  return true;
}

function coverageText(c: Coverage): string {
  return c === "complete" ? "" : t(c);
}

/** Size text that never shows an unreadable or skipped item as zero. */
function nodeSize(n: NodeView): string {
  return n.coverage === "denied" || n.coverage === "skipped" ? t(n.coverage) : bytes(n.size);
}

export function Analysis({ tab }: { tab: Tab }) {
  const [chart, setChart] = useState<ChartData | null>(null);
  /** Set by "other" slices: show this folder's children from this rank on. */
  const [expandOther, setExpandOther] = useState<{ scan: number; node: number; offset: number } | null>(null);
  const scan = tab.scan?.scan ?? null;
  const focus = tab.focus?.id ?? null;
  const live = tick.value;

  useEffect(() => {
    if (scan === null || focus === null) return setChart(null);
    let dropped = false;
    api.scanChart(scan, focus).then((c) => !dropped && setChart(c), () => {});
    return () => {
      dropped = true;
    };
  }, [scan, focus, live, tab.scan?.status]);

  const shown = chartMatches(tab, chart) ? chart : null;
  const slots = useMemo(() => colorSlots(shown), [shown]);

  return (
    <section class="analysis" aria-label={t("analyze")}>
      <ScanBar tab={tab} />
      {tab.scan && tab.focus ? (
        <>
          <div class="views">
            <Tree tab={tab} slots={slots} expandOther={expandOther} />
            <Sunburst
              tab={tab}
              chart={shown}
              slots={slots}
              onOther={(a) => setExpandOther({ scan: tab.scan!.scan, node: a.parent, offset: a.offset })}
            />
          </div>
          <Details tab={tab} />
        </>
      ) : tab.scan ? (
        <div class="empty">
          {tab.scan.status === "running" ? (
            // The scan may simply not have reached this folder yet.
            <p>{t("computing")}</p>
          ) : (
            <>
              <p>{t("notCovered")}</p>
              <button class="primary" onClick={() => void startScan(tab.id)}>{t("analyzeFolder")}</button>
            </>
          )}
          <button class="standard" onClick={() => void navigate(tab.id, tab.scan!.root)}>{t("backToScan")}</button>
        </div>
      ) : (
        <div class="empty">
          <p>{t("notCovered")}</p>
          <button class="primary" onClick={() => void startScan(tab.id)}>{t("analyzeFolder")}</button>
        </div>
      )}
      {/* Stays mounted during a rescan, so typing is not interrupted. */}
      {tab.scan && <AiPanel tab={tab} />}
    </section>
  );
}

function ScanBar({ tab }: { tab: Tab }) {
  const s = tab.scan;
  if (!s) return null;
  const missed = Object.values(s.issues).reduce((a, b) => a + (b ?? 0), 0);
  const status =
    s.status === "running" ? t("scanning") : s.status === "cancelled" ? t("scanCancelled") : t("scanDone");
  return (
    <div class="scanbar" data-scan={s.scan} data-status={s.status} data-stale={s.stale} data-partial={s.partial}>
      <div class="scanline">
        <span title={t("sizeSumHelp")} class="total">
          <span class="muted">{t("sizeSum")}</span>
          <strong>{s.rootIssue === "denied" ? t("denied") : bytes(s.size)}</strong>
        </span>
        <div class="scaninfo">
          <span class="state">
            <span class={`dot ${s.status}`} aria-hidden="true" />
            <span role="status">{status}</span>
            {s.partial && s.status === "done" && <span class="badge">{t("partial")}</span>}
          </span>
          <span class="muted">{t("scanStats", number(s.files), number(s.dirs), number(s.elapsedMs / 1000, 1))}</span>
          {missed > 0 && (
            <button class="link" onClick={() => (dialog.value = { type: "issues", scan: s.scan, total: missed })}>
              {t("issuesFound", number(missed))}
            </button>
          )}
        </div>
        {s.status === "running" ? (
          <button id="cancel-scan" class="standard" onClick={() => void cancelScan(tab.id)}>{t("stopScan")}</button>
        ) : (
          <button id="rescan" class="standard" onClick={() => void startScan(tab.id, s.root)}>{t("rescan")}</button>
        )}
      </div>
      {s.status === "running" && <div class="progress" aria-hidden="true" />}
      {s.stale && <div class="warning" role="alert"><Glyph name="warning" /> {t("stale")}</div>}
    </div>
  );
}

type TreeRow =
  | { type: "node"; view: NodeView; level: number }
  | { type: "more"; parent: number; left: number; level: number };

type TreeProps = {
  tab: Tab;
  slots: ReadonlyMap<number, number>;
  expandOther: { scan: number; node: number; offset: number } | null;
};

function Tree({ tab, slots, expandOther }: TreeProps) {
  const scan = tab.scan!.scan;
  const { focus, node } = tab;
  const [open, setOpen] = useState<ReadonlySet<number>>(new Set([0]));
  const [limits, setLimits] = useState<ReadonlyMap<number, number>>(new Map());
  const [data, setData] = useState<{ root: NodeView; pages: Map<number, TreePage>; pins: NodeView[] } | null>(null);
  const [cursor, setCursor] = useState("0");
  const scrollTo = useRef<string | null>(null);
  const live = tick.value;

  useEffect(() => {
    setOpen(new Set([0]));
    setLimits(new Map());
    setData(null);
    setCursor("0");
  }, [scan]);

  // Reveal the current folder and the selected item.
  useEffect(() => {
    if (!focus || focus.scan !== scan) return;
    setOpen((o) => new Set([...o, ...focus.ancestors, focus.id]));
    if (!node) {
      setCursor(String(focus.id));
      scrollTo.current = String(focus.id);
    }
  }, [scan, focus?.id]);
  useEffect(() => {
    if (!node || node.scan !== scan) return;
    setOpen((o) => new Set([...o, ...node.ancestors]));
    setCursor(String(node.id));
    scrollTo.current = String(node.id);
  }, [scan, node?.id]);

  useEffect(() => {
    if (!expandOther || expandOther.scan !== scan) return;
    let dropped = false;
    api.scanNode(scan, expandOther.node).then((parent) => {
      if (dropped) return;
      setOpen((o) => new Set([...o, ...parent.ancestors, parent.id]));
      setLimits((l) => new Map(l).set(parent.id, Math.max(l.get(parent.id) ?? STEP, expandOther.offset + STEP)));
      scrollTo.current = `rank:${parent.id}:${expandOther.offset}`;
    }, () => {});
    return () => {
      dropped = true;
    };
  }, [expandOther]);

  useEffect(() => {
    let dropped = false;
    const pinIds = node?.scan === scan ? [...node.ancestors, node.id] : focus?.scan === scan ? [...focus.ancestors, focus.id] : [];
    async function load() {
      const root = await api.scanNode(scan, 0);
      const pages = new Map<number, TreePage>();
      await Promise.all(
        [...open].map(async (id) => {
          const limit = limits.get(id) ?? STEP;
          let page: TreePage | null = null;
          while (!page || (page.rows.length < limit && page.rows.length < page.total)) {
            const offset: number = page?.rows.length ?? 0;
            const next = await api.scanChildren(scan, id, offset, limit - offset);
            if (next.rows.length === 0 && page) break;
            page = page ? { ...next, offset: 0, rows: [...page.rows, ...next.rows] } : next;
            if (page.total === 0) break;
          }
          // Ranks shift while scanning, so one item can be on two pages.
          if (page) {
            const seen = new Set<number>();
            page.rows = page.rows.filter((r) => !seen.has(r.id) && seen.add(r.id));
            pages.set(id, page);
          }
        }),
      );
      // Items ranked below the loaded rows still appear when selected.
      const pins = await Promise.all(pinIds.map((id) => api.scanNode(scan, id)));
      if (!dropped) setData({ root, pages, pins });
    }
    load().catch(() => {});
    return () => {
      dropped = true;
    };
  }, [scan, open, limits, live, tab.scan!.status, node?.id, focus?.id]);

  const rows = useMemo(() => {
    const out: TreeRow[] = [];
    if (!data) return out;
    const walk = (view: NodeView, level: number) => {
      out.push({ type: "node", view, level });
      const page = open.has(view.id) ? data.pages.get(view.id) : undefined;
      if (!page) return;
      for (const child of page.rows) walk(child, level + 1);
      const extra = data.pins.filter((p) => p.parent === view.id && !page.rows.some((r) => r.id === p.id));
      for (const pin of extra) walk(pin, level + 1);
      const left = page.total - page.rows.length - extra.length;
      if (left > 0) out.push({ type: "more", parent: view.id, left, level: level + 1 });
    };
    walk(data.root, 1);
    return out;
  }, [data, open]);

  const keyOf = (r: TreeRow) => (r.type === "node" ? String(r.view.id) : `more-${r.parent}`);

  useEffect(() => {
    let key = scrollTo.current;
    if (key?.startsWith("rank:")) {
      const [, parent, offset] = key.split(":").map(Number);
      const child = data?.pages.get(parent)?.rows[offset];
      if (!child) return;
      key = String(child.id);
      setCursor(key);
    }
    if (key && reveal(key)) scrollTo.current = null;
  }, [rows]);

  const toggle = (id: number, show: boolean) =>
    setOpen((o) => {
      const next = new Set(o);
      if (show) next.add(id);
      else next.delete(id);
      return next;
    });
  const more = (parent: number) => setLimits((l) => new Map(l).set(parent, (l.get(parent) ?? STEP) + 200));

  function move(row: TreeRow | undefined) {
    if (!row) return;
    const key = keyOf(row);
    setCursor(key);
    scrollTo.current = null;
    reveal(key);
    if (row.type === "node") void selectNode(tab.id, row.view.id);
  }

  function onKeyDown(e: KeyboardEvent) {
    if (e.altKey || e.ctrlKey || e.metaKey) return;
    const at = rows.findIndex((r) => keyOf(r) === cursor);
    const row = rows[at];
    const view = row?.type === "node" ? row.view : null;
    if (e.key === "ArrowDown") move(rows[at + 1]);
    else if (e.key === "ArrowUp") move(rows[at - 1]);
    else if (e.key === "Home") move(rows[0]);
    else if (e.key === "End") move(rows.at(-1));
    else if (e.key === "ArrowRight" && view) {
      if (view.children > 0 && !open.has(view.id)) toggle(view.id, true);
      else if (view.children > 0) move(rows[at + 1]);
    } else if (e.key === "ArrowLeft" && row) {
      if (view && open.has(view.id) && view.children > 0) toggle(view.id, false);
      else move(rows.slice(0, at).reverse().find((r) => r.level < row.level));
    } else if (e.key === "Enter" && row) {
      if (row.type === "more") more(row.parent);
      else void enterNode(tab.id, row.view.id);
    } else if (e.key === "Backspace" && focus && focus.parent !== null) {
      void enterNode(tab.id, focus.parent);
    } else return;
    e.preventDefault();
    e.stopPropagation();
  }

  return (
    <div
      id="tree"
      class="tree"
      role="tree"
      tabIndex={0}
      aria-label={t("tree")}
      aria-activedescendant={`tree-${cursor}`}
      onKeyDown={onKeyDown}
    >
      {rows.map((r) => {
        const key = keyOf(r);
        const pad = { paddingLeft: `${6 + (r.level - 1) * 14}px` };
        if (r.type === "more") {
          return (
            <div
              key={key} id={`tree-${key}`} role="treeitem" aria-level={r.level} style={pad}
              class={`node more${cursor === key ? " cursor" : ""}`} onClick={() => more(r.parent)}
            >
              {t("showMore", number(r.left))}
            </div>
          );
        }
        const v = r.view;
        const expanded = open.has(v.id);
        const selected = node?.scan === scan && node.id === v.id;
        const note = coverageText(v.coverage);
        const slot = slots.get(v.id);
        return (
          <div
            key={key}
            id={`tree-${key}`}
            role="treeitem"
            aria-level={r.level}
            aria-expanded={v.children > 0 ? expanded : undefined}
            aria-selected={selected}
            data-id={v.id}
            data-bytes={v.size}
            data-name={v.name}
            class={`node${selected ? " selected" : ""}${focus?.id === v.id ? " here" : ""}${cursor === key ? " cursor" : ""}`}
            style={pad}
            onClick={() => {
              setCursor(key);
              void selectNode(tab.id, v.id);
            }}
            onDblClick={() => void enterNode(tab.id, v.id)}
          >
            <span
              class="twisty"
              aria-hidden="true"
              onClick={(e) => {
                e.stopPropagation();
                toggle(v.id, !expanded);
              }}
              onDblClick={(e) => e.stopPropagation()}
            >
              {v.children > 0 && <Glyph name={expanded ? "down" : "right"} />}
            </span>
            <FileIcon icon={nameIcon(v.kind, v.name)} />
            <span class="text" title={v.name}>{v.name}</span>
            {note && v.coverage !== "denied" && v.coverage !== "skipped" && <span class="note">{note}</span>}
            <span class="count">{v.kind === "dir" ? t("files", number(v.files)) : ""}</span>
            <span class={`swatch${slot === undefined ? "" : ` s${slot}`}`} aria-hidden="true" />
            <span class={`bar${slot === undefined ? "" : ` s${slot}`}`} aria-hidden="true">
              <i style={{ width: `${v.share * 100}%` }} />
            </span>
            <span class="pct">{v.id === 0 ? "" : percent(v.share)}</span>
            <span class="size">{nodeSize(v)}</span>
          </div>
        );
      })}
    </div>
  );
}

type SunburstProps = {
  tab: Tab;
  chart: ChartData | null;
  slots: ReadonlyMap<number, number>;
  onOther: (arc: ArcData) => void;
};

function Sunburst({ tab, chart, slots, onOther }: SunburstProps) {
  const [tip, setTip] = useState<{ arc: ArcData; x: number; y: number } | null>(null);
  useEffect(() => setTip(null), [chart?.scan, chart?.focus.id]);
  if (!chart) return <div class="chart" />;

  const { focus, arcs } = chart;
  const label = (a: ArcData) => (a.id === null ? t("otherItems", number(a.count)) : a.name);
  const share = (a: ArcData) => percent(a.end - a.start);
  const selected = tab.node?.scan === chart.scan ? tab.node : null;
  // An item too small for its own slice lights up its nearest visible parent.
  const visible = new Set(arcs.map((a) => a.id));
  const lit =
    selected && selected.id !== focus.id
      ? [selected.id, ...[...selected.ancestors].reverse()].find((id) => visible.has(id))
      : undefined;
  const upTo = tab.focus?.parent ?? null;
  // Fill the space even when the folders are not deep.
  const edge = CENTER + Math.max(2, ...arcs.map((a) => a.depth)) * RING + 4;
  const letters = Array.from(focus.name);

  return (
    <figure class="chart">
      <svg
        id="chart"
        viewBox={`${-edge} ${-edge} ${edge * 2} ${edge * 2}`}
        role="group"
        aria-label={`${t("chart")}: ${focus.name}, ${nodeSize(focus)}. ${t("chartHelp")}`}
        data-scan={chart.scan}
        data-focus={focus.id}
        data-bytes={focus.size}
        onMouseLeave={() => setTip(null)}
      >
        {arcs.map((a) => {
          const slot = slots.get(a.id ?? a.parent);
          return (
            <path
              key={a.id ?? `other-${a.parent}`}
              class={`arc ${a.id === null || slot === undefined ? "other" : `s${slot}`}${
                a.id !== null && a.id === lit ? " selected" : ""
              }`}
              d={arcPath(a)}
              fill-rule="evenodd"
              fill-opacity={a.id === null ? 0.7 : 1 - (a.depth - 1) * 0.15}
              data-id={a.id ?? "other"}
              data-parent={a.parent}
              data-depth={a.depth}
              data-bytes={a.size}
              data-name={a.name}
              data-start={a.start}
              data-end={a.end}
              onMouseMove={(e) => setTip({ arc: a, x: e.clientX, y: e.clientY })}
              onClick={() => {
                setTip(null);
                if (a.id === null) onOther(a);
                else if (a.kind === "dir") void enterNode(tab.id, a.id);
                else void selectNode(tab.id, a.id);
              }}
            />
          );
        })}
        <g
          id="chart-center"
          class={upTo === null ? "center" : "center up"}
          onClick={() => upTo !== null && void enterNode(tab.id, upTo)}
        >
          <title>{upTo === null ? focus.name : t("chartUp")}</title>
          <circle r="58" />
          <text y="-6" class="name">{letters.length > 8 ? `${letters.slice(0, 7).join("")}…` : focus.name}</text>
          <text y="14" class="value">{nodeSize(focus)}</text>
          {upTo !== null && <text y="34" class="name">↑</text>}
        </g>
      </svg>
      {focus.size === 0 && <figcaption>{t("noSize")}</figcaption>}
      {tip && (
        <div
          class="tip"
          role="presentation"
          style={{
            left: `${Math.min(tip.x + 14, innerWidth - 260)}px`,
            top: `${Math.min(tip.y + 14, innerHeight - 70)}px`,
          }}
        >
          <strong>{label(tip.arc)}</strong>
          <span>{bytes(tip.arc.size)} · {share(tip.arc)}</span>
        </div>
      )}
    </figure>
  );
}

function Details({ tab }: { tab: Tab }) {
  const n = tab.node?.scan === tab.scan?.scan ? tab.node : null;
  const path = n?.path.startsWith("\0") ? n.name : n?.path;
  return (
    <div id="details" class="details" aria-live="polite" data-id={n?.id}>
      {n ? (
        <>
          <span class="path" title={path}>{path}</span>
          <strong>{nodeSize(n)}</strong>
          {n.coverage !== "complete" && n.coverage !== "denied" && n.coverage !== "skipped" && (
            <span class="badge">{t(n.coverage)}</span>
          )}
          {n.parent !== null && <span>{t("share", percent(n.share))}</span>}
          {n.kind === "dir" && <span class="muted">{t("files", number(n.files))}</span>}
          {n.kind === "file" && <span class="muted">{dateTime(n.modified)}</span>}
          {n.kind !== "link" && n.path !== tab.path && n.folder !== tab.path && (
            <button class="link" onClick={() => void enterNode(tab.id, n.id)}>{t("goToItem")}</button>
          )}
        </>
      ) : (
        <span class="muted">{t("nothingSelected")}</span>
      )}
    </div>
  );
}
