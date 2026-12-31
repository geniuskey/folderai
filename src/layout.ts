import { signal } from "@preact/signals";
import type { GroupBy, SortBy } from "./api";

/** In Explorer's order, which its shortcuts and Ctrl with the wheel follow. */
export const VIEWS = ["huge", "large", "medium", "small", "list", "details", "tiles", "content"] as const;
export type View = (typeof VIEWS)[number];
export const SMALL_ICON_SIZE = 16;
/** The default size of each icon view that Ctrl with the wheel can resize. */
const ICON_VIEWS: Partial<Record<View, number>> = { small: SMALL_ICON_SIZE, medium: 48, large: 96, huge: 256 };
/** What Ctrl with the wheel goes through in those views, smallest first, before it moves to another view. */
const ICON_SIZES: readonly number[] = [SMALL_ICON_SIZE, 20, 24, 28, 32, 48, 56, 64, 72, 80, 96, 112, 128, 160, 192, 224, 256];

/** The size it was given, if the view shows icons and that is one it can be given. */
export const iconSizeIn = (view: View, size: unknown): number | null =>
  typeof size === "number" && ICON_SIZES.includes(size) && viewOfSize(size) === view && size !== ICON_VIEWS[view] ? size : null;

/** The view a size of icons belongs to, as in Explorer's menu. */
const viewOfSize = (size: number): View => (size >= 256 ? "huge" : size >= 96 ? "large" : size >= 48 ? "medium" : "small");

/**
 * Where Ctrl with the wheel goes from a view, one notch toward smaller items if
 * `step` is positive. The icons first grow or shrink a little at a time.
 */
export function stepFrom(view: View, size: number | null, step: number): { view: View; size: number | null } | null {
  const base = ICON_VIEWS[view];
  if (base !== undefined) {
    const to = ICON_SIZES[ICON_SIZES.indexOf(iconSizeIn(view, size) ?? base) - Math.sign(step)];
    if (to !== undefined) return { view: viewOfSize(to), size: iconSizeIn(viewOfSize(to), to) };
  }
  const next = VIEWS[VIEWS.indexOf(view) + Math.sign(step)];
  return next ? { view: next, size: null } : null;
}
export type ChartView = "sunburst" | "treemap";
export const COLUMNS = ["name", "location", "modified", "type", "size", "created", "tags", "status", "git"] as const;
export type Column = (typeof COLUMNS)[number];
export const GROUPS: readonly GroupBy[] = ["name", "modified", "created", "type", "size"];
export const TOOL_GROUPS = {
  toolbarNavigation: ["back", "forward", "up", "refresh"],
  toolbarEditing: ["cut", "copy", "paste", "rename", "trash"],
  toolbarComparison: ["compare-folders", "compare-contents"],
  toolbarView: ["sort", "view"],
  toolbarPanes: ["analyze", "toggle-preview", "toggle-explorer", "toggle-assistant"],
} as const;
export type ToolGroup = keyof typeof TOOL_GROUPS;
export type Tool = (typeof TOOL_GROUPS)[ToolGroup][number] | "new-folder" | "more" | "palette" | "settings";
export const TOOL_GROUP_NAMES = Object.keys(TOOL_GROUPS) as ToolGroup[];
/** `aside` is shared by the analysis, the preview or details pane, the folder pane and the assistant, which take turns. */
/** `share` and `trend` are the analysis's own columns. */
export const COLUMN_WIDTHS = [...COLUMNS, "share", "trend"] as const;
/** What an analysis shows after the names, which always come first. */
export const ANALYSIS_COLUMNS = ["share", "size", "trend", "modified"] as const;
export type AnalysisColumn = (typeof ANALYSIS_COLUMNS)[number];

/** Keep the user's column order from before the optional date column was added. */
export function analysisColumnsFrom(order: unknown): readonly AnalysisColumn[] {
  if (!Array.isArray(order) || new Set(order).size !== order.length || order.some((c) => !ANALYSIS_COLUMNS.includes(c))) {
    return ANALYSIS_COLUMNS;
  }
  if (order.length === ANALYSIS_COLUMNS.length) return order;
  if (order.length === ANALYSIS_COLUMNS.length - 1 && !order.includes("modified")) return [...order, "modified"];
  return ANALYSIS_COLUMNS;
}

