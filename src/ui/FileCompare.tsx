import { getCurrentWindow } from "@tauri-apps/api/window";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import { api, type ComparedFile, type EditableText } from "../api";
import { number } from "../format";
import { errorText, t } from "../i18n";
import { layout } from "../layout";
import { copyBlock, lineRange, type Change, type Column } from "../lineCompare";
import { previewKind } from "../preview";
import { asError, settings } from "../store";
import { editorEncodingName, endingOf } from "../textEditing";
import { Modal } from "./Modal";
import { Pictures } from "./Pictures";
import "../previewExtra.css";

type Files = [ComparedFile, ComparedFile];
type Session = ReturnType<typeof import("./TextEditorEngine").createComparison>;
type Props = { files: Files; close: (saved: boolean) => void };
const columns = [0, 1] as const;

function Names({ files }: { files: Files }) {
  return <div class="comparison-names">{files.map(file =>
    <strong class="path" key={file.path} title={file.path}>{file.path.startsWith("\0") ? file.name : file.path}</strong>)}</div>;
}

/** Images also get an exact file comparison, independent of the zoom level. */
function ByteCompare({ files, images }: { files: Files; images: boolean }) {
  const [result, setResult] = useState<string>();
  useEffect(() => {
    let alive = true;
    let job: number | undefined;
    void api.agentStart().then(async id => {
      if (!alive) return;
      job = id;
      const at = await api.compareBytes(id, files[0].path, files[1].path);
      if (alive) setResult(at === null ? t("compareIdentical") : t("compareOffset", number(at), at.toString(16).toUpperCase()));
    }).catch(e => { if (alive) setResult(errorText(asError(e).code)); }).finally(() => { job = undefined; });
    return () => {
      alive = false;
      if (job !== undefined) void api.jobCancel(job).catch(() => {});
    };
  }, [files]);
  return <>
    <p role="status">{result ?? t("compareCheckingBytes")}</p>
    {images && <Pictures rows={files} />}
  </>;
}

export function FileCompare({ files, close }: Props) {
  const [documents, setDocuments] = useState<[EditableText, EditableText]>();
  const [error, setError] = useState("");
  const kinds = files.map(f => previewKind(f.ext, settings.value?.preview));
  const images = kinds.every(kind => kind === "image");
  const [binary, setBinary] = useState(() => kinds.some(kind =>
    !["text", "auto", "markdown", "json", "html", "none"].includes(kind)));
  useEffect(() => {
    if (binary) return;
    let alive = true;
    void Promise.all([api.openTextEditor(files[0].path), api.openTextEditor(files[1].path)]).then(pair => {
      if (alive) setDocuments(pair);
    }).catch(e => {
      if (!alive) return;
      const code = asError(e).code;
      if (code === "unsupported" || code === "tooLarge") setBinary(true);
      else setError(errorText(code));
    });
    return () => { alive = false; };
  }, [files, binary]);

  if (documents) return <TextCompare files={files} initial={documents} close={close} />;
  const cancel = () => close(false);
  return <Modal title={t("compareFiles")} class={images ? "comparison" : "comparison compact-comparison"} onCancel={cancel}
    actions={<button class="standard" onClick={cancel}>{t("close")}</button>}>
    <Names files={files} />
    {error ? <p role="alert">{error}</p> : binary ? <ByteCompare files={files} images={images} /> : <p>{t("loading")}</p>}
  </Modal>;
}

