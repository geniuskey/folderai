import { signal } from "@preact/signals";
import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import { api } from "../api";
import type { Cleanup, CleanupItem, Duplicates, PathKey, Similar, Status, Strictness } from "../api";
import { bytes, dateTime, number } from "../format";
import { errorText, t } from "../i18n";
import type { Key } from "../i18n";
import { photoRow, present, suggested, toRecycle } from "../similar";
import { analyzing, asError, dialog, fail, foldersChanged, getTab, showAnswerItem, toggleAnalysis } from "../store";
import type { Tab } from "../store";
import { openQuickLookList } from "./QuickLook";
import { RowThumb } from "./Thumb";
import { ProjectUsage } from "./ProjectUsage";
import { useJob } from "./useJob";

type View = "dupes" | "similar" | "cleanup" | "project";

/** A view asked for from elsewhere, such as the command palette, which the tab's tools open once they are shown. */
const requested = signal<{ tab: number; view: View } | null>(null);

/** Opens the analysis of the tab's folder, if it is not open, with the similar photo finder shown. */
export function findSimilar(id: number) {
  const tab = getTab(id);
  if (!tab) return;
  if (!analyzing(tab)) void toggleAnalysis(id);
  requested.value = { tab: id, view: "similar" };
}

/** Finds space to free in the analyzed folder: duplicate files, similar photos and items that can usually go. */
export function SpaceTools({ tab }: { tab: Tab }) {
  const [view, setView] = useState<View | null>(null);
  const toggle = (v: View) => setView(view === v ? null : v);
  const ask = requested.value;
  const own = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (ask?.tab !== tab.id) return;
    requested.value = null;
    setView(ask.view);
    own.current?.scrollIntoView({ block: "nearest" });
  }, [ask]);
  return (
    <div class="space-tools" ref={own}>
      <div class="space-tabs" role="toolbar">
        <button id="space-dupes" class="standard" aria-pressed={view === "dupes"} onClick={() => toggle("dupes")}>
          {t("spaceDupes")}
        </button>
        <button id="space-similar" class="standard" aria-pressed={view === "similar"} onClick={() => toggle("similar")}>
          {t("spaceSimilar")}
        </button>
        <button id="space-cleanup" class="standard" aria-pressed={view === "cleanup"} onClick={() => toggle("cleanup")}>
          {t("spaceCleanup")}
        </button>
        <button id="space-project" class="standard" aria-pressed={view === "project"} onClick={() => toggle("project")}>
          {t("projectUsage")}
        </button>
      </div>
      {view === "dupes" && <DupesView tab={tab} />}
      {view === "similar" && <SimilarView tab={tab} />}
      {view === "cleanup" && <CleanupView tab={tab} />}
      {view === "project" && tab.scan && <ProjectUsage key={tab.scan.scan} scan={tab.scan} tab={tab.id} />}
    </div>
  );
}

/** Always asks first, whatever the settings say, and keeps everything undoable. */
export async function recycle(paths: PathKey[]) {
  if (!paths.length) return;
  try {
    const { token, plan } = await api.planTrash(paths);
    dialog.value = { type: "trash", token, plan, permanent: false };
  } catch (e) {
    fail(e);
  }
}

/** Paths that are gone after a file operation, checked each time one ends. */
export function useGone(paths: PathKey[]) {
  const [gone, setGone] = useState<ReadonlySet<PathKey>>(new Set());
  const changed = foldersChanged.value;
  useEffect(() => {
    if (!changed || !paths.length) return;
    let dropped = false;
    api.pathsPresent(paths).then((present) => {
      if (!dropped) setGone(new Set(paths.filter((_, i) => !present[i])));
    }, () => {});
    return () => {
      dropped = true;
    };
  }, [changed, paths]);
  return gone;
}

function relative(tab: Tab, path: PathKey): string {
  const root = tab.scan?.root ?? "";
  return path.startsWith(root) ? path.slice(root.length).replace(/^[\\/]/, "") || path : path;
}

