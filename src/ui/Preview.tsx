import type { JSX } from "preact";
import { Fragment } from "preact";
import { lazy, Suspense } from "preact/compat";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import { signal } from "@preact/signals";
import { api } from "../api";
import type { ImageInfo, PreviewKind, Property, Row, TextPreview } from "../api";
import { bytes, dateTime, number, sizeCell, typeName } from "../format";
import { guessLanguage, plainCode, previewLanguage } from "../highlight";
import type { Code, Guess } from "../highlight";
import { errorText, t } from "../i18n";
import { layout, setLayout } from "../layout";
import { DEFAULT_TYPES, isArchive, KINDS, pageSource, previewKind, previewSource, TEXT_LIMIT, withType } from "../preview";
import type { Resolved } from "../preview";
import { useArrival } from "../motion";
import { asError, fail, notify, onDrives, openRow, saveSettings, settings } from "../store";
import type { Tab } from "../store";
import { togglePreview } from "./commands";
import type { Item } from "./commands";
import { useRow } from "./Details";
import { FileIcon, Glyph, rowIcon } from "./Icon";
import { context, convertibleImage, copyRegion, imageDimensions, ImageEditor, sized, withImage } from "./ImageEditor";
import { openAt, openMenu } from "./Menu";
import { ArchiveList, FolderList } from "./PreviewList";
import { Splitter } from "./Splitter";
import { DataPreview, LogPreview } from "./DataPreview";
import { editorEncoding, encodingName, endingOf, PREVIEW_ENCODINGS } from "../textEditing";
import { WINDOWS } from "../os";
import { endTextEdit, previewEncoding, startTextEdit, TextEditor, textEdit } from "./TextEditor";
import { TableEditor } from "./TableEditor";
import { AiTools, useDocumentFind } from "./PreviewTools";
import "../previewSyntax.css";
import "../previewExtra.css";

const FormatPreview = lazy(() => import("./FormatPreview"));
const SelectionPreview = lazy(() => import("./SelectionPreview"));

const PdfPreview = lazy(() => import("./PdfPreview"));

/** Like Explorer's preview pane: shows the one selected file. Keyed by tab. */
export function PreviewPane({ tab }: { tab: Tab }) {
  const one = tab.selected.size === 1 && !onDrives(tab) ? [...tab.selected][0] : null;
  const row = useRow(tab.listing, one);
  const edit = textEdit.value?.tab === tab.id ? textEdit.value : null;
  const selected = one === null ? null : row;
  // An edit keeps the pane on its file until it is saved or given up.
  const moved = !!edit && !!selected && selected.path !== edit.row.path;
  useEffect(() => {
    if (moved && !edit.dirty) endTextEdit();
  }, [moved]);
  const shown = edit ? (moved ? edit.row : selected ?? edit.row) : selected;
  // While a file is edited, the pane can take the file list's place too.
  const wide = !!edit && layout.value.editorWide;
  const pane = useRef<HTMLElement>(null);
  useArrival(pane);
  return (
    <aside ref={pane} id="preview" class={wide ? "preview-pane wide" : "preview-pane"} aria-label={t("previewPane")}>
      <Splitter size="aside" left />
      <header>
        <Glyph name="preview" />
        <strong class="grow text">{edit?.dirty && "● "}{shown ? shown.name : t("previewPane")}</strong>
        {shown && !shown.folder && (
          <button
            id="preview-open" class="icon" aria-label={t("open")} title={t("open")}
            onClick={() => void openRow(tab.id, shown)}
          >
            <Glyph name="launch" />
          </button>
        )}
        <button
          id="close-preview" class="icon" aria-label={t("close")} title={`${t("close")} (Alt+P)`}
          onClick={togglePreview}
        >
          <Glyph name="close" />
        </button>
      </header>
      {shown ? (
        <Body key={edit?.key ?? (viewKind(shown) === "log" ? shown.path : bodyKey(shown))} row={shown} tab={tab.id} />
      ) : tab.selected.size > 1 && !onDrives(tab) ? (
        <Suspense fallback={<p role="status">{t("loading")}</p>}><SelectionPreview tab={tab} /></Suspense>
      ) : (
        <p class="preview-empty muted">
          {tab.selected.size > 1 ? t("selectedCount", number(tab.selected.size)) : t("previewSelect")}
        </p>
      )}
    </aside>
  );
}

const bodyKey = (row: Row) => `${row.path}|${row.modified}|${row.size.state === "known" ? row.size.bytes : -1}`;

type ViewKind = Resolved | "folder" | "archive" | "data" | "log";
type Dimensions = { kind: "image" | "video"; pixels: [number, number] };
type Duration = { kind: "audio" | "video"; seconds: number };

function viewKind(row: Row): ViewKind {
  const s = settings.value?.preview;
  if (!row.folder && !s?.types[row.ext]) {
    if (row.ext === "log") return "log";
    if (["csv", "tsv", "ndjson", "jsonl", "parquet"].includes(row.ext)) return "data";
  }
  return row.folder ? "folder" : isArchive(row.ext, s) ? "archive" : previewKind(row.ext, s);
}

