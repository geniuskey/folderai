import { signal } from "@preact/signals";
import type { GroupBy, SortBy } from "./api";

/** In Explorer's order, which its shortcuts and Ctrl with the wheel follow. */
export const VIEWS = ["huge", "large", "medium", "small", "list", "details", "tiles", "content"] as const;
export type View = (typeof VIEWS)[number];
/** The size of the icons in each view that shows them large, which Ctrl with the wheel then changes. */
const ICON_VIEWS: Partial<Record<View, number>> = { medium: 48, large: 96, huge: 256 };
/** What Ctrl with the wheel goes through in those views, smallest first, before it moves to another view. */
const ICON_SIZES = [48, 56, 64, 72, 80, 96, 112, 128, 160, 192, 224, 256] as const;

/** The size it was given, if the view shows icons and that is one it can be given. */
export const iconSizeIn = (view: View, size: unknown): number | null =>
  ICON_SIZES.includes(size as never) && viewOfSize(size as number) === view && size !== ICON_VIEWS[view] ? (size as number) : null;

/** The view a size of icons belongs to, as in Explorer's menu. */
const viewOfSize = (size: number): View => (size >= 256 ? "huge" : size >= 96 ? "large" : "medium");

/**
 * Where Ctrl with the wheel goes from a view, one notch toward smaller items if
 * `step` is positive. The icons first grow or shrink a little at a time.
 */
export function stepFrom(view: View, size: number | null, step: number): { view: View; size: number | null } | null {
  const base = ICON_VIEWS[view];
  if (base !== undefined) {
    const to = ICON_SIZES[ICON_SIZES.indexOf((size ?? base) as never) - Math.sign(step)];
    if (to !== undefined) return { view: viewOfSize(to), size: iconSizeIn(viewOfSize(to), to) };
  }
  const next = VIEWS[VIEWS.indexOf(view) + Math.sign(step)];
  return next ? { view: next, size: null } : null;
}
export type ChartView = "sunburst" | "treemap";
export const COLUMNS = ["name", "location", "modified", "type", "size", "created", "tags"] as const;
export type Column = (typeof COLUMNS)[number];
export const GROUPS: readonly GroupBy[] = ["name", "modified", "created", "type", "size"];
/** Buttons on the toolbar and in the address bar, in the order they appear. */
export const TOOLS = [
  "back", "forward", "up", "refresh", "new-folder", "cut", "copy", "paste", "rename", "trash", "sort", "view",
  "more", "analyze", "toggle-preview", "toggle-assistant", "palette", "settings",
] as const;
export type Tool = (typeof TOOLS)[number];
/** `aside` is shared by the analysis, the preview or details pane and the assistant, which take turns. */
export type Widths = Record<Column | "side" | "files" | "aside", number>;
export type Layout = Widths & {
  /** From left to right. The location is only shown in search results. */
  columns: readonly Column[];
  /** For folders that have not been given their own. */
  view: View; sort: SortBy; desc: boolean; group: GroupBy | null;
  /** Of the icons, when Ctrl with the wheel has made them other than the view's own. */
  iconSize: number | null;
  /** Columns that Explorer leaves out until they are asked for. Name and location are always there. */
  hiddenColumns: readonly Column[];
  chart: ChartView; compact: boolean; sidebar: boolean; checkboxes: boolean; extensions: boolean;
  /** Shows the tags column in the details view. */
  tagColumn: boolean;
  assistant: boolean;
  /** The preview pane, and whether its text wraps. The details pane takes its place. */
  previewPane: boolean;
  detailsPane: boolean;
  wrap: boolean;
  /** Toolbar buttons that are left out. Keys and menus still do what they do. */
  hiddenTools: readonly Tool[];
  /** The commands on a line of their own under the address, as in Explorer. */
  twoLineToolbar: boolean;
};

const KEY = "layout";
export const DEFAULTS: Layout = {
  side: 250, files: 540, aside: 380, name: 420, location: 300, modified: 160, type: 170, size: 120, created: 160, tags: 160, columns: COLUMNS, view: "details", sort: "name", desc: false, group: null,
  iconSize: null, hiddenColumns: ["created"], chart: "sunburst",
  compact: false, sidebar: true, checkboxes: false, extensions: true, assistant: false, previewPane: false, detailsPane: false, wrap: false, tagColumn: false,
  hiddenTools: ["cut", "copy", "paste", "rename", "trash"], twoLineToolbar: true,
};

function restore(): Layout {
  try {
    const saved = { ...DEFAULTS, ...JSON.parse(localStorage.getItem(KEY) ?? "{}") };
    const { columns } = saved;
    const known = Array.isArray(columns) && columns.every((c) => (COLUMNS as readonly string[]).includes(c));
    // Columns added since then go last.
    saved.columns = known ? [...new Set([...columns, ...COLUMNS])] : COLUMNS;
    const { hiddenColumns } = saved;
    saved.hiddenColumns = Array.isArray(hiddenColumns)
      ? hiddenColumns.filter((c) => (COLUMNS as readonly string[]).includes(c) && c !== "name")
      : DEFAULTS.hiddenColumns;
    if (saved.previewPane && saved.detailsPane) saved.detailsPane = false;
    // The preview or details pane and the assistant take turns, as the analysis does with them.
    if ((saved.previewPane || saved.detailsPane) && saved.assistant) saved.assistant = false;
    if (!(GROUPS as readonly unknown[]).includes(saved.group)) saved.group = null;
    saved.iconSize = iconSizeIn(saved.view, saved.iconSize);
    // Version 0.3 kept a width for each of them, of which the assistant's was the one most often set.
    if (typeof saved.aside !== "number") saved.aside = typeof saved.chat === "number" ? saved.chat : DEFAULTS.aside;
    delete saved.chat;
    delete saved.preview;
    const { hiddenTools } = saved;
    saved.hiddenTools = Array.isArray(hiddenTools)
      ? hiddenTools.filter((x) => (TOOLS as readonly string[]).includes(x))
      : DEFAULTS.hiddenTools;
    // Version 0.1 had only one size of icons.
    return saved.view === "icons" ? { ...saved, view: "large" } : saved;
  } catch {
    return DEFAULTS;
  }
}

export const layout = signal<Layout>(restore());

// Another window has changed it.
if (typeof window !== "undefined") {
  window.addEventListener("storage", (e) => {
    if (e.key === KEY) layout.value = restore();
  });
}

/** Puts a column before another one, or after `last`. */
export function moveColumn(columns: readonly Column[], moved: Column, before: Column | null, last: Column): Column[] {
  if (moved === (before ?? last)) return [...columns];
  const rest = columns.filter((c) => c !== moved);
  return rest.toSpliced(before ? rest.indexOf(before) : rest.indexOf(last) + 1, 0, moved);
}

export function setLayout(change: Partial<Layout>) {
  layout.value = { ...layout.peek(), ...change };
  try {
    localStorage.setItem(KEY, JSON.stringify(layout.peek()));
  } catch {
    // Sizes still apply until the app closes.
  }
}
