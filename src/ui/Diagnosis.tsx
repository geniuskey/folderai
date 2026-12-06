import { signal } from "@preact/signals";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import { api } from "../api";
import type { DriveReport, Finding, PathKey, Status } from "../api";
import { findingAbout, findingName, reclaimable, shareText, sizeLeft } from "../diagnose";
import { bytes, dateTime, number } from "../format";
import { errorText, t } from "../i18n";
import type { Key } from "../i18n";
import { activeId, asError, fail, navigate, openLocation } from "../store";
import { recycle, useGone } from "./Space";

/** The drive whose report is open. */
const diagnosing = signal<PathKey | null>(null);

export function openDiagnosis(root: PathKey) {
  diagnosing.value = root;
}

export function Diagnosis() {
  const root = diagnosing.value;
  return root ? <DriveDiagnosis key={root} root={root} /> : null;
}

const close = () => (diagnosing.value = null);

/** Says so on itself: a toast would be hidden under the dialog. */
function CopyButton({ id, text, label }: { id?: string; text: () => string; label: string }) {
  const [done, setDone] = useState(false);
  useEffect(() => {
    if (!done) return;
    const timer = window.setTimeout(() => setDone(false), 2000);
    return () => clearTimeout(timer);
  }, [done]);
  const copy = () => navigator.clipboard.writeText(text()).then(() => setDone(true), () => {});
  return <button id={id} class="standard" onClick={() => void copy()}>{done ? t("diagCopied") : label}</button>;
}

