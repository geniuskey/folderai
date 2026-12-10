import { signal } from "@preact/signals";
import { useLayoutEffect, useRef, useState } from "preact/hooks";
import { api } from "../api";
import type { Row } from "../api";
import { t } from "../i18n";
import { number } from "../format";
import { selectedRows } from "../selectedRows";
import { getTab, saveEditedImage } from "../store";
import { context, convertibleImage, encode, FORMATS, imageDimensions, sized, withImage } from "./ImageEditor";
import type { Item } from "./commands";

const actions = ["imageFormat", "imageResize", "imageRotation", "imageFlip"] as const;
type Action = typeof actions[number];
type Request = { tab: number; files: Row[]; action: Action };
const converting = signal<Request | null>(null);

export function imageConversionMenu(tab: number, row: Row, failed: (error: unknown) => void): Item | null {
  if (row.folder || !convertibleImage(row.ext)) return null;
  const open = async (action: Action) => {
    const state = getTab(tab);
    const listing = state?.listing;
    if (state && listing != null) {
      const files = (await selectedRows([...state.selected], (start, count) => api.listPage(listing, start, count, null)))
        .filter((item) => !item.folder && convertibleImage(item.ext));
      if (files.length) converting.value = { tab, files, action };
    }
  };
  return { label: t("imageConvert"), icon: "picture", sub: () => actions.map((action) => ({
    label: t(action), run: () => void open(action).catch(failed),
  })) };
}

export function ImageConversion() {
  const request = converting.value;
  return request && <Convert {...request} />;
}

function Convert({ tab, files, action }: Request) {
  const ref = useRef<HTMLDialogElement>(null);
  const stopped = useRef(false);
  const [format, setFormat] = useState(action === "imageFormat" ? "png" : "");
  const [width, setWidth] = useState("");
  const [height, setHeight] = useState("");
  const [turn, setTurn] = useState(90);
  const [horizontal, setHorizontal] = useState(true);
  const [running, setRunning] = useState(false);
  const [counts, setCounts] = useState<{ done: number; failed: string[] }>();
  useLayoutEffect(() => {
    const dialog = ref.current!;
    dialog.showModal();
    return () => { stopped.current = true; dialog.close(); };
  }, []);
  const close = () => { if (!running) converting.value = null; };
  const start = async () => {
    if (running) return;
    setRunning(true);
    stopped.current = false;
    const failed: string[] = [];
    let done = 0;
    setCounts({ done, failed });
    for (const file of files) {
      if (stopped.current) break;
      const ext = format || (FORMATS[file.ext] ? file.ext : "png");
      try {
        const canvas = await withImage(file.path, file.ext, (image) => {
          const [w, h] = imageDimensions(image);
          if (!w || !h) throw new Error("image");
          const swap = action === "imageRotation" && Math.abs(turn) === 90;
          let targetW = swap ? h : w;
          let targetH = swap ? w : h;
          if (action === "imageResize") {
            targetW = Number(width) || Math.max(1, Math.round(Number(height) * w / h));
            targetH = Number(height) || Math.max(1, Math.round(Number(width) * h / w));
          }
          if (targetW < 1 || targetH < 1 || targetW > 32767 || targetH > 32767 || targetW * targetH > 64_000_000) {
            throw new Error("dimensions");
          }
          const result = sized(targetW, targetH);
          const ctx = context(result);
          ctx.imageSmoothingQuality = "high";
          if (action === "imageRotation") {
            ctx.translate(targetW / 2, targetH / 2);
            ctx.rotate(turn * Math.PI / 180);
            ctx.drawImage(image, -w / 2, -h / 2, w, h);
          } else if (action === "imageFlip") {
            ctx.translate(horizontal ? w : 0, horizontal ? 0 : h);
            ctx.scale(horizontal ? -1 : 1, horizontal ? 1 : -1);
            ctx.drawImage(image, 0, 0, w, h);
          } else {
            ctx.drawImage(image, 0, 0, targetW, targetH);
          }
          return result;
        });
        const data = await encode(canvas, FORMATS[ext]);
        if (stopped.current) break;
        if (await saveEditedImage(tab, file.path, data, { ext, label: t("convertedImageLabel") })) done++;
        else failed.push(file.name);
      } catch {
        failed.push(file.name);
      }
      setCounts({ done, failed: [...failed] });
    }
    setRunning(false);
  };
  return <dialog ref={ref} class="workflow-dialog" aria-labelledby="image-conversion-title"
    onKeyDown={(e) => e.stopPropagation()} onCancel={(e) => { e.preventDefault(); close(); }}>
    <h2 id="image-conversion-title">{t(action)}</h2>
    <form class="body" id="image-conversion-form" onSubmit={(e) => { e.preventDefault(); void start(); }}>
      <p>{t("imageConvertHelp", number(files.length))}</p>
      {action === "imageResize" && <div class="image-resize-fields">
        <label class="workflow-field">{t("imageWidth")}<input type="number" min={1} max={32767} value={width} disabled={running}
          onInput={(e) => setWidth(e.currentTarget.value)} /></label>
        <label class="workflow-field">{t("imageHeight")}<input type="number" min={1} max={32767} value={height} disabled={running}
          onInput={(e) => setHeight(e.currentTarget.value)} /></label>
        <p class="muted">{t("imageResizeHelp")}</p>
      </div>}
      {action === "imageRotation" && <label class="workflow-field">{t("imageRotation")}
        <select value={turn} onChange={(e) => setTurn(Number(e.currentTarget.value))} disabled={running}>
          <option value="90">{t("rotateRight")}</option><option value="-90">{t("rotateLeft")}</option><option value="180">180°</option>
        </select></label>}
      {action === "imageFlip" && <label class="workflow-field">{t("imageFlip")}
        <select value={horizontal ? "x" : "y"} onChange={(e) => setHorizontal(e.currentTarget.value === "x")} disabled={running}>
          <option value="x">{t("imageHorizontal")}</option><option value="y">{t("imageVertical")}</option>
        </select></label>}
      <label class="workflow-field">{t("imageOutputFormat")}
        <select value={format} onChange={(e) => setFormat(e.currentTarget.value)} disabled={running}>
          {action !== "imageFormat" && <option value="">{t("imageKeepFormat")}</option>}
          <option value="png">PNG</option><option value="jpg">JPEG</option><option value="webp">WebP</option>
        </select>
      </label>
      {counts && <p role="status">{t("imageConvertDone", number(counts.done), number(counts.failed.length))}</p>}
      {counts?.failed.length ? <ul class="workflow-errors">{counts.failed.map((name, index) => <li key={index}>{name}</li>)}</ul> : null}
    </form>
    <div class="actions">
      {running ? <button class="standard" onClick={() => { stopped.current = true; }}>{t("cancel")}</button> :
        <button class="primary" form="image-conversion-form" disabled={action === "imageResize" && !width && !height}>{t("imageConvert")}</button>}
      <button class="standard" disabled={running} onClick={close}>{t("close")}</button>
    </div>
  </dialog>;
}
