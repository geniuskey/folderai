import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { getDocument, GlobalWorkerOptions, PDFDataRangeTransport } from "pdfjs-dist";
import type { PDFDocumentProxy, PDFPageProxy, RenderTask } from "pdfjs-dist";
import worker from "pdfjs-dist/build/pdf.worker.min.mjs?url&no-inline";
import { api } from "../api";
import type { PathKey, Row } from "../api";
import { t } from "../i18n";
import { useFind, AiTools } from "./PreviewTools";
import { previewSource } from "../preview";

GlobalWorkerOptions.workerSrc = worker;

const resources = import.meta.glob<string>(
  "../../node_modules/pdfjs-dist/{cmaps,standard_fonts,wasm,iccs}/*",
  { eager: true, import: "default", query: "?url&no-inline" },
);
class PdfResources {
  async fetch({ kind, filename }: { kind: string; filename: string }) {
    const folder = { cMapUrl: "cmaps", standardFontDataUrl: "standard_fonts", wasmUrl: "wasm", iccUrl: "iccs" }[kind];
    const url = resources[`../../node_modules/pdfjs-dist/${folder}/${filename}`];
    if (!url) throw new Error(filename);
    const response = await fetch(url);
    if (!response.ok) throw new Error(filename);
    return new Uint8Array(await response.arrayBuffer());
  }
}

/** A PDF read a range at a time, as pdf.js asks for them. `live` is false once it is no longer wanted. */
function openPdf(path: PathKey, length: number, live: () => boolean, failed: () => void) {
  class Ranges extends PDFDataRangeTransport {
    override requestDataRange(begin: number, end: number) {
      const read = async () => {
        const rangeSize = 4 * 1024 * 1024;
        if (end - begin <= rangeSize) {
          const data = await api.pdfRange(path, begin, end);
          if (live()) this.onDataRange(begin, new Uint8Array(data));
          return;
        }
        const data = new Uint8Array(end - begin);
        for (let at = begin; live() && at < end; at += rangeSize) {
          data.set(new Uint8Array(await api.pdfRange(path, at, Math.min(at + rangeSize, end))), at - begin);
        }
        if (live()) this.onDataRange(begin, data);
      };
      void read().catch(failed);
    }
  }
  return getDocument({
    range: new Ranges(length, null, true), rangeChunkSize: 65536, disableStream: true, disableAutoFetch: true,
    BinaryDataFactory: PdfResources, useWorkerFetch: false, enableXfa: false,
  });
}

/** Characters of text that two PDFs are compared by at most, as the editor's limit. */
const TEXT_LIMIT = 16 << 20;

/**
 * The text of every page, one after another, to compare two PDFs by. In the order the text was
 * drawn, which for columns and tables is not always the order it reads in. A PDF that asks for a
 * password is not opened.
 */
export async function pdfText(path: PathKey) {
  const length = await api.previewLength(path);
  let live = true;
  let failure: unknown;
  const task = openPdf(path, length, () => live, () => { failure = { code: "io", detail: path }; void task.destroy(); });
  task.onPassword = () => {
    failure = { code: "encrypted", detail: path };
    void task.destroy();
  };
  try {
    const file = await task.promise;
    let text = "";
    for (let i = 1; i <= file.numPages; i++) {
      text += (await pageText(file, i)).text + "\n";
      if (text.length > TEXT_LIMIT) throw { code: "tooLarge", detail: path };
    }
    return { text: text.split("\n").map(line => line.trimEnd()).join("\n").trimEnd(), pages: file.numPages };
  } catch (e) {
    throw failure ?? e;
  } finally {
    live = false;
    void task.destroy().catch(() => {});
  }
}

type PageSize = { width: number; height: number };
type Anchor = { page: HTMLElement; x: number; y: number };

function centerOf(scroll: HTMLElement) {
  const r = scroll.getBoundingClientRect();
  return { x: r.left + scroll.clientWidth / 2, y: r.top + scroll.clientHeight / 2 };
}

