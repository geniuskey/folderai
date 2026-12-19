import type { CompareMark, SyncDirection } from "../api";
import { askSync, compareNow, setCompareOptions, setDifferencesOnly, setMirror, showResults, stopCompare } from "../folderCompare";
import { number } from "../format";
import { errorText, t } from "../i18n";
import { busy, compareViews, comparing, job, panes } from "../store";
import type { Comparing } from "../store";
import { Glyph } from "./Icon";
import type { GlyphName } from "./Icon";

const SHORT: Record<CompareMark, string> = { here: "+", newer: "▲", older: "▼", same: "=", differs: "≠", inside: "•", skipped: "–", pending: "?" };

/** How a row compares with the other pane, after its name. */
export function CompareBadge({ mark }: { mark: CompareMark }) {
  const label = t(`compare_${mark}`);
  return (
    <span class={`compare-mark ${mark}`} title={label}>
      <span aria-hidden="true">{SHORT[mark]}</span>
      <span class="sr-only">{label}</span>
    </span>
  );
}

function Counts({ now }: { now: Comparing }) {
  const s = now.summary!;
  const parts: [string, number, string][] = [
    [t("compare_differs"), s.differs, "differs"], [t("compareLeftNewer"), s.leftNewer, "newer"], [t("compareRightNewer"), s.rightNewer, "newer"],
    [t("compareLeftOnly"), s.leftOnly, "orphan"], [t("compareRightOnly"), s.rightOnly, "orphan"],
    [t("compare_same"), s.same, "same"], [t("compare_skipped"), s.skipped, "skipped"], [t("compare_pending"), s.pending, "pending"],
  ];
  const shown = parts.filter(([, n], i) => n > 0 || i === 5);
  return (
    <span class="compare-counts fr-counts" role="status">
      {shown.map(([label, n, tone]) => <span key={label} class={tone}>{label} {number(n)}</span>)}
    </span>
  );
}

/** The comparison of the two panes, how it compares and what a sync would do. One the panes do not show is only in its tab. */
export function CompareBar() {
  const now = comparing.value;
  if (!now || now.detached) return null;
  const ids = panes.value ?? [];
  const inStep = now.id !== null && ids.every((id) => compareViews.value.has(id));
  const idle = !busy.value && !job.value;
  const sync = (direction: SyncDirection, glyph: GlyphName, label: string) => (
    <button class="icon" title={label} aria-label={label} disabled={!inStep || !idle} onClick={() => void askSync(direction)}>
      <Glyph name={glyph} />
    </button>
  );
  const nested = now.error?.code === "intoItself" || now.error?.code === "notADirectory";
  return (
    <div id="compare-bar" class="compare-bar" role="toolbar" aria-label={t("compareFolders")}>
      {now.job !== null && now.summary?.pending ? (
        <span class="muted grow">{t("compareReading", number(now.summary.pending))}</span>
      ) : now.job !== null ? (
        <span class="muted grow">{t("comparing")}</span>
      ) : now.error ? (
        <span class="warning grow">{nested ? t("compareChoose") : errorText(now.error.code)}</span>
      ) : now.summary && inStep ? (
        <Counts now={now} />
      ) : (
        <span class="muted grow">{t("compareOutOfStep")}</span>
      )}
      {now.id !== null && now.roots && <button class="icon named" disabled={!idle}
        onClick={showResults}>
        <Glyph name="list" />{t("compareResults")}
      </button>}
      <button class="icon" title={t("compareAgain")} aria-label={t("compareAgain")} disabled={!idle} onClick={() => void compareNow()}>
        <Glyph name="refresh" />
      </button>
      <select
        aria-label={t("compareBy")} value={now.options.by} disabled={!idle}
        onChange={(e) => setCompareOptions({ ...now.options, by: e.currentTarget.value as "time" | "content" })}
      >
        <option value="content">{t("compareByContent")}</option>
        <option value="time">{t("compareByTime")}</option>
      </select>
      <label class="check" title={t("compareIgnoreHourHelp")}>
        <input
          type="checkbox" checked={now.options.ignoreHour} disabled={!idle}
          onChange={(e) => setCompareOptions({ ...now.options, ignoreHour: e.currentTarget.checked })}
        />
        {t("compareIgnoreHour")}
      </label>
      <label class="check">
        <input type="checkbox" checked={now.differencesOnly} onChange={(e) => setDifferencesOnly(e.currentTarget.checked)} />
        {t("differencesOnly")}
      </label>
      <span class="divider" />
      {sync("toRight", "forward", t("syncToRight"))}
      {sync("toLeft", "back", t("syncToLeft"))}
      {sync("both", "compare", t("syncBoth"))}
      <label class="check" title={t("syncMirrorHelp")}>
        <input type="checkbox" checked={now.mirror} onChange={(e) => setMirror(e.currentTarget.checked)} />
        {t("syncMirror")}
      </label>
      <button class="icon" title={t("close")} aria-label={t("close")} onClick={stopCompare}>
        <Glyph name="close" />
      </button>
    </div>
  );
}