function Body({ row, tab }: { row: Row; tab: number }) {
  const kind = viewKind(row);
  const [dimensions, setDimensions] = useState<Dimensions | null>(null);
  const [duration, setDuration] = useState<Duration | null>(null);
  return (
    <>
      <Viewer row={row} tab={tab} onDimensions={setDimensions} onDuration={setDuration} />
      {!row.folder && (
        <Metadata key={kind} row={row} image={kind === "image"}
          dimensions={dimensions?.kind === kind ? dimensions.pixels : null}
          duration={duration?.kind === kind ? duration.seconds : null}
        />
      )}
      <footer class="preview-details">
        {row.folder ? (
          <>
            <span>{typeName(row)}</span>
            {row.modified !== null && <time dateTime={new Date(row.modified).toISOString()}>{dateTime(row.modified)}</time>}
          </>
        ) : <KindChoice ext={row.ext} />}
      </footer>
    </>
  );
}

/**
 * The item as the preview pane draws it. Quick Look shows it the same way,
 * only without the editors, so that a glance cannot change a file.
 */
export function Viewer({ row, tab, quick = false, onDimensions, onDuration }: {
  row: Row; tab: number; quick?: boolean; onDimensions?: (d: Dimensions) => void; onDuration?: (d: Duration | null) => void;
}) {
  const kind = viewKind(row);
  const version = String(row.modified ?? 0);
  const [plain, showPlain] = useState(false);
  const readDuration = (media: HTMLMediaElement) => {
    const kind = media instanceof HTMLVideoElement ? "video" : "audio";
    onDuration?.(Number.isFinite(media.duration) ? { kind, seconds: media.duration } : null);
  };
  if (kind === "data" || kind === "log") {
    const edit = textEdit.value;
    const editing = !quick && edit?.tab === tab && edit.row.path === row.path;
    return (
      <div class="preview-view structured-preview">
        {row.ext !== "parquet" && (
          <button class="link" disabled={editing} onClick={() => showPlain(!plain)}>
            {t(plain || editing ? (kind === "data" ? "dataSample" : "logTail") : "previewAsText")}
          </button>
        )}
        {editing && edit.table ? <TableEditor edit={edit} ext={row.ext} /> : plain || editing ? (
          quick ? <TextReader row={row} tab={tab} force quick /> : <TextView row={row} tab={tab} force />
        ) : kind === "data" ? (
          <DataPreview path={row.path} ext={row.ext}
            onEdit={!quick && (row.ext === "csv" || row.ext === "tsv") ? () => startTextEdit(tab, row, bodyKey(row), true) : undefined} />
        ) : <LogPreview path={row.path} />}
      </div>
    );
  }
  const content = () => {
    switch (kind) {
      case "folder":
        return <FolderList folder={row} tab={tab} />;
      case "archive":
        return <ArchiveList file={row} tab={tab} />;
      case "none":
        return <Big row={row} note={t("previewOff")} />;
      case "sqlite":
      case "font":
      case "email":
      case "hex":
        return <Suspense fallback={<p role="status">{t("loading")}</p>}>
          <FormatPreview kind={kind} tab={tab} row={row} />
        </Suspense>;
      case "markdown":
      case "json":
      case "text":
      case "auto":
        return quick
          ? <TextReader row={row} tab={tab} force={kind !== "auto"} quick />
          : <TextView row={row} tab={tab} force={kind !== "auto"} />;
      case "html":
        return <Page row={row} tab={tab} version={version} quick={quick} />;
      case "image": {
        const picture = (menu?: PictureMenu) => (
          <Picture
            row={row} src={previewSource("image", row.path, version)}
            eyedropper={convertibleImage(row.ext)}
            onSize={(w, h) => onDimensions?.({ kind: "image", pixels: [w, h] })}
            source={quick ? undefined : () => api.imageBytes(row.path).then((b) => new Blob([b]))} menu={menu}
          />
        );
        // Quick Look keeps to looking: its menu only zooms.
        return quick ? picture((e, { zoom }) => openAt(e.clientX, e.clientY, zoom)) : (
          <ImageEditor tab={tab} row={row}>
            {(edit) => picture((e, { selection, zoom }) => openMenu(e, tab, row, joined(selection, edit, zoom)))}
          </ImageEditor>
        );
      }
      case "thumbnail":
        return (
          <Picture row={row} src={thumbnailSource(row, version, quick)}
            menu={(e, { zoom }) => (quick ? openAt(e.clientX, e.clientY, zoom) : openMenu(e, tab, row, zoom))} />
        );
      case "pdf":
        return <Suspense fallback={<p role="status">{t("loading")}</p>}><PdfPreview row={row} version={version} tab={tab} /></Suspense>;
      case "video":
        return (
          <Playable row={row}>
            {(broken) => (
              <video
                class="preview-media" controls preload="metadata" src={previewSource("video", row.path, version)} onError={broken}
                onLoadedMetadata={(e) => {
                  const video = e.currentTarget;
                  if (video.videoWidth && video.videoHeight) {
                    onDimensions?.({ kind: "video", pixels: [video.videoWidth, video.videoHeight] });
                  }
                  readDuration(video);
                }}
                onDurationChange={(e) => readDuration(e.currentTarget)}
              />
            )}
          </Playable>
        );
      case "audio":
        return (
          <Playable row={row}>
            {(broken) => (
              <div class="preview-audio">
                <FileIcon icon={rowIcon(row)} size={96} />
                <audio controls preload="metadata" src={previewSource("audio", row.path, version)} onError={broken}
                  onDurationChange={(e) => readDuration(e.currentTarget)} />
              </div>
            )}
          </Playable>
        );
    }
  };
  const structured = ["sqlite", "font", "email", "hex"].includes(kind);
  return <div class={`preview-view ${kind}${structured ? " structured-preview" : ""}`}>{content()}</div>;
}

