import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { api, type ComparedFile, type EditableText } from "../api";
import CompareWorker from "../compare.worker?worker";
import { dateTime, number } from "../format";
import { normalize } from "../highlight";
import { errorText, t } from "../i18n";
import { layout } from "../layout";
import { shortcut } from "../os";
import { asError, closeComparison, comparisonId, createText, dialog, notify, patchComparison, saveText, type ComparisonTab } from "../store";
import { editorEncodingName, lineEnding, withEnding } from "../textEditing";
import type { Choice, Chunk, Sources, State } from "../threeWay";
import { Glyph } from "./Icon";
import { openAt } from "./Menu";
import type { Item } from "./commands";

type Props = { tab: ComparisonTab };
type Documents = [left: EditableText, base: EditableText, right: EditableText];
type Session = ReturnType<typeof import("./TextEditorEngine").createMerge>;
const versions = ["left", "base", "right"] as const;
const LABEL = { left: "mergeLeft", base: "mergeBase", right: "mergeRight" } as const;

/** Two files and the version both came from, merged into one text that is saved in place of one of the three, or as a new file. */
export function FileMerge({ tab }: Props) {
  const [generation, setGeneration] = useState(0);
  const reload = () => {
    if (tab.dirty) notify(t("textEditorUnsaved"));
    else if (!tab.saving) setGeneration(n => n + 1);
  };
  useLayoutEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (comparisonId.peek() !== tab.id || dialog.peek()) return;
      if (e.key !== "F5" && !((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "r")) return;
      e.preventDefault();
      e.stopPropagation();
      reload();
    };
    window.addEventListener("keydown", key, true);
    return () => window.removeEventListener("keydown", key, true);
  }, [tab.id, tab.dirty, tab.saving]);
  return <MergeContent key={generation} tab={tab} reload={reload} />;
}

function MergeContent({ tab, reload }: Props & { reload: () => void }) {
  const files: ComparedFile[] = [tab.files[0], tab.merge!.base, tab.files[1]];
  const [read, setRead] = useState<{ documents: Documents; sources: Sources; chunks: Chunk[] }>();
  const [error, setError] = useState("");
  useEffect(() => {
    let alive = true;
    const worker = new CompareWorker();
    void Promise.all(files.map(file => api.openTextEditor(file.path))).then(opened => {
      if (!alive) return;
      const documents = opened as Documents;
      const [left, base, right] = documents.map(document => normalize(document.text).split("\n"));
      const sources = { left, base, right };
      worker.onmessage = (e: MessageEvent<Chunk[] | undefined>) => {
        if (!alive) return;
        if (e.data) setRead({ documents, sources, chunks: e.data });
        else setError(t("mergeTooDifferent"));
      };
      worker.onerror = () => { if (alive) setError(t("mergeTooDifferent")); };
      worker.postMessage({ merge: sources });
    }).catch(e => {
      if (!alive) return;
      const code = asError(e).code;
      setError(code === "tooLarge" ? t("mergeTooLarge") : code === "unsupported" ? t("mergeTextOnly") : errorText(code));
    });
    return () => { alive = false; worker.terminate(); };
  }, []);
  if (read) return <MergeWork tab={tab} files={files} {...read} reload={reload} />;
  return <>
    <div class="comparison-tools"><strong>{t("mergeTitle")}</strong></div>
    {error ? <p role="alert">{error}</p> : <p role="status">{t("loading")}</p>}
  </>;
}

