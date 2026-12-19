import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import { diffChars } from "diff";
import { api, type ComparedFile, type EditableText, type TextEncoding } from "../api";
import { exact, filters as filtering, skipOf, type Rules } from "../compareRules";
import { chooseMerge, refreshResults, showResults } from "../folderCompare";
import { bytes, dateTime, number } from "../format";
import { errorText, t } from "../i18n";
import { layout } from "../layout";
import { counterpart, differenceReport, lineRange, type Change, type Column } from "../lineCompare";
import { shortcut } from "../os";
import { previewKind } from "../preview";
import {
  asError, closeComparison, comparing, comparisonId, comparisons, dialog, fail, notify, patchComparison, saveText, settings, type ComparisonTab,
} from "../store";
import { editorEncodingName, endingOf } from "../textEditing";
import { Glyph } from "./Icon";
import { openAt } from "./Menu";
import type { Item } from "./commands";
import { EncodingOptions } from "./EncodingPicker";
import { findByte, HexCompare } from "./HexCompare";
import { TableCompare } from "./TableCompare";
import { Pictures } from "./Pictures";
import "../previewExtra.css";

type Files = [ComparedFile, ComparedFile];
type Session = ReturnType<typeof import("./TextEditorEngine").createComparison>;
type Props = { tab: ComparisonTab };
const columns = [0, 1] as const;
/** Documents whose text is taken out to compare: PDFs by pdf.js, the rest as the core reads them. */
const DOCUMENTS = new Set(["docx", "docm", "dotx", "pptx", "pptm", "ppsx", "xlsx", "xlsm", "hwpx", "odt", "ods", "odp", "pdf"]);

async function documentText(file: ComparedFile) {
  if (file.ext !== "pdf") return api.documentText(file.path);
  const { text, pages } = await (await import("./PdfPreview")).pdfText(file.path);
  if (pages && !text.trim()) notify(t("comparePdfNoText", file.name));
  return text;
}
/** Lines that are only a comment in most languages, as a pattern of lines to leave out. */
const COMMENTS = String.raw`^\s*(//|#|--|;|/\*|\*)`;