/** Pages show their source instead, until this is turned off again. */
const htmlSource = signal(false);

/**
 * An HTML file drawn as a page, in a frame that runs nothing: the core sends
 * it in a sandbox, and the frame is one too. Its source is a click away, and
 * editing it shows the source until the edit is done.
 */
function Page({ row, tab, version, quick }: { row: Row; tab: number; version: string; quick: boolean }) {
  const edit = textEdit.value;
  const editing = !quick && edit?.tab === tab && edit.row.path === row.path;
  const source = htmlSource.value || editing;
  return (
    <div class="preview-text">
      <div class="preview-bar">
        <span class="preview-language muted" title={t("htmlNoScripts")}>HTML</span>
        <span class="grow" />
        <button
          id={quick ? undefined : "preview-html-source"} class="icon" aria-pressed={source} disabled={editing}
          aria-label={t("htmlSource")} title={t("htmlSource")} onClick={() => (htmlSource.value = !htmlSource.value)}
        >
          <Glyph name="textFile" />
        </button>
      </div>
      {source ? (
        quick ? <TextReader row={row} tab={tab} force quick /> : <TextView row={row} tab={tab} force />
      ) : (
        <iframe class="preview-frame" title={row.name} sandbox="" referrerpolicy="no-referrer" src={pageSource(row.path, row.name, version)} />
      )}
    </div>
  );
}

/** At the pixel size of the pane on this screen, or as large as it comes for Quick Look. */
const thumbnailSource = (row: Row, version: string, quick = false) =>
  previewSource("thumbnail", row.path, version, quick ? 1024 : Math.min(1024, Math.round(layout.peek().aside * devicePixelRatio)));

/** The item's own icon, large, when there is nothing else to show. */
function Big({ row, note }: { row: Row; note?: string }) {
  return (
    <div class="preview-big">
      <FileIcon icon={rowIcon(row)} size={96} />
      {note && <p class="muted">{note}</p>}
    </div>
  );
}

/** The point of the image at the middle of the pane, as a share of its width and height. */
type View = { zoom: number; x: number; y: number };
type Size = [number, number];
const FIT: View = { zoom: 1, x: 0.5, y: 0.5 };
/** How much one Zoom in or Zoom out on the menu changes it. */
const STEP = 1.5;
const PAD = 12;
const MINIMAP: Size = [120, 90];

function geometry([w, h]: Size, [nw, nh]: Size, view: View) {
  const fit = Math.max(0, Math.min((w - 2 * PAD) / nw, (h - 2 * PAD) / nh));
  const scale = fit * view.zoom;
  const [dw, dh] = [nw * scale, nh * scale];
  return { fit, scale, dw, dh, left: w / 2 - view.x * dw, top: h / 2 - view.y * dh };
}

/** Up to 16 screen pixels per image pixel. Within the image, centered on an axis it does not fill. */
function clampView(box: Size, natural: Size, view: View): View {
  const { fit } = geometry(box, natural, FIT);
  const zoom = Math.min(Math.max(4, 16 / (fit || 1)), Math.max(1, view.zoom));
  const { dw, dh } = geometry(box, natural, { ...view, zoom });
  const axis = (c: number, size: number, d: number) =>
    d <= size ? 0.5 : Math.min(1 - size / (2 * d), Math.max(size / (2 * d), c));
  return { zoom, x: axis(view.x, box[0], dw), y: axis(view.y, box[1], dh) };
}

/** A part of the image, in its own pixels, from its left, top, right and bottom edges. */
type Rect = { l: number; t: number; r: number; b: number };
type Handle = "nw" | "n" | "ne" | "e" | "se" | "s" | "sw" | "w";
const HANDLES: Handle[] = ["nw", "n", "ne", "e", "se", "s", "sw", "w"];
type Gesture =
  | { type: "pan"; x: number; y: number; view: View }
  | { type: "new"; from: Point; x: number; y: number; moved: boolean }
  | { type: "move"; x: number; y: number; rect: Rect }
  | { type: "resize"; handle: Handle; rect: Rect };
type Point = [number, number];
/** What the picture adds to its menu: for the part selected, then for zooming. */
export type PictureMenu = (e: MouseEvent, items: { selection: Item[]; zoom: Item[] }) => void;

const clamp = (v: number, min: number, max: number) => Math.min(max, Math.max(min, v));
const span = ([x1, y1]: Point, [x2, y2]: Point): Rect => ({
  l: Math.round(Math.min(x1, x2)), t: Math.round(Math.min(y1, y2)), r: Math.round(Math.max(x1, x2)), b: Math.round(Math.max(y1, y2)),
});

/** Groups of menu items, with a line between them. */
export const joined = (...groups: Item[][]) =>
  groups.filter((g) => g.length).flatMap((g, i) => g.map((item, j) => (i && !j ? { ...item, line: true } : item)));

