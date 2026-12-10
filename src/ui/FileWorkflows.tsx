import { signal } from "@preact/signals";
import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { api } from "../api";
import type { PathKey } from "../api";
import { bytes, number } from "../format";
import { errorText, t } from "../i18n";
import { asError, getTab, inFolder, reload, selectedPaths, tabs } from "../store";
import { useJob } from "./useJob";

const copyRequest = signal<{ sources: PathKey[]; folders: string[] } | null>(null);
const diffRequest = signal<PathKey | null>(null);

export async function openResumeCopy(tab: number) {
  const sources = await selectedPaths(tab);
  if (!sources.length) return;
  const folders = [...new Set(tabs.peek().filter((item) => item.id !== tab && inFolder(item) && item.place)
    .map((item) => item.place!.display))];
  copyRequest.value = { sources, folders };
}

export async function openGitDiff(tab: number, path?: PathKey) {
  const paths = path === undefined ? await selectedPaths(tab) : [path];
  if (paths.length === 1) diffRequest.value = paths[0];
}

export async function copyGitPaths(tab: number) {
  const root = getTab(tab)?.git?.root;
  if (!root) return;
  const paths = await selectedPaths(tab);
  if (paths.length) await navigator.clipboard.writeText((await api.gitRelative(root, paths)).join("\r\n"));
}

function useModal() {
  const ref = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const dialog = ref.current!;
    dialog.showModal();
    return () => dialog.close();
  }, []);
  return ref;
}

export function FileWorkflows() {
  const copy = copyRequest.value;
  const diff = diffRequest.value;
  return <>
    {copy && <ResumeCopy {...copy} />}
    {diff && <GitDifference key={diff} path={diff} />}
  </>;
}

function ResumeCopy({ sources, folders }: { sources: PathKey[]; folders: string[] }) {
  const ref = useModal();
  const [destination, setDestination] = useState("");
  const [verify, setVerify] = useState(true);
  const [result, setResult] = useState<Awaited<ReturnType<typeof api.resumeCopy>>>();
  const [error, setError] = useState("");
  const { running, run, stop } = useJob();
  const close = () => { if (!running) copyRequest.value = null; };
  const start = async () => {
    setResult(undefined);
    setError("");
    try {
      const report = await run((job) => api.resumeCopy(job, sources, destination.trim(), verify));
      setResult(report);
      if (report) {
        await Promise.allSettled(tabs.peek().filter(inFolder).map((tab) => reload(tab.id)));
      }
    } catch (e) {
      const issue = asError(e);
      setError([errorText(issue.code), issue.detail].filter(Boolean).join(" "));
    }
  };
  return <dialog ref={ref} class="workflow-dialog" aria-labelledby="resume-copy-title"
    onKeyDown={(e) => e.stopPropagation()} onCancel={(e) => { e.preventDefault(); close(); }}>
    <h2 id="resume-copy-title">{t("resumeCopy")}</h2>
    <form class="body" id="resume-copy-form" onSubmit={(e) => { e.preventDefault(); if (!running && destination.trim()) void start(); }}>
      <p>{t("resumeCopyHelp", number(sources.length))}</p>
      <label class="workflow-field">{t("copyDestination")}
        <input autoFocus required value={destination} list="resume-copy-destinations" disabled={!!running}
          onInput={(e) => setDestination(e.currentTarget.value)} />
      </label>
      <datalist id="resume-copy-destinations">{folders.map((folder) => <option key={folder} value={folder} />)}</datalist>
      <label><input type="checkbox" checked={verify} disabled={!!running} onChange={(e) => setVerify(e.currentTarget.checked)} />
        {" "}{t("copyChecksum")}
      </label>
      {running && <p role="status">{t("copyProgress", number(running.status?.done ?? 0), bytes(running.status?.copied ?? 0))}
        {running.status?.current && ` · ${running.status.current}`}
      </p>}
      {error && <p role="alert">{error}</p>}
      {result && <>
        <p role="status">{result.cancelled && `${t("copyPaused")} · `}
          {t("copyResults", number(result.copied), number(result.reused), number(result.failed))}
        </p>
        <ul class="workflow-errors">{result.problems.map(({ source, destination: target, error }, i) => (
          <li key={i}><strong>{errorText(error.code)}</strong><br />{source}<br />{target}</li>
        ))}</ul>
      </>}
    </form>
    <div class="actions">
      {running ? <button class="standard" onClick={stop} disabled={running.stopping}>{t("cancel")}</button>
        : <button class="primary" form="resume-copy-form" disabled={!destination.trim()}>{t(result ? "copyRetry" : "copy")}</button>}
      <button class="standard" disabled={!!running} onClick={close}>{t("close")}</button>
    </div>
  </dialog>;
}

function GitDifference({ path }: { path: PathKey }) {
  const ref = useModal();
  const [diff, setDiff] = useState<Awaited<ReturnType<typeof api.gitDiff>>>();
  const [error, setError] = useState("");
  const close = () => { diffRequest.value = null; };
  useEffect(() => {
    let live = true;
    void api.gitDiff(path).then((result) => { if (live) setDiff(result); },
      (error) => { if (live) setError(errorText(asError(error).code)); });
    return () => { live = false; };
  }, [path]);
  return <dialog ref={ref} class="workflow-dialog git-difference" aria-labelledby="git-diff-title"
    onKeyDown={(e) => e.stopPropagation()} onCancel={(e) => { e.preventDefault(); close(); }}>
    <h2 id="git-diff-title">{t("gitDiff")}</h2>
    <div class="body">
      {error ? <p role="alert">{error}</p> : !diff ? <p role="status">{t("loading")}</p> : <>
        <p><code>{diff.path}</code></p>
        {diff.limited && <p class="muted">{t("gitDiffLimited")}</p>}
        {(!diff.staged && !diff.unstaged && diff.untracked === null) && <p>{t("gitDiffEmpty")}</p>}
        {(["staged", "unstaged", "untracked"] as const).map((kind) => {
          const text = diff[kind];
          if (!text) return null;
          return <section key={kind}><h3>{t(kind === "staged" ? "gitStaged" : kind === "unstaged" ? "gitUnstaged" : "gitUntracked")}</h3>
            <pre>{text.split("\n").map((line, i) => <span key={i}
              class={kind !== "untracked" && line.startsWith("+") ? "diff-add" : kind !== "untracked" && line.startsWith("-") ? "diff-delete" : ""}>
              {line}{"\n"}
            </span>)}</pre>
          </section>;
        })}
      </>}
    </div>
    <div class="actions">
      {diff && <button class="standard" onClick={() => void navigator.clipboard.writeText(diff.path).catch((e) => setError(String(e)))}>
        {t("gitRelativePath")}
      </button>}
      <button class="primary" onClick={close}>{t("close")}</button>
    </div>
  </dialog>;
}