function MergeWork({ tab, files, documents, sources, chunks, reload }: Props & {
  files: ComparedFile[]; documents: Documents; sources: Sources; chunks: Chunk[]; reload: () => void;
}) {
  const { id, saving, discard } = tab;
  const into = versions.indexOf(tab.merge!.into as typeof versions[number]);
  // A new file takes the left's encoding and line ends.
  const model = documents[Math.max(0, into)];
  const target = into >= 0 ? files[into].path : tab.merge!.output!;
  const targetName = target.split(/[\\/]/).at(-1)!;
  const hosts = versions.map(() => useRef<HTMLDivElement>(null));
  const result = useRef<HTMLDivElement>(null);
  const [session, setSession] = useState<Session>();
  const [states, setStates] = useState<State[]>([]);
  const [at, setAt] = useState(0);
  const [only, setOnly] = useState(false);
  const [dirty, setDirty] = useState(false);
  const [revision, setRevision] = useState<string>();
  const [asking, setAsking] = useState(false);
  const [error, setError] = useState("");
  const reveal = useRef(true);
  const locked = saving || !!discard;

  useEffect(() => {
    let alive = true;
    let view: Session | undefined;
    void import("./TextEditorEngine").then(engine => {
      if (!alive) return;
      view = engine.createMerge([...hosts.map(host => host.current!), result.current!], layout.peek().editorFont, files, sources, chunks,
        [files[0].path, files[2].path], {
          update: setStates,
          edit(changed) {
            setDirty(changed);
            patchComparison(id, { dirty: changed });
          },
          pick: setAt,
        });
      setSession(view);
    }).catch(e => { if (alive) setError(errorText(asError(e).code)); });
    return () => { alive = false; view?.dispose(); };
  }, []);

  const changed = session?.changed ?? [];
  const unresolved = states.filter(state => state === "conflict").length;
  const stops = changed.flatMap((chunk, i) => (!only || chunk.kind === "conflict" ? [i] : []));
  useLayoutEffect(() => {
    session?.show(at, reveal.current);
    reveal.current = false;
  }, [session, at, states]);
  useLayoutEffect(() => session?.lock(locked), [session, locked]);

  const go = (step: 1 | -1) => {
    if (!stops.length) return;
    const next = step > 0 ? stops.find(i => i > at) ?? stops[0] : stops.findLast(i => i < at) ?? stops.at(-1)!;
    reveal.current = true;
    // The same one again still comes into view.
    if (next === at) session?.show(at, true);
    setAt(next);
  };
  const take = (choice: Choice, all = false) => {
    if (!session || locked) return;
    reveal.current = true;
    if (all) states.forEach((state, i) => { if (state === "conflict") session.take(i, choice); });
    else session.take(at, choice);
  };
  const save = async (anyway = false) => {
    if (!session || locked || (!dirty && revision !== undefined)) return;
    if (unresolved && !anyway) return setAsking(true);
    setAsking(false);
    setError("");
    patchComparison(id, { saving: true });
    const { encoding, text: before } = model;
    try {
      const text = withEnding(session.text(), lineEnding(before, lineEnding(documents[0].text, "\n")));
      const merge = tab.merge!;
      let name = targetName;
      if (into >= 0) setRevision(await saveText(files[into].path, revision ?? documents[into].revision, text, encoding));
      else if (revision ?? merge.written) {
        const written = await saveText(target, (revision ?? merge.written)!, text, encoding);
        setRevision(written);
        patchComparison(id, { merge: { ...merge, written } });
      } else {
        const made = await createText(target, text, encoding);
        name = made.path.split(/[\\/]/).at(-1)!;
        setRevision(made.revision);
        patchComparison(id, { merge: { ...merge, output: made.path, written: made.revision } });
      }
      session.remember();
      notify(t("mergeSaved", name));
    } catch (e) {
      const code = asError(e).code;
      setError(code === "unsupported" ? t("textEditorCannotEncode", editorEncodingName(encoding)) : errorText(code));
    } finally {
      patchComparison(id, { saving: false });
    }
  };
  useLayoutEffect(() => {
    const keys = (e: KeyboardEvent) => {
      if (comparisonId.peek() !== id || dialog.peek()) return;
      const ctrl = e.ctrlKey || e.metaKey;
      if (e.key === "Escape" && (discard || asking)) {
        if (discard) patchComparison(id, { discard: false });
        setAsking(false);
      } else if (ctrl && !e.altKey && e.key.toLowerCase() === "s") void save();
      else if (!ctrl && !e.altKey && e.key === "F7") go(e.shiftKey ? -1 : 1);
      else if (ctrl && e.altKey && e.key === "ArrowLeft") take("left");
      else if (ctrl && e.altKey && e.key === "ArrowRight") take("right");
      else if (ctrl && e.altKey && e.key === "ArrowUp") take("base");
      else if (ctrl && e.altKey && e.key === "ArrowDown") take("both");
      else if (ctrl && !e.altKey && e.key.toLowerCase() === "f" && !locked) session?.find();
      // In an editor these are its own; elsewhere, after a button was pressed, they are the result's.
      else if (ctrl && !e.altKey && ["z", "y"].includes(e.key.toLowerCase()) && !locked && !document.activeElement?.closest(".monaco-editor")) {
        session?.run(e.key.toLowerCase() === "y" || e.shiftKey ? "redo" : "undo");
      } else return;
      e.preventDefault();
      e.stopPropagation();
    };
    window.addEventListener("keydown", keys, true);
    return () => window.removeEventListener("keydown", keys, true);
  });

  const here = changed[at];
  const tool = (glyph: Parameters<typeof Glyph>[0]["name"], label: string, run: () => void, disabled = false, title = label) =>
    <button class="compare-tool" title={title} disabled={disabled} onClick={run}><Glyph name={glyph} /><span>{label}</span></button>;
  const choice = (name: Choice, key: "mergeTakeLeft" | "mergeTakeBase" | "mergeTakeRight" | "mergeTakeBoth", glyph: Parameters<typeof Glyph>[0]["name"], keys: string) =>
    <button class={`compare-tool merge-take ${name}`} aria-pressed={states[at] === name} disabled={!here || locked}
      title={`${t(key)} (${shortcut(keys)})`} onClick={() => take(name)}><Glyph name={glyph} /><span>{t(key)}</span></button>;
  const allItems = (): Item[] => [
    { label: t("mergeAllLeft"), disabled: !unresolved, run: () => take("left", true) },
    { label: t("mergeAllRight"), disabled: !unresolved, run: () => take("right", true) },
  ];
  const position = stops.indexOf(at);
  return <>
    <div class="compare-toolbar">
      {tool("up", t("viewPrev"), () => go(-1), !stops.length, `${t("viewPrev")} (Shift+F7)`)}
      {tool("down", t("viewNext"), () => go(1), !stops.length, `${t("viewNext")} (F7)`)}
      <strong class="compare-status" role="status">
        {!session ? t("loading") : !changed.length ? t("mergeNothing")
          : `${t("mergeChanges", position < 0 ? "–" : number(position + 1), number(stops.length))} · ${unresolved ? t("mergeConflictsLeft", number(unresolved)) : t("mergeNoConflicts")}`}
      </strong>
      <label class="merge-only"><input type="checkbox" checked={only} onChange={() => setOnly(!only)} />{t("mergeOnlyConflicts")}</label>
      <span class="compare-divider" />
      {choice("left", "mergeTakeLeft", "back", "Ctrl+Alt+←")}
      {choice("base", "mergeTakeBase", "up", "Ctrl+Alt+↑")}
      {choice("right", "mergeTakeRight", "forward", "Ctrl+Alt+→")}
      {choice("both", "mergeTakeBoth", "down", "Ctrl+Alt+↓")}
      <button class="compare-tool" aria-haspopup="menu" disabled={!unresolved || locked} onClick={e => {
        const box = e.currentTarget.getBoundingClientRect();
        openAt(box.left, box.bottom + 2, allItems(), undefined, e.currentTarget);
      }}><Glyph name="list" /><span>{t("mergeAll")} ▾</span></button>
      <span class="grow" />
      <button title={`${t("compareAgain")} (F5)`} class="compare-tool" disabled={tab.dirty || saving} onClick={reload}>
        <Glyph name="refresh" /><span>{t("compareAgainShort")}</span>
      </button>
    </div>
    <div class="compare-heads merge-heads">
      {versions.map((version, i) => <div key={version} class={`merge-head ${version}`}>
        <div class="compare-path">
          <b class="merge-role">{t(LABEL[version])}</b>
          <strong class="text" title={files[i].path}>{files[i].name}</strong>
        </div>
        <div class="compare-info">
          {files[i].modified ? <span>{dateTime(files[i].modified)}</span> : null}
          <span>{editorEncodingName(documents[i].encoding)}</span>
          <span>{number(sources[version].length)} {t("textLines")}</span>
          {i === into && <span class="newer">{t("mergeTarget")}</span>}
        </div>
      </div>)}
    </div>
    <div class="compare-work merge-work">
      <div class="merge-sources">{versions.map((version, i) => <div key={version} ref={hosts[i]} />)}</div>
      <div class="compare-heads merge-result-head">
        <div>
          <div class="compare-path">
            <b class="merge-role">{t("mergeResult")}</b>
            <strong class="path" title={target}>{dirty && "● "}{target}</strong>
            {into < 0 && <span class="muted">{tab.merge!.written ? t("mergeTarget") : t("mergeNewFile")}</span>}
            {here && states[at] && <span class={`merge-state ${states[at]}`}>{t(`mergeState_${states[at]}`)}</span>}
            <button class="icon" title={t("textFind")} aria-label={t("textFind")} onClick={() => session?.find()}><Glyph name="search" /></button>
            <button class="icon" disabled={locked} title={t("undo")} aria-label={t("undo")} onClick={() => session?.run("undo")}><Glyph name="undo" /></button>
            <button class="icon" disabled={locked} title={t("redo")} aria-label={t("redo")} onClick={() => session?.run("redo")}><Glyph name="redo" /></button>
            <button class={dirty || revision === undefined ? "icon primary" : "icon"} disabled={locked || !session || (!dirty && revision !== undefined)}
              title={`${t("mergeSave")} (${shortcut("Ctrl+S")})`} aria-label={t("mergeSave")} onClick={() => void save()}><Glyph name="save" /></button>
          </div>
        </div>
      </div>
      <div class="merge-result" ref={result} />
    </div>
    {error && <span class="warning" role="alert">{error}</span>}
    {asking && <div class="comparison-tools warning" role="alert">
      <strong class="grow">{t("mergeUnresolved", number(unresolved))}</strong>
      <button class="danger" onClick={() => void save(true)}>{t("mergeSaveAnyway")}</button>
      <button class="standard" onClick={() => setAsking(false)}>{t("cancel")}</button>
    </div>}
    {discard && <div class="comparison-tools warning" role="alert">
      <strong class="grow">{t("textEditorUnsaved")}</strong>
      <button class="danger" disabled={saving} onClick={() => closeComparison(id, true)}>{t("textEditorDiscard")}</button>
      <button class="standard" onClick={() => patchComparison(id, { discard: false })}>{t("cancel")}</button>
    </div>}
  </>;
}
