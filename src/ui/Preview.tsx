import type { JSX } from "preact";
import { Fragment } from "preact";
import { useEffect, useMemo, useState } from "preact/hooks";
import { api } from "../api";
import type { ImageInfo, PreviewKind, Property, Row, TextPreview } from "../api";
import { bytes, dateTime, number, sizeCell, typeName } from "../format";
import { guessLanguage, plainCode, previewLanguage } from "../highlight";
import type { Code, Guess } from "../highlight";
import { errorText, t } from "../i18n";
import { layout, setLayout } from "../layout";
import { DEFAULT_TYPES, isArchive, KINDS, previewKind, previewSource, TEXT_LIMIT, withType } from "../preview";
import type { Resolved } from "../preview";
import { asError, fail, onDrives, openRow, saveSettings, settings } from "../store";
import type { Tab } from "../store";
import { togglePreview } from "./commands";
import { FileIcon, Glyph, rowIcon } from "./Icon";
import { ImageEditor } from "./ImageEditor";
import { ArchiveList, FolderList } from "./PreviewList";
import { Splitter } from "./Splitter";
import { textEditor } from "./TextEditorDialog";
import "../previewSyntax.css";

/** Arrow keys move quickly through a list, so wait for them to settle. */
const SETTLE = 60;

/** Like Explorer's preview pane: shows the one selected file. Keyed by tab. */
export function PreviewPane({ tab }: { tab: Tab }) {
  const one = tab.selected.size === 1 && !onDrives(tab) ? [...tab.selected][0] : null;
  const row = useRow(tab.listing, one);
  const shown = one === null ? null : row;
  return (
    <aside id="preview" class="preview-pane" aria-label={t("previewPane")}>
      <Splitter size="aside" left />
      <header>
        <Glyph name="preview" />
        <strong class="grow text">{shown ? shown.name : t("previewPane")}</strong>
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
        <Body key={`${shown.path}|${shown.modified}|${size(shown)}`} row={shown} tab={tab.id} />
      ) : (
        <p class="preview-empty muted">
          {tab.selected.size > 1 ? t("selectedCount", number(tab.selected.size)) : t("previewSelect")}
        </p>
      )}
    </aside>
  );
}

const size = (row: Row) => (row.size.state === "known" ? row.size.bytes : -1);

/** The row at a position in a listing, once the position has settled. */
export function useRow(listing: number | null, index: number | null): Row | null {
  const [row, setRow] = useState<Row | null>(null);
  useEffect(() => {
    if (listing === null || index === null) return setRow(null);
    let dropped = false;
    const timer = setTimeout(() => {
      api.listPage(listing, index, 1, null).then(
        ([found]) => !dropped && setRow(found ?? null),
        () => {
          // The listing was replaced, and the new one comes with its own row.
        },
      );
    }, SETTLE);
    return () => {
      dropped = true;
      clearTimeout(timer);
    };
  }, [listing, index]);
  return row;
}

