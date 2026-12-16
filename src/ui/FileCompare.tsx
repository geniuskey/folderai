import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import { api, type ComparedFile, type EditableText } from "../api";
import { exact, type Rules } from "../compareRules";
import { refreshResults, showResults } from "../folderCompare";
import { number } from "../format";
import { errorText, t } from "../i18n";
import { layout } from "../layout";
import { differenceReport, lineRange, type Change, type Column } from "../lineCompare";
import { shortcut } from "../os";
import { previewKind } from "../preview";
import {
  asError, closeComparison, comparing, comparisonId, dialog, fail, notify, patchComparison, settings, type ComparisonTab,
} from "../store";
import { editorEncodingName, endingOf } from "../textEditing";
import { Glyph } from "./Icon";
import { findByte, HexCompare } from "./HexCompare";
import { TableCompare } from "./TableCompare";
import { Pictures } from "./Pictures";
import "../previewExtra.css";

type Files = [ComparedFile, ComparedFile];
type Session = ReturnType<typeof import("./TextEditorEngine").createComparison>;
type Props = { tab: ComparisonTab };
const columns = [0, 1] as const;
const pathOf = (file: ComparedFile) => file.path.startsWith("\0") ? file.name : file.path;

function Names({ files }: { files: Files }) {
  return <div class="comparison-names">{files.map(file =>
    <strong class="path" key={file.path} title={pathOf(file)}>{pathOf(file)}</strong>)}</div>;
}

/** Images also get an exact file comparison, independent of the zoom level. */
function ByteCompare({ files, images }: { files: Files; images: boolean }) {
  const [first, setFirst] = useState<number | null>();
  const [error, setError] = useState("");
  const [hex, setHex] = useState(!images);
  useEffect(() => findByte(files, 0, false, setFirst, setError), [files]);
  return <>
    <div class="comparison-tools">
      <span role="status" class="grow">{error || (first === undefined ? t("compareCheckingBytes") :
        first === null ? t("compareIdentical") : t("compareOffset", number(first), first.toString(16).toUpperCase()))}</span>
      {images && <button class="standard" onClick={() => setHex(!hex)}>{hex ? t("kind_image") : "HEX"}</button>}
    </div>
    {!hex ? <Pictures rows={files} /> : first !== undefined && <HexCompare files={files} first={first} />}
  </>;
}

export function FileCompare({ tab }: Props) {
  const [generation, setGeneration] = useState(0);
  const reload = () => { if (!tab.dirty && !tab.saving) setGeneration(n => n + 1); };
  useLayoutEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (comparisonId.peek() !== tab.id || dialog.peek()) return;
      if (e.key !== "F5" && !((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "r")) return;
      e.preventDefault();
      e.stopPropagation();
      if (tab.dirty) notify(t("textEditorUnsaved"));
      else reload();
    };
    window.addEventListener("keydown", key, true);
    return () => window.removeEventListener("keydown", key, true);
  }, [tab.id, tab.dirty, tab.saving]);
  return <CompareContent key={generation} tab={tab} reload={reload} />;
}

function CompareContent({ tab, reload }: Props & { reload: () => void }) {
  const { files } = tab;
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
  }, [binary]);

  const actions = <>
    <button title={`${t("compareAgain")} (F5)`} aria-label={t("compareAgain")} class="icon" disabled={tab.dirty || tab.saving} onClick={reload}>
      <Glyph name="refresh" />
    </button>
    {comparing.value?.id != null && <button onClick={showResults}>{t("compareResults")}</button>}
  </>;
  if (documents) return <TextCompare tab={tab} initial={documents} actions={actions} />;
  return <>
    <div class="comparison-tools"><strong>{t("compareFiles")}</strong>{actions}</div>
    <Names files={files} />
    {error ? <p role="alert">{error}</p> : binary ? <ByteCompare files={files} images={images} /> : <p>{t("loading")}</p>}
  </>;
}

const category = (c: Change) => !c.originalEndLineNumber ? "compareRightOnly" : !c.modifiedEndLineNumber ? "compareLeftOnly" : "compare_differs";
const filters = ["compareAll", "compareLeftOnly", "compare_differs", "compareRightOnly"] as const;
type Filter = typeof filters[number];