function TextCompare({ files, initial, close }: Props & { initial: [EditableText, EditableText] }) {
  const host = useRef<HTMLDivElement>(null);
  const [session, setSession] = useState<Session>();
  const [saved, setSaved] = useState(initial);
  const [texts, setTexts] = useState<[string, string]>([initial[0].text, initial[1].text]);
  const [trim, setTrim] = useState(false);
  const [fold, setFold] = useState(false);
  const [changes, setChanges] = useState<Change[]>();
  const [index, setIndex] = useState(0);
  const [saving, setSaving] = useState(false);
  const [discard, setDiscard] = useState(false);
  const [error, setError] = useState("");
  const current = useRef<Change[]>([]);
  const dirty = columns.map(i => texts[i] !== saved[i].text);
  const pending = dirty.some(Boolean);
  const endings = useMemo(() => texts.map(endingOf), [texts]);
  const count = changes?.length ?? 0;
  const at = Math.min(index, Math.max(0, count - 1));
  const change = changes?.[at];
  const exit = () => close(saved !== initial);
  const cancel = () => {
    if (saving) return;
    if (pending) setDiscard(!discard);
    else exit();
  };

  useEffect(() => {
    if (!pending) return;
    const unload = (event: BeforeUnloadEvent) => event.preventDefault();
    window.addEventListener("beforeunload", unload);
    const unlisten = getCurrentWindow().onCloseRequested(event => {
      event.preventDefault();
      setDiscard(true);
    }).catch(() => undefined);
    return () => {
      window.removeEventListener("beforeunload", unload);
      void unlisten.then(stop => stop?.());
    };
  }, [pending]);

  useEffect(() => {
    let alive = true;
    let view: Session | undefined;
    void import("./TextEditorEngine").then(engine => {
      if (!alive) return;
      view = engine.createComparison(host.current!, layout.peek().editorFont, list => {
        current.current = list;
        setChanges(list);
        setIndex(i => Math.min(i, Math.max(0, list.length - 1)));
      }, (side, line) => {
        const found = current.current.findIndex(c => {
          const [first, end] = lineRange(c, side);
          return first < line && line <= end;
        });
        if (found >= 0) setIndex(found);
      });
      setSession(view);
    }).catch(e => { if (alive) setError(errorText(asError(e).code)); });
    return () => { alive = false; view?.dispose(); };
  }, []);

  useLayoutEffect(() => {
    current.current = [];
    setChanges(undefined);
    session?.show(texts, trim, fold);
  }, [session, texts, trim, fold]);
  useLayoutEffect(() => {
    if (change) session?.highlight(columns.map(i => lineRange(change, i)));
  }, [session, change]);

  const replace = (i: Column, text: string) => {
    setError("");
    setTexts(i ? [texts[0], text] : [text, texts[1]]);
  };
  const save = async (i: Column) => {
    setSaving(true);
    setError("");
    const { encoding, revision } = saved[i];
    try {
      const next = await api.saveTextEditor(files[i].path, revision, texts[i], encoding);
      const updated: EditableText = { encoding, revision: next, text: texts[i] };
      setSaved(i ? [saved[0], updated] : [updated, saved[1]]);
      setDiscard(false);
    } catch (e) {
      const code = asError(e).code;
      setError(code === "unsupported" ? t("textEditorCannotEncode", editorEncodingName(encoding)) : errorText(code));
    } finally {
      setSaving(false);
    }
  };
  const status = !changes ? t("loading") : count ? t("comparePosition", number(at + 1), number(count))
    : pending ? t("viewSame") : saved[0].revision === saved[1].revision ? t("compareIdentical") : t("compareSameText");

  return <Modal title={t("compareFiles")} class="comparison" onCancel={cancel} actions={<>
    {error && <span class="warning grow" role="alert">{error}</span>}
    {discard && pending ? <>
      <span>{t("textEditorUnsaved")}</span>
      <button class="danger" disabled={saving} onClick={exit}>{t("textEditorDiscard")}</button>
      <button class="standard" onClick={() => setDiscard(false)}>{t("cancel")}</button>
    </> : <button class="standard" onClick={cancel} disabled={saving}>{t("close")}</button>}
  </>}>
    <div class="comparison-tools">
      <button class="standard" disabled={!count} onClick={() => setIndex((at + count - 1) % count)}>↑ {t("viewPrev")}</button>
      <span role="status">{status}</span>
      <button class="standard" disabled={!count} onClick={() => setIndex((at + 1) % count)}>{t("viewNext")} ↓</button>
      <div class="grow" />
      <label><input type="checkbox" checked={trim} onChange={e => setTrim(e.currentTarget.checked)} />{t("compareTrim")}</label>
      <label><input type="checkbox" checked={fold} onChange={e => setFold(e.currentTarget.checked)} />{t("compareFold")}</label>
    </div>
    <Names files={files} />
    <div class="comparison-names">
      {columns.map(i => {
        const ending = endings[i];
        return <div key={i} class="comparison-tools">
          <small class="grow">{editorEncodingName(saved[i].encoding)} {ending === "mixed" ? t("previewEndingMixed") : ending}</small>
          <button class="standard" disabled={!change || saving || discard}
            onClick={() => change && replace(i, copyBlock(texts, change, i))}>{t(i ? "compareCopyRight" : "compareCopyLeft")}</button>
          {dirty[i] && <>
            <button class="standard" disabled={saving || discard} onClick={() => replace(i, saved[i].text)}>{t("compareReset")}</button>
            <button class="primary" disabled={saving || discard} onClick={() => void save(i)}>{t(i ? "compareSaveRight" : "compareSaveLeft")}</button>
          </>}
        </div>;
      })}
    </div>
    <div class="text-editor-host" ref={host} />
  </Modal>;
}
