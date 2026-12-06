import { useState } from "preact/hooks";
import type { CompareMark, Side, SyncDirection, SyncPlan } from "../api";
import {
  askSync, compareNow, confirmSync, firstChoices, picksOf, setCompareOptions, setDifferencesOnly, setMirror, stopCompare, syncTotals,
} from "../folderCompare";
import { bytes, number } from "../format";
import { errorText, t } from "../i18n";
import { busy, compareViews, comparing, discardPlan, job, panes } from "../store";
import type { Comparing } from "../store";
import { Modal } from "./Dialogs";
import { Glyph } from "./Icon";
import type { GlyphName } from "./Icon";

const SHORT: Record<CompareMark, string> = { here: "+", newer: "▲", older: "▼", same: "=", differs: "≠", inside: "•", skipped: "–" };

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
  const parts: [string, number, CompareMark][] = [
    [t("compareLeftOnly"), s.leftOnly, "here"], [t("compareRightOnly"), s.rightOnly, "here"],
    [t("compareLeftNewer"), s.leftNewer, "newer"], [t("compareRightNewer"), s.rightNewer, "newer"],
    [t("compare_differs"), s.differs, "differs"], [t("compare_same"), s.same, "same"], [t("compare_skipped"), s.skipped, "skipped"],
  ];
  const shown = parts.filter(([, n], i) => n > 0 || i === 5);
  return (
    <span class="compare-counts" role="status">
      {shown.map(([label, n, mark]) => (
        <span key={label} class={`compare-count ${mark}`}>{label} {number(n)}</span>
      ))}
    </span>
  );
}

/** The comparison of the two panes, how it compares and what a sync would do. */
export function CompareBar() {
  const now = comparing.value;
  if (!now) return null;
  const ids = panes.value ?? [];
  const inStep = now.id !== null && ids.every((id) => compareViews.value.has(id));
  const idle = !busy.value && !job.value;
  const sync = (direction: SyncDirection, glyph: GlyphName, label: string) => (
    <button class="icon named" title={label} disabled={!inStep || !idle} onClick={() => void askSync(direction)}>
      <Glyph name={glyph} />
      <span class="text">{label}</span>
    </button>
  );
  const nested = now.error?.code === "intoItself" || now.error?.code === "notADirectory";
  return (
    <div id="compare-bar" class="compare-bar" role="toolbar" aria-label={t("compareFolders")}>
      {now.job !== null ? (
        <span class="muted grow">{t("comparing")}</span>
      ) : now.error ? (
        <span class="warning grow">{nested ? t("compareChoose") : errorText(now.error.code)}</span>
      ) : now.summary && inStep ? (
        <Counts now={now} />
      ) : (
        <span class="muted grow">{t("compareOutOfStep")}</span>
      )}
      <button class="icon" title={t("compareAgain")} aria-label={t("compareAgain")} disabled={!idle} onClick={() => void compareNow()}>
        <Glyph name="refresh" />
      </button>
      <select
        aria-label={t("compareBy")} value={now.options.by} disabled={!idle}
        onChange={(e) => setCompareOptions({ ...now.options, by: e.currentTarget.value as "time" | "content" })}
      >
        <option value="time">{t("compareByTime")}</option>
        <option value="content">{t("compareByContent")}</option>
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

const ARROW: Record<Side, string> = { right: "→", left: "←" };

/** Every step of a sync before it runs. Conflicts wait for the user to pick a side. */
export function SyncDialog({ token, plan }: { token: number; plan: SyncPlan }) {
  const [choices, setChoices] = useState(() => firstChoices(plan));
  const [limit, setLimit] = useState(200);
  const totals = syncTotals(plan, choices);
  const picks = picksOf(choices);
  const conflicts = plan.steps.filter((s) => s.conflict).length;
  const cancel = () => discardPlan(token);
  const choose = (i: number, to: Side | null) => setChoices(choices.map((c, j) => (j === i ? to : c)));
  const all = (on: boolean) => setChoices(plan.steps.map((s, i) => (s.conflict ? choices[i] : on ? s.to[0] : null)));
  return (
    <Modal
      title={t(`sync_${plan.direction}`)}
      class="sync-preview"
      onCancel={cancel}
      actions={
        <>
          <button class="standard" autofocus onClick={cancel}>{t("cancel")}</button>
          <button id="confirm" class="primary" disabled={!picks.length} onClick={() => void confirmSync(token, picks)}>
            {t("syncRun", number(picks.length))}
          </button>
        </>
      }
    >
      <ul class="sync-totals">
        {(["copy", "replace", "remove"] as const).map((action) => (
          <li key={action} data-action={action}>
            <strong>{t(`syncAction_${action}`)}</strong> {t("syncCount", number(totals[action].count), bytes(totals[action].bytes))}
          </li>
        ))}
      </ul>
      <p class="muted">{t("syncSafety")}</p>
      {conflicts > 0 && <p>{t("syncConflicts", number(conflicts))}</p>}
      {plan.online > 0 && <p class="muted">{t("syncOnline", number(plan.online))}</p>}
      <p class="sync-all">
        <button class="link" onClick={() => all(true)}>{t("selectAll")}</button>
        <button class="link" onClick={() => all(false)}>{t("selectNone")}</button>
      </p>
      <ul class="targets sync-steps">
        {plan.steps.slice(0, limit).map((step, i) => {
          const to = choices[i];
          const size = to ? step.sizes[step.action === "remove" ? (to === "left" ? 0 : 1) : to === "left" ? 1 : 0] : null;
          return (
            <li key={step.path} data-action={step.action} class={to ? "" : "off"}>
              {step.conflict ? (
                <select
                  aria-label={step.path} value={to ?? ""}
                  onChange={(e) => choose(i, (e.currentTarget.value || null) as Side | null)}
                >
                  <option value="">{t("syncSkip")}</option>
                  {step.to.map((side) => <option key={side} value={side}>{t(side === "right" ? "syncUseLeft" : "syncUseRight")}</option>)}
                </select>
              ) : (
                <input type="checkbox" aria-label={step.path} checked={to !== null} onChange={(e) => choose(i, e.currentTarget.checked ? step.to[0] : null)} />
              )}
              <span class="arrow" aria-hidden="true">{ARROW[to ?? step.to[0]]}</span>
              <span class="path" title={step.path}>{step.path}{step.folder ? "\\" : ""}</span>
              <span class="badge">{t(step.conflict ? "syncConflict" : `syncAction_${step.action}`)}</span>
              <span class="muted">{size === null ? "" : bytes(size)}</span>
            </li>
          );
        })}
        {plan.steps.length > limit && (
          <li>
            <button class="link" onClick={() => setLimit(limit + 1000)}>{t("showMore", number(plan.steps.length - limit))}</button>
          </li>
        )}
      </ul>
    </Modal>
  );
}