/** Read where the viewport center lands, including its offset between pages. */
function centerAnchor(scroll: HTMLElement): Anchor | null {
  const { x, y } = centerOf(scroll);
  const pages = scroll.querySelectorAll<HTMLElement>(".pdf-sheet");
  let lower = 0;
  let upper = pages.length;
  while (lower < upper) {
    const mid = (lower + upper) >>> 1;
    if (pages[mid].getBoundingClientRect().bottom < y) lower = mid + 1;
    else upper = mid;
  }
  const page = pages[Math.min(lower, pages.length - 1)];
  if (!page) return null;
  const rect = page.getBoundingClientRect();
  return { page, x: (x - rect.left) / rect.width, y: (y - rect.top) / rect.height };
}

function restoreCenter(scroll: HTMLElement, anchor: Anchor) {
  const rect = anchor.page.getBoundingClientRect();
  const center = centerOf(scroll);
  scroll.scrollLeft += rect.left + anchor.x * rect.width - center.x;
  scroll.scrollTop += rect.top + anchor.y * rect.height - center.y;
}

type Hit = { page: number; left: number; top: number; width: number; height: number };

async function pageText(file: PDFDocumentProxy, index: number) {
  const page = await file.getPage(index);
  const viewport = page.getViewport({ scale: 1 });
  const { items } = await page.getTextContent();
  let text = "";
  const runs: (Hit & { start: number; length: number })[] = [];
  for (const item of items) {
    if (!("str" in item)) continue;
    const [, , , , x, y] = item.transform;
    const [x1, y1] = viewport.convertToViewportPoint(x, y);
    const [x2, y2] = viewport.convertToViewportPoint(x + item.width, y + item.height);
    if (item.str) runs.push({
      start: text.length, length: item.str.length, page: index,
      left: Math.min(x1, x2) / viewport.width, top: Math.min(y1, y2) / viewport.height,
      width: Math.abs(x2 - x1) / viewport.width, height: Math.abs(y2 - y1) / viewport.height,
    });
    text += item.str + (item.hasEOL ? "\n" : "");
  }
  return { text, runs };
}

async function pdfExcerpt(file: PDFDocumentProxy) {
  let text = "";
  for (let i = 1; i <= file.numPages && text.length < 16000; i++) {
    text += (await pageText(file, i)).text + "\n";
  }
  return text;
}

