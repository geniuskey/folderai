import { useEffect, useRef, useState } from "preact/hooks";
import { api, type ComparedFile } from "../api";
import { bytes, number } from "../format";
import { errorText, t } from "../i18n";
import { asError } from "../store";

const PAGE = 2048;
const ROW = 16;
const hex = (n: number, digits = 2) => n.toString(16).toUpperCase().padStart(digits, "0");
type Page = { start: number; data: Uint8Array[]; sizes: number[] };

/** A late answer may belong to a closed tab or an earlier seek. */
export function findByte(files: ComparedFile[], start: number, reverse: boolean,
  done: (at: number | null) => void, fail: (message: string) => void) {
  let alive = true;
  let job: number | undefined;
  void api.agentStart().then(async id => {
    if (!alive) return;
    job = id;
    const at = await api.compareBytes(id, files[0].path, files[1].path, start, reverse);
    if (alive) done(at);
  }).catch(e => { if (alive) fail(errorText(asError(e).code)); }).finally(() => { job = undefined; });
  return () => {
    alive = false;
    if (job !== undefined) void api.jobCancel(job).catch(() => {});
  };
}

/** Read only the visible page. One scroll container keeps both addresses aligned. */
export function HexCompare({ files, first }: { files: ComparedFile[]; first: number | null }) {
  const [offset, go] = useState(first ?? 0);
  const [input, setInput] = useState(hex(offset));
  const [page, setPage] = useState<Page>();
  const [error, setError] = useState("");
  const [search, setSearch] = useState<{ start: number; reverse: boolean }>();
  const [notice, setNotice] = useState("");
  const [only, setOnly] = useState(false);
  const move = (n: number) => { setSearch(undefined); setNotice(""); go(n); setInput(hex(n)); };
  useEffect(() => {
    if (!search) return;
    const stop = (text: string) => { setSearch(undefined); setNotice(text); };
    return findByte(files, search.start, search.reverse, at => {
      if (at === null) stop(t("noResults"));
      else move(at);
    }, stop);
  }, [files, search]);
  const ref = useRef<HTMLDivElement>(null);
  const start = offset - offset % PAGE;
  useEffect(() => {
    let live = true;
    setError("");
    void Promise.all(files.map(async f => {
      const size = await api.previewLength(f.path);
      const data = start >= size ? new Uint8Array() : new Uint8Array(await api.previewWindow(f.path, start, PAGE));
      return { size, data };
    })).then(pair => {
      if (live) setPage({ start, data: pair.map(p => p.data), sizes: pair.map(p => p.size) });
    }, e => { if (live) setError(errorText(asError(e).code)); });
    return () => { live = false; };
  }, [files, start]);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    el.scrollTop = 0;
    el.querySelector(".hex-current")?.scrollIntoView({ block: "center" });
  }, [offset, only, page]);
  if (error) return <p role="alert">{error}</p>;
  if (!page || page.start !== start) return <p role="status">{t("loading")}</p>;
  const total = Math.max(...page.sizes);
  const length = Math.max(...page.data.map(x => x.length));
  const differs = (i: number) => page.data[0][i] !== page.data[1][i];
  const rows = Array.from({ length: Math.ceil(length / ROW) }, (_, n) =>
    Array.from({ length: Math.min(ROW, length - n * ROW) }, (_, j) => n * ROW + j));

  return <>
    <form class="comparison-tools" onSubmit={e => {
      e.preventDefault();
      const at = Number.parseInt(input, 16);
      if (at >= 0 && at < total) { setOnly(false); move(at); }
    }}>
      <button class="standard" type="button" disabled={!start} onClick={() => move(start - PAGE)}>↑ {t("viewPrev")}</button>
      <span>{hex(start, 8)} – {hex(start + Math.max(0, length - 1), 8)}</span>
      <button class="standard" type="button" disabled={start + PAGE >= total} onClick={() => move(start + PAGE)}>{t("viewNext")} ↓</button>
      <label>0x<input aria-label={t("viewOffset")} size={10} value={input} pattern="(0[xX])?[a-fA-F0-9]+"
        onInput={e => setInput(e.currentTarget.value)} /></label>
      <button class="standard">{t("viewGo")}</button>
      {first !== null && <>
        <button type="button" onClick={() => move(first)}>{t("compareFirstByte")}</button>
        <button type="button" class="standard" disabled={!!search || offset <= first}
          onClick={() => setSearch({ start: offset - 1, reverse: true })}>↑ {t("comparePreviousByte")}</button>
        <button type="button" class="standard" disabled={!!search || offset + 1 >= total}
          onClick={() => setSearch({ start: offset + 1, reverse: false })}>{t("compareNextByte")} ↓</button>
        <span role="status">{search ? t("compareCheckingBytes") : notice}</span>
      </>}
      <label><input type="checkbox" checked={only} onChange={() => setOnly(!only)} />{t("differencesOnly")}</label>
      <span class="grow" />
      <small>{t("compareByteCount", number(rows.flat().filter(differs).length))}</small>
    </form>
    <div class="comparison-names">{page.sizes.map((size, i) => <small key={i}>{bytes(size)}</small>)}</div>
    <div class="hex-comparison" ref={ref} tabIndex={0}>
      {rows.map(indices => (!only || indices.some(differs)) && <div key={indices[0]}>
        {page.data.map((data, side) => <div key={side}>
          <span>{hex(start + indices[0], 8)}</span>
          <code>{indices.map(i => <span key={i} class={`${differs(i) ? "hex-diff" : ""} ${i + start === offset ? "hex-current" : ""}`}>
            {i >= data.length ? "··" : hex(data[i])}</span>)}</code>
          <code>{indices.map(i => data[i] >= 32 && data[i] < 127 ? String.fromCharCode(data[i]) : "·").join("")}</code>
        </div>)}
      </div>)}
    </div>
  </>;
}