/** How a text comparison compares and shows, kept from one comparison to the next. */
type View = { rules: Rules; fold: boolean; symbols: boolean; wrap: boolean; list: boolean; moves: boolean };
const VIEW = "fileCompareView";
function savedView(): View {
  const view: View = { rules: exact, fold: false, symbols: false, wrap: true, list: false, moves: false };
  try {
    const saved = JSON.parse(localStorage.getItem(VIEW) ?? "{}");
    for (const key of ["fold", "symbols", "wrap", "list", "moves"] as const) if (typeof saved?.[key] === "boolean") view[key] = saved[key];
    const rules = saved?.rules;
    if (["exact", "trim", "all"].includes(rules?.spaces) && typeof rules.skip === "string") {
      view.rules = { spaces: rules.spaces, ignoreCase: rules.ignoreCase === true, blanks: rules.blanks === true, skip: rules.skip };
    }
  } catch {
    // It starts as a first comparison does.
  }
  return view;
}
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
  const [documents, setDocuments] = useState<{ pair: [EditableText, EditableText]; load: number }>();
  // The encoding to read each file in where the user chose one, by its path: the sides can swap.
  const [asked, setAsked] = useState<Record<string, TextEncoding>>({});
  const read = useRef(asked);
  const [error, setError] = useState("");
  const kinds = files.map(f => previewKind(f.ext, settings.value?.preview));
  const images = kinds.every(kind => kind === "image");
  const [binary, setBinary] = useState(() => kinds.some(kind =>
    !["text", "auto", "markdown", "json", "html", "none"].includes(kind)));
  // Two documents are compared by the text in them, which is not theirs to edit, until the user asks for their bytes.
  const written = files.every(f => DOCUMENTS.has(f.ext));
  const [extracted, setExtracted] = useState(written);
  useEffect(() => {
    if (!extracted) return;
    let alive = true;
    void Promise.all(files.map(documentText)).then(texts => {
      if (!alive) return;
      const pair = texts.map((text): EditableText => ({ text, encoding: "utf8", revision: "" })) as [EditableText, EditableText];
      setDocuments(old => ({ pair, load: (old?.load ?? 0) + 1 }));
    }).catch(e => {
      if (!alive) return;
      notify(errorText(asError(e).code));
      setExtracted(false);
    });
    return () => { alive = false; };
  }, [extracted]);
  useEffect(() => {
    if (binary || extracted) return;
    let alive = true;
    void Promise.all([api.openTextEditor(files[0].path, asked[files[0].path]), api.openTextEditor(files[1].path, asked[files[1].path])]).then(pair => {
      if (!alive) return;
      read.current = asked;
      setDocuments(old => ({ pair, load: (old?.load ?? 0) + 1 }));
    }).catch(e => {
      if (!alive) return;
      const code = asError(e).code;
      // A file that is not text in the encoding asked for stays as it was read.
      if (asked !== read.current && code === "unsupported") {
        const chosen = files.map(f => asked[f.path]).find((encoding, i) => encoding && encoding !== read.current[files[i].path]);
        notify(chosen ? t("textEditorCannotDecode", editorEncodingName(chosen)) : errorText(code));
        setAsked(read.current);
      } else if (code === "unsupported" || code === "tooLarge") setBinary(true);
      else setError(errorText(code));
    });
    return () => { alive = false; };
  }, [binary, asked, extracted]);

  const actions = <>
    {extracted && <button class="compare-tool" onClick={() => { setDocuments(undefined); setExtracted(false); }}>
      <Glyph name="textFile" /><span>HEX</span>
    </button>}
    <button title={`${t("compareAgain")} (F5)`} class="compare-tool" disabled={tab.dirty || tab.saving} onClick={reload}>
      <Glyph name="refresh" /><span>{t("compareAgainShort")}</span>
    </button>
    {comparing.value?.id != null && <button class="compare-tool" onClick={showResults}>
      <Glyph name="list" /><span>{t("compareResults")}</span>
    </button>}
  </>;
  if (documents) return <TextCompare key={documents.load} tab={tab} initial={documents.pair} actions={actions} extracted={extracted}
    reopen={(path, encoding) => setAsked({ ...asked, [path]: encoding })} />;
  return <>
    <div class="comparison-tools"><strong>{t("compareFiles")}</strong>{actions}
      {written && !extracted && <button class="compare-tool" onClick={() => setExtracted(true)}>
        <Glyph name="details" /><span>{t("compareDocumentText")}</span>
      </button>}
    </div>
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

const visibleSpace = (text: string) => text.replace(/ /g, "·").replace(/\t/g, "→");

/** The first line of the current difference on both sides, character by character with spaces shown, as Beyond Compare's line detail. */
function LineDetail({ lines }: { lines: [string | null, string | null] }) {
  const [a, b] = lines;
  const parts = a !== null && b !== null && a.length + b.length < 4000 ? diffChars(a, b) : null;
  const side = (i: 0 | 1) => {
    const text = lines[i];
    if (text === null) return <span class="muted">—</span>;
    if (!parts) return visibleSpace(text);
    return parts.filter(p => i ? !p.removed : !p.added).map((p, n) =>
      p.added || p.removed ? <mark key={n}>{visibleSpace(p.value)}</mark> : visibleSpace(p.value));
  };
  return <div class="compare-detail" aria-label={t("compareLineDetail")}>
    {columns.map(i => <div key={i}><b aria-hidden="true">{i ? "⇦" : "⇨"}</b><code>{side(i)}¶</code></div>)}
  </div>;
}

