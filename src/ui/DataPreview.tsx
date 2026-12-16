import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { api } from "../api";
import type { PathKey } from "../api";
import { bytes, number } from "../format";
import { errorText, t } from "../i18n";
import { asError } from "../store";
import { at } from "../csvGrid";
import type { Selection } from "../csvGrid";
import { DataGrid } from "./DataGrid";
import { chosenEncoding, EncodingPicker } from "./EncodingPicker";
import { Glyph } from "./Icon";

type Task<T> = (id: number) => Promise<T>;

function usePreviewJob<T>(task: Task<T> | null, identity: string) {
  const [value, setValue] = useState<T | null>(null);
  const [error, setError] = useState("");
  const [job, setJob] = useState<number | null>(null);
  const [progress, setProgress] = useState(0);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    if (!task) {
      setBusy(false);
      return;
    }
    let live = true;
    let id: number | null = null;
    setValue(null);
    setError("");
    setProgress(0);
    setBusy(true);
    const run = async () => {
      try {
        const next = await api.agentStart();
        if (!live) return;
        id = next;
        setJob(next);
        const result = await task(next);
        if (live) setValue(result);
      } catch (e) {
        if (live) setError(errorText(asError(e).code));
      } finally {
        id = null;
        if (live) {
          setJob(null);
          setBusy(false);
        }
      }
    };
    void run();
    const timer = window.setInterval(() => {
      if (id !== null) void api.jobStatus(id).then((status) => {
        if (status && live) setProgress(status.copied);
      }, () => {});
    }, 300);
    return () => {
      live = false;
      clearInterval(timer);
      if (id !== null) void api.jobCancel(id).catch(() => {});
      setJob(null);
    };
  }, [identity]);
  return { value, error, busy, progress, cancel: job === null ? undefined : () => void api.jobCancel(job).catch(() => {}) };
}

export function DataPreview({ path, ext, onEdit }: { path: PathKey; ext: string; onEdit?: () => void }) {
  const chosen = chosenEncoding(path);
  const state = usePreviewJob((id) => api.dataSample(id, path, chosen), `${path}|${chosen ?? ""}`);
  const [selection, setSelection] = useState<Selection>(at(0, 0));
  const [countRequest, countAgain] = useState(0);
  const count = usePreviewJob(countRequest ? (id) => api.dataCount(id, path) : null, `${path}|${countRequest}`);
  const data = state.value;
  const total = data?.totalRows ?? count.value;
  return (
    <>
      <div class="preview-bar">
        <strong>{t("dataSample")}</strong>
        {data && total !== null && <span>{t("dataRows", number(data.rows.length), number(total))}</span>}
        {(ext === "csv" || ext === "tsv") && <span>{t("dataHeader")}</span>}
        {state.busy && <span role="status">{t("loading")}</span>}
        {state.cancel && <button class="standard" onClick={state.cancel}>{t("cancel")}</button>}
        {data && total === null && (count.busy
          ? <span role="status">{t("computing")}</span>
          : <button class="standard" onClick={() => countAgain(countRequest + 1)}>{t("dataCount")}</button>)}
        {count.cancel && <button class="standard" onClick={count.cancel}>{t("cancel")}</button>}
        <span class="grow" />
        {data?.encoding && <EncodingPicker id="data-encoding" path={path} detected={data.encoding} />}
        {onEdit && <>
          <button id="preview-edit-table" class="text-edit-button" title={t("tableEdit")} onClick={onEdit}>
            <Glyph name="edit" /> {t("edit")}
          </button>
        </>}
      </div>
      {state.error && <p role="alert">{state.error}</p>}
      {count.error && <p role="alert">{count.error}</p>}
      {data && (
        <>
          {data.columns.length > 0 && (
            <DataGrid
              rows={data.rows} header={data.columns} selection={selection} onSelect={setSelection} label={t("dataSample")}
              columns={data.columns.map((name, i) => ({ name: name || number(i + 1), type: data.types[i] }))}
            />
          )}
          {data.rows.length === 0 && <p>{t("dataEmpty")}</p>}
          {data.limited && <small class="muted">{t("dataLimited")}</small>}
        </>
      )}
    </>
  );
}

export function LogPreview({ path }: { path: PathKey }) {
  const [follow, setFollow] = useState(false);
  const [tail, setTail] = useState("");
  const [error, setError] = useState("");
  const [input, setInput] = useState("");
  const [query, setQuery] = useState({ text: "", revision: 0 });
  const scroller = useRef<HTMLPreElement>(null);
  const state = usePreviewJob(query.text ? (id) => api.logSearch(id, path, query.text) : null, `${path}|${query.revision}`);
  useEffect(() => {
    let live = true;
    let timer: number;
    const read = async () => {
      try {
        const text = await api.logTail(path);
        if (live) {
          setTail(text);
          setError("");
        }
      } catch (e) {
        if (live) setError(errorText(asError(e).code));
      } finally {
        if (live && follow) timer = window.setTimeout(read, 1000);
      }
    };
    if (!query.text) void read();
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [path, follow, query.text]);
  useLayoutEffect(() => {
    const element = scroller.current;
    if (element) element.scrollTop = element.scrollHeight;
  }, [tail, query.text]);
  return (
    <>
      <form class="preview-bar" onSubmit={(e) => {
        e.preventDefault();
        if (input.trim()) setQuery({ text: input, revision: query.revision + 1 });
      }}>
        <input value={input} maxLength={256} onInput={(e) => setInput(e.currentTarget.value)}
          placeholder={t("logFind")} aria-label={t("logFind")} />
        <button class="standard" disabled={!input.trim() || state.busy}>{t("pageSearch")}</button>
        {query.text ? (
          <button type="button" class="standard" onClick={() => setQuery({ text: "", revision: query.revision + 1 })}>{t("logTail")}</button>
        ) : (
          <label><input type="checkbox" checked={follow} onChange={(e) => setFollow(e.currentTarget.checked)} /> {t("logFollow")}</label>
        )}
        {query.text && state.cancel && <button type="button" class="standard" onClick={state.cancel}>{t("cancel")}</button>}
      </form>
      {query.text ? (
        <>
          {state.busy && <p role="status">{t("loading")} {bytes(state.progress)}</p>}
          {state.error && <p role="alert">{state.error}</p>}
          <div class="structured-scroll">
            {state.value?.lines.map(([line, text]) => <div class="log-match" key={line}><small>{number(line)}</small><code>{text}</code></div>)}
            {state.value?.lines.length === 0 && <p>{t("logNoMatches")}</p>}
          </div>
          {state.value?.limited && <small class="muted">{t("logMatchLimit")}</small>}
        </>
      ) : (
        <>
          {error && <p role="alert">{error}</p>}
          <pre ref={scroller} class="structured-scroll" tabIndex={0} aria-label={t("logTail")}>{tail}</pre>
        </>
      )}
    </>
  );
}