export type ColumnWidths = Record<(typeof COLUMN_WIDTHS)[number], number>;
export type Widths = ColumnWidths & Record<"side" | "files" | "aside", number>;
export type Layout = Widths & {
  /** The columns of the other pane of a split view, which are sized apart from those of the first. */
  splitColumns: ColumnWidths;
  /** From left to right. The location is only shown in search results. */
  columns: readonly Column[];
  /** From left to right, after the names. */
  analysisColumns: readonly AnalysisColumn[];
  /** For folders that have not been given their own. */
  view: View; sort: SortBy; desc: boolean; group: GroupBy | null;
  /** Of the icons, when Ctrl with the wheel has made them other than the view's own. */
  iconSize: number | null;
  /** Columns that Explorer leaves out until they are asked for. Name and location are always there. */
  hiddenColumns: readonly Column[];
  chart: ChartView; compact: boolean; sidebar: boolean; checkboxes: boolean; extensions: boolean;
  showRecentShortcut: boolean;
  showAppFavoritesShortcut: boolean;
  /** This PC and its drives, and the tags, in the navigation pane. */
  showThisPc: boolean;
  /** Shared folders and WebDAV sites, on Windows. */
  showNetwork: boolean;
  showTags: boolean;
  /** Shows the tags column in the details view. */
  tagColumn: boolean;
  /** Shows how folders changed lately beside an analysis, where there are daily records. */
  trendColumn: boolean;
  /** Independent of the modified column in the ordinary details view. */
  analysisModified: boolean;
  assistant: boolean;
  /** The preview pane, and whether its text wraps. The details pane takes its place. */
  previewPane: boolean;
  detailsPane: boolean;
  /** The other tab of the split, in the place of those panes instead of beside the first. */
  explorerPane: boolean;
  wrap: boolean;
  /** Whether the preview's metadata is open, for every file after it. */
  metadata: boolean;
  /** The text editor: spaces, tabs and line ends drawn as symbols, the map of the whole text beside it, */
  editorSymbols: boolean;
  editorMap: boolean;
  /** its line numbers and indent guides, */
  editorLineNumbers: boolean;
  editorGuides: boolean;
  /** its font size, and whether it takes the file list's place as well while a file is edited. */
  editorFont: number;
  editorWide: boolean;
  /** Toolbar groups that are left out. Keys and menus still do what they do. */
  hiddenToolGroups: readonly ToolGroup[];
  /** The commands on a line of their own under the address, as in Explorer. */
  twoLineToolbar: boolean;
};

const KEY = "layout";
export const DEFAULTS: Layout = {
  side: 250, files: 540, aside: 380, name: 420, location: 300, modified: 160, type: 170, size: 120, created: 160, tags: 160, status: 150, git: 80, share: 110, trend: 148, columns: COLUMNS, analysisColumns: ANALYSIS_COLUMNS, view: "details", sort: "name", desc: false, group: null,
  iconSize: null, hiddenColumns: ["created", "status", "git"], analysisModified: false, chart: "sunburst",
  compact: false, sidebar: true, checkboxes: false, extensions: true, assistant: false, previewPane: false, detailsPane: false, explorerPane: false, wrap: false, metadata: false, editorSymbols: false, editorMap: false, editorLineNumbers: true, editorGuides: true, editorFont: 13, editorWide: false, tagColumn: false, trendColumn: true,
  showRecentShortcut: true, showAppFavoritesShortcut: true, showThisPc: true, showNetwork: true, showTags: true,
  hiddenToolGroups: [], twoLineToolbar: true,
  splitColumns: { name: 420, location: 300, modified: 160, type: 170, size: 120, created: 160, tags: 160, status: 150, git: 80, share: 110, trend: 148 },
};

const columnWidths = (from: Record<string, unknown>, base: ColumnWidths): ColumnWidths =>
  Object.fromEntries(COLUMN_WIDTHS.map((c) => [c, typeof from[c] === "number" ? from[c] : base[c]])) as ColumnWidths;

/** The widths of the columns in the first pane, or in the other pane of a split view. */
export const widthsOf = (other: boolean): ColumnWidths => (other ? layout.value.splitColumns : layout.value);

