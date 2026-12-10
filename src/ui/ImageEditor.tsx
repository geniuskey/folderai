import type { ComponentChildren } from "preact";
import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { api } from "../api";
import type { Row } from "../api";
import { t } from "../i18n";
import type { Key } from "../i18n";
import { keepPageWhile, notify, saveEditedImage } from "../store";
import type { Item } from "./commands";
import { Glyph } from "./Icon";
import type { GlyphName } from "./Icon";

type Tool = "pen" | "highlighter" | "rect" | "arrow" | "text" | "crop";
type Point = [number, number];
type Op =
  | { type: "pen" | "highlighter"; points: Point[]; color: string; width: number }
  | { type: "rect" | "arrow"; from: Point; to: Point; color: string; width: number }
  | { type: "text"; at: Point; text: string; color: string; size: number }
  | { type: "rotate"; turn: 1 | -1 }
  | { type: "crop"; from: Point; to: Point };

/** What a file is saved as. Other images can only be saved as a PNG copy. */
export const FORMATS: Record<string, string> = {
  png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg", jfif: "image/jpeg", pjpeg: "image/jpeg", pjp: "image/jpeg",
  webp: "image/webp",
};
const EDITABLE = new Set([...Object.keys(FORMATS), "gif", "bmp", "dib", "ico", "avif"]);
export const convertibleImage = (ext: string) => EDITABLE.has(ext) || ext === "svg";

export async function withImage<T>(path: Row["path"], ext: string, use: (source: ImageBitmap | HTMLImageElement) => T): Promise<T> {
  const data = await api.imageBytes(path);
  if (ext === "svg") {
    const url = URL.createObjectURL(new Blob([data], { type: "image/svg+xml" }));
    try {
      const image = new Image();
      image.src = url;
      await image.decode();
      return use(image);
    } finally {
      URL.revokeObjectURL(url);
    }
  }
  const bitmap = await createImageBitmap(new Blob([data]));
  try {
    return use(bitmap);
  } finally {
    bitmap.close();
  }
}

export function imageDimensions(image: ImageBitmap | HTMLImageElement): Point {
  return image instanceof HTMLImageElement ? [image.naturalWidth, image.naturalHeight] : [image.width, image.height];
}

const TOOLS: [Tool, GlyphName][] = [
  ["pen", "pen"], ["highlighter", "highlighter"], ["rect", "rectangle"], ["arrow", "arrow"], ["text", "text"], ["crop", "crop"],
];
const COLORS = { red: "#e81123", yellow: "#ffb900", green: "#16c60c", blue: "#0078d4", black: "#000000", white: "#ffffff" };
/** In pixels on the screen, whatever the size of the image. */
const WIDTHS = [2, 4, 8, 16];

/** Replacing an original is confirmed once per session. */
let replaceConfirmed = false;

/**
 * The image preview with a toolbar. Picking a tool starts editing it. The
 * preview is given the toolbar's commands, for its menu.
 */
export function ImageEditor({ tab, row, children }: { tab: number; row: Row; children: (items: Item[]) => ComponentChildren }) {
  const [start, setStart] = useState<{ tool: Tool | null; turn?: 1 | -1 } | null>(null);
  if (!EDITABLE.has(row.ext.toLowerCase())) return <>{children([])}</>;
  if (start) return <Editor tab={tab} row={row} start={start} onClose={() => setStart(null)} />;
  const copy = () =>
    copyImage(
      api.imageBytes(row.path)
        .then((bytes) => createImageBitmap(new Blob([bytes])))
        .then((bitmap) => {
          const canvas = render(bitmap, []);
          bitmap.close();
          return canvas;
        }),
    );
  const items: Item[] = [
    { label: t("copyImage"), icon: "copy", run: () => void copy() },
    { label: t("editImage"), icon: "edit", run: () => setStart({ tool: "pen" }) },
    { label: t("rotateLeft"), icon: "rotate", run: () => setStart({ tool: null, turn: -1 }) },
    { label: t("rotateRight"), icon: "rotate", run: () => setStart({ tool: null, turn: 1 }) },
  ];
  return (
    <>
      <div class="preview-bar image-bar">
        <button id="image-edit" class="text-button" title={t("editImage")} onClick={() => setStart({ tool: "pen" })}>
          <Glyph name="edit" />
          <span>{t("edit")}</span>
        </button>
        <button id="image-copy" class="text-button" title={t("copyImage")} onClick={() => void copy()}>
          <Glyph name="copy" />
          <span>{t("copy")}</span>
        </button>
        <span class="grow" />
        <RotateButtons rotate={(turn) => setStart({ tool: null, turn })} />
      </div>
      {children(items)}
    </>
  );
}