/**
 * Wheel zooms around the pointer, double-click fits it again. Zoomed in,
 * dragging pans. Fitted, where the image can be read (`source`), dragging
 * selects a part of it, which can be moved, resized and copied.
 */
function Picture({ row, src, onSize, source, menu, eyedropper = false }: {
  row: Row; src: string; onSize?: (w: number, h: number) => void; source?: () => Promise<Blob>; menu?: PictureMenu; eyedropper?: boolean;
}) {
  const [broken, setBroken] = useState(false);
  const [natural, setNatural] = useState<Size | null>(null);
  const [box, setBox] = useState<Size>([0, 0]);
  const [view, setView] = useState<View>(FIT);
  const [dragging, setDragging] = useState(false);
  const [sel, setSel] = useState<Rect | null>(null);
  const [picking, setPicking] = useState(false);
  const [sampling, setSampling] = useState(false);
  const [color, setColor] = useState<string>();
  const frame = useRef<HTMLDivElement>(null);
  const gesture = useRef<Gesture | null>(null);

  useLayoutEffect(() => {
    const el = frame.current;
    if (!el) return;
    const measure = () => setBox([el.clientWidth, el.clientHeight]);
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, [broken]);

  if (broken) return <Big row={row} note={t("previewUnavailable")} />;
  const g = natural && geometry(box, natural, view);
  const zoomed = view.zoom > 1;
  // A part is picked from the whole image; zoomed in, it is looked around in.
  const selectable = !!source && !!natural && !zoomed;

  /** Where the pointer is in the frame. */
  const inFrame = (e: MouseEvent): Point => {
    const r = frame.current!.getBoundingClientRect();
    return [e.clientX - r.left, e.clientY - r.top];
  };
  /** Where the pointer is in the image, kept within it. */
  const inImage = (e: MouseEvent): Point => {
    const [mx, my] = inFrame(e);
    return [clamp((mx - g!.left) / g!.scale, 0, natural![0]), clamp((my - g!.top) / g!.scale, 0, natural![1])];
  };

  /** Keeps the point of the image under (mx, my) where it is. */
  const zoomAround = (mx: number, my: number, zoomOf: (old: View) => number) => {
    if (!natural) return;
    setView((old) => {
      const before = geometry(box, natural, old);
      const [u, v] = [(mx - before.left) / before.dw, (my - before.top) / before.dh];
      const zoom = clampView(box, natural, { ...old, zoom: zoomOf(old) }).zoom;
      const after = geometry(box, natural, { ...old, zoom });
      return clampView(box, natural, {
        zoom,
        x: (box[0] / 2 - (mx - u * after.dw)) / after.dw,
        y: (box[1] / 2 - (my - v * after.dh)) / after.dh,
      });
    });
  };

  const onWheel = (e: WheelEvent) => {
    if (!natural) return;
    e.preventDefault();
    const [mx, my] = inFrame(e);
    zoomAround(mx, my, (old) => old.zoom * Math.exp(-e.deltaY / 400));
  };

  const copySelection = () => {
    if (sel && source && natural) void copyRegion(source, natural, [sel.l, sel.t, sel.r - sel.l, sel.b - sel.t]);
  };

  const onPointerDown = (e: PointerEvent) => {
    if (!natural || !g) return;
    if ((e.target as HTMLElement).closest(".image-picker")) return;
    if (picking && e.button === 0) {
      const [x, y] = inFrame(e);
      if (sampling || x < g.left || y < g.top || x >= g.left + g.dw || y >= g.top + g.dh) return;
      const [px, py] = inImage(e);
      setSampling(true);
      void withImage(row.path, row.ext, (image) => {
        const [w, h] = imageDimensions(image);
        const canvas = sized(1, 1);
        const ctx = context(canvas);
        ctx.imageSmoothingEnabled = false;
        ctx.drawImage(image, Math.floor(px * w / natural[0]), Math.floor(py * h / natural[1]), 1, 1, 0, 0, 1, 1);
        const [r, g, b, a] = ctx.getImageData(0, 0, 1, 1).data;
        return a === 255 ? `rgb(${r}, ${g}, ${b})` : `rgba(${r}, ${g}, ${b}, ${Number((a / 255).toFixed(3))})`;
      }).then((value) => { setColor(value); setPicking(false); }, () => notify(t("editUnavailable")))
        .finally(() => setSampling(false));
      return;
    }
    const el = e.currentTarget as HTMLElement;
    const pan = e.button === 1 || (e.button === 0 && !selectable);
    if (pan) {
      // The middle button would otherwise start scrolling by itself on Windows.
      if (e.button === 1) e.preventDefault();
      if (!zoomed) return;
      // So that Esc and Ctrl+C still reach a part selected before zooming in.
      if (source) el.focus({ preventScroll: true });
      el.setPointerCapture(e.pointerId);
      gesture.current = { type: "pan", x: e.clientX, y: e.clientY, view };
      setDragging(true);
      return;
    }
    if (e.button !== 0) return;
    el.focus({ preventScroll: true });
    el.setPointerCapture(e.pointerId);
    const target = e.target as HTMLElement;
    const handle = target.closest<HTMLElement>("[data-handle]")?.dataset.handle as Handle | undefined;
    if (sel && handle) gesture.current = { type: "resize", handle, rect: sel };
    else if (sel && target.closest(".preview-selection")) gesture.current = { type: "move", x: e.clientX, y: e.clientY, rect: sel };
    else gesture.current = { type: "new", from: inImage(e), x: e.clientX, y: e.clientY, moved: false };
  };
  const onPointerMove = (e: PointerEvent) => {
    const d = gesture.current;
    if (!d || !natural || !g) return;
    switch (d.type) {
      case "pan": {
        const { dw, dh } = geometry(box, natural, d.view);
        setView(clampView(box, natural, { ...d.view, x: d.view.x - (e.clientX - d.x) / dw, y: d.view.y - (e.clientY - d.y) / dh }));
        break;
      }
      case "new":
        if (!d.moved && Math.hypot(e.clientX - d.x, e.clientY - d.y) < 3) return;
        d.moved = true;
        setSel(span(d.from, inImage(e)));
        break;
      case "move": {
        const { l, t, r, b } = d.rect;
        const left = Math.round(clamp(l + (e.clientX - d.x) / g.scale, 0, natural[0] - (r - l)));
        const top = Math.round(clamp(t + (e.clientY - d.y) / g.scale, 0, natural[1] - (b - t)));
        setSel({ l: left, t: top, r: left + r - l, b: top + b - t });
        break;
      }
      case "resize": {
        const [px, py] = inImage(e);
        let { l, t, r, b } = d.rect;
        if (d.handle.includes("w")) l = px;
        if (d.handle.includes("e")) r = px;
        if (d.handle.includes("n")) t = py;
        if (d.handle.includes("s")) b = py;
        setSel(span([l, t], [r, b]));
        break;
      }
    }
  };
  const endDrag = () => {
    const d = gesture.current;
    gesture.current = null;
    setDragging(false);
    // A click without a drag lets the selection go.
    if (d?.type === "new" && !d.moved) setSel(null);
    else setSel((now) => (now && (now.r - now.l < 1 || now.b - now.t < 1) ? null : now));
  };

  const onContextMenu = (e: MouseEvent) => {
    if (!menu || !natural || !g) return;
    e.preventDefault();
    e.stopPropagation();
    const [mx, my] = inFrame(e);
    const { fit } = geometry(box, natural, FIT);
    const most = clampView(box, natural, { ...view, zoom: Infinity }).zoom;
    menu(e, {
      selection: sel && source
        ? [
          { label: t("copySelection"), icon: "copy", keys: "Ctrl+C", run: copySelection },
          { label: t("clearSelection"), icon: "selectNone", keys: "Esc", run: () => setSel(null) },
        ]
        : selectable
          ? [{ label: t("selectAll"), icon: "check", run: () => setSel({ l: 0, t: 0, r: natural[0], b: natural[1] }) }]
          : [],
      zoom: [
        { label: t("imageZoomIn"), icon: "add", run: () => zoomAround(mx, my, (old) => old.zoom * STEP), disabled: view.zoom >= most },
        { label: t("imageZoomOut"), icon: "minimize", run: () => zoomAround(mx, my, (old) => old.zoom / STEP), disabled: !zoomed },
        { label: t("imageFit"), icon: "fit", run: () => setView(FIT), disabled: !zoomed },
        {
          label: t("imageActualSize"), icon: "search", run: () => zoomAround(mx, my, () => 1 / fit),
          disabled: fit > 1 || Math.abs(g.scale - 1) < 0.005,
        },
      ],
    });
  };

  const onKeyDown = (e: KeyboardEvent) => {
    if (e.key === "Escape" && picking) {
      e.stopPropagation();
      setPicking(false);
      return;
    }
    if (!source) return;
    if (e.key === "Escape" && sel) {
      e.stopPropagation();
      setSel(null);
    } else if (sel && e.code === "KeyC" && (e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey) {
      e.preventDefault();
      e.stopPropagation();
      copySelection();
    }
  };

  const shown = sel && g && {
    left: g.left + sel.l * g.scale, top: g.top + sel.t * g.scale,
    width: (sel.r - sel.l) * g.scale, height: (sel.b - sel.t) * g.scale,
  };
  const classes = ["preview-zoom", zoomed && "zoomed", dragging && "dragging", selectable && "selectable", picking && "picking-color"];
  return (
    <div
      ref={frame} class={classes.filter(Boolean).join(" ")} tabIndex={source ? -1 : undefined}
      onWheel={onWheel} onDblClick={() => setView(FIT)} onContextMenu={onContextMenu}
      onKeyDown={onKeyDown}
      onPointerDown={onPointerDown} onPointerMove={onPointerMove} onPointerUp={endDrag} onPointerCancel={endDrag}
    >
      <img
        class={`preview-image${g && g.scale >= 2 ? " pixelated" : ""}`} src={src} alt={row.name} draggable={false}
        style={g ? { left: `${g.left}px`, top: `${g.top}px`, width: `${g.dw}px`, height: `${g.dh}px` } : { visibility: "hidden" }}
        onLoad={(e) => {
          const [w, h] = [e.currentTarget.naturalWidth, e.currentTarget.naturalHeight];
          setNatural([w, h]);
          onSize?.(w, h);
        }}
        onError={() => setBroken(true)}
      />
      {sel && shown && (
        <div
          class="preview-selection"
          style={{ left: `${shown.left}px`, top: `${shown.top}px`, width: `${shown.width}px`, height: `${shown.height}px` }}
        >
          {HANDLES.map((h) => <span key={h} class={`handle ${h}`} data-handle={h} />)}
          <small>{number(sel.r - sel.l)} × {number(sel.b - sel.t)}</small>
        </div>
      )}
      {zoomed && natural && g && (
        <Minimap src={src} natural={natural} box={box} g={g}
          move={(x, y) => setView((old) => clampView(box, natural, { ...old, x, y }))} />
      )}
      {eyedropper && natural && <div class="image-picker">
        <button class="standard" type="button" aria-pressed={picking} disabled={sampling}
          onClick={() => setPicking(!picking)}>{t("pickColor")}</button>
        {color && <button type="button" class="standard" title={t("copyColor")}
          onClick={() => void navigator.clipboard.writeText(color).then(() => notify(t("colorCopied")), fail)}>
          <span class="image-picked-color" style={{ background: color }} />{color}
        </button>}
      </div>}
    </div>
  );
}

/** Where the zoomed view is in the whole image. Clicking or dragging in it moves there. */
function Minimap({ src, natural, box, g, move }: {
  src: string; natural: Size; box: Size; g: ReturnType<typeof geometry>; move: (x: number, y: number) => void;
}) {
  const k = Math.min(MINIMAP[0] / natural[0], MINIMAP[1] / natural[1]);
  const [mw, mh] = [natural[0] * k, natural[1] * k];
  const span = (start: number, size: number, d: number) => {
    const from = Math.max(0, -start / d);
    return [from, Math.min(1, (size - start) / d) - from];
  };
  const [x, w] = span(g.left, box[0], g.dw);
  const [y, h] = span(g.top, box[1], g.dh);
  const go = (e: PointerEvent) => {
    const r = (e.currentTarget as Element).getBoundingClientRect();
    move((e.clientX - r.left) / r.width, (e.clientY - r.top) / r.height);
  };
  return (
    <div class="preview-minimap" onDblClick={(e) => e.stopPropagation()}>
      <div
        class="minimap-image" style={{ width: `${mw}px`, height: `${mh}px` }}
        onPointerDown={(e) => {
          if (e.button !== 0) return;
          e.stopPropagation();
          e.currentTarget.setPointerCapture(e.pointerId);
          go(e);
        }}
        onPointerMove={(e) => e.currentTarget.hasPointerCapture(e.pointerId) && go(e)}
      >
        <img src={src} alt="" draggable={false} />
        <span style={{ left: `${x * mw}px`, top: `${y * mh}px`, width: `${w * mw}px`, height: `${h * mh}px` }} />
      </div>
      <small>{Math.round(g.scale * 100)}%</small>
    </div>
  );
}

function Playable({ row, children }: { row: Row; children: (broken: () => void) => JSX.Element }) {
  const [broken, setBroken] = useState(false);
  return broken ? <Big row={row} note={t("previewUnavailable")} /> : children(() => setBroken(true));
}

type Lane = "pane" | "quick";
type Own = { worker: Worker | null; stop: (() => void) | null; idle: ReturnType<typeof setTimeout> | undefined };
const lanes: Record<Lane, Own> = {
  pane: { worker: null, stop: null, idle: undefined },
  quick: { worker: null, stop: null, idle: undefined },
};
/** A worker holds every grammar, so one left unused for this long is let go. */
const IDLE_MS = 30_000;

function release(own: Own) {
  own.worker?.terminate();
  own.worker = null;
}

/**
 * Off the main thread, as a large file takes a while. A newer file stops the
 * one before in its lane, and Quick Look has its own so as not to stop the pane's.
 */
function highlight(text: string, guess: Guess, lane: Lane): Promise<Code> {
  const own = lanes[lane];
  if (own.stop) {
    own.stop();
    release(own);
  }
  clearTimeout(own.idle);
  const w = (own.worker ??= new Worker(new URL("../highlight.worker.ts", import.meta.url), { type: "module" }));
  return new Promise((resolve, reject) => {
    const done = () => {
      own.stop = null;
      own.idle = setTimeout(() => release(own), IDLE_MS);
    };
    own.stop = () => {
      done();
      reject(new Error("stopped"));
    };
    w.onmessage = (e: MessageEvent<Code>) => {
      done();
      resolve(e.data);
    };
    w.onerror = (e) => {
      done();
      w.terminate();
      if (own.worker === w) own.worker = null;
      reject(e);
    };
    w.postMessage({ text, guess });
  });
}

/** Plain at first, colored once the worker is done. */
function useCode(text: string | null, name: string, ext: string, lane: Lane): Code | null {
  const plain = useMemo(() => (text === null ? null : plainCode(text)), [text]);
  const [colored, setColored] = useState<Code | null>(null);
  useEffect(() => {
    setColored(null);
    if (text === null) return;
    const guess = guessLanguage(name, ext, text);
    if (!guess.lang && !guess.auto) return;
    let dropped = false;
    highlight(text, guess, lane).then(
      (code) => !dropped && setColored(code),
      () => {},
    );
    return () => {
      dropped = true;
    };
  }, [text, name, ext, lane]);
  return colored ?? plain;
}

function TextView({ row, tab, force }: { row: Row; tab: number; force: boolean }) {
  const edit = textEdit.value;
  return edit?.tab === tab && edit.row.path === row.path
    ? <TextEditor edit={edit} />
    : <TextReader row={row} tab={tab} force={force} />;
}

function TextReader({ row, tab, force, quick = false }: { row: Row; tab: number; force: boolean; quick?: boolean }) {
  const [text, setText] = useState<TextPreview | null>(null);
  const [error, setError] = useState<string | null>(null);
  const { wrap } = layout.value;
  const kind = viewKind(row);
  const [source, setSource] = useState(false);
  const [hex, setHex] = useState(false);
  /** Chosen by the user for this file; otherwise the one it looks to be in. */
  const encoding = previewEncoding.value;
  const chosen = encoding?.path === row.path ? encoding.name : undefined;
  const rich = kind === "markdown" || kind === "json";
  const json = useMemo(() => {
    if (!text || kind !== "json" || text.truncated) return undefined;
    try {
      return JSON.parse(text.text, (_key, value, context?: { source?: string }) => {
        // Preserve integer IDs that JavaScript numbers would round.
        if (typeof value === "number" && !Number.isSafeInteger(value) && context?.source && /^-?\d+$/.test(context.source)) {
          return BigInt(context.source);
        }
        return value;
      });
    } catch { return undefined; }
  }, [text, kind]);
  const invalid = kind === "json" && json === undefined;
  const rendered = rich && !source && !invalid;
  const code = useCode(text && !text.binary && !rendered ? text.text : null, row.name, row.ext, quick ? "quick" : "pane");
  const root = useRef<HTMLPreElement>(null);
  const find = useDocumentFind(root, code, tab);
  useEffect(() => {
    let dropped = false;
    api.previewText(row.path, force, chosen).then(
      (found) => !dropped && setText(found),
      (e) => !dropped && setError(errorText(asError(e).code)),
    );
    return () => {
      dropped = true;
    };
  }, [row.path, force, chosen]);
  const ending = useMemo(() => (text && !text.binary ? endingOf(text.text) : null), [text]);

  if (error) return <Big row={row} note={error} />;
  if (!text) return <p class="preview-empty muted">{t("loading")}</p>;
  // Offer a one-off hex view even for binary files without an extension.
  if (text.binary) return <>
    <div class="preview-bar"><button class="link" onClick={() => setHex(!hex)}>{t(hex ? "kind_thumbnail" : "kind_hex")}</button></div>
    {hex ? <Suspense fallback={<p role="status">{t("loading")}</p>}>
      <FormatPreview kind="hex" tab={tab} row={row} />
    </Suspense> : <Picture row={row} src={thumbnailSource(row, String(row.modified ?? 0), quick)} />}
  </>;
  const actions = <>
    {rich && !invalid && <button class="link view-source" onClick={() => setSource(!source)}>
      {rendered ? t("htmlSource") : t(`kind_${kind}`)}
    </button>}
    {!rich && code?.language && <span id={quick ? undefined : "preview-language"} class="preview-language muted">{code.language}</span>}
    {text.truncated && <span class="note">{t("previewTruncated", bytes(TEXT_LIMIT))}</span>}
    <span class="grow" />
    {ending && (
      <span class="preview-language muted" title={t("previewEnding", ending === "mixed" ? t("previewEndingMixed") : ending)}>
        {ending === "mixed" ? t("previewEndingMixed") : ending}
      </span>
    )}
    <EncodingPicker
      id={quick ? undefined : "preview-encoding"} detected={text.encoding} chosen={chosen}
      onPick={(name) => (previewEncoding.value = name ? { path: row.path, name } : null)}
    />
    {!quick && (
      <button
        id="preview-edit-text" class="text-edit-button" title={t("textEditorTitle")}
        onClick={() => startTextEdit(tab, row, bodyKey(row), false, chosen ? editorEncoding(text.encoding) : undefined)}
      >
        <Glyph name="edit" /> {t("edit")}
      </button>
    )}
  </>;
  return (
    <div class="preview-text">
      {rendered ? <Suspense fallback={<p role="status">{t("loading")}</p>}>
        <FormatPreview row={row} tab={tab} kind={kind} text={text.text} json={json} actions={actions} />
      </Suspense> : code && <>
        <div class="preview-bar view-actions">
          {actions}
          {find.button}<AiTools text={text.text} />
          <button
            id={quick ? undefined : "preview-wrap"} class="icon" aria-pressed={wrap} aria-label={t("wrapLines")} title={t("wrapLines")}
            onClick={() => setLayout({ wrap: !wrap })}
          >
            <Glyph name="wrap" />
          </button>
        </div>
        {invalid && <small class="muted">{t("viewInvalidJson")}</small>}
        {find.bar}
        <pre ref={root} class={wrap ? "wrap" : ""} tabIndex={0} style={`--digits: ${String(code.lines).length}; --cols: ${code.cols}`}
          data-code-language={previewLanguage(code, row.name, row.ext)}>
          <code class="hl" dangerouslySetInnerHTML={{ __html: code.html }} />
        </pre>
      </>}
    </div>
  );
}

/** Shows what a text was read as, and reads it again in another encoding. */
function EncodingPicker({ id, detected, chosen, onPick }: {
  id?: string; detected: string; chosen?: string; onPick: (name: string | null) => void;
}) {
  const name = (encoding: string) => (encoding === "system" ? t("previewEncodingSystem") : encodingName(encoding));
  const known = detected === "system" || PREVIEW_ENCODINGS.some(([, names]) => (names as readonly string[]).includes(detected));
  return (
    <select
      id={id} class="preview-encoding" aria-label={t("previewEncoding")} title={t("previewEncodingPick")}
      value={chosen ? detected : ""} onChange={(e) => onPick(e.currentTarget.value || null)}
    >
      <option value="">{chosen ? t("previewEncodingAuto") : `${name(detected)} · ${t("previewEncodingAuto")}`}</option>
      {WINDOWS && <option value="system">{t("previewEncodingSystem")}</option>}
      {!known && chosen && <option value={detected}>{detected}</option>}
      {PREVIEW_ENCODINGS.map(([group, names]) => (
        <optgroup key={group} label={t(`enc_${group}`)}>
          {names.map((n) => <option key={n} value={n}>{name(n)}</option>)}
        </optgroup>
      ))}
    </select>
  );
}

function playbackTime(seconds: number): string {
  const whole = Math.floor(seconds);
  const hours = Math.floor(whole / 3600);
  const minutes = Math.floor(whole / 60) % 60;
  const pad = (n: number) => String(n).padStart(2, "0");
  return hours ? `${hours}:${pad(minutes)}:${pad(whole % 60)}` : `${minutes}:${pad(whole % 60)}`;
}

/** Windows' names for these, and Spotlight's. */
const mediaDimensions = new Set([
  "System.Image.Dimensions", "System.Image.HorizontalSize", "System.Image.VerticalSize", "System.Video.FrameWidth", "System.Video.FrameHeight",
  "kMDItemPixelWidth", "kMDItemPixelHeight",
]);
const durations = new Set(["System.Media.Duration", "kMDItemDurationSeconds"]);
const bitDepths = new Set(["System.Image.BitDepth", "kMDItemBitsPerSample"]);

function Metadata({ row, image, dimensions, duration }: {
  row: Row; image: boolean; dimensions: [number, number] | null; duration: number | null;
}) {
  const requested = layout.value.metadata;
  const [properties, setProperties] = useState<Property[] | null>(null);
  const [imageInfo, setImageInfo] = useState<ImageInfo | null>(null);
  useEffect(() => {
    if (!requested) return;
    let alive = true;
    api.itemProperties(row.path).then(
      (found) => { if (alive) setProperties(found); },
      () => { if (alive) setProperties([]); },
    );
    if (image) api.imageInfo(row.path).then(
      (found) => { if (alive) setImageInfo(found); },
      () => {},
    );
    return () => { alive = false; };
  }, [requested, row.path, image]);

  const pixels = dimensions ?? (imageInfo && [imageInfo.width, imageInfo.height]);
  const bits = imageInfo?.bits;
  const facts = [
    { name: "type", label: t("type"), value: typeName(row) },
    { name: "size", label: t("size"), value: sizeCell(row.size) },
    { name: "dimensions", label: t("previewResolution"), value: pixels && `${number(pixels[0])} × ${number(pixels[1])} px` },
    { name: "bit-depth", label: t("previewBitDepth"), value: bits != null && t("previewBits", number(bits)) },
    { name: "duration", label: t("previewDuration"), value: duration !== null && playbackTime(duration) },
    { name: "modified", label: t("modified"), value: dateTime(row.modified) },
    { name: "created", label: t("created"), value: dateTime(row.created) },
    ...(properties ?? []).filter(({ name }) => !(
      (pixels && mediaDimensions.has(name)) || (duration !== null && durations.has(name)) || (bits != null && bitDepths.has(name))
    )),
  ];
  return (
    <details class="preview-metadata" open={requested}
      onToggle={(e) => { if (e.currentTarget.open !== layout.peek().metadata) setLayout({ metadata: e.currentTarget.open }); }}>
      <summary><span aria-hidden="true" />{t("previewMetadata")}</summary>
      <div class="preview-metadata-body">
        <dl class="details-facts">
          {facts.map(({ name, label, value }) => value && (
            <Fragment key={name}>
              <dt>{label}</dt>
              <dd title={value}>{value}</dd>
            </Fragment>
          ))}
        </dl>
        {requested && !properties && <p class="muted" role="status">{t("loading")}</p>}
      </div>
    </details>
  );
}

/** Changes how every file with this extension is previewed. */
function KindChoice({ ext }: { ext: string }) {
  const s = settings.value;
  if (!s) return null;
  if (!ext) return <small class="muted">{t("previewNoExt")}</small>;
  const builtIn = DEFAULT_TYPES[ext];
  const fallback = builtIn ? t(`kind_${builtIn}`) : s.preview.sniffText ? t("previewAuto") : t("kind_none");
  return (
    <label class="preview-as">
      <span>{t("previewAs", ext)}</span>
      <select
        id="preview-kind"
        value={s.preview.types[ext] ?? ""}
        onChange={(e) => {
          const kind = (e.currentTarget.value || null) as PreviewKind | null;
          const now = settings.peek()!;
          void saveSettings({ ...now, preview: withType(now.preview, ext, kind) }).catch(fail);
        }}
      >
        <option value="">{t("previewDefault", fallback)}</option>
        {KINDS.map((k) => <option key={k} value={k}>{t(`kind_${k}`)}</option>)}
      </select>
    </label>
  );
}
