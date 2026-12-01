import { convertFileSrc } from "@tauri-apps/api/core";
import { useState } from "preact/hooks";
import type { Kind, PathKey, Place, Row } from "../api";
import { THIS_PC } from "../store";

/** Code points shared by Segoe Fluent Icons and Segoe MDL2 Assets. */
const GLYPHS = {
  back: 0xe72b, forward: 0xe72a, up: 0xe74a, refresh: 0xe72c, settings: 0xe713, add: 0xe710, close: 0xe711,
  cut: 0xe8c6, copy: 0xe8c8, paste: 0xe77f, rename: 0xe8ac, trash: 0xe74d, sort: 0xe8cb, details: 0xe8fd,
  icons: 0xe739, pin: 0xe718, unpin: 0xe77a, pinned: 0xe840, right: 0xe76c, down: 0xe70d, ascending: 0xe70e,
  more: 0xe712, monitor: 0xe7f4, check: 0xe73e, open: 0xe838, newTab: 0xe8a7, pie: 0xeb05, warning: 0xe7ba,
  minimize: 0xe921, maximize: 0xe922, restore: 0xe923, chromeClose: 0xe8bb,
} as const;

export type GlyphName = keyof typeof GLYPHS;

export function Glyph({ name }: { name: GlyphName }) {
  return <span class="glyph" aria-hidden="true">{String.fromCharCode(GLYPHS[name])}</span>;
}

/** Marks an element as a folder that files can be dropped on. */
export const dropOn = (path: PathKey, name: string) =>
  path === THIS_PC ? {} : { "data-drop": path, "data-drop-name": name };

export type Icon = { kind: "folder" | "file" | "path" | "pc"; value?: string; folder?: boolean; link?: boolean };

const base = convertFileSrc("", "icon");
const source = (kind: Icon["kind"], value: string, size: number) =>
  `${base}?${new URLSearchParams({ kind, value, size: String(size) })}`;

/** The icon Windows itself uses, at the exact pixel size of this screen. */
export function FileIcon({ icon, size = 16 }: { icon: Icon; size?: number }) {
  const [broken, setBroken] = useState("");
  const px = Math.round(size * devicePixelRatio);
  const own = source(icon.kind, icon.value ?? "", px);
  const src = own === broken ? source(icon.folder ? "folder" : "file", "", px) : own;
  return (
    <span class={icon.link ? "file-icon link" : "file-icon"} style={{ width: `${size}px`, height: `${size}px` }}>
      <img src={src} alt="" draggable={false} onError={() => src === own && setBroken(own)} />
    </span>
  );
}

const pathIcon = (path: PathKey): Icon => ({ kind: "path", value: path, folder: true });

export function rowIcon(row: Pick<Row, "kind" | "folder" | "ext" | "ownIcon" | "path">): Icon {
  if (row.ownIcon) return { ...pathIcon(row.path), folder: row.folder };
  return row.folder
    ? { kind: "folder", link: row.kind === "link" }
    : { kind: "file", value: row.ext, link: row.kind === "link" };
}

export function nameIcon(kind: Kind, name: string): Icon {
  const dot = name.lastIndexOf(".");
  if (kind === "dir") return { kind: "folder" };
  return { kind: "file", value: dot > 0 ? name.slice(dot + 1).toLowerCase() : "", link: kind === "link" };
}

export function placeIcon({ path, known, parent }: Pick<Place, "path" | "known" | "parent">): Icon {
  if (path === THIS_PC) return { kind: "pc", folder: true };
  // Only special folders and drives: asking the shell about any other place
  // could wait for a network that is not there.
  return known || parent === null ? pathIcon(path) : { kind: "folder" };
}