export function setWidths(other: boolean, change: Partial<ColumnWidths>) {
  setLayout(other ? { splitColumns: { ...layout.peek().splitColumns, ...change } } : change);
}

/** The text editor's font sizes, in pixels. */
export const EDITOR_FONT = { min: 8, max: 40 } as const;
export const editorFont = (size: unknown) =>
  typeof size === "number" && Number.isFinite(size)
    ? Math.min(EDITOR_FONT.max, Math.max(EDITOR_FONT.min, Math.round(size))) : DEFAULTS.editorFont;

function restore(): Layout {
  try {
    const stored = JSON.parse(localStorage.getItem(KEY) ?? "{}");
    const saved = { ...DEFAULTS, ...stored };
    const { columns } = saved;
    const known = Array.isArray(columns) && columns.every((c) => (COLUMNS as readonly string[]).includes(c));
    // Columns added since then go last, and start hidden if they are hidden by default.
    const added = known ? COLUMNS.filter((c) => !columns.includes(c)) : [];
    saved.columns = known ? [...columns, ...added] : COLUMNS;
    saved.analysisColumns = analysisColumnsFrom(saved.analysisColumns);
    saved.analysisModified = stored.analysisModified === true;
    const { hiddenColumns } = saved;
    saved.hiddenColumns = Array.isArray(hiddenColumns)
      ? [
        ...hiddenColumns.filter((c) => (COLUMNS as readonly string[]).includes(c) && c !== "name"),
        ...added.filter((c) => DEFAULTS.hiddenColumns.includes(c)),
      ]
      : DEFAULTS.hiddenColumns;
    if (saved.previewPane && saved.detailsPane) saved.detailsPane = false;
    // The preview or details pane and the assistant take turns, as the analysis does with them.
    if ((saved.previewPane || saved.detailsPane) && saved.assistant) saved.assistant = false;
    if (saved.previewPane || saved.detailsPane || saved.assistant) saved.explorerPane = false;
    if (!(GROUPS as readonly unknown[]).includes(saved.group)) saved.group = null;
    saved.iconSize = iconSizeIn(saved.view, saved.iconSize);
    saved.editorFont = editorFont(saved.editorFont);
    // The other pane starts as the first one was, before it had widths of its own.
    const first = columnWidths(saved, DEFAULTS);
    const split = stored.splitColumns;
    saved.splitColumns = columnWidths(typeof split === "object" && split ? split : first, first);
    // Version 0.3 kept a width for each of them, of which the assistant's was the one most often set.
    if (typeof saved.aside !== "number") saved.aside = typeof saved.chat === "number" ? saved.chat : DEFAULTS.aside;
    delete saved.chat;
    delete saved.preview;
    const { hiddenToolGroups, hiddenTools } = stored;
    if (Array.isArray(hiddenToolGroups)) {
      saved.hiddenToolGroups = TOOL_GROUP_NAMES.filter((group) => hiddenToolGroups.includes(group));
    } else if (Array.isArray(hiddenTools)) {
      // Keep a set visible if any of its buttons were visible in the old layout.
      saved.hiddenToolGroups = TOOL_GROUP_NAMES.filter((group) => TOOL_GROUPS[group].every((tool) => hiddenTools.includes(tool)));
    } else {
      saved.hiddenToolGroups = DEFAULTS.hiddenToolGroups;
    }
    delete saved.hiddenTools;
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
export function moveColumn<C extends string>(columns: readonly C[], moved: C, before: C | null, last: C): C[] {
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

/**
 * Moves the line after column `line` by `by` pixels, keeping the columns'
 * total. The column on the side it moves toward gives way first, then the
 * next one, each down to its least.
 */
export function moveLine(widths: readonly number[], least: readonly number[], line: number, by: number): number[] {
  const out = [...widths];
  const [give, take] = by > 0 ? [line + 1, line] : [line, line + 1];
  const step = by > 0 ? 1 : -1;
  let left = Math.abs(by);
  for (let i = give; i >= 0 && i < out.length && left > 0; i += step) {
    const spare = Math.min(left, Math.max(0, out[i] - least[i]));
    out[i] -= spare;
    out[take] += spare;
    left -= spare;
  }
  return out;
}