/**
 * A part of the image, `[x, y, width, height]` in the pixels of the picture
 * drawn at `natural` size, read again from the file at full size.
 */
export function copyRegion(read: () => Promise<Blob>, natural: [number, number], [x, y, w, h]: number[]) {
  return copyImage(
    read()
      .then((blob) => createImageBitmap(blob))
      .then((bitmap) => {
        const [kx, ky] = [bitmap.width / natural[0], bitmap.height / natural[1]];
        const canvas = sized(Math.max(1, Math.round(w * kx)), Math.max(1, Math.round(h * ky)));
        context(canvas).drawImage(bitmap, x * kx, y * ky, w * kx, h * ky, 0, 0, canvas.width, canvas.height);
        bitmap.close();
        return canvas;
      }),
  );
}

/** As a PNG, the one image type every program can paste. */
async function copyImage(canvas: Promise<HTMLCanvasElement>) {
  try {
    const done = await canvas;
    const png = await new Promise<Blob | null>((resolve) => done.toBlob(resolve, "image/png"));
    if (!png) throw new Error("encode");
    await navigator.clipboard.write([new ClipboardItem({ "image/png": png })]);
    notify(t("imageCopied"));
  } catch {
    notify(t("copyImageFailed"));
  }
}

function ToolButtons({ tool, pick }: { tool: Tool; pick: (tool: Tool) => void }) {
  return (
    <>
      {TOOLS.map(([name, glyph]) => (
        <button
          key={name} id={`image-${name}`} class="icon" aria-pressed={tool === name}
          aria-label={t(`tool_${name}`)} title={t(`tool_${name}`)} onClick={() => pick(name)}
        >
          <Glyph name={glyph} />
        </button>
      ))}
    </>
  );
}

function RotateButtons({ rotate, disabled }: { disabled?: boolean; rotate: (turn: 1 | -1) => void }) {
  return (
    <>
      <button disabled={disabled} id="image-rotate-left" class="icon mirror" aria-label={t("rotateLeft")} title={t("rotateLeft")} onClick={() => rotate(-1)}>
        <Glyph name="rotate" />
      </button>
      <button disabled={disabled} id="image-rotate-right" class="icon" aria-label={t("rotateRight")} title={t("rotateRight")} onClick={() => rotate(1)}>
        <Glyph name="rotate" />
      </button>
    </>
  );
}

export function sized(width: number, height: number) {
  const canvas = document.createElement("canvas");
  canvas.width = width;
  canvas.height = height;
  return canvas;
}

export const context = (canvas: HTMLCanvasElement) => canvas.getContext("2d")!;

function box([x1, y1]: Point, [x2, y2]: Point, width: number, height: number) {
  const clamp = (v: number, max: number) => Math.round(Math.min(max, Math.max(0, v)));
  const [left, right] = [clamp(Math.min(x1, x2), width), clamp(Math.max(x1, x2), width)];
  const [top, bottom] = [clamp(Math.min(y1, y2), height), clamp(Math.max(y1, y2), height)];
  return { x: left, y: top, w: right - left, h: bottom - top };
}