export default function PdfPreview({ row, version, tab }: { row: Row; version: string; tab: number }) {
  const [pdf, setPdf] = useState<{ file: PDFDocumentProxy; first: PageSize } | null>(null);
  const [broken, setBroken] = useState(false);
  const [native, setNative] = useState(false);
  const [password, setPassword] = useState("");
  const [asking, setAsking] = useState(false);
  const [scale, setScale] = useState(0);
  const [page, setPage] = useState("1");
  const scroll = useRef<HTMLDivElement>(null);
  const anchor = useRef<Anchor | null>(null);
  const unlock = useRef<((password: string) => void) | null>(null);
  const pendingScale = useRef(0);
  const find = useFind(tab);
  const [hits, setHits] = useState<Hit[]>([]);
  const [searching, setSearching] = useState(false);
  const [incomplete, warn] = useState(false);
  const hit = hits[find.at];
  useEffect(() => {
    let live = true;
    setHits([]);
    warn(false);
    setSearching(false);
    if (!pdf || !find.query || native) return;
    const pattern = new RegExp(find.query.replace(/[.*+?^$()|[\]\\]/g, "\\$&"), "gi");
    setSearching(true);
    const timer = setTimeout(async () => {
      const found: Hit[] = [];
      for (let i = 1; live && i <= pdf.file.numPages && found.length < 2000; i++) {
        try {
          const { text, runs } = await pageText(pdf.file, i);
          if (!live) return;
          let r = 0;
          for (const m of text.matchAll(pattern)) {
            while (r < runs.length && runs[r].start + runs[r].length <= m.index) r++;
            const run = runs[r];
            if (!run) break;
            const offset = Math.max(0, m.index - run.start);
            found.push({ ...run, left: run.left + run.width * offset / run.length,
              width: run.width * Math.min(m[0].length, run.length - offset) / run.length });
            if (found.length === 2000) break;
          }
          if (found.length && (found[0].page === i || i % 20 === 0)) setHits(found.slice());
        } catch { if (live) warn(true); }
      }
      if (live) { setHits(found); setSearching(false); }
    }, 200);
    return () => { live = false; clearTimeout(timer); };
  }, [pdf, find.query, native]);
  useLayoutEffect(() => {
    if (!hit) return;
    setPage(String(hit.page));
    scroll.current?.querySelector(".pdf-hit")?.scrollIntoView({ block: "center", inline: "nearest" });
  }, [hit]);

  useEffect(() => {
    if (native) return;
    let live = true;
    let destroy: (() => Promise<void>) | undefined;
    const failed = () => { if (live) setBroken(true); };
    void api.previewLength(row.path).then(async (length) => {
      if (!live) return;
      const task = openPdf(row.path, length, () => live, failed);
      destroy = () => task.destroy();
      task.onPassword = (resume: (value: string) => void) => {
        if (!live) return;
        unlock.current = resume;
        setPassword("");
        setAsking(true);
      };
      const file = await task.promise;
      const first = (await file.getPage(1)).getViewport({ scale: 1 });
      if (live) setPdf({ file, first });
    }).catch(failed);
    return () => {
      live = false;
      void destroy?.().catch(() => {});
    };
  }, [row.path, native]);

  const fit = () => pdf && scroll.current ? Math.max(0.1, (scroll.current.clientWidth - 24) / pdf.first.width) : 1;
  const zoom = (factor: number | "fit") => {
    const element = scroll.current;
    if (!element || !pdf) return;
    const next = factor === "fit" ? Math.min(8, fit()) : Math.max(0.1, Math.min(8, (pendingScale.current || fit()) * factor));
    if (next === pendingScale.current) return;
    anchor.current ??= centerAnchor(element);
    pendingScale.current = next;
    setScale(next);
  };
  useLayoutEffect(() => {
    if (pdf && !scale && scroll.current) zoom("fit");
    if (scroll.current && anchor.current) {
      restoreCenter(scroll.current, anchor.current);
      anchor.current = null;
    }
  }, [pdf, scale]);
  useEffect(() => {
    const element = scroll.current;
    if (!element || !pdf) return;
    const wheel = (e: WheelEvent) => {
      if (!e.ctrlKey && !e.metaKey) return;
      e.preventDefault();
      e.stopPropagation();
      zoom(Math.exp(-e.deltaY / 500));
    };
    element.addEventListener("wheel", wheel, { passive: false });
    return () => element.removeEventListener("wheel", wheel);
  }, [pdf, native, broken]);

  if (native) return <iframe class="preview-frame" title={row.name} src={previewSource("pdf", row.path, version)} />;
  return <div class="pdf-preview">
    <div class="preview-bar">
      <button class="standard" aria-label={t("pdfZoomOut")} disabled={!pdf || scale <= 0.1} onClick={() => zoom(0.8)}>−</button>
      <span aria-live="polite">{scale ? `${Math.round(scale * 100)}%` : ""}</span>
      <button class="standard" aria-label={t("pdfZoomIn")} disabled={!pdf || scale >= 8} onClick={() => zoom(1.25)}>+</button>
      <button class="standard" disabled={!pdf} onClick={() => zoom("fit")}>{t("pdfFit")}</button>
      {pdf && <form onSubmit={(e) => {
        e.preventDefault();
        const index = Math.min(pdf.file.numPages, Math.max(1, Number(page) || 1));
        scroll.current?.querySelector(`[data-page="${index}"]`)?.scrollIntoView({ block: "start", inline: "nearest" });
      }}><input type="number" min={1} max={pdf.file.numPages} value={page} aria-label={t("pdfPage")}
        onInput={(e) => setPage(e.currentTarget.value)} /> / {pdf.file.numPages}</form>}
      {pdf && <>{find.button}<AiTools text={() => pdfExcerpt(pdf.file)} /></>}
      <button class="link" onClick={() => setNative(true)}>{t("pdfNative")}</button>
    </div>
    {find.bar(hits.length, searching)}
    {incomplete && <small>{t("viewPdfMissing")}</small>}
    {asking && !broken && <form class="preview-bar" onSubmit={(e) => {
      e.preventDefault();
      setAsking(false);
      unlock.current?.(password);
      setPassword("");
    }}><input type="password" autoFocus value={password} placeholder={t("pdfPassword")} aria-label={t("pdfPassword")}
      onInput={(e) => setPassword(e.currentTarget.value)} /><button class="standard">{t("ok")}</button></form>}
    {broken ? <p role="alert">{t("previewUnavailable")}</p> : !pdf ? !asking && <p role="status">{t("loading")}</p> : (
      <div ref={scroll} class="pdf-scroll" tabIndex={0} onKeyDown={(e) => {
        if (e.key !== "+" && e.key !== "=" && e.key !== "-") return;
        e.preventDefault();
        e.stopPropagation();
        zoom(e.key === "-" ? 0.8 : 1.25);
      }}>
        <div class="pdf-pages">
          {Array.from({ length: pdf.file.numPages }, (_, i) =>
            <PdfPage key={i} hit={hit?.page === i + 1 ? hit : undefined} file={pdf.file} first={pdf.first} index={i + 1} scale={scale || 1} />)}
        </div>
      </div>
    )}
  </div>;
}

