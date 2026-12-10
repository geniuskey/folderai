import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { getDocument, GlobalWorkerOptions, PDFDataRangeTransport } from "pdfjs-dist";
import type { PDFDocumentProxy, PDFPageProxy, RenderTask } from "pdfjs-dist";
import worker from "pdfjs-dist/build/pdf.worker.min.mjs?url&no-inline";
import { api } from "../api";
import type { Row } from "../api";
import { t } from "../i18n";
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

export default function PdfPreview({ row, version }: { row: Row; version: string }) {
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

  useEffect(() => {
    if (native) return;
    let live = true;
    let destroy: (() => Promise<void>) | undefined;
    const failed = () => { if (live) setBroken(true); };
    void api.pdfLength(row.path).then(async (length) => {
      if (!live) return;
      class Ranges extends PDFDataRangeTransport {
        override requestDataRange(begin: number, end: number) {
          const read = async () => {
            const rangeSize = 4 * 1024 * 1024;
            if (end - begin <= rangeSize) {
              const data = await api.pdfRange(row.path, begin, end);
              if (live) this.onDataRange(begin, new Uint8Array(data));
              return;
            }
            const data = new Uint8Array(end - begin);
            for (let at = begin; live && at < end; at += rangeSize) {
              data.set(new Uint8Array(await api.pdfRange(row.path, at, Math.min(at + rangeSize, end))), at - begin);
            }
            if (live) this.onDataRange(begin, data);
          };
          void read().catch(failed);
        }
      }
      const task = getDocument({
        range: new Ranges(length, null, true), rangeChunkSize: 65536, disableStream: true, disableAutoFetch: true,
        BinaryDataFactory: PdfResources, useWorkerFetch: false, enableXfa: false,
      });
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
      <button class="link" onClick={() => setNative(true)}>{t("pdfNative")}</button>
    </div>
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
            <PdfPage key={i} file={pdf.file} first={pdf.first} index={i + 1} scale={scale || 1} />)}
        </div>
      </div>
    )}
  </div>;
}

function PdfPage({ file, first, index, scale }: { file: PDFDocumentProxy; first: PageSize; index: number; scale: number }) {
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
    {broken ? <p>{t("previewUnavailable")}</p> : visible && <canvas ref={canvas} aria-label={`${t("pdfPage")} ${index}`} />}
  </div>;
}
