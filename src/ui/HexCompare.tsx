import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import { api, type ByteAlignment, type ByteRun, type ComparedFile } from "../api";
import { bytes, number } from "../format";
import { errorText, t } from "../i18n";
import { asError } from "../store";

const PAGE = 2048;
const ROW = 16;
const hex = (n: number, digits = 2) => n.toString(16).toUpperCase().padStart(digits, "0");
/** The bytes of a page: where each side's begin in its file, and what was read from there. */
type Page = { start: number; from: number[]; data: Uint8Array[] };
const columns = [0, 1] as const;
const span = (run: ByteRun) => Math.max(run.len[0], run.len[1]);

/** The run a place in the view is in, by where each run starts there. */
export function runAt(starts: readonly number[], place: number) {
  let low = 0, high = starts.length - 1;
  while (low < high) {
    const mid = (low + high + 1) >> 1;
    if (starts[mid] <= place) low = mid;
    else high = mid - 1;
  }
  return low;
}

/** Where in each file the byte at a place of the view is, or -1 where that file has none there. */
export function byteAt(runs: readonly ByteRun[], starts: readonly number[], place: number): [number, number] {
  const k = runAt(starts, place);
  const run = runs[k];
  if (!run) return [-1, -1];
  const within = place - starts[k];
  return [within < run.len[0] ? run.at[0] + within : -1, within < run.len[1] ? run.at[1] + within : -1];
}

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

/**
 * Lays the files side by side, which reads both to their end: stopped when the view closes.
 * Files known to be the same are not read again.
 */
function useAlignment(files: ComparedFile[], same: boolean) {
  const [state, set] = useState<{ files: ComparedFile[]; layout?: ByteAlignment; error?: string }>();
  useEffect(() => {
    let alive = true;
    let job: number | undefined;
    const fail = (e: unknown) => { if (alive) set({ files, error: errorText(asError(e).code) }); };
    if (same) {
      void Promise.all(files.map(f => api.previewLength(f.path))).then(([a, b]) => {
        if (alive) set({ files, layout: { runs: a ? [{ at: [0, 0], len: [a, b], same: true }] : [], sizes: [a, b], differing: 0 } });
      }, fail);
    } else {
      void api.agentStart().then(async id => {
        if (!alive) return;
        job = id;
        const layout = await api.compareAlignment(id, files[0].path, files[1].path);
        if (alive) set({ files, layout });
      }).catch(fail).finally(() => { job = undefined; });
    }
    return () => {
      alive = false;
      if (job !== undefined) void api.jobCancel(job).catch(() => {});
    };
  }, [files, same]);
  return state?.files === files ? state : undefined;
}

/**
 * Reads only the visible page. Bytes put in or taken out leave a gap on the other side, so that
 * what follows stays beside what it was; each side shows its own addresses.
 */