function Body({ row, tab }: { row: Row; tab: number }) {
  const s = settings.value?.preview;
  const kind: Resolved | "folder" | "archive" =
    row.folder ? "folder" : isArchive(row.ext, s) ? "archive" : previewKind(row.ext, s);
  const [dimensions, setDimensions] = useState<{ kind: "image" | "video"; pixels: [number, number] } | null>(null);
  const [duration, setDuration] = useState<{ kind: "audio" | "video"; seconds: number } | null>(null);
  const version = String(row.modified ?? 0);
  const readDuration = (media: HTMLMediaElement) => {
    const kind = media instanceof HTMLVideoElement ? "video" : "audio";
    setDuration(Number.isFinite(media.duration) ? { kind, seconds: media.duration } : null);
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
        return <TextView row={row} tab={tab} force={kind === "text"} />;
      case "image":
        return (
          <ImageEditor tab={tab} row={row}>
            <Picture
              row={row} src={previewSource("image", row.path, version)}
              onSize={(w, h) => setDimensions({ kind: "image", pixels: [w, h] })}
            />
          </ImageEditor>
        );
      case "thumbnail":
        return <Picture row={row} src={thumbnailSource(row, version)} />;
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
                    setDimensions({ kind: "video", pixels: [video.videoWidth, video.videoHeight] });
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
  return (
    <>
      <div class={`preview-view ${kind}`}>{content()}</div>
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

/** At the pixel size of the pane on this screen. */
const thumbnailSource = (row: Row, version: string) =>
  previewSource("thumbnail", row.path, version, Math.min(1024, Math.round(layout.peek().aside * devicePixelRatio)));

/** The item's own icon, large, when there is nothing else to show. */
function Big({ row, note }: { row: Row; note?: string }) {
  return (
    <div class="preview-big">
      <FileIcon icon={rowIcon(row)} size={96} />
      {note && <p class="muted">{note}</p>}
    </div>
  );
}

function Picture({ row, src, onSize }: { row: Row; src: string; onSize?: (w: number, h: number) => void }) {
  const [broken, setBroken] = useState(false);
  if (broken) return <Big row={row} note={t("previewUnavailable")} />;
  return (
    <img
      class="preview-image" src={src} alt={row.name} draggable={false}
      onLoad={(e) => onSize?.(e.currentTarget.naturalWidth, e.currentTarget.naturalHeight)}
      onError={() => setBroken(true)}
    />
  );
}

function Playable({ row, children }: { row: Row; children: (broken: () => void) => JSX.Element }) {
  const [broken, setBroken] = useState(false);
  return broken ? <Big row={row} note={t("previewUnavailable")} /> : children(() => setBroken(true));
}

let worker: Worker | null = null;
let stop: (() => void) | null = null;

/** Off the main thread, as a large file takes a while. A newer file stops the one before. */
function highlight(text: string, guess: Guess): Promise<Code> {
  if (stop) {
    stop();
    worker?.terminate();
    worker = null;
  }
  const w = (worker ??= new Worker(new URL("../highlight.worker.ts", import.meta.url), { type: "module" }));
  return new Promise((resolve, reject) => {
    const done = () => {
      stop = null;
    };
    stop = () => {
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
      if (worker === w) worker = null;
      reject(e);
    };
    w.postMessage({ text, guess });
  });
}

/** Plain at first, colored once the worker is done. */
function useCode(text: string | null, name: string, ext: string): Code | null {
  const plain = useMemo(() => (text === null ? null : plainCode(text)), [text]);
  const [colored, setColored] = useState<Code | null>(null);
  useEffect(() => {
    setColored(null);
    if (text === null) return;
    const guess = guessLanguage(name, ext, text);
    if (!guess.lang && !guess.auto) return;
    let dropped = false;
    highlight(text, guess).then(
      (code) => !dropped && setColored(code),
      () => {},
    );
    return () => {
      dropped = true;
    };
  }, [text, name, ext]);
  return colored ?? plain;
}

function TextView({ row, tab, force }: { row: Row; tab: number; force: boolean }) {
  const [text, setText] = useState<TextPreview | null>(null);
  const [error, setError] = useState<string | null>(null);
  const { wrap } = layout.value;
  const code = useCode(text && !text.binary ? text.text : null, row.name, row.ext);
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
  if (text.binary || !code) return <Picture row={row} src={thumbnailSource(row, String(row.modified ?? 0))} />;
  return (
    <div class="preview-text">
      <div class="preview-bar">
        {code.language && <span id="preview-language" class="muted">{code.language}</span>}
        {text.truncated && <span class="note">{t("previewTruncated", bytes(TEXT_LIMIT))}</span>}
        <span class="grow" />
        <button
          id="preview-edit-text" class="text-edit-button" title={t("textEditorTitle")}
          onClick={() => { textEditor.value = { row, tab }; }}
        >
          <Glyph name="edit" /> {t("edit")}
        </button>
        <button
          id="preview-wrap" class="icon" aria-pressed={wrap} aria-label={t("wrapLines")} title={t("wrapLines")}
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

const mediaDimensions = new Set([
  "System.Image.Dimensions", "System.Image.HorizontalSize", "System.Image.VerticalSize", "System.Video.FrameWidth", "System.Video.FrameHeight",
]);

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
      (pixels && mediaDimensions.has(name)) || (duration !== null && name === "System.Media.Duration") ||
      (bits != null && name === "System.Image.BitDepth")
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
