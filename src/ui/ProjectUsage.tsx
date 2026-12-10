import { useEffect, useState } from "preact/hooks";
import { api } from "../api";
import type { SavedScan } from "../api";
import { bytes, dateTime } from "../format";
import { errorText, t } from "../i18n";
import { asError, fail, navigate } from "../store";
import type { Tab } from "../store";
import { useJob } from "./useJob";

const groups = ["projectSource", "projectDependencies", "projectBuild", "projectData", "projectOutput", "projectOther"] as const;
const defaults = [
  "src,lib,tests,*.js,*.ts,*.tsx,*.py,*.r,*.rs,*.go,*.java,*.cpp,*.sql,*.ipynb",
  "node_modules,.venv,venv,vendor,packages",
  "target,dist,build,out,bin,obj,.next",
  "data,raw,datasets,*.csv,*.tsv,*.parquet,*.jsonl,*.ndjson",
  "output,outputs,results,artifacts,checkpoints,models",
];

function loadRules(key: string): string[] {
  try {
    const value = JSON.parse(localStorage.getItem(key) ?? "null");
    if (Array.isArray(value) && value.length === defaults.length && value.every((item) => typeof item === "string")) return value;
  } catch { /* The defaults still work when settings are unavailable. */ }
  return defaults;
}

const change = (now: number, before: number) => now === before ? bytes(0) : `${now > before ? "+" : "−"}${bytes(Math.abs(now - before))}`;

export function ProjectUsage({ scan, tab }: { scan: NonNullable<Tab["scan"]>; tab: number }) {
  const key = "folderai.project." + scan.root;
  const [rules, setRules] = useState(() => loadRules(key));
  const [saved, setSaved] = useState<SavedScan[]>([]);
  const [baseline, setBaseline] = useState<number | null>(null);
  const [result, setResult] = useState<Awaited<ReturnType<typeof api.projectUsage>>>();
  const [error, setError] = useState("");
  const { running, run, stop } = useJob();
  useEffect(() => {
    let live = true;
    if (scan.status !== "running") void api.scanSaved(scan.scan).then((items) => {
      if (live) setSaved(items.filter((item) => !item.day));
    }, (e) => {
      if (live) setError(errorText(asError(e).code));
    });
    return () => { live = false; };
  }, [scan.scan, scan.status]);
  const measure = async () => {
    setError("");
    setResult(undefined);
    try {
      localStorage.setItem(key, JSON.stringify(rules));
      setResult(await run((job) => api.projectUsage(job, scan.scan, baseline, rules)));
    } catch (e) {
      setError(errorText(asError(e).code));
    }
  };
  return <section class="space-panel">
    <div class="space-bar">
      <label>{t("projectBaseline")} <select value={baseline ?? ""} disabled={!!running} onChange={(e) => {
        setBaseline(e.currentTarget.value ? Number(e.currentTarget.value) : null);
        setResult(undefined);
      }}>
        <option value="">{t("projectCurrentOnly")}</option>
        {saved.map((item) => <option key={item.savedMs} value={item.savedMs}>{dateTime(item.savedMs)}</option>)}
      </select></label>
      <button class="standard" disabled={scan.status === "running"} onClick={running ? stop : () => void measure()}>
        {t(running ? "cancel" : "projectMeasure")}
      </button>
    </div>
    {scan.status === "running" && <p class="muted">{t("spaceAfterScan")}</p>}
    <details>
      <summary>{t("projectRules")}</summary>
      <p class="muted">{t("projectRulesHelp")}</p>
      <div class="project-rules">{rules.map((rule, i) => (
        <label key={groups[i]}>{t(groups[i])}
          <input disabled={!!running} value={rule} maxLength={1000} onInput={(e) => {
            setRules(rules.map((entry, j) => i === j ? e.currentTarget.value : entry));
            setResult(undefined);
          }} />
        </label>
      ))}</div>
    </details>
    {error && <p role="alert">{error}</p>}
    {running && <p role="status">{t("computing")}</p>}
    {result && <>
      {result.partial && <p class="warning">{t("partial")}</p>}
      <ul class="space-list">{result.totals.map((size, i) => (
        <li class="space-item" key={groups[i]}><span class="path">{t(groups[i])}</span>
          <strong>{bytes(size)}</strong>{result.before && <span>{change(size, result.before[i])}</span>}
        </li>
      ))}</ul>
      {!!result.folders.length && <h3>{t(result.before ? "projectChangedFolders" : "projectFolders")}</h3>}
      <ul class="space-list">{result.folders.map(({ path, size, before }) => <li class="space-item" key={path}>
        <button class="link path" title={path} onClick={() => void navigate(tab, path).catch(fail)}>
          {path.slice(scan.root.length).replace(/^[\\/]/, "") || path}
        </button>
        <strong>{bytes(size)}</strong>{before !== null && <span>{change(size, before)}</span>}
      </li>)}</ul>
    </>}
  </section>;
}
