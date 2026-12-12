import { convertFileSrc } from "@tauri-apps/api/core";
import { useId, useState } from "preact/hooks";
import type { PathKey, Place, Row } from "../api";
import { OS } from "../os";
import { THIS_PC } from "../store";

/** Code points shared by Segoe Fluent Icons and Segoe MDL2 Assets. */
const GLYPHS = {
  back: 0xe72b, forward: 0xe72a, up: 0xe74a, refresh: 0xe72c, settings: 0xe713, add: 0xe710, close: 0xe711,
  cut: 0xe8c6, copy: 0xe8c8, paste: 0xe77f, rename: 0xe8ac, trash: 0xe74d, sort: 0xe8cb, details: 0xe8fd,
  huge: 0xe91b, large: 0xe739, medium: 0xf0e2, small: 0xe80a, list: 0xea37, tiles: 0xeca5, content: 0xe8a1,
  compact: 0xe700, sidebar: 0xe90c, checkboxes: 0xe762, extensions: 0xe7c3, hidden: 0xe7b3, path: 0xe71b,
  pin: 0xe718, unpin: 0xe77a, pinned: 0xe840, pinnedFill: 0xe842, right: 0xe76c, down: 0xe70d, ascending: 0xe70e,
  search: 0xe721, smart: 0xe82f, stop: 0xe71a, chat: 0xe8bd, newWindow: 0xe78b, left: 0xe76b, location: 0xe8da,
  wrench: 0xe90f, undo: 0xe7a7, redo: 0xe7a6, more: 0xe712, monitor: 0xe7f4, check: 0xe73e, open: 0xe838, launch: 0xe7ac, newTab: 0xe8a7, pie: 0xeb05, diagnose: 0xe9d9, warning: 0xe7ba,
  palette: 0xe756, preview: 0xe8ff, wrap: 0xe8e4, terminal: 0xe756, textFile: 0xe8a5, fullscreen: 0xe740,
  selectNone: 0xe8e6, archive: 0xe7b8, splitView: 0xe89a, tag: 0xe8ec, compare: 0xe8ab,
  edit: 0xe70f, pen: 0xe76d, highlighter: 0xe7e6, rectangle: 0xe739, arrow: 0xe72a, text: 0xe8d2, crop: 0xe7a8,
  rotate: 0xe7ad, save: 0xe74e, saveCopy: 0xea35,
  info: 0xe946, help: 0xe897, link: 0xe71b, invert: 0xe8b3, network: 0xe8ce, disconnect: 0xe8cd, openWith: 0xe7ac, shield: 0xea18,
  picture: 0xe8b9, eject: 0xe88e, cloud: 0xe753, onDevice: 0xe930, keepOnDevice: 0xec61, group: 0xf168, folder: 0xe8b7, history: 0xe81c, fit: 0xe9a6, memo: 0xe70b,
  minimize: 0xe921, maximize: 0xe922, restore: 0xe923, chromeClose: 0xe8bb, share: 0xe72d, actions: 0xe945,
} as const;

export type GlyphName = keyof typeof GLYPHS;

/** Paths of the glyphs where Segoe Fluent Icons is missing; null on Windows. */
let paths: Record<GlyphName, string> | null = null;

/** Before the first render: outside Windows, loads the glyphs drawn as paths.
 * A Windows build leaves them out altogether. */
export async function loadGlyphs() {
  // The literal check lets a Windows build drop the paths.
  if (__PLATFORM__ === "windows" || OS === "windows") return;
  paths = (await import("./glyphPaths")).GLYPH_PATHS;
  document.documentElement.dataset.glyphs = "paths";
}

export function Glyph({ name }: { name: GlyphName }) {
  if (paths) {
    return (
      <span class="glyph drawn" aria-hidden="true">
        <svg viewBox="0 0 20 20"><path d={paths[name]} /></svg>
      </span>
    );
  }
  return <span class="glyph" aria-hidden="true">{String.fromCharCode(GLYPHS[name])}</span>;
}

/** Marks an element as a folder that files can be dropped on. */
export const dropOn = (path: PathKey, name: string) =>
  path === THIS_PC ? {} : { "data-drop": path, "data-drop-name": name };

export type Icon = {
  kind: "folder" | "file" | "path" | "pc" | "app";
  value?: string;
  folder?: boolean;
  link?: boolean;
  /** A real file, which Explorer may mark, as DRM products do. */
  overlay?: PathKey;
};

const base = convertFileSrc("", "icon");
/** The webview keeps icons of types for a day, so this changes when they do. */
const REVISION = "3";
const source = (kind: Icon["kind"] | "overlay", value: string, size: number) =>
  `${base}?${new URLSearchParams({ kind, value, size: String(size), rev: REVISION })}`;

const kept: HTMLImageElement[] = [];

/** Read and decoded ahead, so that where it is shown later it appears at once. */
export function preloadIcon(icon: Icon, size: number) {
  const image = new Image();
  image.src = source(icon.kind, icon.value ?? "", Math.round(size * devicePixelRatio));
  kept.push(image);
  image.decode().catch(() => {});
}

