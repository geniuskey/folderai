import { useEffect, useRef, useState } from "preact/hooks";
import { api, type ComparedFile } from "../api";
import { number } from "../format";
import { errorText, t } from "../i18n";
import { pixelDifference } from "../pixelCompare";
import { previewSource } from "../preview";
import { asError } from "../store";

/** No more pixels than this are compared: larger pictures are made smaller first, both alike. */
const PIXELS = 16_000_000;
type Shots = { width: number; height: number; data: Uint8ClampedArray[]; sizes: [number, number][] };

/** Both pictures' pixels, each from its top left corner on a ground as large as the larger of the two. */
async function shots(rows: ComparedFile[]): Promise<Shots> {
  const pictures = await Promise.all(rows.map(async row => {
    const bytes = await api.previewWindow(row.path, 0, await api.previewLength(row.path));
    const url = URL.createObjectURL(new Blob([bytes], row.ext === "svg" ? { type: "image/svg+xml" } : undefined));
    try {
      const picture = new Image();
      picture.src = url;
      await picture.decode();
      return picture;
    } finally {
      URL.revokeObjectURL(url);
    }
  }));
  const sizes = pictures.map(p => [p.naturalWidth, p.naturalHeight] as [number, number]);
  const [w, h] = [0, 1].map(i => Math.max(1, ...sizes.map(size => size[i])));
  const scale = Math.min(1, Math.sqrt(PIXELS / (w * h)));
  const [width, height] = [Math.max(1, Math.round(w * scale)), Math.max(1, Math.round(h * scale))];
  const data = pictures.map((picture, i) => {
    const context = new OffscreenCanvas(width, height).getContext("2d", { willReadFrequently: true })!;
    context.drawImage(picture, 0, 0, sizes[i][0] * scale, sizes[i][1] * scale);
    return context.getImageData(0, 0, width, height).data;
  });
  return { width, height, data, sizes };
}

/** Where the pictures differ pixel by pixel, more than a tolerance the user sets, and how much of them that is. */
function PixelDifference({ rows, zoom }: { rows: ComparedFile[]; zoom: number }) {
  const [tolerance, setTolerance] = useState(0);
  const [read, setRead] = useState<{ rows: ComparedFile[]; shots?: Shots; error?: string }>();
  const [count, setCount] = useState(0);
  const canvas = useRef<HTMLCanvasElement>(null);
  useEffect(() => {
    let alive = true;
    void shots(rows).then(
      shots => { if (alive) setRead({ rows, shots }); },
      e => { if (alive) setRead({ rows, error: e instanceof DOMException ? t("previewUnavailable") : errorText(asError(e).code) }); });
    return () => { alive = false; };
  }, [rows]);
  const found = read?.rows === rows ? read : undefined;
  const pair = found?.shots;
  useEffect(() => {
    const context = canvas.current?.getContext("2d");
    if (!pair || !context) return;
    const out = context.createImageData(pair.width, pair.height);
    setCount(pixelDifference(pair.data[0], pair.data[1], tolerance, out.data));
    context.putImageData(out, 0, 0);
  }, [pair, tolerance]);
  if (found?.error) return <p role="alert">{found.error}</p>;
  if (!pair) return <p role="status">{t("loading")}</p>;
  const size = ([w, h]: [number, number]) => `${number(w)} × ${number(h)}`;
  const share = (count * 100 / (pair.width * pair.height)).toFixed(count && count * 100 < pair.width * pair.height ? 2 : 1);
  return <>
    <div class="view-actions">
      <label class="pixel-tolerance">{t("comparePixelTolerance")}
        <input type="range" min="0" max="128" value={tolerance} onInput={e => setTolerance(e.currentTarget.valueAsNumber)} />{tolerance}</label>
      <strong role="status">{count ? t("comparePixelCount", number(count), share) : t("comparePixelSame")}</strong>
      {(pair.sizes[0][0] !== pair.sizes[1][0] || pair.sizes[0][1] !== pair.sizes[1][1]) && <span>{t("comparePixelSizes", size(pair.sizes[0]), size(pair.sizes[1]))}</span>}
    </div>
    <div class="view-pair pixels" tabIndex={0}>
      <canvas ref={canvas} width={pair.width} height={pair.height} style={{ width: zoom + "%" }} />
    </div>
  </>;
}

export function Pictures({ rows }: { rows: ComparedFile[] }) {
  const [overlap, toggle] = useState(false);
  const [blend, setBlend] = useState(false);
  const [pixels, setPixels] = useState(false);
  const [zoom, scale] = useState(100);
  const [split, slide] = useState(50);
  const [broken, fail] = useState(false);
  return <>
    <div class="view-actions">
      <button class="standard" onClick={() => { setBlend(false); setPixels(false); toggle(pixels ? overlap : !overlap); }}>{t(overlap && !pixels ? "viewSide" : "viewOverlap")}</button>
      <button class="standard" aria-pressed={blend && !pixels} onClick={() => { toggle(true); setPixels(false); setBlend(pixels || !blend); }}>{t("compareBlend")}</button>
      <button class="standard" aria-pressed={pixels} title={t("comparePixelsHelp")} onClick={() => setPixels(!pixels)}>{t("comparePixels")}</button>
      <input class="grow" type="range" aria-label={t("viewZoom")} min="100" max="500" step="10" value={zoom}
        onInput={e => scale(e.currentTarget.valueAsNumber)} />{zoom}%
    </div>
    <div class="view-pair-names">{rows.map(row => <span key={row.path} title={row.path} class="text">{row.name}</span>)}</div>
    {broken && <p role="alert">{t("previewUnavailable")}</p>}
    {pixels ? <PixelDifference rows={rows} zoom={zoom} /> : !overlap ? <div class="view-twins">{rows.map(row =>
      <div key={row.path} tabIndex={0} onScroll={e => {
        const box = e.currentTarget;
        const other = (box.nextElementSibling ?? box.previousElementSibling) as HTMLElement;
        other.scrollTo(box.scrollLeft, box.scrollTop);
      }}>
        <img alt={row.name} src={previewSource("image", row.path, String(row.modified))}
          style={{ width: zoom + "%", height: zoom + "%" }} onError={() => fail(true)} />
      </div>)}</div> :
    <div class={blend ? "view-pair blend" : "view-pair"} tabIndex={0}>
      <div style={{ width: zoom + "%", height: zoom + "%" }}>
        {rows.map((row, i) => <div key={row.path} style={{
          width: "100%", left: 0,
          clipPath: i && !blend ? "inset(0 0 0 " + split + "%)" : "",
        }}><img alt={row.name} src={previewSource("image", row.path, String(row.modified))} onError={() => fail(true)} /></div>)}
        {!blend && <i style={{ left: split + "%" }} />}
      </div>
    </div>}
    {overlap && !blend && !pixels && <input type="range" aria-label={t("viewDivider")} value={split} min="0" max="100"
      onInput={e => slide(e.currentTarget.valueAsNumber)} />}
  </>;
}