function PdfPage({ file, first, index, scale, hit }: { hit?: Hit; file: PDFDocumentProxy; first: PageSize; index: number; scale: number }) {
  const sheet = useRef<HTMLDivElement>(null);
  const canvas = useRef<HTMLCanvasElement>(null);
  const [visible, setVisible] = useState(false);
  const [page, setPage] = useState<PDFPageProxy>();
  const [broken, setBroken] = useState(false);
  useEffect(() => {
    const element = sheet.current!;
    const observer = new IntersectionObserver(([entry]) => setVisible(entry.isIntersecting), {
      root: element.closest(".pdf-scroll"), rootMargin: "120px",
    });
    observer.observe(element);
    return () => observer.disconnect();
  }, []);
  useEffect(() => {
    if (!visible || page || broken) return;
    let live = true;
    void file.getPage(index).then((value) => { if (live) setPage(value); }, () => { if (live) setBroken(true); });
    return () => { live = false; };
  }, [file, index, visible, page, broken]);
  const size = page?.getViewport({ scale }) ?? { width: first.width * scale, height: first.height * scale };
  useEffect(() => {
    const output = canvas.current;
    if (!visible || !page || !output) return;
    const density = Math.min(devicePixelRatio || 1, Math.sqrt(12_000_000 / (size.width * size.height)),
      8192 / Math.max(size.width, size.height));
    const viewport = page.getViewport({ scale: scale * density });
    // Render into a fresh canvas so a cancelled task never paints the next zoom level.
    const buffer = document.createElement("canvas");
    buffer.width = Math.ceil(viewport.width);
    buffer.height = Math.ceil(viewport.height);
    let job: RenderTask | undefined;
    let live = true;
    try {
      job = page.render({ canvas: buffer, viewport });
      void job.promise.then(() => {
        if (!live) return;
        output.width = buffer.width;
        output.height = buffer.height;
        output.getContext("2d")?.drawImage(buffer, 0, 0);
      }, () => { if (live) setBroken(true); });
    } catch { setBroken(true); }
    return () => {
      live = false;
      job?.cancel();
    };
  }, [page, scale, visible]);
  return <div ref={sheet} class="pdf-sheet" data-page={index} style={{ width: size.width, height: size.height }}>
    {hit && <span class="pdf-hit current" style={{ top: hit.top * 100 + "%", left: hit.left * 100 + "%",
      width: hit.width * 100 + "%", height: hit.height * 100 + "%" }} />}
    {broken ? <p>{t("previewUnavailable")}</p> : visible && <canvas ref={canvas} aria-label={`${t("pdfPage")} ${index}`} />}
  </div>;
}
