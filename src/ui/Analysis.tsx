import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import { api } from "../api";
import type { ArcData, ChartData, NodeView, Scope } from "../api";
import { bytes, dateTime, number, percent } from "../format";
import { locale, t } from "../i18n";
import { layout, setLayout } from "../layout";
import type { ChartView } from "../layout";
import {
  cancelScan, chart as chartData, chartMatches, dialog, enterNode, panes, selectNode, showOther, startScan, tick,
} from "../store";
import type { Tab } from "../store";
import { AiPanel } from "./AiPanel";
import { Compare } from "./Compare";
import { SpaceTools } from "./Space";
import { Glyph } from "./Icon";
import type { GlyphName } from "./Icon";
import { fitText, FONT, measurer } from "./label";
import { arcLabel, arcPath, CENTER, colorSlots, RING } from "./sunburst";
import { HEADER, treemap } from "./treemap";
import { Splitter } from "./Splitter";
import { shootChart, zoomChart } from "../motion";
import type { ChartShot } from "../motion";

/** Size text that never shows an unreadable or skipped item as zero. */
function nodeSize(n: NodeView): string {
  return n.coverage === "denied" || n.coverage === "skipped" ? t(n.coverage) : bytes(n.size);
}

export function Analysis({ tab: actual }: { tab: Tab }) {
  // While another folder of the same scan is being found, the one before
  // stays, so the chart can go from it to the next instead of starting over.
  const kept = useRef<Tab["focus"]>(null);
  if (actual.focus || !actual.locating || kept.current?.scan !== actual.scan?.scan) kept.current = actual.focus;
  const tab = actual.focus === kept.current ? actual : { ...actual, focus: kept.current };
  const chart = chartData.value;
  const scan = tab.scan?.scan ?? null;
  const focus = tab.focus?.id ?? null;
  const live = tick.value;

  useEffect(() => {
    if (scan === null || focus === null) return;
    let dropped = false;
    api.scanChart(scan, focus).then((c) => {
      if (!dropped) chartData.value = c;
    }, () => {});
    return () => {
      dropped = true;
    };
  }, [scan, focus, live, tab.scan?.status]);

  // The chart drawn stays until the next one comes.
  const last = useRef<ChartData | null>(null);
  if (chartMatches(tab, chart)) last.current = chart;
  else if (last.current?.scan !== scan) last.current = null;
  const shown = last.current;
  const slots = useMemo(() => colorSlots(shown), [shown]);

  return (
    <section class="analysis" aria-label={t("analyze")}>
      {/* Beside one list it is as wide as the panes it takes turns with. */}
      {!panes.value && <Splitter size="aside" left />}
      <ScanBar tab={tab} />
      {tab.scan && tab.focus ? (
        <>
          <Chart tab={tab} chart={shown} slots={slots} />
          <Details tab={tab} />
          <Compare key={tab.scan.scan} tab={tab} />
        </>
      ) : (tab.loading || tab.scanStarting !== null || tab.scan?.status === "running") && (
        <div class="empty" role="status"><p>{t("computing")}</p></div>
      )}
      {/* Stays mounted during a rescan, so typing is not interrupted. */}
      {tab.scan && <SpaceTools key={tab.id} tab={tab} />}
      {tab.scan && <AiPanel tab={tab} />}
    </section>
  );
}

/** The totals of the folder the chart is in, or of the whole scan at its top. */
function useScope(tab: Tab): Scope | null {
  const s = tab.scan;
  const scan = s?.scan ?? null;
  const focus = tab.focus?.scan === scan ? tab.focus?.id ?? 0 : 0;
  const live = tick.value;
  const [scope, setScope] = useState<Scope | null>(null);
  useEffect(() => {
    if (scan === null || focus === 0) return;
    let dropped = false;
    api.scanScope(scan, focus).then((c) => {
      if (!dropped) setScope(c);
    }, () => {});
    return () => {
      dropped = true;
    };
  }, [scan, focus, live, s?.status]);
  if (!s) return null;
  if (focus !== 0 && scope) return scope;
  return {
    scan: s.scan, node: 0, size: s.size, files: s.files, dirs: s.dirs, partial: s.partial, issue: s.rootIssue,
    issues: s.issues,
  };
}