export function StorageEstimate({ paths }: { paths: PathKey[] }) {
  const { running, run, stop } = useJob();
  const [usage, setUsage] = useState<Awaited<ReturnType<typeof api.storageUsage>>>();
  const [error, setError] = useState("");
  const measure = async () => {
    setError("");
    try {
      setUsage(await run((job) => api.storageUsage(job, paths)));
    } catch (e) {
      setError(errorText(asError(e).code));
    }
  };
  return <div class="space-bar storage-estimate">
    <button class="standard" onClick={running ? stop : () => void measure()}>
      {t(running ? "cancel" : "measureStorage")}
    </button>
    {error && <span role="alert">{error}</span>}
    {usage && <span role="status">{t("storageTotals", bytes(usage.logical), bytes(usage.allocated))}
      {" · "}{t("storageReclaim", bytes(0), bytes(usage.reclaimable))}
      {usage.cloudOnly > 0 && ` · ${t("cloudOnly", bytes(usage.cloudOnly))}`}
      {usage.skipped > 0 && ` · ${t("storageSkipped", number(usage.skipped))}`}
    </span>}
  </div>;
}

function Meter({ status }: { status: Status | null | undefined }) {
  const share = status ? (status.bytes ? status.copied / status.bytes : status.items ? status.done / status.items : 0) : 0;
  return (
    <div class="meter" role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.floor(share * 100)}>
      <i style={{ width: `${share * 100}%` }} />
    </div>
  );
}

function DupesView({ tab }: { tab: Tab }) {
  const scan = tab.scan;
  const [result, setResult] = useState<Duplicates | null>(null);
  const { running, run, stop, live } = useJob();
  const [error, setError] = useState<string | null>(null);
  const [picked, setPicked] = useState<ReadonlySet<PathKey>>(new Set());
  const all = useMemo(() => result?.groups.flatMap((g) => g.copies.map((c) => c.path)) ?? [], [result]);
  const gone = useGone(all);

  const groups = useMemo(
    () => (result?.groups ?? [])
      .map((g) => ({ ...g, copies: g.copies.filter((c) => !gone.has(c.path)) }))
      .filter((g) => g.copies.length > 1),
    [result, gone],
  );
  // A group never loses its last copy, even if the one left unpicked is gone since.
  const chosen = groups.flatMap((g) => {
    const on = g.copies.filter((c) => picked.has(c.path));
    return (on.length < g.copies.length ? on : on.slice(1)).map((c) => ({ c, size: g.size }));
  });
  const freed = chosen.reduce((a, x) => a + x.size, 0);

  const find = async () => {
    if (!scan || !tab.focus) return;
    const focus = tab.focus.id;
    setError(null);
    setResult(null);
    setPicked(new Set());
    try {
      const found = await run((id) => api.scanDuplicates(id, scan.scan, focus));
      if (found) setResult(found);
    } catch (e) {
      if (live.current) setError(errorText(asError(e).code));
    }
  };
  const toggle = (path: PathKey) => {
    const next = new Set(picked);
    if (next.has(path)) next.delete(path);
    else next.add(path);
    setPicked(next);
  };
  const keepOldest = () => setPicked(new Set(groups.flatMap((g) => g.copies.slice(1).map((c) => c.path))));

  const status = running?.status;
  return (
    <div id="dupes" class="space-panel">
      <div class="space-bar">
        {running ? (
          <>
            <span class="text" title={status?.current}>
              {status?.bytes
                ? t("jobBytes", bytes(Math.min(status.copied, status.bytes)), bytes(status.bytes))
                : t("dupesReading", number(status?.done ?? 0), number(status?.items ?? 0))}
            </span>
            <button id="dupes-stop" class="standard" disabled={running.stopping} onClick={stop}>{t("cancel")}</button>
          </>
        ) : (
          <>
            <span class="muted">{t("dupesHelp")}</span>
            <button
              id="dupes-find" class="primary" disabled={!tab.focus || scan?.status === "running"}
              title={scan?.status === "running" ? t("spaceAfterScan") : undefined} onClick={() => void find()}
            >
              {t("dupesFind")}
            </button>
          </>
        )}
      </div>
      {running && <Meter status={status} />}
      {error && <p class="warning" role="alert">{error}</p>}
      {result && !running && (
        <>
          <div class="space-bar">
            <span role="status">
              {groups.length
                ? t("dupesSummary", number(groups.length), bytes(groups.reduce((a, g) => a + g.size * (g.copies.length - 1), 0)))
                : t(result.stopped ? "dupesNoneYet" : "dupesNone")}
              {result.unread > 0 && <span class="muted"> · {t("dupesUnread", number(result.unread))}</span>}
              {result.truncated && <span class="muted"> · {t("dupesTruncated")}</span>}
              {result.stopped && <span class="muted"> · {t("dupesStopped", number(result.skipped))}</span>}
            </span>
            {groups.length > 0 && (
              <>
                <button class="link" onClick={keepOldest}>{t("keepOldest")}</button>
                <button class="link" disabled={!picked.size} onClick={() => setPicked(new Set())}>{t("selectNone")}</button>
                <button
                  id="dupes-trash" class="danger" disabled={!chosen.length}
                  onClick={() => void recycle(chosen.map((x) => x.c.path))}
                >
                  {t("trashSelected", number(chosen.length), bytes(freed))}
                </button>
              </>
            )}
          </div>
          {!!chosen.length && <StorageEstimate key={JSON.stringify(chosen.map((i) => i.c.path))} paths={chosen.map((i) => i.c.path)} />}
          <ul class="space-list">
            {groups.slice(0, 300).map((g) => {
              const left = g.copies.filter((c) => !picked.has(c.path)).length;
              return (
                <li key={`${g.size}-${g.copies[0].path}`} class="group">
                  <div class="group-head">
                    <strong>{t("dupesGroup", bytes(g.size), number(g.copies.length))}</strong>
                    <span class="muted">{t("dupesWasted", bytes(g.size * (g.copies.length - 1)))}</span>
                  </div>
                  <ul>
                    {g.copies.map((c) => {
                      const on = picked.has(c.path);
                      // The last copy of a group can't be picked.
                      const locked = !on && left <= 1;
                      return (
                        <li key={c.path} class="space-item">
                          <input
                            type="checkbox" checked={on} disabled={locked} title={locked ? t("keepOne") : undefined}
                            aria-label={c.path} onChange={() => toggle(c.path)}
                          />
                          <button
                            class="path link" title={c.path} disabled={tab.scan?.scan !== result.scan}
                            onClick={() => void showAnswerItem(tab.id, result.scan, c.id)}
                          >
                            {relative(tab, c.path)}
                          </button>
                          {c.links > 0 && <span class="badge">{t("dupesLinks", number(c.links))}</span>}
                          <span class="muted">{dateTime(c.modified)}</span>
                        </li>
                      );
                    })}
                  </ul>
                </li>
              );
            })}
            {groups.length > 300 && <li class="muted">+{number(groups.length - 300)}</li>}
          </ul>
        </>
      )}
    </div>
  );
}

