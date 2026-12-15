import type { ComponentChildren } from "preact";
import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import PostalMime, { type Address, type Email } from "postal-mime";
import { api, type Row } from "../api";
import { bytes, number } from "../format";
import { t, errorText } from "../i18n";
import { pageSource } from "../preview";
import { childPath, hexDump, jsonHits, mailText, markdownHtml } from "../previewFormats";
import { asError } from "../store";
import { AiTools, copyPreview, useDocumentFind, useFind } from "./PreviewTools";
import { Glyph } from "./Icon";

type DocumentProps = { text: string; tab: number; actions?: ComponentChildren };
type Props = { actions?: ComponentChildren; json?: unknown; row: Row; tab: number; kind: "json" | "markdown" | "sqlite" | "email" | "font" | "hex"; text?: string };

export default function FormatPreview({ row, tab, kind, text = "", json, actions }: Props) {
  switch (kind) {
    case "markdown": return <MarkdownView actions={actions} text={text} row={row} tab={tab} />;
    case "json": return <JsonView actions={actions} data={json} text={text} tab={tab} />;
    case "sqlite": return <Database row={row} />;
    case "email": return <Message row={row} tab={tab} />;
    case "font": return <FontSample row={row} />;
    case "hex": return <Hex row={row} />;
  }
}

function MarkdownView({ text, row, tab, actions }: DocumentProps & { row: Row }) {
  const root = useRef<HTMLElement>(null);
  const html = useMemo(() => markdownHtml(text, pageSource(row.path, row.name, String(row.modified))), [text, row.path]);
  const find = useDocumentFind(root, html, tab);
  return <>
    <div class="preview-bar view-actions">{actions}{find.button}<AiTools text={text} /></div>
    {find.bar}
    <article ref={root} class="view-doc view-markdown" tabIndex={0} dangerouslySetInnerHTML={{ __html: html }} />
  </>;
}

function PathCopy({ path }: { path: string }) {
  return <button class="icon" aria-label={t("viewPath")} title={t("viewPath") + " · " + path}
    onClick={() => copyPreview(path)}><Glyph name="copy" /></button>;
}

function JsonNode({ data, path, label, depth }: { data: unknown; path: string; label: string; depth: number }) {
  const [open, toggle] = useState(depth === 0);
  const [limit, more] = useState(100);
  const keys = useMemo(() => data && typeof data === "object" ? Object.keys(data) : null, [data]);
  const array = Array.isArray(data);
  return <div class="view-node">
    <div>
      {keys ? <button aria-expanded={open} class="link" onClick={() => toggle(!open)}>
        {open ? "▾ " : "▸ "}{label} {array ? "[" + keys.length + "]" : "{" + keys.length + "}"}
      </button> : <span><b>{label}</b> {typeof data === "bigint" ? String(data) : JSON.stringify(data)}</span>}
      <PathCopy path={path} />
    </div>
    {keys && open && (depth >= 128 ? <small>…</small> : <>
      {keys.slice(0, limit).map(key => <JsonNode key={key} path={childPath(path, key, array)}
        data={(data as Record<string, unknown>)[key]} label={key || '""'} depth={depth + 1} />)}
      {keys.length > limit && <button class="link" onClick={() => more(limit + 100)}>{t("viewMore")}</button>}
    </>)}
  </div>;
}

function JsonView({ text, tab, actions, data }: DocumentProps & { data: unknown }) {
  const find = useFind(tab);
  const hits = useMemo(() => jsonHits(data, find.query), [data, find.query]);
  const selected = useRef<HTMLDivElement>(null);
  useEffect(() => selected.current?.scrollIntoView({ block: "nearest" }), [hits, find.at]);
  return <>
    <div class="preview-bar view-actions">{actions}{find.button}<AiTools text={text} /></div>
    {find.bar(hits.length)}
    <div class="view-doc view-tree" tabIndex={0}>
      {!find.query ? <JsonNode data={data} path="$" label="$" depth={0} /> :
        hits.map(({ path, text }, i) => <div key={path} ref={i === find.at ? selected : undefined}
          class="view-match" aria-current={i === find.at}><b>{path}</b> {text} <PathCopy path={path} /></div>)}
    </div>
  </>;
}

function useLoad<T>(read: () => Promise<T>, deps: unknown[]) {
  const [data, setData] = useState<T>();
  const [error, setError] = useState("");
  useEffect(() => {
    let live = true;
    setData(undefined);
    setError("");
    void read().then(value => { if (live) setData(value); }, e => {
      if (live) setError(e instanceof Error ? e.message : errorText(asError(e).code));
    });
    return () => { live = false; };
  }, deps);
  return { data, status: error ? <p role="alert">{error}</p> : <p role="status">{t("loading")}</p> };
}