/** What takes the drive's space, largest first, and the way to clear each. */
function DriveDiagnosis({ root }: { root: PathKey }) {
  const ref = useRef<HTMLDialogElement>(null);
  const [report, setReport] = useState<DriveReport | null>(null);
  const [running, setRunning] = useState<{ job: number; status: Status | null; stopping: boolean } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [picked, setPicked] = useState<ReadonlySet<PathKey>>(new Set());
  const [emptied, setEmptied] = useState(false);
  const live = useRef(true);
  const job = useRef<number | null>(null);

  useLayoutEffect(() => {
    const el = ref.current!;
    el.showModal();
    return () => el.close();
  }, []);
  useEffect(() => {
    void measure();
    return () => {
      live.current = false;
      if (job.current !== null) void api.jobCancel(job.current).catch(() => {});
    };
  }, []);

  const measure = async () => {
    setError(null);
    setReport(null);
    setPicked(new Set());
    setEmptied(false);
    const id = await api.agentStart();
    job.current = id;
    setRunning({ job: id, status: null, stopping: false });
    const timer = window.setInterval(() => {
      void api.jobStatus(id).then((status) => {
        if (live.current && status) setRunning((r) => (r?.job === id ? { ...r, status } : r));
      }, () => {});
    }, 300);
    try {
      const found = await api.driveDiagnose(id, root);
      if (live.current) setReport(found);
    } catch (e) {
      const code = asError(e).code;
      if (live.current) setError(code === "cancelled" ? t("diagStopped") : errorText(code));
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

  const all = useMemo(() => report?.findings.flatMap((f) => (f.recycle ? f.parts.map((p) => p.path) : [])) ?? [], [report]);
  const gone = useGone(all);
  const findings = (report?.findings ?? []).filter((f) => !(emptied && f.what === "recycleBin") && (sizeLeft(f, gone) > 0 || f.partial));
  const chosen = findings.flatMap((f) => (f.recycle ? f.parts.filter((p) => picked.has(p.path) && !gone.has(p.path)) : []));
  const { safe, regenerated } = reclaimable(findings, gone);
  const pick = (paths: PathKey[], on: boolean) => {
    const next = new Set(picked);
    for (const p of paths) if (on) next.add(p); else next.delete(p);
    setPicked(next);
  };
  const show = (path: PathKey, folder = false) => {
    close();
    const id = activeId.peek();
    void (folder ? navigate(id, path) : openLocation(id, path)).catch(fail);
  };

  const status = running?.status;
  return (
    <dialog
      ref={ref} id="diagnosis" class="diagnosis" aria-labelledby="diagnosis-title"
      onKeyDown={(e) => e.stopPropagation()}
      onCancel={(e) => {
        e.preventDefault();
        close();
      }}
    >
      <h2 id="diagnosis-title">{t("diagTitle", root)}</h2>
      <div class="body">
        {running && (
          <>
            <p class="text" title={status?.current}>
              {t("diagMeasuring", number(Math.min((status?.done ?? 0) + 1, status?.items || 1)), number(status?.items || 1))}
              {status?.current && <span class="muted"> · {status.current}</span>}
            </p>
            <div class="meter counting" role="progressbar" aria-valuemin={0} aria-valuemax={100}
              aria-valuenow={status?.items ? Math.floor((status.done / status.items) * 100) : 0}>
              <i style={{ width: `${status?.items ? (status.done / status.items) * 100 : 0}%` }} />
            </div>
          </>
        )}
        {error && <p class="warning" role="alert">{error}</p>}
        {report && !running && (
          <>
            <section class="diag-head">
              <strong class="diag-free" role="status">{t("diagFreeUp", bytes(safe))}</strong>
              <span class="muted">{t("diagFreeUpHelp", bytes(safe + regenerated))}</span>
              {report.total !== null && report.free !== null && (
                <>
                  <span>{t("diagUsed", bytes(report.total - report.free), bytes(report.total), bytes(report.free))}</span>
                  <div class="meter"><i style={{ width: `${((report.total - report.free) / Math.max(report.total, 1)) * 100}%` }} /></div>
                </>
              )}
              <small class="muted">{t("diagRecycleNote")}</small>
            </section>
            {findings.length === 0 && <p class="muted">{t("diagNone")}</p>}
            <ul class="diag-list">
              {findings.map((f) => (
                <FindingRow
                  key={`${f.what}-${f.label}`} f={f} root={root} gone={gone} picked={picked} pick={pick} show={show}
                  emptied={() => setEmptied(true)} failed={(e) => setError(errorText(asError(e).code))}
                />
              ))}
            </ul>
            {report.largest.length > 0 && (
              <section class="diag-more">
                <h3>{t("diagLargest")} {report.largestMs !== null && <small class="muted">{t("diagLargestFrom", dateTime(report.largestMs))}</small>}</h3>
                <ul class="space-list">
                  {report.largest.map((p) => (
                    <li key={p.path} class="space-item">
                      <button class="path link" title={p.path} onClick={() => show(p.path, true)}>{p.path}</button>
                      <strong>{bytes(p.size)}</strong>
                    </li>
                  ))}
                </ul>
              </section>
            )}
            {report.grown.length > 0 && (
              <section class="diag-more">
                <h3>{t("diagGrown")} {report.grownSince && <small class="muted">{t("diagGrownSince", report.grownSince)}</small>}</h3>
                <ul class="space-list">
                  {report.grown.map((g) => (
                    <li key={g.path} class="space-item">
                      <button class="path link" title={g.path} onClick={() => show(g.path, true)}>{g.path}</button>
                      <strong>+{bytes(g.grew)}</strong>
                      <span class="muted">{bytes(g.size)}</span>
                    </li>
                  ))}
                </ul>
              </section>
            )}
          </>
        )}
      </div>
      <div class="actions">
        {running ? (
          <button id="diagnosis-stop" class="standard" disabled={running.stopping} onClick={stop}>{t("cancel")}</button>
        ) : (
          <>
            {report && <CopyButton id="diagnosis-share" text={() => shareText(report, gone)} label={t("diagShare")} />}
            <button class="standard" onClick={() => void measure().catch((e) => setError(errorText(asError(e).code)))}>{t("diagAgain")}</button>
            {chosen.length > 0 && (
              <button id="diagnosis-trash" class="danger" onClick={() => void recycle(chosen.map((p) => p.path))}>
                {t("trashSelected", number(chosen.length), bytes(chosen.reduce((a, p) => a + p.size, 0)))}
              </button>
            )}
          </>
        )}
        <button class="primary" onClick={close}>{t("close")}</button>
      </div>
    </dialog>
  );
}

function FindingRow({ f, root, gone, picked, pick, show, emptied, failed }: {
  f: Finding; root: PathKey; gone: ReadonlySet<PathKey>; picked: ReadonlySet<PathKey>;
  pick: (paths: PathKey[], on: boolean) => void; show: (path: PathKey) => void; emptied: () => void; failed: (e: unknown) => void;
}) {
  const [asking, setAsking] = useState(false);
  const parts = f.parts.filter((p) => !gone.has(p.path));
  const size = sizeLeft(f, gone);
  const paths = parts.map((p) => p.path);
  const on = f.recycle && paths.length > 0 && paths.every((p) => picked.has(p));
  const some = f.recycle && paths.some((p) => picked.has(p));
  const empty = async () => {
    try {
      await api.recycleBinEmpty(root);
      emptied();
    } catch (e) {
      failed(e);
    }
  };
  const tool = (name: NonNullable<Finding["tool"]>) => void api.cleanupToolOpen(name, root).catch(failed);
  return (
    <li class="diag-item" data-safety={f.safety} data-what={f.what}>
      <div class="diag-line">
        {f.recycle && (
          <input
            type="checkbox" checked={on} aria-label={findingName(f)} ref={(el) => {
              if (el) el.indeterminate = some && !on;
            }}
            onChange={() => pick(paths, !on)}
          />
        )}
        <strong class="diag-name">{findingName(f)}</strong>
        <span class="badge safety">{t(`safety_${f.safety}` as Key)}</span>
        <strong class="diag-size">{size > 0 ? bytes(size) : t("diagUnknownSize")}</strong>
      </div>
      <p class="muted">{findingAbout(f)}{f.partial && <> {t("diagPartial")}</>}</p>
      <div class="diag-actions">
        {parts.length > 0 && <button class="link" title={parts[0].path} onClick={() => show(parts[0].path)}>{t("diagOpenFolder")}</button>}
        {f.tool === "recycleBin" && (
          <>
            <button class="link" onClick={() => tool("recycleBin")}>{t("diagOpenBin")}</button>
            {asking ? (
              <span class="warning diag-confirm" role="alert">
                {t("diagEmptyBinConfirm", root, bytes(f.size))}
                <button class="danger" onClick={() => void empty()}>{t("diagEmptyBinYes")}</button>
                <button class="standard" onClick={() => setAsking(false)}>{t("cancel")}</button>
              </span>
            ) : (
              <button class="link" onClick={() => setAsking(true)}>{t("diagEmptyBin")}</button>
            )}
          </>
        )}
        {f.tool && f.tool !== "recycleBin" && <button class="link" onClick={() => tool(f.tool!)}>{t(`tool_${f.tool}` as Key)}</button>}
      </div>
      {f.command && (
        <div class="diag-command">
          <pre>{f.command}</pre>
          <CopyButton text={() => f.command!} label={t("diagCopyCommand")} />
          {f.admin && <small class="muted">{t("diagAdmin")}</small>}
        </div>
      )}
      {parts.length > 1 && (
        <details>
          <summary class="muted">{t("itemCount", number(parts.length))}</summary>
          <ul class="space-list">
            {parts.slice(0, 200).map((p) => (
              <li key={p.path} class="space-item">
                {f.recycle && <input type="checkbox" checked={picked.has(p.path)} aria-label={p.path} onChange={() => pick([p.path], !picked.has(p.path))} />}
                <button class="path link" title={p.path} onClick={() => show(p.path)}>{p.path}</button>
                <strong>{bytes(p.size)}</strong>
              </li>
            ))}
            {parts.length > 200 && <li class="muted">+{number(parts.length - 200)}</li>}
          </ul>
        </details>
      )}
    </li>
  );
}