function TextCompare({ tab, initial, actions, reopen, extracted }: Props & {
  initial: [EditableText, EditableText]; actions: preact.ComponentChildren; reopen: (path: string, encoding: TextEncoding) => void;
  /** The texts were taken out of documents: they are compared, and neither edited nor saved. */
  extracted: boolean;
}) {
  const { id, files, saving, discard } = tab;
  const host = useRef<HTMLDivElement>(null);
  const [session, setSession] = useState<Session>();
  const [saved, setSaved] = useState(initial);
  const [dirty, setDirty] = useState([false, false]);
  const [start] = useState(savedView);
  const [rules, setRules] = useState(start.rules);
  const [fold, setFold] = useState(start.fold);
  const [symbols, setSymbols] = useState(start.symbols);
  const [wrap, setWrap] = useState(start.wrap);
  const [alternate, setAlternate] = useState<"hex" | string[]>();
  // The sides that rows were copied to in the table, last last, for undo there.
  const tableEdits = useRef<Column[]>([]);
  const showTable = () => {
    if (!session) return;
    tableEdits.current = [];
    setAlternate(columns.map(session.text));
  };
  const [list, setList] = useState(start.list);
  const [moves, setMoves] = useState(start.moves);
  const [skip, setSkip] = useState(rules.skip);
  useEffect(() => setSkip(rules.skip), [rules.skip]);
  useEffect(() => {
    try {
      localStorage.setItem(VIEW, JSON.stringify({ rules, fold, symbols, wrap, list, moves } satisfies View));
    } catch {
      // This comparison still uses them.
    }
  }, [rules, fold, symbols, wrap, list, moves]);
  const [changes, setChanges] = useState<Change[]>();
  const [limited, setLimited] = useState(false);
  const [filter, setFilter] = useState<Filter>("compareAll");
  const [index, setIndex] = useState(0);
  const [error, setError] = useState("");
  const [focus, setFocus] = useState<Column>(1);
  const [caret, setCaret] = useState<{ side: Column; line: number; column: number } | null>(null);
  const current = useRef<Change[]>([]);
  const reveal = useRef(true);
  const locked = saving || !!discard || extracted;
  const endings = useMemo(() => saved.map(d => endingOf(d.text)), [saved]);
  const visible = useMemo(() => changes?.filter(c => filter === "compareAll" || category(c) === filter) ?? [], [changes, filter]);
  const counts = useMemo(() => filters.map(f => f === "compareAll" ? changes?.length : changes?.filter(c => category(c) === f).length), [changes]);
  const count = visible.length;
  const at = Math.min(index, Math.max(0, count - 1));
  const change = visible[at];
  const show = (next: number) => {
    setIndex(next);
    session?.highlight(visible[next], true);
  };
  /** The next or previous difference from where the cursor is, around the ends: not from the one last shown, which may be far away by now. */
  const go = (step: 1 | -1) => {
    if (!count) return;
    let from = at;
    if (caret) {
      const line = caret.line - 1;
      const last = (session?.lines(caret.side) ?? 1) - 1;
      // A difference with no lines on this side is at the line its gap is drawn before.
      const holds = (c: Change) => {
        const [first, end] = lineRange(c, caret.side);
        return first < end ? first <= line && line < end : line === Math.min(first, last);
      };
      const here = holds(visible[at]) ? at : visible.findIndex(holds);
      const before = visible.filter(c => lineRange(c, caret.side)[1] <= line).length;
      from = here >= 0 ? here : step > 0 ? before - 1 : before;
    }
    show((from + step + count) % count);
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
        cursor: (side, line, column) => setCaret({ side, line, column }),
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

  // The line at the cursor and the one beside it, or else the first line of the current difference.
  const inside = !!caret && !!changes?.some(c => {
    const [first, end] = lineRange(c, caret.side);
    return first < caret.line && caret.line <= end;
  });
  const detail: [string | null, string | null] | null = !session ? null : caret && changes ? (() => {
    const other = counterpart(changes, caret.side, caret.line);
    const lines: [string | null, string | null] = [null, null];
    lines[caret.side] = caret.line <= session.lines(caret.side) ? session.line(caret.side, caret.line) : null;
    lines[caret.side ? 0 : 1] = other !== null && other >= 1 && other <= session.lines(caret.side ? 0 : 1) ? session.line(caret.side ? 0 : 1, other) : null;
    return lines;
  })() : change ? columns.map(i => {
    const [first, end] = lineRange(change, i);
    return first < end ? session.line(i, first + 1) : null;
  }) as [string | null, string | null] : null;

  const save = async (i: Column) => {
    if (!session || !dirty[i] || locked) return;
    patchComparison(id, { saving: true });
    setError("");
    const { encoding, revision } = saved[i];
    try {
      const text = session.text(i);
      const next = await saveText(files[i].path, revision, text, encoding);
      const updated = { encoding, revision: next, text };
      setSaved(old => i ? [old[0], updated] : [updated, old[1]]);
      session.remember(i);
      const info = await api.itemInfo(files[i].path).catch(() => null);
      const now = comparisons.peek().find(x => x.id === id)?.files;
      if (info && now?.[i].path === files[i].path) {
        const next = [...now] as Files;
        next[i] = { ...now[i], modified: info.modified, bytes: info.size ?? undefined };
        patchComparison(id, { files: next });
      }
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
      if (comparisonId.peek() !== id || dialog.peek()) return;
      const ctrl = e.ctrlKey || e.metaKey;
      if (alternate) {
        if (alternate === "hex" || !ctrl || e.altKey || e.key.toLowerCase() !== "s") return;
        void (async () => { for (const i of columns) if (dirty[i]) await save(i); })();
      } else if (discard && e.key === "Escape") patchComparison(id, { discard: false });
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
    : rules.spaces !== "exact" || filtering(rules) ? t("compareEquivalent") : t("compareSameText");
  const menu = (e: MouseEvent, items: Item[]) => {
    const box = (e.currentTarget as HTMLElement).getBoundingClientRect();
    openAt(box.left, box.bottom + 2, items, undefined, e.currentTarget as HTMLElement);
  };
  const spaces = (value: Rules["spaces"], key: "compareSpaces" | "compareTrim" | "compareNoSpaces"): Item =>
    ({ label: t(key), checked: rules.spaces === value, run: () => setRules({ ...rules, spaces: value }) });
  const ruleItems = (): Item[] => [
    spaces("exact", "compareSpaces"), spaces("trim", "compareTrim"), spaces("all", "compareNoSpaces"),
    { label: t("compareCase"), checked: rules.ignoreCase, line: true, run: () => setRules({ ...rules, ignoreCase: !rules.ignoreCase }) },
    { label: t("compareBlank"), checked: rules.blanks, run: () => setRules({ ...rules, blanks: !rules.blanks }) },
    { label: t("compareComments"), checked: rules.skip === COMMENTS, run: () => setRules({ ...rules, skip: rules.skip === COMMENTS ? "" : COMMENTS }) },
  ];
  const viewItems = (): Item[] => [
    { label: t("wrapLines"), checked: wrap, run: () => setWrap(!wrap) },
    { label: t("textShowSymbols"), checked: symbols, run: () => setSymbols(!symbols) },
    { label: t("compareMoves"), checked: moves, run: () => setMoves(!moves) },
    { label: t("compareList"), checked: list, line: true, run: () => setList(!list) },
  ];
  const ruled = rules.spaces !== "exact" || filtering(rules);
  const newer = files[0].modified && files[1].modified && files[0].modified !== files[1].modified
    ? (files[0].modified > files[1].modified ? 0 : 1) : -1;
  const tool = (glyph: Parameters<typeof Glyph>[0]["name"], label: string, run: () => void, disabled = false, title = label) =>
    <button class="compare-tool" title={title} disabled={disabled} onClick={run}><Glyph name={glyph} /><span>{label}</span></button>;
  return <>
    {alternate && <>
      <div class="comparison-tools">
        <button class="standard" onClick={() => setAlternate(undefined)}>{t("kind_text")}</button>
        <strong class="text">{files[0].name} (−) / {files[1].name} (+)</strong>
        <span class="grow" />
        {alternate !== "hex" && session && <>
          <button class="icon" disabled={locked || !tableEdits.current.length} title={t("undo")} aria-label={t("undo")} onClick={() => {
            session.run(tableEdits.current.pop()!, "undo");
            setAlternate(columns.map(session.text));
          }}><Glyph name="undo" /></button>
          {columns.map(i => dirty[i] && <button key={i} class="standard" disabled={locked} title={shortcut("Ctrl+S")}
            onClick={() => void save(i)}>● {t(i ? "compareSaveRight" : "compareSaveLeft")}</button>)}
        </>}
        {actions}
      </div>
      <Names files={files} />
      {alternate === "hex" ? <ByteCompare files={files} images={false} /> : <TableCompare texts={alternate} files={files}
        apply={locked || !session ? undefined : (side, text) => {
          session.replace(side, text);
          tableEdits.current.push(side);
          setAlternate(columns.map(session.text));
        }} />}
    </>}
    <div class={list ? "compare-text with-list" : "compare-text"} hidden={!!alternate}>
      <div class="compare-toolbar" role="toolbar" aria-label={t("compareFiles")}>
        {tool("up", t("viewPrev"), () => go(-1), !count, `${t("viewPrev")} (Shift+F7)`)}
        {tool("down", t("viewNext"), () => go(1), !count, `${t("viewNext")} (F7)`)}
        <strong class="compare-status" role="status">{status}</strong>
        <span class="compare-sep" />
        <div class="segmented" role="group" aria-label={t("compareShowLines")}>
          <button class="compare-tool" aria-pressed={!fold} onClick={() => setFold(false)}><Glyph name="list" /><span>{t("compareShowAll")}</span></button>
          <button class="compare-tool" aria-pressed={fold} onClick={() => setFold(true)}><Glyph name="compact" /><span>{t("compareShowDiffs")}</span></button>
        </div>
        <select aria-label={t("compareFilter")} value={filter} onChange={e => {
          reveal.current = true;
          setIndex(0);
          setFilter(e.currentTarget.value as Filter);
        }}>{filters.map((f, i) => <option value={f} key={f}>{t(f)} · {counts[i] ?? "…"}</option>)}</select>
        <span class="compare-sep" />
        <button class="compare-tool" aria-pressed={ruled} aria-haspopup="menu" onClick={e => menu(e, ruleItems())}>
          <Glyph name="settings" /><span>{t("compareRules")} ▾</span>
        </button>
        <input class="compare-skip" value={skip} spellcheck={false} aria-label={t("compareSkip")} placeholder={t("compareSkip")} title={t("compareSkipHelp")}
          aria-invalid={!!skip.trim() && !skipOf({ ...rules, skip })} onInput={e => setSkip(e.currentTarget.value)}
          onChange={e => setRules({ ...rules, skip: e.currentTarget.value.trim() })}
          onKeyDown={e => {
            if (e.key === "Enter") e.currentTarget.blur();
            else if (e.key === "Escape" && skip !== rules.skip) { e.stopPropagation(); setSkip(rules.skip); }
          }} />
        <button class="compare-tool" aria-haspopup="menu" onClick={e => menu(e, viewItems())}>
          <Glyph name="details" /><span>{t("view")} ▾</span>
        </button>
        {!extracted && tool("textFile", "HEX", () => setAlternate("hex"), tab.dirty || locked)}
        {files.every(f => f.ext === "csv" || f.ext === "tsv") &&
          tool("details", t("compareTable"), showTable, !session || locked)}
        {!extracted && files.every(f => !f.path.startsWith("\0")) &&
          tool("compare", t("mergeThree"), () => void chooseMerge(undefined, [files[0].path, files[1].path]), tab.dirty || locked)}
        <span class="grow" />
        {tool("copy", t("compareReport"), () => {
          if (session) void navigator.clipboard.writeText(differenceReport(files.map(pathOf), visible, session.line))
            .then(() => notify(t("viewCopied")), fail);
        }, !session || !count)}
        {tool("invert", t("compareSwap"), () => {
          session?.swap();
          setSaved([saved[1], saved[0]]);
          setFocus(focus ? 0 : 1);
          setCaret(null);
          patchComparison(id, { files: [files[1], files[0]] });
        }, locked || !session)}
        {actions}
      </div>
      <div class="compare-heads">
        {columns.map(i => <div key={i} class={focus === i ? "focused" : ""}>
          <div class="compare-path">
            <strong class="path" title={pathOf(files[i])}>{dirty[i] && "● "}{pathOf(files[i])}</strong>
            <button class="icon" title={t("textFind")} aria-label={t("textFind")} onClick={() => session?.run(i, "actions.find")}><Glyph name="search" /></button>
            <button class="icon" disabled={locked} title={t("undo")} aria-label={t("undo")} onClick={() => session?.run(i, "undo")}><Glyph name="undo" /></button>
            <button class="icon" disabled={locked} title={t("redo")} aria-label={t("redo")} onClick={() => session?.run(i, "redo")}><Glyph name="redo" /></button>
            {dirty[i] && <button class="icon" disabled={locked} title={t("compareReset")} aria-label={t("compareReset")}
              onClick={() => session?.reset(i, saved[i].text)}><Glyph name="refresh" /></button>}
            <button class={dirty[i] ? "icon primary" : "icon"} disabled={!dirty[i] || locked} title={`${t(i ? "compareSaveRight" : "compareSaveLeft")} (${shortcut("Ctrl+S")})`}
              aria-label={t(i ? "compareSaveRight" : "compareSaveLeft")} onClick={() => void save(i)}><Glyph name="save" /></button>
          </div>
          <div class="compare-info">
            {files[i].modified ? <span class={newer === i ? "newer" : ""}>{dateTime(files[i].modified)}</span> : null}
            {files[i].bytes !== undefined && <span title={bytes(files[i].bytes!)}>{t("compareBytes", number(files[i].bytes!))}</span>}
            {extracted ? <span>{t("compareExtracted")}</span>
              : <select class="compare-encoding" aria-label={t("previewEncoding")} title={t("compareEncodingPick")} value={saved[i].encoding}
                disabled={tab.dirty || locked} onChange={e => reopen(files[i].path, e.currentTarget.value as TextEncoding)}>
                <EncodingOptions current={saved[i].encoding} />
              </select>}
            {endings[i] && <span>{endings[i] === "mixed" ? t("previewEndingMixed") : endings[i]}</span>}
            <span>{number(session?.lines(i) ?? 0)} {t("textLines")}</span>
            <span class="grow" />
            <button class="link" disabled={!change || locked} title={shortcut(i ? "Ctrl+Alt+→" : "Ctrl+Alt+←")}
              onClick={() => merge(i, true)}>{t(i ? "compareAllRight" : "compareAllLeft", number(count))}</button>
          </div>
        </div>)}
      </div>
      <div class="compare-work">
        <div class="text-editor-host" ref={host} />
        {list && session && <ChangeList session={session} changes={visible} at={at} jump={show} />}
      </div>
      {session && detail && <LineDetail lines={detail} />}
      <div class="compare-statusbar" role="status">
        <span>{t("compareSections", number(changes?.length ?? 0))}</span>
        {caret && <span class={inside ? "differs" : ""}>{t(inside ? "compareLineDiffers" : "compareLineSame")}</span>}
        {caret && <span>{t(caret.side ? "compareRightAt" : "compareLeftAt", number(caret.line), number(caret.column))}</span>}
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
