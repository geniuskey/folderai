import { useEffect, useMemo, useState } from "preact/hooks";
import { api } from "../api";
import type { ArcData, ChartData, NodeView } from "../api";
import { bytes, dateTime, number, percent } from "../format";
import { t } from "../i18n";
import {
  cancelScan, chart as chartData, chartMatches, dialog, enterNode, navigate, selectNode, showOther, startScan, tick,
} from "../store";
import type { Tab } from "../store";
import { AiPanel } from "./AiPanel";
import { Glyph } from "./Icon";
import { arcPath, CENTER, colorSlots, RING } from "./sunburst";

/** Size text that never shows an unreadable or skipped item as zero. */
function nodeSize(n: NodeView): string {
  return n.coverage === "denied" || n.coverage === "skipped" ? t(n.coverage) : bytes(n.size);
}

export function Analysis({ tab }: { tab: Tab }) {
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

  const shown = chartMatches(tab, chart) ? chart : null;
  const slots = useMemo(() => colorSlots(shown), [shown]);

  return (
    <section class="analysis" aria-label={t("analyze")}>
      <ScanBar tab={tab} />
      {tab.scan && tab.focus ? (
        <>
          <Sunburst tab={tab} chart={shown} slots={slots} />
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
    <div
      class="scanbar" data-scan={s.scan} data-status={s.status} data-stale={s.stale} data-partial={s.partial}
      data-bytes={s.size}
    >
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

type SunburstProps = {
  tab: Tab;
  chart: ChartData | null;
  slots: ReadonlyMap<number, number>;
};

function Sunburst({ tab, chart, slots }: SunburstProps) {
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
                if (a.id === null) void showOther(tab.id, a);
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