function Database({ row }: { row: Row }) {
  const [table, select] = useState<string | null>(null);
  const [offset, go] = useState(0);
  const [schema, show] = useState(false);
  const { data, status } = useLoad(() => api.sqliteSample(row.path, table, offset), [row.path, table, offset]);
  const root = useRef<HTMLDivElement>(null);
  const find = useDocumentFind(root, schema ? data?.columns : data);
  if (!data) return status;
  return <>
    <div class="preview-bar view-actions">
      <select aria-label={t("viewTable")} value={table ?? data.tables[0]} onChange={e => { select(e.currentTarget.value); go(0); }}>
        {data.tables.map(name => <option key={name} value={name}>{name}</option>)}
      </select>
      <button class="link" onClick={() => show(!schema)}>{t(schema ? "dataSample" : "viewSchema")}</button>
      {find.button}
    </div>
    {find.bar}
    <div class="structured-scroll" ref={root} tabIndex={0}>
      <table>
        {!schema && <thead><tr>{data.columns.map(([name, type]) => <th key={name}>{name}<small>{type}</small></th>)}</tr></thead>}
        <tbody>{(schema ? data.columns : data.rows).map((cells, i) =>
          <tr key={i}>{cells.map((cell, j) => <td key={j}>{cell}</td>)}</tr>)}</tbody>
      </table>
      {(!schema && !data.rows.length || !data.tables.length) && <p>{t("dataEmpty")}</p>}
    </div>
    {!schema && <div class="view-actions">
      <button class="standard" disabled={!offset} onClick={() => go(offset - 50)}>{t("viewPrev")}</button>
      {data.rows.length > 0 && <span>{number(offset + 1)}–{number(offset + data.rows.length)}</span>}
      <button class="standard" disabled={!data.more} onClick={() => go(offset + 50)}>{t("viewNext")}</button>
    </div>}
    <small class="muted">{t("viewDbHint")}</small>
  </>;
}

async function whole(row: Row) {
  const size = await api.previewLength(row.path);
  if (size > 32 * 1024 * 1024) throw new Error(t("viewLimit"));
  return api.previewWindow(row.path, 0, size);
}

function address(value: Address): string {
  return value.group ? value.name + " · " + value.group.map(address).join(", ") :
    [value.name, value.address].filter(Boolean).join(" ");
}

function Message({ row, tab }: { row: Row; tab: number }) {
  const { data, status } = useLoad<Email>(async () => PostalMime.parse(await whole(row), {
    maxNestingDepth: 32, forceRfc822Attachments: true,
  }), [row.path]);
  const root = useRef<HTMLElement>(null);
  const find = useDocumentFind(root, data, tab);
  const text = useMemo(() => data ? mailText(data) : "", [data]);
  if (!data) return status;
  return <>
    <div class="preview-bar view-actions">{find.button}<AiTools text={text} /></div>
    {find.bar}
    <article class="view-doc" ref={root} tabIndex={0}>
      <h3>{data.subject}</h3>
      {data.from && <div><b>{t("viewFrom")}</b> {address(data.from)}</div>}
      {data.to && <div><b>{t("viewTo")}</b> {data.to.map(address).join(", ")}</div>}
      {data.cc && <div><b>Cc</b> {data.cc.map(address).join(", ")}</div>}
      <small class="muted">{data.date}</small>
      {!!data.attachments.length && <section><h4>{t("viewAttachments")} · {data.attachments.length}</h4>
        {data.attachments.map((item, i) => <div key={i}>{item.filename || item.mimeType} · {bytes(
          typeof item.content === "string" ? item.content.length : item.content.byteLength)}</div>)}</section>}
      <hr /><div class="view-answer">{text}</div>
    </article>
  </>;
}

let fontId = 0;
function FontSample({ row }: { row: Row }) {
  const [sample, set] = useState("다람쥐 헌 쳇바퀴에 타고파\nThe quick brown fox jumps over the lazy dog.\n0123456789 !? @#%");
  const [size, change] = useState(32);
  const { data, status } = useLoad(async () => {
    const face = new FontFace("PreviewFont" + ++fontId, await whole(row));
    try { return await face.load(); } catch { throw new Error(t("previewUnavailable")); }
  }, [row.path]);
  useEffect(() => {
    if (!data) return;
    document.fonts.add(data);
    return () => { document.fonts.delete(data); };
  }, [data]);
  if (!data) return status;
  return <>
    <textarea rows={3} aria-label={t("viewFont")} value={sample} onInput={e => set(e.currentTarget.value)} />
    <label class="view-actions"><input class="grow" type="range" min="10" max="120" value={size}
      onInput={e => change(e.currentTarget.valueAsNumber)} />{size}px</label>
    <div class="view-doc view-answer" tabIndex={0} style={{ fontFamily: data.family, fontSize: size }}>{sample}</div>
  </>;
}

function Hex({ row }: { row: Row }) {
  const [offset, go] = useState(0);
  const [value, set] = useState("0");
  const length = 4096;
  const { data, status } = useLoad(async () => ({
    total: await api.previewLength(row.path), dump: hexDump(new Uint8Array(await api.previewWindow(row.path, offset, length)), offset),
  }), [row.path, offset]);
  const root = useRef<HTMLPreElement>(null);
  const find = useDocumentFind(root, data);
  if (!data) return status;
  function move(n: number) {
    go(n);
    set(n.toString(16).toUpperCase());
  }
  return <>
    <form class="preview-bar view-actions" onSubmit={e => {
      e.preventDefault();
      const n = Number.parseInt(value, 16);
      if (Number.isSafeInteger(n) && n >= 0 && n < data.total) move(n);
    }}>
      <label>0x<input aria-label={t("viewOffset")} title={t("viewOffset")} size={10} value={value}
        pattern="(0[xX])?[a-fA-F0-9]+" onInput={e => set(e.currentTarget.value)} /></label>
      <button class="standard">{t("viewGo")}</button>
      <small>{bytes(data.total)}</small>
    </form>
    <div class="view-actions">
      <button class="standard" disabled={!offset} onClick={() => move(Math.max(0, offset - length))}>{t("viewPrev")}</button>
      <button class="standard" disabled={offset + length >= data.total} onClick={() => move(offset + length)}>{t("viewNext")}</button>
      {find.button}
    </div>
    {find.bar}
    <pre class="structured-scroll view-hex" ref={root} tabIndex={0}>{data.dump}</pre>
  </>;
}
