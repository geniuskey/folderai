import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import { api } from "../api";
import type { Cleanup, CleanupItem, Duplicates, PathKey, Status } from "../api";
import { bytes, dateTime, number } from "../format";
import { errorText, t } from "../i18n";
import type { Key } from "../i18n";
import { asError, dialog, fail, foldersChanged, showAnswerItem } from "../store";
import type { Tab } from "../store";

type View = "dupes" | "cleanup";

/** Finds space to free in the analyzed folder: duplicate files and items that can usually go. */
export function SpaceTools({ tab }: { tab: Tab }) {
  const [view, setView] = useState<View | null>(null);
  const toggle = (v: View) => setView(view === v ? null : v);
  return (
    <div class="space-tools">
      <div class="space-tabs" role="toolbar">
        <button id="space-dupes" class="standard" aria-pressed={view === "dupes"} onClick={() => toggle("dupes")}>
          {t("spaceDupes")}
        </button>
        <button id="space-cleanup" class="standard" aria-pressed={view === "cleanup"} onClick={() => toggle("cleanup")}>
          {t("spaceCleanup")}
        </button>
      </div>
      {view === "dupes" && <DupesView tab={tab} />}
      {view === "cleanup" && <CleanupView tab={tab} />}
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

function DupesView({ tab }: { tab: Tab }) {
  const scan = tab.scan;
  const [result, setResult] = useState<Duplicates | null>(null);
  const [running, setRunning] = useState<{ job: number; status: Status | null; stopping: boolean } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [picked, setPicked] = useState<ReadonlySet<PathKey>>(new Set());
  const all = useMemo(() => result?.groups.flatMap((g) => g.copies.map((c) => c.path)) ?? [], [result]);
  const gone = useGone(all);
  const live = useRef(true);
  const job = useRef<number | null>(null);
  useEffect(() => () => {
    live.current = false;
    if (job.current !== null) void api.jobCancel(job.current).catch(() => {});
  }, []);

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
    setError(null);
    setResult(null);
    setPicked(new Set());
    const id = await api.agentStart();
    job.current = id;
    setRunning({ job: id, status: null, stopping: false });
    const timer = window.setInterval(() => {
      void api.jobStatus(id).then((status) => {
        if (live.current && status) setRunning((r) => (r?.job === id ? { ...r, status } : r));
      }, () => {});
    }, 300);
    try {
      const found = await api.scanDuplicates(id, scan.scan, tab.focus.id);
      if (live.current) setResult(found);
    } catch (e) {
      if (live.current) setError(errorText(asError(e).code));
    } finally {
      clearInterval(timer);
      job.current = null;
      if (live.current) setRunning(null);
    }
  };
  const stop = () => {
    if (!running) return;
    setRunning({ ...running, stopping: true });
    void api.jobCancel(running.job).catch(fail);
  };
  const toggle = (path: PathKey) => {
    const next = new Set(picked);
    if (next.has(path)) next.delete(path);
    else next.add(path);
    setPicked(next);
  };
  const keepOldest = () => setPicked(new Set(groups.flatMap((g) => g.copies.slice(1).map((c) => c.path))));

  const status = running?.status;
  const share = status ? (status.bytes ? status.copied / status.bytes : status.items ? status.done / status.items : 0) : 0;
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
      {running && (
        <div class="meter" role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.floor(share * 100)}>
          <i style={{ width: `${share * 100}%` }} />
        </div>
      )}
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