function ScanBar({ tab }: { tab: Tab }) {
  const s = tab.scan;
  const scope = useScope(tab);
  if (!s || !scope) return null;
  const missed = Object.values(scope.issues).reduce((a, b) => a + (b ?? 0), 0);
  const status =
    s.status === "running" ? t("scanning") : s.status === "cancelled" ? t("scanCancelled") : t("scanDone");
  return (
    <div
      class="scanbar" data-scan={s.scan} data-node={scope.node} data-status={s.status} data-stale={s.stale}
      data-partial={scope.partial} data-bytes={scope.size}
    >
      <div class="scanline">
        <span title={t("sizeSumHelp")} class="total">
          <span class="muted">{t("sizeSum")}</span>
          <strong>{scope.issue === "denied" && (scope.node === 0 || scope.files === 0) ? t("denied") : bytes(scope.size)}</strong>
        </span>
        <div class="scaninfo">
          <span class="state">
            <span class={`dot ${s.status}`} aria-hidden="true" />
            <span role="status">{status}</span>
            {scope.partial && s.status === "done" && <span class="badge">{t("partial")}</span>}
            {s.cached !== null && <span class="badge" title={t("scanCachedHelp")}>{t("scanCached", dateTime(s.cached))}</span>}
            {s.refreshing && <span class="badge">{t("scanRefreshing")}</span>}
            {s.live && s.status === "done" && !s.refreshing && <span class="note" title={t("scanLiveHelp")}>{t("scanLive")}</span>}
          </span>
          <span class="muted">{t("scanStats", number(scope.files), number(scope.dirs), number(s.elapsedMs / 1000, 1))}</span>
          {s.cloud && scope.node === 0 ? <span class="muted">{t("cloudOnly", bytes(s.cloud))}</span> : null}
          {missed > 0 && (
            <button
              class="link"
              onClick={() => (dialog.value = { type: "issues", scan: s.scan, node: scope.node, total: missed })}
            >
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

type ChartProps = {
  tab: Tab;
  chart: ChartData | null;
  slots: ReadonlyMap<number, number>;
};

const arcName = (a: ArcData) => (a.id === null ? t("otherItems", number(a.count)) : a.name);
const arcKey = (a: ArcData) => a.id ?? `other-${a.parent}`;
/** How strong an item's color is, in percent. Deeper items are paler. */
const tone = (a: ArcData) => (a.id === null ? 70 : 100 - (a.depth - 1) * 15);

function Chart({ tab, chart, slots }: ChartProps) {
  const plot = useRef<HTMLDivElement>(null);
  const [size, setSize] = useState({ width: 0, height: 0 });
  const [tip, setTip] = useState<{ arc: ArcData; x: number; y: number } | null>(null);
  const view = layout.value.chart;
  useEffect(() => setTip(null), [chart?.scan, chart?.focus.id, view]);
  useLayoutEffect(() => {
    const el = plot.current!;
    const update = () => setSize({ width: el.clientWidth, height: el.clientHeight });
    update();
    const observer = new ResizeObserver(update);
    observer.observe(el);
    return () => observer.disconnect();
  }, [view]);

  // Going into a folder spreads its pieces out of the one clicked, and coming
  // back out gathers them back into the piece of the folder left.
  const drawnFocus = useRef<{ scan: number; id: number } | null>(null);
  const shot = useRef<ChartShot | null>(null);
  const drawn = !!chart && size.width > 0 && size.height > 0;
  // Taken as soon as the chart drawn is to go, which may be well before the
  // next one comes, as the folder changes before its chart is ready.
  const last = drawnFocus.current;
  if (last && (chart?.scan !== last.scan || chart.focus.id !== last.id) && shot.current?.from !== last.id) {
    shot.current = shootChart(plot.current?.querySelector<SVGSVGElement>("#chart") ?? null, last.id, tab.focus?.id ?? -1);
  }
  useLayoutEffect(() => {
    if (!chart || !drawn) return;
    const taken = shot.current?.to === chart.focus.id ? shot.current : null;
    shot.current = null;
    const was = drawnFocus.current;
    drawnFocus.current = { scan: chart.scan, id: chart.focus.id };
    if (!was || was.scan !== chart.scan || was.id === chart.focus.id) return;
    zoomChart(plot.current!.querySelector<SVGSVGElement>("#chart"), view, taken);
  }, [chart?.scan, chart?.focus.id, drawn]);

  const upTo = tab.focus?.parent ?? null;
  const goUp = () => {
    if (upTo !== null) void enterNode(tab.id, upTo);
  };
  const selected = chart && tab.node?.scan === chart.scan ? tab.node : null;
  const color = (a: ArcData) => {
    const slot = slots.get(a.id ?? a.parent);
    return a.id === null || slot === undefined ? "other" : `s${slot}`;
  };
  const marks = (drawn: readonly ArcData[]) => {
    // An item too small to be drawn lights up its nearest visible parent.
    const visible = new Set(drawn.map((a) => a.id));
    const lit =
      selected && selected.id !== chart?.focus.id
        ? [selected.id, ...[...selected.ancestors].reverse()].find((id) => visible.has(id))
        : undefined;
    return (a: ArcData) => ({
      class: `arc ${color(a)}${a.id !== null && a.id === lit ? " selected" : ""}`,
      "data-id": a.id ?? "other",
      "data-parent": a.parent,
      "data-depth": a.depth,
      "data-bytes": a.size,
      "data-name": a.name,
      onMouseMove: (e: MouseEvent) => setTip({ arc: a, x: e.clientX, y: e.clientY }),
      onClick: () => {
        setTip(null);
        if (a.id === null) void showOther(tab.id, a);
        else if (a.kind === "dir") void enterNode(tab.id, a.id);
        else void selectNode(tab.id, a.id);
      },
    });
  };

  return (
    <figure class="chart">
      {chart && view === "treemap" && (
        <div class="map-head">
          {upTo !== null && (
            <button id="chart-up" class="icon" aria-label={t("chartUp")} title={t("chartUp")} onClick={goUp}>
              <Glyph name="up" />
            </button>
          )}
          <span class="text" title={chart.focus.name}>{chart.focus.name}</span>
          <strong>{nodeSize(chart.focus)}</strong>
        </div>
      )}
      <div class={`plot ${view}`} ref={plot} onMouseLeave={() => setTip(null)}>
        {chart && size.width > 0 && size.height > 0 && (view === "treemap" ? (
          <Treemap chart={chart} size={size} color={color} marks={marks} />
        ) : (
          <Sunburst chart={chart} size={size} color={color} marks={marks} goUp={upTo === null ? null : goUp} />
        ))}
      </div>
      <div class="chart-views">
        <ChartButton view="sunburst" icon="pie" label={t("chart")} />
        <ChartButton view="treemap" icon="tiles" label={t("treemap")} />
      </div>
      {chart?.focus.size === 0 && <figcaption>{t("noSize")}</figcaption>}
      {tip && (
        <div
          class="tip"
          role="presentation"
          style={{
            left: `${Math.min(tip.x + 14, innerWidth - 260)}px`,
            top: `${Math.min(tip.y + 14, innerHeight - 70)}px`,
          }}
        >
          <strong>{arcName(tip.arc)}</strong>
          <span>{bytes(tip.arc.size)} · {percent(tip.arc.end - tip.arc.start)}</span>
        </div>
      )}
    </figure>
  );
}

function ChartButton({ view, icon, label }: { view: ChartView; icon: GlyphName; label: string }) {
  return (
    <button
      class="view-button" data-view={view} aria-label={label} title={label}
      aria-pressed={layout.value.chart === view} onClick={() => setLayout({ chart: view })}
    >
      <Glyph name={icon} />
    </button>
  );
}

type DrawProps = {
  chart: ChartData;
  size: { width: number; height: number };
  color: (a: ArcData) => string;
  /** Properties that every drawn item shares, given all the items that are drawn. */
  marks: (drawn: readonly ArcData[]) => (a: ArcData) => {
    class: string;
    onMouseMove: (e: MouseEvent) => void;
    onClick: (e: MouseEvent) => void;
  };
};

const svgProps = ({ scan, focus }: ChartData, name: string) => ({
  id: "chart",
  role: "group" as const,
  "aria-label": `${name}: ${focus.name}, ${nodeSize(focus)}. ${t("chartHelp")}`,
  "data-scan": scan,
  "data-focus": focus.id,
  "data-bytes": focus.size,
});

function Sunburst({ chart, size, color, marks, goUp }: DrawProps & { goUp: (() => void) | null }) {
  const { focus, arcs } = chart;
  // Fill the space even when the folders are not deep.
  const edge = CENTER + Math.max(2, ...arcs.map((a) => a.depth)) * RING + 4;
  const scale = Math.min(size.width, size.height) / (edge * 2);
  const labels = useMemo(() => {
    const measure = measurer();
    return arcs.flatMap((arc) => {
      const label = arcLabel(arc, arcName(arc), scale, measure);
      return label ? [{ arc, label }] : [];
    });
  }, [arcs, scale, locale.value]);
  const mark = marks(arcs);
  const letters = Array.from(focus.name);

  return (
    <svg {...svgProps(chart, t("chart"))} viewBox={`${-edge} ${-edge} ${edge * 2} ${edge * 2}`}>
      {arcs.map((a) => (
        <path
          key={arcKey(a)}
          {...mark(a)}
          d={arcPath(a)}
          fill-rule="evenodd"
          fill-opacity={tone(a) / 100}
          data-start={a.start}
          data-end={a.end}
        />
      ))}
      <g class="labels" aria-hidden="true" font-size={FONT / scale} text-anchor="middle">
        {labels.map(({ arc, label }) => {
          const key = arcKey(arc);
          const look = { class: `label ${color(arc)}`, style: { "--tone": `${tone(arc)}%` } };
          return "curve" in label ? (
            <text key={key} {...look}>
              <defs><path id={`curve-${key}`} d={label.curve} /></defs>
              <textPath href={`#curve-${key}`} startOffset="50%">{label.text}</textPath>
            </text>
          ) : (
            <text key={key} {...look} transform={label.transform} dy=".35em">{label.text}</text>
          );
        })}
      </g>
      <g id="chart-center" class={goUp ? "center up" : "center"} onClick={() => goUp?.()}>
        <title>{goUp ? t("chartUp") : focus.name}</title>
        <circle r="58" />
        <text y="-6" class="name">{letters.length > 8 ? `${letters.slice(0, 7).join("")}…` : focus.name}</text>
        <text y="14" class="value">{nodeSize(focus)}</text>
        {goUp && <text y="34" class="name">↑</text>}
      </g>
    </svg>
  );
}

function Treemap({ chart, size: { width, height }, color, marks }: DrawProps) {
  const { focus, arcs } = chart;
  const cells = useMemo(() => {
    const measure = measurer();
    return treemap(arcs, focus.id, width, height).map((cell) => ({
      ...cell,
      text: cell.height >= HEADER ? fitText(arcName(cell.arc), cell.width - 12, measure) : "",
    }));
  }, [arcs, width, height, locale.value]);
  const mark = marks(cells.map((c) => c.arc));

  return (
    <svg {...svgProps(chart, t("treemap"))} viewBox={`0 0 ${width} ${height}`} font-size={FONT}>
      {cells.map(({ arc, text, ...box }) => {
        const style = { "--tone": `${tone(arc)}%` };
        return (
          <g key={arcKey(arc)}>
            <rect
              {...mark(arc)} style={style} rx="2"
              x={box.x + 1} y={box.y + 1} width={box.width - 2} height={box.height - 2}
            />
            {text && (
              <text class={`label ${color(arc)}`} style={style} aria-hidden="true" x={box.x + 6} y={box.y + 13}>
                {text}
              </text>
            )}
          </g>
        );
      })}
    </svg>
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