export function HexCompare({ files, first }: { files: ComparedFile[]; first: number | null }) {
  const found = useAlignment(files, first === null);
  const layout = found?.layout;
  const runs = layout?.runs ?? [];
  const [starts, total] = useMemo(() => {
    let at = 0;
    const starts = runs.map(run => { const from = at; at += span(run); return from; });
    return [starts, at];
  }, [layout]);
  // A place in the view, which is an address only where nothing was put in or taken out before it.
  const [at, go] = useState<number>();
  const offset = at ?? Math.max(0, starts[runs.findIndex(run => !run.same)] ?? 0);
  const [input, setInput] = useState("");
  const [page, setPage] = useState<Page>();
  const [error, setError] = useState("");
  const [only, setOnly] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  const start = offset - offset % PAGE;
  const length = Math.min(PAGE, total - start);
  const cells = useMemo(() => Array.from({ length: Math.max(0, length) }, (_, i) => byteAt(runs, starts, start + i)), [layout, start]);
  useEffect(() => {
    if (!layout) return;
    let live = true;
    setError("");
    void Promise.all(columns.map(async side => {
      const present = cells.map(cell => cell[side]).filter(n => n >= 0);
      const from = present[0] ?? 0;
      return { from, data: present.length ? new Uint8Array(await api.previewWindow(files[side].path, from, present.at(-1)! - from + 1)) : new Uint8Array() };
    })).then(pair => {
      if (live) setPage({ start, from: pair.map(p => p.from), data: pair.map(p => p.data) });
    }, e => { if (live) setError(errorText(asError(e).code)); });
    return () => { live = false; };
  }, [layout, start]);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    el.scrollTop = 0;
    el.querySelector(".hex-current")?.scrollIntoView({ block: "center" });
  }, [offset, only, page]);
  if (found?.error || error) return <p role="alert">{found?.error || error}</p>;
  if (!layout) return <p role="status">{first === null ? t("loading") : t("compareCheckingBytes")}</p>;
  if (!page || page.start !== start) return <p role="status">{t("loading")}</p>;
  const byte = (side: 0 | 1, i: number) => (cells[i][side] < 0 ? undefined : page.data[side][cells[i][side] - page.from[side]]);
  const differs = (i: number) => byte(0, i) !== byte(1, i);
  const rows = Array.from({ length: Math.ceil(length / ROW) }, (_, n) =>
    Array.from({ length: Math.min(ROW, length - n * ROW) }, (_, j) => n * ROW + j));
  const move = (n: number) => { go(n); setInput(""); };
  const current = runAt(starts, offset);
  const before = runs.findLastIndex((run, k) => !run.same && starts[k] < offset);
  const after = runs.findIndex((run, k) => !run.same && k > current);
  const address = (side: 0 | 1, indices: number[]) => {
    const here = indices.map(i => cells[i][side]).find(n => n >= 0);
    return here === undefined ? " ".repeat(8) : hex(here, 8);
  };

  return <>
    <form class="comparison-tools" onSubmit={e => {
      e.preventDefault();
      // An address of the left file, which is where it is in the view until something is put in or taken out.
      const wanted = Number.parseInt(input, 16);
      const k = runs.findLastIndex(run => run.at[0] <= wanted);
      if (!(wanted >= 0) || wanted >= layout.sizes[0] || k < 0) return;
      setOnly(false);
      move(starts[k] + Math.min(wanted - runs[k].at[0], span(runs[k]) - 1));
    }}>
      <button class="standard" type="button" disabled={!start} onClick={() => move(start - PAGE)}>↑ {t("viewPrev")}</button>
      <span>{hex(start, 8)} – {hex(start + Math.max(0, length - 1), 8)}</span>
      <button class="standard" type="button" disabled={start + PAGE >= total} onClick={() => move(start + PAGE)}>{t("viewNext")} ↓</button>
      <label>0x<input aria-label={t("viewOffset")} size={10} value={input} pattern="(0[xX])?[a-fA-F0-9]+"
        placeholder={hex(Math.max(0, cells[offset - start]?.[0] ?? 0))} onInput={e => setInput(e.currentTarget.value)} /></label>
      <button class="standard">{t("viewGo")}</button>
      {first !== null && <>
        <button type="button" onClick={() => move(starts[runs.findIndex(run => !run.same)] ?? 0)}>{t("compareFirstByte")}</button>
        <button type="button" class="standard" disabled={before < 0} onClick={() => move(starts[before])}>↑ {t("comparePreviousByte")}</button>
        <button type="button" class="standard" disabled={after < 0} onClick={() => move(starts[after])}>{t("compareNextByte")} ↓</button>
      </>}
      <label><input type="checkbox" checked={only} onChange={() => setOnly(!only)} />{t("differencesOnly")}</label>
      <span class="grow" />
      <small>{t("compareByteTotal", number(layout.differing))} · {t("compareByteCount", number(rows.flat().filter(differs).length))}</small>
    </form>
    <div class="comparison-names">{layout.sizes.map((size, i) => <small key={i}>{bytes(size)}</small>)}</div>
    <div class="hex-comparison" ref={ref} tabIndex={0}>
      {rows.map(indices => (!only || indices.some(differs)) && <div key={indices[0]}>
        {columns.map(side => <div key={side}>
          <span>{address(side, indices)}</span>
          <code>{indices.map(i => <span key={i} class={`${differs(i) ? "hex-diff" : ""} ${i + start === offset ? "hex-current" : ""}`}>
            {byte(side, i) === undefined ? "··" : hex(byte(side, i)!)}</span>)}</code>
          <code>{indices.map(i => {
            const value = byte(side, i);
            return <span key={i} class={differs(i) ? "hex-diff" : ""}>
              {value === undefined ? " " : value >= 32 && value < 127 ? String.fromCharCode(value) : "·"}</span>;
          })}</code>
        </div>)}
      </div>)}
    </div>
  </>;
}
