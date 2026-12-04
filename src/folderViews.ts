import type { GroupBy, PathKey, SortBy } from "./api";
import { GROUPS, VIEWS } from "./layout";
import type { View } from "./layout";

/** How a folder is shown. `below` also applies it to the folders inside, unless they have their own. */
export type FolderView = {
  view: View; sort: SortBy; desc: boolean; group?: GroupBy | null; below?: boolean;
  /** Of the icons, if not the view's own. See `iconSizeIn`. */
  size?: number | null;
};

const KEY = "folderViews";
const MAX = 5000;
const SORTS: readonly SortBy[] = ["name", "modified", "created", "type", "size"];

const keyOf = (path: PathKey) => path.toLowerCase().replace(/\\+$/, "");
const remembers = (path: PathKey) => /^[a-z]:|^\\\\/i.test(path);

function load(): Record<string, FolderView> {
  try {
    const saved: unknown = JSON.parse(localStorage.getItem(KEY) ?? "{}");
    return saved && typeof saved === "object" ? (saved as Record<string, FolderView>) : {};
  } catch {
    return {};
  }
}

function save(all: Record<string, FolderView>) {
  const keys = Object.keys(all);
  // The oldest go first: they were added first.
  for (const key of keys.slice(0, Math.max(0, keys.length - MAX))) delete all[key];
  try {
    localStorage.setItem(KEY, JSON.stringify(all));
  } catch {
    // It applies until the folder is left.
  }
}

const valid = (v: FolderView | undefined): v is FolderView =>
  v !== undefined && VIEWS.includes(v.view) && SORTS.includes(v.sort) && typeof v.desc === "boolean" &&
  (v.group === undefined || v.group === null || GROUPS.includes(v.group));

/** What the folder or the nearest folder above it that applies to those below has saved. */
export function viewFor(path: PathKey): FolderView | null {
  if (!remembers(path)) return null;
  const all = load();
  let key = keyOf(path);
  const own = all[key];
  if (valid(own)) return own;
  for (let at = key.lastIndexOf("\\"); at > 0; at = key.lastIndexOf("\\")) {
    key = key.slice(0, at);
    const above = all[key];
    if (valid(above) && above.below) return above;
  }
  return null;
}

export function ownView(path: PathKey): FolderView | null {
  const own = remembers(path) ? load()[keyOf(path)] : undefined;
  return valid(own) ? own : null;
}

/** `below` keeps what the folder had unless it is given. */
export function rememberView(path: PathKey, change: Omit<FolderView, "below">, below?: boolean) {
  if (!remembers(path)) return;
  const all = load();
  const key = keyOf(path);
  const kept = all[key]?.below;
  const { size, ...rest } = change;
  delete all[key];
  all[key] = { ...rest, ...(size ? { size } : {}), ...((below ?? kept) ? { below: true } : {}) };
  if (below) {
    const inside = `${key}\\`;
    for (const other of Object.keys(all)) if (other.startsWith(inside)) delete all[other];
  }
  save(all);
}

export function forgetView(path: PathKey) {
  const all = load();
  delete all[keyOf(path)];
  save(all);
}

export function forgetAllViews() {
  try {
    localStorage.removeItem(KEY);
  } catch {
    // Nothing was saved.
  }
}