function draw(c: CanvasRenderingContext2D, op: Op) {
  c.save();
  c.lineCap = "round";
  c.lineJoin = "round";
  switch (op.type) {
    case "pen":
    case "highlighter": {
      c.strokeStyle = op.color;
      c.lineWidth = op.width;
      if (op.type === "highlighter") c.globalAlpha = 0.4;
      c.beginPath();
      const [first, ...rest] = op.points;
      c.moveTo(...first);
      for (const p of rest.length ? rest : [first]) c.lineTo(...p);
      c.stroke();
      break;
    }
    case "rect": {
      c.strokeStyle = op.color;
      c.lineWidth = op.width;
      const [[x1, y1], [x2, y2]] = [op.from, op.to];
      c.strokeRect(Math.min(x1, x2), Math.min(y1, y2), Math.abs(x2 - x1), Math.abs(y2 - y1));
      break;
    }
    case "arrow": {
      c.strokeStyle = op.color;
      c.lineWidth = op.width;
      const [[x1, y1], [x2, y2]] = [op.from, op.to];
      const angle = Math.atan2(y2 - y1, x2 - x1);
      const head = Math.max(op.width * 4, 10);
      c.beginPath();
      c.moveTo(x1, y1);
      c.lineTo(x2, y2);
      for (const side of [-1, 1]) {
        c.moveTo(x2, y2);
        c.lineTo(x2 - head * Math.cos(angle + side * 0.5), y2 - head * Math.sin(angle + side * 0.5));
      }
      c.stroke();
      break;
    }
    case "text":
      c.fillStyle = op.color;
      c.font = `${op.size}px "Segoe UI", "Malgun Gothic", sans-serif`;
      c.textBaseline = "top";
      c.fillText(op.text, ...op.at);
      break;
  }
  c.restore();
}

/** The image after one more change. Drawings go onto it, other changes make a new one. */
function apply(canvas: HTMLCanvasElement, op: Op): HTMLCanvasElement {
  if (op.type === "rotate") {
    const out = sized(canvas.height, canvas.width);
    const c = context(out);
    c.translate(op.turn === 1 ? out.width : 0, op.turn === 1 ? 0 : out.height);
    c.rotate((op.turn * Math.PI) / 2);
    c.drawImage(canvas, 0, 0);
    return out;
  }
  if (op.type === "crop") {
    const { x, y, w, h } = box(op.from, op.to, canvas.width, canvas.height);
    const out = sized(w, h);
    context(out).drawImage(canvas, -x, -y);
    return out;
  }
  draw(context(canvas), op);
  return canvas;
}

function render(source: ImageBitmap, ops: Op[]) {
  const canvas = sized(source.width, source.height);
  context(canvas).drawImage(source, 0, 0);
  return ops.reduce(apply, canvas);
}

export function encode(canvas: HTMLCanvasElement, type: string): Promise<Uint8Array> {
  let from = canvas;
  if (type === "image/jpeg") {
    // JPEG has no transparency, which would turn black.
    from = sized(canvas.width, canvas.height);
    const c = context(from);
    c.fillStyle = "#fff";
    c.fillRect(0, 0, from.width, from.height);
    c.drawImage(canvas, 0, 0);
  }
  return new Promise((resolve, reject) =>
    from.toBlob(
      (blob) => (blob?.type === type ? blob.arrayBuffer().then((b) => resolve(new Uint8Array(b)), reject) : reject(new Error("encode"))),
      type,
      0.92,
    ),
  );
}

type Typing = { at: Point; size: number; left: number; top: number; scale: number };

