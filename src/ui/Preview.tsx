import type { JSX } from "preact";
import { Fragment } from "preact";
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
import { asError, fail, onDrives, openRow, saveSettings, settings } from "../store";
import type { Tab } from "../store";
import { togglePreview } from "./commands";
import { useRow } from "./Details";
import { FileIcon, Glyph, rowIcon } from "./Icon";
import { ImageEditor } from "./ImageEditor";
import { ArchiveList, FolderList } from "./PreviewList";
import { Splitter } from "./Splitter";
import { endTextEdit, startTextEdit, TextEditor, textEdit } from "./TextEditor";
import "../previewSyntax.css";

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
  return (
    <aside id="preview" class={wide ? "preview-pane wide" : "preview-pane"} aria-label={t("previewPane")}>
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
        <Body key={edit?.key ?? bodyKey(shown)} row={shown} tab={tab.id} />
      ) : (
        <p class="preview-empty muted">
          {tab.selected.size > 1 ? t("selectedCount", number(tab.selected.size)) : t("previewSelect")}
        </p>
      )}
    </aside>
  );
}

const bodyKey = (row: Row) => `${row.path}|${row.modified}|${row.size.state === "known" ? row.size.bytes : -1}`;

type ViewKind = Resolved | "folder" | "archive";
type Dimensions = { kind: "image" | "video"; pixels: [number, number] };
type Duration = { kind: "audio" | "video"; seconds: number };

function viewKind(row: Row): ViewKind {
  const s = settings.value?.preview;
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
  const readDuration = (media: HTMLMediaElement) => {
    const kind = media instanceof HTMLVideoElement ? "video" : "audio";
    onDuration?.(Number.isFinite(media.duration) ? { kind, seconds: media.duration } : null);
  };
  const content = () => {
    switch (kind) {
      case "folder":
        return <FolderList folder={row} tab={tab} />;
      case "archive":
        return <ArchiveList file={row} tab={tab} />;
      case "none":
        return <Big row={row} note={t("previewOff")} />;
      case "text":
      case "auto":
        return quick
          ? <TextReader row={row} tab={tab} force={kind === "text"} quick />
          : <TextView row={row} tab={tab} force={kind === "text"} />;
      case "html":
        return <Page row={row} tab={tab} version={version} quick={quick} />;
      case "image": {
        const picture = (
          <Picture
            row={row} src={previewSource("image", row.path, version)}
            onSize={(w, h) => onDimensions?.({ kind: "image", pixels: [w, h] })}
          />
        );
        return quick ? picture : <ImageEditor tab={tab} row={row}>{picture}</ImageEditor>;
      }
      case "thumbnail":
        return <Picture row={row} src={thumbnailSource(row, version, quick)} />;
      case "pdf":
        return <iframe class="preview-frame" title={row.name} src={previewSource("pdf", row.path, version)} />;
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
  return <div class={`preview-view ${kind}`}>{content()}</div>;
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

/** Wheel zooms around the pointer, dragging pans, double-click fits it again. */
function Picture({ row, src, onSize }: { row: Row; src: string; onSize?: (w: number, h: number) => void }) {
  const [broken, setBroken] = useState(false);
  const [natural, setNatural] = useState<Size | null>(null);
  const [box, setBox] = useState<Size>([0, 0]);
  const [view, setView] = useState<View>(FIT);
  const [dragging, setDragging] = useState(false);
  const frame = useRef<HTMLDivElement>(null);
  const drag = useRef<{ x: number; y: number; view: View } | null>(null);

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

  const onWheel = (e: WheelEvent) => {
    if (!natural) return;
    e.preventDefault();
    const r = frame.current!.getBoundingClientRect();
    const [mx, my] = [e.clientX - r.left, e.clientY - r.top];
    setView((old) => {
      const before = geometry(box, natural, old);
      const [u, v] = [(mx - before.left) / before.dw, (my - before.top) / before.dh];
      const zoom = clampView(box, natural, { ...old, zoom: old.zoom * Math.exp(-e.deltaY / 400) }).zoom;
      const after = geometry(box, natural, { ...old, zoom });
      return clampView(box, natural, {
        zoom,
        x: (box[0] / 2 - (mx - u * after.dw)) / after.dw,
        y: (box[1] / 2 - (my - v * after.dh)) / after.dh,
      });
    });
  };

  const onPointerDown = (e: PointerEvent) => {
    if (e.button !== 0 || !zoomed) return;
    (e.currentTarget as Element).setPointerCapture(e.pointerId);
    drag.current = { x: e.clientX, y: e.clientY, view };
    setDragging(true);
  };
  const onPointerMove = (e: PointerEvent) => {
    const d = drag.current;
    if (!d || !natural) return;
    const { dw, dh } = geometry(box, natural, d.view);
    setView(clampView(box, natural, { ...d.view, x: d.view.x - (e.clientX - d.x) / dw, y: d.view.y - (e.clientY - d.y) / dh }));
  };
  const endDrag = () => {
    drag.current = null;
    setDragging(false);
  };

  return (
    <div
      ref={frame} class={`preview-zoom${zoomed ? " zoomed" : ""}${dragging ? " dragging" : ""}`}
      onWheel={onWheel} onDblClick={() => setView(FIT)}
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
      {zoomed && natural && g && (
        <Minimap src={src} natural={natural} box={box} g={g}
          move={(x, y) => setView((old) => clampView(box, natural, { ...old, x, y }))} />
      )}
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
  const code = useCode(text && !text.binary ? text.text : null, row.name, row.ext, quick ? "quick" : "pane");
  useEffect(() => {
    let dropped = false;
    api.previewText(row.path, force).then(
      (found) => !dropped && setText(found),
      (e) => !dropped && setError(errorText(asError(e).code)),
    );
    return () => {
      dropped = true;
    };
  }, [row.path, force]);

  if (error) return <Big row={row} note={error} />;
  if (!text) return <p class="preview-empty muted">{t("loading")}</p>;
  // It does not look like text, so it may be something Windows can draw.
  if (text.binary || !code) return <Picture row={row} src={thumbnailSource(row, String(row.modified ?? 0), quick)} />;
  return (
    <div class="preview-text">
      <div class="preview-bar">
        {code.language && <span id={quick ? undefined : "preview-language"} class="preview-language muted">{code.language}</span>}
        {text.truncated && <span class="note">{t("previewTruncated", bytes(TEXT_LIMIT))}</span>}
        <span class="grow" />
        {!quick && (
          <button
            id="preview-edit-text" class="text-edit-button" title={t("textEditorTitle")}
            onClick={() => startTextEdit(tab, row, bodyKey(row))}
          >
            <Glyph name="edit" /> {t("edit")}
          </button>
        )}
        <button
          id={quick ? undefined : "preview-wrap"} class="icon" aria-pressed={wrap} aria-label={t("wrapLines")} title={t("wrapLines")}
          onClick={() => setLayout({ wrap: !wrap })}
        >
          <Glyph name="wrap" />
        </button>
      </div>
      <pre class={wrap ? "wrap" : ""} tabIndex={0} style={`--digits: ${String(code.lines).length}`}
        data-code-language={previewLanguage(code, row.name, row.ext)}>
        <code class="hl" dangerouslySetInnerHTML={{ __html: code.html }} />
      </pre>
    </div>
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
  const [requested, setRequested] = useState(false);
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
    <details class="preview-metadata" onToggle={(e) => { if (e.currentTarget.open) setRequested(true); }}>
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
