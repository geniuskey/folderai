import { signal } from "@preact/signals";
import { useEffect, useState } from "preact/hooks";
import { api } from "../api";
import type { Comparison, DiffRow, SavedScan } from "../api";
import { bytes, dateTime, number } from "../format";
import { t } from "../i18n";
import { enterNode, selectNode } from "../store";
import type { Tab } from "../store";

const WEEK_MS = 7 * 24 * 60 * 60 * 1000;
/** The day of a record that the next comparison opens with, as an alert asks. */
export const compareDay = signal<string | null>(null);
const keyOf = (s: SavedScan) => (s.day ? `day:${s.day}` : `scan:${s.savedMs}`);

/**
 * The analysis before the newest, whose copy holds these very results;
 * without one, the daily record from about a week ago.
 */
export function defaultChoice(list: SavedScan[], now: number): string | null {
  const scans = list.filter((s) => !s.day);
  if (scans[1]) return keyOf(scans[1]);
  const records = list.filter((s) => s.day);
  const week = records.find((s) => s.savedMs <= now - WEEK_MS) ?? records.at(-1);
  return week ? keyOf(week) : null;
}

const signed = (delta: number) => `${delta > 0 ? "+" : delta < 0 ? "−" : ""}${bytes(Math.abs(delta))}`;

/** What changed in the focused folder since an earlier analysis of the same folder. */
export function Compare({ tab }: { tab: Tab }) {
  const scan = tab.scan!.scan;
  const focus = tab.focus!.id;
  const version = tab.scan!.version;
  const cached = tab.scan!.cached;
  const [open, setOpen] = useState(compareDay.peek() !== null);
  const [saved, setSaved] = useState<SavedScan[] | null>(null);
  const [chosen, setChosen] = useState<string | null>(null);
  const [ready, setReady] = useState<string | null>(null);
  const [diff, setDiff] = useState<Comparison | null>(null);

  useEffect(() => {
    if (!open) return;
    let dropped = false;
    api.scanSaved(scan).then((list) => {
      if (dropped) return;
      setSaved(list);
      const asked = list.find((s) => s.day !== null && s.day === compareDay.peek());
      compareDay.value = null;
      // The newest copy holds these very results, before or after they are read again.
      setChosen((c) => asked ? keyOf(asked) : c !== null && list.some((s) => keyOf(s) === c) ? c : defaultChoice(list, Date.now()));
    }, () => {});
    return () => {
      dropped = true;
    };
  }, [open, scan, cached]);

  useEffect(() => {
    setReady(null);
    if (!open) return;
    let dropped = false;
    const pick = saved?.find((s) => keyOf(s) === chosen) ?? null;
    if (chosen !== null && !pick) return;
    api.scanCompare(scan, pick && !pick.day ? pick.savedMs : null, pick?.day ?? null)
      .then(() => !dropped && setReady(chosen), () => {});
    return () => {
      dropped = true;
    };
  }, [open, scan, chosen, saved]);

  useEffect(() => {
    if (ready === null) return setDiff(null);
    let dropped = false;
    api.scanDiff(scan, focus).then((d) => !dropped && setDiff(d), () => !dropped && setDiff(null));
    return () => {
      dropped = true;
    };
  }, [scan, focus, ready, version]);

  const go = (r: DiffRow) => {
    if (r.id === null) return;
    void (r.kind === "dir" ? enterNode(tab.id, r.id) : selectNode(tab.id, r.id));
  };
  const shown = diff && diff.scan === scan && diff.node === focus ? diff : null;

  return (
    <details id="compare" class="compare" open={open} onToggle={(e) => setOpen((e.currentTarget as HTMLDetailsElement).open)}>
      <summary>{t("compare")}</summary>
      {saved?.length === 0 && <p class="muted">{t("compareNone")}</p>}
      {saved && saved.length > 0 && (
        <label class="compare-pick">
          <span>{t("compareWith")}</span>
          <select
            value={chosen ?? ""}
            onChange={(e) => {
              const v = (e.currentTarget as HTMLSelectElement).value;
              setChosen(v === "" ? null : v);
            }}
          >
            <option value="">{t("compareOff")}</option>
            {saved.map((s) => (
              <option key={keyOf(s)} value={keyOf(s)}>
                {dateTime(s.savedMs)} · {bytes(s.size)}{s.day ? ` · ${t("compareRecord")}` : ""}
              </option>
            ))}
          </select>
        </label>
      )}
      {shown?.recorded && <p class="muted">{t("compareRecordedUpTo", shown.recorded)}</p>}
      {shown && !shown.recorded && (
        <>
          {shown.coarse && <small class="muted">{t(shown.partial ? "compareRecordPartial" : "compareRecordHelp")}</small>}
          <p class="compare-total">
            {shown.before === null ? t("compareNew") : (
              <>
                {t("compareTotal", bytes(shown.before), bytes(shown.after))}{" "}
                <strong class="delta" data-sign={Math.sign(shown.after - shown.before)}>{signed(shown.after - shown.before)}</strong>
              </>
            )}
          </p>
          {shown.rows.length === 0 ? (
            <p class="muted">{t("compareNoChange")}</p>
          ) : (
            <ul class="diff-rows">
              {shown.rows.map((r) => (
                <li key={`${r.change}-${r.rest}-${r.name}`} data-change={r.change}>
                  {r.rest ? <span class="muted">{t("compareRest")}</span> : (
                    <button class="link" disabled={r.id === null} title={r.name} onClick={() => go(r)}>{r.name}</button>
                  )}
                  <span class="badge">{t(`change_${r.change}`)}</span>
                  <span class="muted">{r.before === null ? "" : bytes(r.before)} → {r.after === null ? "" : bytes(r.after)}</span>
                  <strong class="delta" data-sign={Math.sign(r.delta)}>{signed(r.delta)}</strong>
                </li>
              ))}
            </ul>
          )}
          {shown.total > shown.rows.length && (
            <p class="muted">{t("compareMore", number(shown.total), number(shown.rows.length))}</p>
          )}
        </>
      )}
    </details>
  );
}
