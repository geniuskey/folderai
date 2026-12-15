import { convertFileSrc } from "@tauri-apps/api/core";
import type { ImageInfo, PathKey, PreviewKind, PreviewSettings } from "./api";

/** As much of a file as is shown as text, as in the core. */
export const TEXT_LIMIT = 512 * 1024;

/** In the order the settings offer them. */
export const KINDS: readonly PreviewKind[] = ["text", "markdown", "json", "sqlite", "font", "hex", "email", "html", "image", "pdf", "video", "audio", "thumbnail", "none"];

const BUILT_IN: Record<Exclude<PreviewKind, "none">, string> = {
  text:
    "txt text rst log ini cfg conf config properties env jsonc json5 xml yaml yml toml csv tsv " +
    "css scss sass less js mjs cjs ts mts cts jsx tsx vue svelte py pyw rb php pl lua r go rs java kt " +
    "kts scala swift c h cc cpp cxx hpp hh cs fs vb vbs sql sh bash zsh fish ps1 psm1 psd1 bat cmd reg inf gitignore " +
    "gitattributes editorconfig mk cmake gradle srt vtt sub nfo diff patch tex bib",
  markdown: "md markdown mdown mkd",
  json: "json",
  sqlite: "sqlite sqlite3 db db3",
  font: "ttf otf woff woff2",
  hex: "bin dat hex",
  email: "eml",
  html: "html htm xhtml",
  image: "png jpg jpeg jfif pjpeg pjp gif webp bmp dib ico svg avif",
  pdf: "pdf",
  video: "mp4 m4v webm ogv mov",
  audio: "mp3 wav ogg oga opus m4a aac flac weba",
  // Windows makes these with the apps that open them, if they are installed.
  thumbnail: "doc docx docm dot dotx xls xlsx xlsm ppt pptx pptm pps ppsx hwp hwpx odt ods odp rtf xps oxps psd ai " +
    "heic heif tif tiff raw cr2 cr3 nef arw dng orf rw2 jxr wdp wmv avi mkv flv 3gp mpg mpeg m2ts",
};

/** How each extension is previewed unless the settings say otherwise. */
export const DEFAULT_TYPES: Readonly<Record<string, PreviewKind>> = Object.fromEntries(
  Object.entries(BUILT_IN).flatMap(([kind, exts]) => exts.split(" ").map((ext) => [ext, kind as PreviewKind])),
);

/** The extensions that each kind has by default. */
export function defaultsByKind(): [PreviewKind, string[]][] {
  return Object.entries(BUILT_IN).map(([kind, exts]) => [kind as PreviewKind, exts.split(" ")]);
}

/** `auto` reads the file, and shows it as text if it looks like text. */
export type Resolved = PreviewKind | "auto";

export function previewKind(ext: string, s: PreviewSettings | undefined): Resolved {
  const set = s?.types[ext] ?? DEFAULT_TYPES[ext];
  if (set) return set;
  return s?.sniffText === false ? "none" : "auto";
}

/** Archives that can be looked into and extracted from. */
export const ARCHIVES: ReadonlySet<string> = new Set(["zip", "7z", "rar"]);
/** Archives list their entries, unless the settings show them some other way. */
export const isArchive = (ext: string, s: PreviewSettings | undefined) => ARCHIVES.has(ext) && !s?.types[ext];

/** Extensions as the user types them: ".ini, cfg  .CONF" is ini, cfg and conf. */
export function parseExtensions(text: string): string[] {
  const all = text.split(/[\s,;]+/).map((e) => e.replace(/^\*?\.+/, "").toLowerCase());
  return [...new Set(all.filter((e) => e && e.length <= 32 && !/[\\/:*?"<>|.\s]/.test(e)))];
}

/**
 * Sets or clears what an extension is shown as. Its default needs no entry,
 * unless it is `kept` because the user has listed it on purpose.
 */
export function withType(s: PreviewSettings, ext: string, kind: PreviewKind | null, kept = false): PreviewSettings {
  const { [ext]: _, ...types } = s.types;
  const same = DEFAULT_TYPES[ext] === kind && !kept;
  return { ...s, types: kind === null || same ? types : { ...types, [ext]: kind } };
}

/** The file's bytes as an image, PDF or media, or Windows' thumbnail of it. */
export function previewSource(kind: "image" | "pdf" | "video" | "audio" | "thumbnail", path: PathKey, version: string, size = 0) {
  const args: Record<string, string> = { kind, path, v: version };
  if (size) args.size = String(size);
  return `${convertFileSrc("", "preview")}?${new URLSearchParams(args)}`;
}

/**
 * An HTML file as a page, at a URL beside the files it links to, so that its
 * styles and pictures load. The core serves it without scripts.
 */
export function pageSource(path: PathKey, name: string, version: string) {
  const hex = [...new TextEncoder().encode(path)].map((b) => b.toString(16).padStart(2, "0")).join("");
  return `${convertFileSrc("", "preview")}page/${hex}/${encodeURIComponent(name)}?v=${encodeURIComponent(version)}`;
}

/**
 * As an image viewer puts it: `1024x572 24b webp`. Without a header the core
 * could read, the size the webview drew it at, and the extension.
 */
export function imageLabel(info: ImageInfo | null, drawn: [number, number] | null, ext: string): string {
  if (info) return [`${info.width}x${info.height}`, info.bits && `${info.bits}b`, info.format].filter(Boolean).join(" ");
  return drawn && drawn[0] > 0 ? `${drawn[0]}x${drawn[1]} ${ext}` : ext;
}
