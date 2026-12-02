import type { ArchiveEntry } from "./api";

/** Positions in a list, as the file list selects them. */
export type Selection = { selected: ReadonlySet<number>; anchor: number; cursor: number };
export const NOTHING: Selection = { selected: new Set(), anchor: -1, cursor: -1 };

const span = (a: number, b: number) =>
  Array.from({ length: Math.abs(b - a) + 1 }, (_, i) => Math.min(a, b) + i);

/** A click, a Ctrl+click or a Shift+click. */
export function choose(s: Selection, index: number, how: "one" | "toggle" | "range"): Selection {
  if (how === "one") return { selected: new Set([index]), anchor: index, cursor: index };
  if (how === "toggle") {
    const selected = new Set(s.selected);
    if (!selected.delete(index)) selected.add(index);
    return { selected, anchor: index, cursor: index };
  }
  const anchor = s.anchor < 0 ? index : s.anchor;
  return { selected: new Set(span(anchor, index)), anchor, cursor: index };
}

/** An arrow key, Home or End. With Shift, the selection grows from the anchor. */
export function moveTo(s: Selection, to: number, total: number, extend: boolean): Selection {
  if (total === 0) return NOTHING;
  const index = Math.max(0, Math.min(total - 1, to));
  return extend ? choose(s, index, "range") : choose(s, index, "one");
}

export const everything = (total: number): Selection =>
  total ? { selected: new Set(span(0, total - 1)), anchor: 0, cursor: 0 } : NOTHING;

/** Rows from `start` up to `end` are on screen, give or take a few. */
export function onScreen(scroll: number, height: number, line: number, total: number, extra = 8) {
  const start = Math.max(0, Math.floor(scroll / line) - extra);
  const end = Math.min(total, Math.ceil((scroll + height) / line) + extra);
  return { start, end: Math.max(start, end) };
}

// ---- Archives

export type Node = Omit<ArchiveEntry, "path"> & {
  /** What is extracted for it. Entries with unsafe names have none. */
  path: string | null;
  /** Unique, for keys and selection. */
  key: string;
  name: string;
  files: number;
  children: Node[];
};

const leaf = (key: string, path: string | null, name: string, dir: boolean): Node =>
  ({ key, path, name, dir, size: 0, packed: 0, modified: null, encrypted: false, problem: null, files: 0, children: [] });

const order = (a: Node, b: Node) =>
  Number(b.dir) - Number(a.dir) || a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: "base" });

/** Folders from the entries' paths, whether or not the archive has entries for them. */
export function buildTree(entries: readonly ArchiveEntry[]): Node[] {
  const root = leaf("", "", "", true);
  const folders = new Map<string, Node>([["", root]]);
  const folder = (path: string): Node => {
    let node = folders.get(path);
    if (node) return node;
    const cut = path.lastIndexOf("/");
    node = leaf(path, path, path.slice(cut + 1), true);
    folder(cut < 0 ? "" : path.slice(0, cut)).children.push(node);
    folders.set(path, node);
    return node;
  };
  entries.forEach((e, i) => {
    if (e.problem === "name") {
      root.children.push({ ...leaf(`\0${i}`, null, e.path, e.dir), ...e, path: null, files: e.dir ? 0 : 1 });
      return;
    }
    if (e.dir) {
      const node = folder(e.path);
      Object.assign(node, { modified: e.modified, encrypted: e.encrypted, problem: e.problem });
      return;
    }
    const cut = e.path.lastIndexOf("/");
    const node: Node = { ...leaf(e.path, e.path, e.path.slice(cut + 1), false), ...e, files: 1 };
    const parent = folder(cut < 0 ? "" : e.path.slice(0, cut));
    // A later entry of the same name is what extracting it gives.
    const same = parent.children.findIndex((c) => c.key === node.key);
    if (same < 0) parent.children.push(node);
    else parent.children[same] = node;
  });
  const total = (node: Node) => {
    if (!node.dir) return;
    node.children.sort(order);
    for (const child of node.children) total(child);
    node.size = node.children.reduce((sum, c) => sum + c.size, 0);
    node.packed = node.children.reduce((sum, c) => sum + c.packed, 0);
    node.files = node.children.reduce((sum, c) => sum + c.files, 0);
  };
  total(root);
  return root.children;
}

export type Line = { node: Node; depth: number };

/** The nodes in the order they are shown, inside the open folders only. */
export function visibleLines(roots: readonly Node[], open: ReadonlySet<string>): Line[] {
  const lines: Line[] = [];
  const walk = (nodes: readonly Node[], depth: number) => {
    for (const node of nodes) {
      lines.push({ node, depth });
      if (node.dir && open.has(node.key)) walk(node.children, depth + 1);
    }
  };
  walk(roots, 0);
  return lines;
}

/** Leaves out those inside a folder that is also picked, which brings them along. */
export function topmost(paths: readonly string[]): string[] {
  const all = new Set(paths);
  const inside = (path: string) => {
    for (let cut = path.lastIndexOf("/"); cut > 0; cut = path.lastIndexOf("/", cut - 1)) {
      if (all.has(path.slice(0, cut))) return true;
    }
    return false;
  };
  return [...all].filter((path) => !inside(path));
}

/** The extension that picks a file's icon. */
export function extOf(name: string): string {
  const dot = name.lastIndexOf(".");
  return dot > 0 ? name.slice(dot + 1).toLowerCase() : "";
}