/** The drawer renders only the rows in view, even for thousands of edits. */
function ChangeList({ session, changes, at, jump }: {
  session: Session; changes: Change[]; at: number; jump: (index: number) => void;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const height = 44;
  const [top, setTop] = useState(0);
  useLayoutEffect(() => {
    const box = ref.current!;
    const y = at * height;
    if (y < box.scrollTop || y + height > box.scrollTop + box.clientHeight) {
      box.scrollTop = Math.max(0, y - box.clientHeight / 2);
    }
    setTop(box.scrollTop);
  }, [changes, at]);
  const start = Math.max(0, Math.floor(top / height) - 3);
  return <div class="compare-list" ref={ref} onScroll={e => setTop(e.currentTarget.scrollTop)}>
    <div style={{ height: changes.length * height }}>
      {changes.slice(start, start + Math.ceil(innerHeight / height) + 6).map((c, n) => {
        const i = start + n;
        return <button key={i} style={{ top: i * height, height }} aria-current={at === i} onClick={() => jump(i)}>
          {columns.map(side => {
            const [a, b] = lineRange(c, side);
            return <span key={side} class="text">{a === b ? "—" : <><b>{side ? "+" : "−"} {a + 1}{b > a + 1 && "–" + b}</b>
              {session.line(side, a + 1).trim().slice(0, 100)}</>}</span>;
          })}
        </button>;
      })}
    </div>
  </div>;
}

function TextCompare({ tab, initial, actions }: Props & { initial: [EditableText, EditableText]; actions: preact.ComponentChildren }) {
  const { id, files, saving, discard } = tab;
  const host = useRef<HTMLDivElement>(null);
  const [session, setSession] = useState<Session>();
  const [saved, setSaved] = useState(initial);
  const [dirty, setDirty] = useState([false, false]);
  const [rules, setRules] = useState<Rules>(exact);
  const [fold, setFold] = useState(false);
  const [symbols, setSymbols] = useState(false);
  const [wrap, setWrap] = useState(false);
  const [alternate, setAlternate] = useState<"hex" | string[]>();
  const [list, setList] = useState(false);
  const [moves, setMoves] = useState(false);
  const [changes, setChanges] = useState<Change[]>();
  const [limited, setLimited] = useState(false);
  const [filter, setFilter] = useState<Filter>("compareAll");
  const [index, setIndex] = useState(0);
  const [error, setError] = useState("");
  const [focus, setFocus] = useState<Column>(1);
  const current = useRef<Change[]>([]);
  const reveal = useRef(true);
  const locked = saving || !!discard;
  const endings = useMemo(() => saved.map(d => endingOf(d.text)), [saved]);
  const visible = useMemo(() => changes?.filter(c => filter === "compareAll" || category(c) === filter) ?? [], [changes, filter]);
  const counts = useMemo(() => filters.map(f => f === "compareAll" ? changes?.length : changes?.filter(c => category(c) === f).length), [changes]);
  const count = visible.length;
  const at = Math.min(index, Math.max(0, count - 1));
  const change = visible[at];
  const go = (step: number) => {
    if (!count) return;
    const next = (at + step + count) % count;
    setIndex(next);
    session?.highlight(visible[next], true);
  };

  useEffect(() => {
    let alive = true;
    let view: Session | undefined;
    void import("./TextEditorEngine").then(engine => {
      if (!alive) return;
      view = engine.createComparison(host.current!, layout.peek().editorFont, files, initial.map(d => d.text), {
        update(list, limit) {
          setChanges(list);
          setLimited(!!limit);
        },
        focus: setFocus,
        edit(flags) {
          setDirty(flags);
          patchComparison(id, { dirty: flags.some(Boolean) });
        },
        pick(side, line) {
          const found = current.current.findIndex(c => {
            const [first, end] = lineRange(c, side);
            return first < line && line <= end;
          });
          if (found >= 0) setIndex(found);
        },
      });
      setSession(view);
    }).catch(e => { if (alive) setError(errorText(asError(e).code)); });
    return () => { alive = false; view?.dispose(); };
  }, []);

  useLayoutEffect(() => {
    reveal.current = true;
    session?.configure(rules);
  }, [session, rules]);
  useLayoutEffect(() => {
    session?.display(fold, symbols, wrap, moves, locked);
  }, [session, fold, symbols, wrap, moves, locked]);
  useLayoutEffect(() => {
    current.current = visible;
    if (!changes) return;
    setIndex(at);
    session?.highlight(change, reveal.current);
    reveal.current = false;
  }, [session, changes, visible, change, at]);

  const save = async (i: Column) => {
    if (!session || !dirty[i] || locked) return;
    patchComparison(id, { saving: true });
    setError("");
    const { encoding, revision } = saved[i];
    try {
      const text = session.text(i);
      const next = await api.saveTextEditor(files[i].path, revision, text, encoding);
      const updated = { encoding, revision: next, text };
      setSaved(i ? [saved[0], updated] : [updated, saved[1]]);
      session.remember(i);
      if (comparing.peek()?.roots) void refreshResults();
    } catch (e) {
      const code = asError(e).code;
      setError(code === "unsupported" ? t("textEditorCannotEncode", editorEncodingName(encoding)) : errorText(code));
    } finally {
      patchComparison(id, { saving: false });
    }
  };
  const merge = (i: Column, all = false) => {
    if (!change || !changes || locked) return;
    reveal.current = true;
    session?.merge(i, changes, all ? visible : [change]);
  };
  useLayoutEffect(() => {
    const keys = (e: KeyboardEvent) => {
      if (comparisonId.peek() !== id || dialog.peek() || alternate) return;
      const ctrl = e.ctrlKey || e.metaKey;
      if (discard && e.key === "Escape") patchComparison(id, { discard: false });
      else if (ctrl && !e.altKey && e.key.toLowerCase() === "s") void save(focus);
      else if (!ctrl && !e.altKey && e.key === "F7") go(e.shiftKey ? -1 : 1);
      else if (ctrl && e.altKey && e.key === "ArrowLeft") merge(0);
      else if (ctrl && e.altKey && e.key === "ArrowRight") merge(1);
      else if (ctrl && !e.altKey && e.key.toLowerCase() === "f" && !locked) session?.run(focus, "actions.find");
      else return;
      e.preventDefault();
      e.stopPropagation();
    };
    window.addEventListener("keydown", keys, true);
    return () => window.removeEventListener("keydown", keys, true);
  });

  const status = limited ? t("compareLimit") : !changes ? t("loading") : count ? t("comparePosition", number(at + 1), number(count))
    : changes.length ? t("noResults") : tab.dirty ? t("compareEquivalent") : saved[0].revision === saved[1].revision ? t("compareIdentical")
    : rules.ignoreCase || rules.blanks || rules.spaces !== "exact" ? t("compareEquivalent") : t("compareSameText");
  return <>
    {alternate && <>
      <div class="comparison-tools">
        <button class="standard" onClick={() => setAlternate(undefined)}>{t("kind_text")}</button>
        <strong class="text">{files[0].name} (−) / {files[1].name} (+)</strong>
        <span class="grow" />{actions}
      </div>
      <Names files={files} />
      {alternate === "hex" ? <ByteCompare files={files} images={false} /> : <TableCompare texts={alternate} files={files} />}
    </>}
    <div class={list ? "compare-text with-list" : "compare-text"} hidden={!!alternate}>
      <div class="comparison-tools compare-navigation">
        <button title="Shift+F7" class="standard" disabled={!count} onClick={() => go(-1)}>↑ {t("viewPrev")}</button>
        <strong role="status">{status}</strong>
        <button title="F7" class="standard" disabled={!count} onClick={() => go(1)}>{t("viewNext")} ↓</button>
        <select aria-label={t("compareFilter")} value={filter} onChange={e => {
          reveal.current = true;
          setIndex(0);
          setFilter(e.currentTarget.value as Filter);
        }}>{filters.map((f, i) => <option value={f} key={f}>{t(f)} · {counts[i] ?? "…"}</option>)}</select>
        <button disabled={tab.dirty || locked} onClick={() => setAlternate("hex")}>HEX</button>
        {files.every(f => f.ext === "csv" || f.ext === "tsv") &&
          <button class="standard" disabled={!session || locked} onClick={() => session && setAlternate(columns.map(session.text))}>{t("compareTable")}</button>}
        <button aria-pressed={list} onClick={() => setList(!list)}>{t("compareList")}</button>
        <span class="grow" />
        <button disabled={!session || !count} onClick={() => {
          if (session) void navigator.clipboard.writeText(differenceReport(files.map(pathOf), visible, session.line))
            .then(() => notify(t("viewCopied")), fail);
        }}>{t("compareReport")}</button>
        <button disabled={locked || !session} onClick={() => {
          session?.swap();
          setSaved([saved[1], saved[0]]);
          setFocus(focus ? 0 : 1);
          patchComparison(id, { files: [files[1], files[0]] });
        }}>⇄ {t("compareSwap")}</button>
        {actions}
      </div>
      <div class="comparison-tools compare-options">
        <select aria-label={t("compareSpaces")} value={rules.spaces} onChange={e => setRules({ ...rules, spaces: e.currentTarget.value as Rules["spaces"] })}>
          <option value="exact">{t("compareSpaces")}</option>
          <option value="trim">{t("compareTrim")}</option>
          <option value="all">{t("compareNoSpaces")}</option>
        </select>
        <label><input type="checkbox" checked={rules.ignoreCase} onChange={() => setRules({ ...rules, ignoreCase: !rules.ignoreCase })} />{t("compareCase")}</label>
        <label><input type="checkbox" checked={rules.blanks} onChange={() => setRules({ ...rules, blanks: !rules.blanks })} />{t("compareBlank")}</label>
        <label><input type="checkbox" checked={fold} onChange={() => setFold(!fold)} />{t("compareFold")}</label>
        <label><input type="checkbox" checked={moves} onChange={() => setMoves(!moves)} />{t("compareMoves")}</label>
        <label><input type="checkbox" checked={symbols} onChange={() => setSymbols(!symbols)} />{t("textShowSymbols")}</label>
        <label><input type="checkbox" checked={wrap} onChange={() => setWrap(!wrap)} />{t("wrapLines")}</label>
      </div>
      <div class="comparison-names compare-heads">
        {columns.map(i => <div key={i} class={focus === i ? "focused" : ""}>
          <strong class="path" title={pathOf(files[i])}>{dirty[i] && "● "}{pathOf(files[i])}</strong>
          <div class="comparison-tools">
            <button class="standard" disabled={!change || locked} title={shortcut(i ? "Ctrl+Alt+→" : "Ctrl+Alt+←")}
              onClick={() => merge(i)}>{t(i ? "compareCopyRight" : "compareCopyLeft")}</button>
            <button disabled={!change || locked} onClick={() => merge(i, true)}>{t(i ? "compareAllRight" : "compareAllLeft", number(count))}</button>
            <span class="grow" />
            <button class="icon" title={t("textFind")} aria-label={t("textFind")} onClick={() => session?.run(i, "actions.find")}><Glyph name="search" /></button>
            <button class="icon" disabled={locked} title={t("undo")} aria-label={t("undo")} onClick={() => session?.run(i, "undo")}><Glyph name="undo" /></button>
            <button class="icon" disabled={locked} title={t("redo")} aria-label={t("redo")} onClick={() => session?.run(i, "redo")}><Glyph name="redo" /></button>
            {dirty[i] && <button class="icon" disabled={locked} title={t("compareReset")} aria-label={t("compareReset")}
              onClick={() => session?.reset(i, saved[i].text)}><Glyph name="refresh" /></button>}
            <button class={dirty[i] ? "primary" : "standard"} disabled={!dirty[i] || locked} title={shortcut("Ctrl+S")}
              onClick={() => void save(i)}>{t(i ? "compareSaveRight" : "compareSaveLeft")}</button>
          </div>
        </div>)}
      </div>
      <div class="compare-work">
        <div class="text-editor-host" ref={host} />
        {list && session && <ChangeList session={session} changes={visible} at={at} jump={n => go(n - at)} />}
      </div>
      <div class="comparison-names compare-footer">
        {columns.map(i => <small key={i}>{editorEncodingName(saved[i].encoding)} · {number(session?.lines(i) ?? 0)} {t("textLines")}
          {endings[i] && " · "}{endings[i] === "mixed" ? t("previewEndingMixed") : endings[i]}</small>)}
      </div>
    </div>
    {error && <span class="warning" role="alert">{error}</span>}
    {discard && <div class="comparison-tools warning" role="alert">
      <strong class="grow">{t("textEditorUnsaved")}</strong>
      <button class="danger" disabled={saving} onClick={() => closeComparison(id, true)}>{t("textEditorDiscard")}</button>
      <button class="standard" onClick={() => patchComparison(id, { discard: false })}>{t("cancel")}</button>
    </div>}
  </>;
}