function SimilarView({ tab }: { tab: Tab }) {
  const scan = tab.scan;
  const [strictness, setStrictness] = useState<Strictness>("normal");
  const [result, setResult] = useState<Similar | null>(null);
  const { running, run, stop, live } = useJob();
  const [error, setError] = useState<string | null>(null);
  const [picked, setPicked] = useState<ReadonlySet<PathKey>>(new Set());
  const all = useMemo(() => result?.groups.flatMap((g) => g.photos.map((p) => p.path)) ?? [], [result]);
  const gone = useGone(all);
  const groups = useMemo(() => present(result?.groups ?? [], gone), [result, gone]);
  const chosen = toRecycle(groups, picked);
  const freed = chosen.reduce((a, p) => a + p.size, 0);

  const find = async () => {
    if (!scan || !tab.focus) return;
    const focus = tab.focus.id;
    setError(null);
    setResult(null);
    setPicked(new Set());
    try {
      const found = await run((id) => api.scanSimilar(id, scan.scan, focus, strictness));
      if (!found) return;
      setResult(found);
      setPicked(suggested(found.groups));
    } catch (e) {
      if (live.current) setError(errorText(asError(e).code));
    }
  };
  const toggle = (path: PathKey) => {
    const next = new Set(picked);
    if (next.has(path)) next.delete(path);
    else next.add(path);
    setPicked(next);
  };

  const status = running?.status;
  return (
    <div id="similar" class="space-panel">
      <div class="space-bar">
        {running ? (
          <>
            <span class="text" title={status?.current}>
              {t("similarReading", number(status?.done ?? 0), number(status?.items ?? 0))}
            </span>
            <button id="similar-stop" class="standard" disabled={running.stopping} onClick={stop}>{t("cancel")}</button>
          </>
        ) : (
          <>
            <span class="muted">{t("similarHelp")}</span>
            <label class="days">
              {t("similarStrictness")}
              <select value={strictness} onChange={(e) => setStrictness(e.currentTarget.value as Strictness)}>
                {(["strict", "normal", "loose"] as const).map((s) => <option key={s} value={s}>{t(`strictness_${s}`)}</option>)}
              </select>
            </label>
            <button
              id="similar-find" class="primary" disabled={!tab.focus || scan?.status === "running"}
              title={scan?.status === "running" ? t("spaceAfterScan") : undefined} onClick={() => void find()}
            >
              {t("similarFind")}
            </button>
          </>
        )}
      </div>
      {running && <Meter status={status} />}
      {error && <p class="warning" role="alert">{error}</p>}
      {result && !running && (
        <>
          <div class="space-bar">
            <span role="status">
              {groups.length
                ? t("similarSummary", number(groups.length), bytes(groups.reduce((a, g) => a + g.freed, 0)))
                : t(result.stopped ? "similarNoneYet" : "similarNone")}
              {result.unread > 0 && <span class="muted"> · {t("similarUnread", number(result.unread))}</span>}
              {result.truncated && <span class="muted"> · {t("similarTruncated")}</span>}
              {result.stopped && <span class="muted"> · {t("similarStopped", number(result.skipped))}</span>}
            </span>
            {groups.length > 0 && (
              <>
                <button class="link" onClick={() => setPicked(suggested(groups))}>{t("similarSuggest")}</button>
                <button class="link" disabled={!picked.size} onClick={() => setPicked(new Set())}>{t("selectNone")}</button>
                <button
                  id="similar-trash" class="danger" disabled={!chosen.length}
                  onClick={() => void recycle(chosen.map((p) => p.path))}
                >
                  {t("trashSelected", number(chosen.length), bytes(freed))}
                </button>
              </>
            )}
          </div>
          <ul class="space-list">
            {groups.slice(0, 200).map((g) => {
              const left = g.photos.filter((p) => !picked.has(p.path)).length;
              const rows = g.photos.map(photoRow);
              return (
                <li key={g.photos[0].path} class="group">
                  <div class="group-head">
                    <strong>{t("similarGroup", number(g.photos.length))}</strong>
                    <span class="muted">{t("dupesWasted", bytes(g.freed))}</span>
                  </div>
                  <ul class="similar-photos">
                    {g.photos.map((p, i) => {
                      const on = picked.has(p.path);
                      const locked = !on && left <= 1;
                      const look = (from: HTMLElement) => openQuickLookList(tab.id, rows, i, from);
                      return (
                        <li key={p.path} class={`similar-photo${i === 0 ? " keep" : ""}${on ? " picked" : ""}`}>
                          <button
                            class="similar-thumb" title={`${t("quickLook")} (Space)`} aria-label={`${t("quickLook")}: ${rows[i].name}`}
                            onClick={(e) => look(e.currentTarget)}
                            onKeyDown={(e) => {
                              if (e.key !== " ") return;
                              e.preventDefault();
                              look(e.currentTarget);
                            }}
                          >
                            <RowThumb row={rows[i]} size={112} />
                          </button>
                          <div class="similar-badges">
                            {i === 0 && <span class="badge keep">{t("similarKeep")}</span>}
                            {p.blurry && <span class="badge">{t("similarBlurry")}</span>}
                            {p.dark && <span class="badge">{t("similarDark")}</span>}
                            {p.bright && <span class="badge">{t("similarBright")}</span>}
                          </div>
                          <label class="similar-pick" title={locked ? t("similarKeepOne") : undefined}>
                            <input type="checkbox" checked={on} disabled={locked} onChange={() => toggle(p.path)} />
                            <span class="text">{rows[i].name}</span>
                          </label>
                          <button
                            class="link muted" title={p.path} disabled={tab.scan?.scan !== result.scan}
                            onClick={() => void showAnswerItem(tab.id, result.scan, p.id)}
                          >
                            {[bytes(p.size), p.width && p.height ? `${p.width}×${p.height}` : null].filter(Boolean).join(" · ")}
                          </button>
                        </li>
                      );
                    })}
                  </ul>
                </li>
              );
            })}
            {groups.length > 200 && <li class="muted">+{number(groups.length - 200)}</li>}
          </ul>
        </>
      )}
    </div>
  );
}