function Editor({ tab, row, start, onClose }: {
  tab: number;
  row: Row;
  start: { tool: Tool | null; turn?: 1 | -1 };
  onClose: () => void;
}) {
  const [tool, setTool] = useState<Tool>(start.tool ?? "pen");
  const [color, setColor] = useState(COLORS.red);
  const [width, setWidth] = useState(WIDTHS[1]);
  const [ops, setOps] = useState<Op[]>(start.turn ? [{ type: "rotate", turn: start.turn }] : []);
  const [undone, setUndone] = useState<Op[]>([]);
  useEffect(() => keepPageWhile(() => true), []);
  const [image, setImage] = useState<HTMLCanvasElement | null>(null);
  const [fit, setFit] = useState<[number, number]>([0, 0]);
  const [crop, setCrop] = useState<{ from: Point; to: Point } | null>(null);
  const [typing, setTyping] = useState<Typing | null>(null);
  const [asking, setAsking] = useState(false);
  const [saving, setSaving] = useState(false);
  const source = useRef<ImageBitmap | null>(null);
  const root = useRef<HTMLDivElement>(null);
  const stage = useRef<HTMLDivElement>(null);
  const view = useRef<HTMLCanvasElement>(null);
  const draft = useRef<Op | null>(null);
  const frame = useRef(0);

  useEffect(() => {
    let dropped = false;
    api.imageBytes(row.path)
      .then((bytes) => createImageBitmap(new Blob([bytes])))
      .then((bitmap) => {
        if (dropped) return bitmap.close();
        source.current = bitmap;
        setImage(render(bitmap, ops));
        root.current?.focus();
      })
      .catch(() => {
        if (dropped) return;
        notify(t("editUnavailable"));
        onClose();
      });
    return () => {
      dropped = true;
      source.current?.close();
      cancelAnimationFrame(frame.current);
    };
  }, [row.path]);

  useLayoutEffect(() => {
    const el = stage.current;
    if (!el || !image) return;
    const measure = () => {
      const s = getComputedStyle(el);
      const w = el.clientWidth - parseFloat(s.paddingLeft) - parseFloat(s.paddingRight);
      const h = el.clientHeight - parseFloat(s.paddingTop) - parseFloat(s.paddingBottom);
      const k = Math.max(0, Math.min(w / image.width, h / image.height));
      setFit([image.width * k, image.height * k]);
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, [image]);

  const paint = () => {
    const canvas = view.current;
    if (!canvas || !image) return;
    const c = context(canvas);
    c.clearRect(0, 0, canvas.width, canvas.height);
    c.drawImage(image, 0, 0);
    if (draft.current) draw(c, draft.current);
    if (crop) {
      const { x, y, w, h } = box(crop.from, crop.to, canvas.width, canvas.height);
      c.save();
      c.fillStyle = "#0008";
      c.beginPath();
      c.rect(0, 0, canvas.width, canvas.height);
      c.rect(x, y, w, h);
      c.fill("evenodd");
      c.strokeStyle = "#fff";
      c.lineWidth = scale();
      c.setLineDash([6 * scale(), 4 * scale()]);
      c.strokeRect(x, y, w, h);
      c.restore();
    }
  };
  useLayoutEffect(paint, [image, crop, fit]);
  const latest = useRef(paint);
  latest.current = paint;

  const repaint = () => {
    cancelAnimationFrame(frame.current);
    frame.current = requestAnimationFrame(() => latest.current());
  };

  /** Image pixels per pixel on the screen. */
  const scale = () => {
    const canvas = view.current;
    const shown = canvas?.getBoundingClientRect().width;
    return canvas && shown ? canvas.width / shown : 1;
  };

  const at = (e: PointerEvent): Point => {
    const canvas = view.current!;
    const r = canvas.getBoundingClientRect();
    return [((e.clientX - r.left) * canvas.width) / r.width, ((e.clientY - r.top) * canvas.height) / r.height];
  };

  const commit = (op: Op) => {
    if (!image || saving) return;
    setImage(apply(image, op));
    setOps([...ops, op]);
    setUndone([]);
    setCrop(null);
    repaint();
  };

  const step = (back: boolean) => {
    const bitmap = source.current;
    if (!bitmap || saving) return;
    if (back && ops.length) {
      setUndone([...undone, ops[ops.length - 1]]);
      setOps(ops.slice(0, -1));
      setImage(render(bitmap, ops.slice(0, -1)));
    } else if (!back && undone.length) {
      const op = undone[undone.length - 1];
      setUndone(undone.slice(0, -1));
      setOps([...ops, op]);
      setImage(apply(image ?? render(bitmap, ops), op));
    }
    setCrop(null);
    repaint();
  };

  const finishText = (text: string) => {
    if (typing && text.trim()) commit({ type: "text", at: typing.at, text, color, size: typing.size });
    setTyping(null);
    root.current?.focus();
  };

  const onPointerDown = (e: PointerEvent) => {
    if (e.button !== 0 || !image || saving) return;
    e.preventDefault();
    const p = at(e);
    const k = scale();
    // Ends any typing, and keeps the keys in the editor.
    root.current?.focus();
    if (tool === "text") {
      if (typing) return;
      const outer = stage.current!.getBoundingClientRect();
      const size = Math.round(width * 4 + 10) * k;
      setTyping({ at: p, size, scale: k, left: e.clientX - outer.left, top: e.clientY - outer.top });
      return;
    }
    (e.currentTarget as Element).setPointerCapture(e.pointerId);
    if (tool === "crop") {
      setCrop({ from: p, to: p });
      return;
    }
    draft.current =
      tool === "pen" || tool === "highlighter"
        ? { type: tool, points: [p], color, width: (tool === "highlighter" ? width * 4 : width) * k }
        : { type: tool, from: p, to: p, color, width: width * k };
    repaint();
  };

  const onPointerMove = (e: PointerEvent) => {
    if (!(e.currentTarget as Element).hasPointerCapture(e.pointerId)) return;
    const p = at(e);
    const d = draft.current;
    if (tool === "crop" && crop) setCrop({ ...crop, to: p });
    else if (d?.type === "pen" || d?.type === "highlighter") d.points.push(p);
    else if (d?.type === "rect" || d?.type === "arrow") d.to = p;
    repaint();
  };

  const onPointerUp = () => {
    const d = draft.current;
    draft.current = null;
    if (d) commit(d);
    if (crop) {
      const { w, h } = box(crop.from, crop.to, image!.width, image!.height);
      if (w < 2 || h < 2) setCrop(null);
    }
  };

  const onPointerCancel = () => {
    draft.current = null;
    setCrop(null);
    repaint();
  };

  const applyCrop = () => crop && commit({ type: "crop", ...crop });

  const pick = (next: Tool) => {
    setTool(next);
    setCrop(null);
  };

  const type = FORMATS[row.ext.toLowerCase()];
  const save = async (copy: boolean) => {
    if (!image || !ops.length || saving) return;
    if (!copy && !replaceConfirmed) return setAsking(true);
    setAsking(false);
    setSaving(true);
    try {
      const bytes = await encode(image, copy ? (type ?? "image/png") : type!);
      const known = row.size.state === "known" ? row.size.bytes : -1;
      const as = copy
        ? { ext: type ? row.ext : "png", label: t("editedLabel") }
        : { size: known, modified: row.modified ?? 0 };
      if (await saveEditedImage(tab, row.path, bytes, as)) onClose();
    } catch {
      notify(t("editUnavailable"));
    } finally {
      setSaving(false);
    }
  };

  const onKeyDown = (e: KeyboardEvent) => {
    e.stopPropagation();
    if (e.target instanceof HTMLInputElement || e.target instanceof HTMLSelectElement) return;
    const ctrl = e.ctrlKey || e.metaKey;
    const key = e.key.toLowerCase();
    if (ctrl && key === "z" && !e.shiftKey) step(true);
    else if (ctrl && (key === "y" || (key === "z" && e.shiftKey))) step(false);
    else if (e.key === "Enter" && crop) applyCrop();
    else if (e.key === "Escape" && crop) setCrop(null);
    else return;
    e.preventDefault();
  };

  const label = (key: Key) => ({ "aria-label": t(key), title: t(key) });
  return (
    <div ref={root} class="image-editor" tabIndex={-1} onKeyDown={onKeyDown}>
      <div class="preview-bar image-bar">
        <ToolButtons tool={tool} pick={pick} />
        <span class="sep" />
        <RotateButtons disabled={saving} rotate={(turn) => commit({ type: "rotate", turn })} />
        <span class="sep" />
        <button id="image-undo" class="icon" disabled={!ops.length || saving} {...label("editUndo")} onClick={() => step(true)}>
          <Glyph name="undo" />
        </button>
        <button id="image-redo" class="icon" disabled={!undone.length || saving} {...label("editRedo")} onClick={() => step(false)}>
          <Glyph name="redo" />
        </button>
      </div>
      <div class="preview-bar image-bar">
        {Object.entries(COLORS).map(([name, value]) => (
          <button
            key={name} class="swatch" aria-pressed={color === value} style={{ "--swatch": value }}
            {...label(`color_${name}` as Key)} onClick={() => setColor(value)}
          />
        ))}
        <select id="image-width" value={width} {...label("strokeWidth")} onChange={(e) => setWidth(Number(e.currentTarget.value))}>
          {WIDTHS.map((w) => <option key={w} value={w}>{w}px</option>)}
        </select>
        <span class="grow" />
        {crop && (
          <button disabled={saving} id="image-apply-crop" class="icon" {...label("applyCrop")} onClick={applyCrop}>
            <Glyph name="check" />
          </button>
        )}
        <button id="image-discard" class="icon" {...label("discardEdits")} onClick={onClose}>
          <Glyph name="close" />
        </button>
        <button id="image-copy-edited" class="icon" disabled={!image} {...label("copyImage")} onClick={() => image && void copyImage(Promise.resolve(image))}>
          <Glyph name="copy" />
        </button>
        <button id="image-save-copy" class="icon" disabled={!ops.length || saving} {...label("saveCopy")} onClick={() => void save(true)}>
          <Glyph name="saveCopy" />
        </button>
        <button
          id="image-save" class="icon" disabled={!ops.length || saving || !type} aria-label={t("save")}
          title={type ? t("save") : t("copyOnly")} onClick={() => void save(false)}
        >
          <Glyph name="save" />
        </button>
      </div>
      {asking && (
        <div class="preview-bar image-ask" role="alertdialog">
          <span class="grow">{t("replaceImage")}</span>
          <button class="standard" onClick={() => setAsking(false)}>{t("cancel")}</button>
          <button
            id="image-replace" class="primary"
            onClick={() => {
              replaceConfirmed = true;
              void save(false);
            }}
          >
            {t("replaceConfirm")}
          </button>
        </div>
      )}
      <div ref={stage} class="image-stage">
        {image ? (
          <canvas
            ref={view} width={image.width} height={image.height} class={tool}
            style={{ width: `${fit[0]}px`, height: `${fit[1]}px` }}
            onMouseDown={(e) => e.preventDefault()} onPointerDown={onPointerDown} onPointerMove={onPointerMove} onPointerUp={onPointerUp} onPointerCancel={onPointerCancel}
          />
        ) : (
          <p class="preview-empty muted">{t("loading")}</p>
        )}
        {typing && (
          <input
            ref={(el) => el?.focus()} class="image-text" placeholder={t("textPlaceholder")}
            style={{ left: `${typing.left}px`, top: `${typing.top}px`, color, fontSize: `${typing.size / typing.scale}px` }}
            onKeyDown={(e) => {
              e.stopPropagation();
              if (e.key === "Escape") e.currentTarget.value = "";
              if (e.key === "Enter" || e.key === "Escape") e.currentTarget.blur();
            }}
            onBlur={(e) => finishText(e.currentTarget.value)}
          />
        )}
      </div>
    </div>
  );
}