/** The icon Windows itself uses, at the exact pixel size of this screen. */
export function FileIcon({ icon, size = 16, loading }: { icon: Icon; size?: number; loading?: "eager" | "lazy" }) {
  const [broken, setBroken] = useState("");
  const px = Math.round(size * devicePixelRatio);
  const own = source(icon.kind, icon.value ?? "", px);
  const generic = source(icon.folder || icon.kind === "folder" ? "folder" : "file", "", px);
  const src = own === broken ? generic : own;
  // A desktop whose theme has no icon the system can read, as on Linux.
  const none = broken === generic;
  return (
    <span class={icon.link ? "file-icon link" : "file-icon"} style={{ width: `${size}px`, height: `${size}px`, fontSize: `${size}px` }}>
      {none ? (
        icon.folder || icon.kind === "folder" ? <FolderArt /> : <Glyph name="textFile" />
      ) : (
        <img src={src} alt="" loading={loading} draggable={false} onError={() => setBroken(src)} />
      )}
      {icon.overlay && <Overlay path={icon.overlay} size={px} />}
    </span>
  );
}

/** A folder in colour, where the system has no icon for one. */
function FolderArt() {
  return (
    <svg class="folder-art" viewBox="0 0 20 20" aria-hidden="true">
      <path class="back" d="M2 5a1.5 1.5 0 0 1 1.5-1.5h3.59c.4 0 .78.16 1.06.44L9.4 5.2h7.1A1.5 1.5 0 0 1 18 6.7V15a1.5 1.5 0 0 1-1.5 1.5h-13A1.5 1.5 0 0 1 2 15z" />
      <path class="front" d="M2 8.3a1.5 1.5 0 0 1 1.5-1.5h13A1.5 1.5 0 0 1 18 8.3V15a1.5 1.5 0 0 1-1.5 1.5h-13A1.5 1.5 0 0 1 2 15z" />
      <path class="shine" d="M3.5 7.8h13" />
    </svg>
  );
}

/** A group of favorites: a folder in front of another, in the folders' colours. */
export function GroupArt() {
  const gap = useId();
  const front = "M1.5 7.5A1.5 1.5 0 0 1 3 6h3.09c.4 0 .78.16 1.06.44L8.4 7.7h5.1A1.5 1.5 0 0 1 15 9.2v6.3a1.5 1.5 0 0 1-1.5 1.5H3a1.5 1.5 0 0 1-1.5-1.5z";
  return (
    <span class="file-icon" style={{ width: "16px", height: "16px" }}>
      <svg class="group-art" viewBox="0 0 20 20" aria-hidden="true">
        <mask id={gap}>
          <rect width="20" height="20" fill="#fff" />
          <path d={front} fill="#000" stroke="#000" stroke-width="2.4" stroke-linejoin="round" />
        </mask>
        <path class="rear" mask={`url(#${gap})`} d="M5 3.5A1.5 1.5 0 0 1 6.5 2h2.6c.4 0 .78.16 1.06.44L11.4 3.7h5.6A1.5 1.5 0 0 1 18.5 5.2v7.3a1.5 1.5 0 0 1-1.5 1.5H5z" />
        <path class="back" d={front} />
        <path class="front" d="M1.5 10.3A1.5 1.5 0 0 1 3 8.8h10.5a1.5 1.5 0 0 1 1.5 1.5v5.2a1.5 1.5 0 0 1-1.5 1.5H3a1.5 1.5 0 0 1-1.5-1.5z" />
        <path class="shine" d="M3 9.3h10.5" />
      </svg>
    </span>
  );
}

/** This PC as Explorer's address shows it: a thin monitor on a stand. Drawn
 * on every system, since the icon fonts' monitors are heavier. */
export function PcArt() {
  return (
    <svg class="line-art" viewBox="0 0 16 16" aria-hidden="true">
      <rect x="1.5" y="2.5" width="13" height="9" rx="1.5" />
      <path d="M8 11.5v2.5M5.25 14h5.5" />
    </svg>
  );
}

/** Every drive: two drives, one on the other. */
export function DrivesArt() {
  return (
    <svg class="line-art" viewBox="0 0 16 16" aria-hidden="true">
      <rect x="2.5" y="2.5" width="11" height="4.5" rx="1.25" />
      <rect x="2.5" y="9" width="11" height="4.5" rx="1.25" />
      <circle class="dot" cx="11" cy="4.75" r="0.8" />
      <circle class="dot" cx="11" cy="11.25" r="0.8" />
    </svg>
  );
}

/** The shell's mark over a file's icon, if it has one. */
export function Overlay({ path, size }: { path: PathKey; size: number }) {
  const src = source("overlay", path, size);
  const [missing, setMissing] = useState("");
  if (missing === src) return null;
  return <img class="overlay" src={src} alt="" loading="lazy" draggable={false} onError={() => setMissing(src)} />;
}

const pathIcon = (path: PathKey): Icon => ({ kind: "path", value: path, folder: true });

export function rowIcon(row: Pick<Row, "kind" | "folder" | "ext" | "ownIcon" | "path">): Icon {
  if (row.ownIcon) return { ...pathIcon(row.path), folder: row.folder };
  return row.folder
    ? { kind: "folder", link: row.kind === "link" }
    : { kind: "file", value: row.ext, link: row.kind === "link", overlay: row.kind === "file" ? row.path : undefined };
}

export function placeIcon({ path, known, parent, ownIcon }: Pick<Place, "path" | "known" | "parent" | "ownIcon">): Icon {
  if (path === THIS_PC) return { kind: "pc", folder: true };
  // Only special folders, drives and local folders with an icon of their own:
  // asking the shell about any other place could wait for a network that is not there.
  return known || parent === null || ownIcon ? pathIcon(path) : { kind: "folder" };
}