function reasonText(item: CleanupItem): string {
  return t(`reason_${item.reason}` as Key, item.rule);
}

function CleanupView({ tab }: { tab: Tab }) {
  const scan = tab.scan;
  const focus = tab.focus?.id ?? null;
  const [days, setDays] = useState(30);
  const [result, setResult] = useState<Cleanup | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [picked, setPicked] = useState<ReadonlySet<PathKey>>(new Set());
  const done = scan?.status !== "running";

  useEffect(() => {
    if (!scan || focus === null || !done) return;
    let dropped = false;
    setError(null);
    api.scanCleanup(scan.scan, focus, days).then((c) => {
      if (dropped) return;
      setResult(c);
      setPicked(new Set());
    }, (e) => {
      if (!dropped) setError(errorText(asError(e).code));
    });
    return () => {
      dropped = true;
    };
  }, [scan?.scan, focus, days, done]);

  const all = useMemo(() => result?.items.map((i) => i.path) ?? [], [result]);
  const gone = useGone(all);
  const items = (result?.items ?? []).filter((i) => !gone.has(i.path));
  const chosen = items.filter((i) => picked.has(i.path));
  const total = items.reduce((a, i) => a + i.size, 0);
  const toggle = (path: PathKey) => {
    const next = new Set(picked);
    if (next.has(path)) next.delete(path);
    else next.add(path);
    setPicked(next);
  };

  return (
    <div id="cleanup" class="space-panel">
      <div class="space-bar">
        <span class="muted">{t("cleanupHelp")}</span>
        <label class="days">
          {t("cleanupDays")}
          <input
            type="number" min={1} max={3650} value={days}
            onChange={(e) => {
              const v = Math.round(Number(e.currentTarget.value));
              if (v >= 1 && v <= 3650) setDays(v);
            }}
          />
        </label>
      </div>
      {!done && <p class="muted">{t("spaceAfterScan")}</p>}
      {error && <p class="warning" role="alert">{error}</p>}
      {result && done && (
        <>
          <div class="space-bar">
            <span role="status">
              {items.length ? t("cleanupSummary", number(items.length), bytes(total)) : t("cleanupNone")}
              {result.truncated && <span class="muted"> · {t("dupesTruncated")}</span>}
            </span>
            {items.length > 0 && (
              <>
                <button class="link" onClick={() => setPicked(new Set(items.map((i) => i.path)))}>{t("selectAll")}</button>
                <button class="link" disabled={!picked.size} onClick={() => setPicked(new Set())}>{t("selectNone")}</button>
                <button
                  id="cleanup-trash" class="danger" disabled={!chosen.length}
                  onClick={() => void recycle(chosen.map((i) => i.path))}
                >
                  {t("trashSelected", number(chosen.length), bytes(chosen.reduce((a, i) => a + i.size, 0)))}
                </button>
              </>
            )}
          </div>
          {!!chosen.length && <StorageEstimate key={JSON.stringify(chosen.map((i) => i.path))} paths={chosen.map((i) => i.path)} />}
          <ul class="space-list">
            {items.slice(0, 500).map((i) => (
              <li key={i.path} class="space-item" data-reason={i.reason}>
                <input type="checkbox" checked={picked.has(i.path)} aria-label={i.path} onChange={() => toggle(i.path)} />
                <button
                  class="path link" title={i.path} disabled={tab.scan?.scan !== result.scan}
                  onClick={() => void showAnswerItem(tab.id, result.scan, i.id)}
                >
                  {relative(tab, i.path)}
                </button>
                <strong>{bytes(i.size)}</strong>
                <span class="muted reason">{reasonText(i)}</span>
                <span class="muted">{dateTime(i.modified)}</span>
              </li>
            ))}
            {items.length > 500 && <li class="muted">+{number(items.length - 500)}</li>}
          </ul>
        </>
      )}
    </div>
  );
}
