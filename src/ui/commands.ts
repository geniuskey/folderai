import { signal } from "@preact/signals";
import type { GroupBy, PathKey, SortBy } from "../api";
import { t } from "../i18n";
import type { Key } from "../i18n";
import { GROUPS, layout, setLayout, stepFrom, VIEWS } from "../layout";
import type { View } from "../layout";
import {
  active, analyzing, appliesBelow, hasAboutTerm, hasOwnOrder, applyViewToAll, clearSelection, createFolder, createNew, fail, openSettings, favorites, getTab, history,
  inFolder, invertSelection, mapDrive, newTypeName, newTypes, onAppFavorites, onDrives, placeAt, placeProperties, resetFolderView, saveSettings, selectAll, serverOf, setGroup, setTabView, settings,
  showProperties, sortBy, THIS_PC, toggleFavorite, toggleViewBelow, undo,
} from "../store";
import type { JSX } from "preact";
import type { GlyphName, Icon } from "./Icon";
import { toggleSplit } from "../split";
import { dialog, openDetails, openPreview } from "../store";
import { WINDOWS } from "../os";

export const palette = signal(false);

export function closePalette() {
  palette.value = false;
  document.getElementById("list")?.focus();
}

export function togglePalette() {
  if (palette.peek()) closePalette();
  else if (!dialog.peek()) palette.value = true;
}

/** The drive whose report is open. */
export const diagnosing = signal<PathKey | null>(null);

export function openDiagnosis(root: PathKey) {
  diagnosing.value = root;
}

export type Item = {
  label: string;
  /** Where the label comes from, for items that are also in the command palette. */
  text?: Key;
  icon?: GlyphName;
  keys?: string;
  /** Items with `sub` need none. With both, a click runs it and resting on it, or Right, opens the menu. */
  run?: () => unknown;
  disabled?: boolean;
  checked?: boolean;
  /** What happens by default, shown in bold. */
  main?: boolean;
  /** Draws a line above this item. */
  line?: boolean;
  /** A drawing of its own in place of an icon, as for workspaces. */
  art?: JSX.Element;
  /** A colored dot in place of an icon, as for tags. */
  dot?: string;
  /** Windows' own icon, in place of a glyph. */
  file?: Icon;
  /** Opens a menu of these instead of running. */
  sub?: () => Item[];
  /** Lays that menu out in this many columns, each item only its art. */
  grid?: number;
};

export function sortItems(id: number): Item[] {
  const tab = getTab(id);
  if (!tab) return [];
  const { sort, desc } = tab;
  const by = (key: SortBy): Item => ({
    label: t(key === "recent" && hasAboutTerm(tab.query) ? "relevance" : key), text: key, checked: sort === key,
    run: () => sortBy(id, key, desc),
  });
  return [
    ...(hasOwnOrder(tab.query) ? [by("recent")] : []), by("name"),
    ...(serverOf(tab) !== null ? [] : [...(tab.query ? [by("location")] : []), by("modified"), by("type"), by("size"), by("created")]),
    { label: t("ascending"), text: "ascending", checked: !desc, run: () => sortBy(id, sort, false), line: true },
    { label: t("descending"), text: "descending", checked: desc, run: () => sortBy(id, sort, true) },
  ];
}

const GROUP_LABELS: Record<GroupBy, Key> = {
  name: "name", modified: "modified", created: "created", type: "type", size: "size",
};

/** An analysis keeps its order, and This PC has no list. */
export function groupItems(id: number): Item[] {
  const tab = getTab(id);
  if (!tab) return [];
  const fixed = onDrives(tab) || analyzing(tab) || serverOf(tab) !== null;
  const by = (group: GroupBy | null): Item => ({
    label: t(group ? GROUP_LABELS[group] : "groupNone"), text: group ? GROUP_LABELS[group] : "groupNone",
    checked: tab.group === group, disabled: fixed, run: () => setGroup(id, group),
  });
  return [by(null), ...GROUPS.map(by)];
}

/** Explorer's "New" menu: folders, shortcuts, then the documents that programs have added. */
export function newItems(id: number): Item[] {
  const tab = getTab(id);
  const folder = tab !== undefined && inFolder(tab);
  return [
    { label: t("folder"), text: "folder", icon: "add", keys: "Ctrl+Shift+N", disabled: !folder, run: () => createFolder(id) },
    // Windows' wizard asks what it leads to; elsewhere a link is made from what it leads to.
    ...(WINDOWS ? [{ label: t("shortcut"), text: "shortcut" as const, icon: "link" as const, disabled: !folder, run: () => createNew(id, "lnk") }] : []),
    ...newTypes.value.map((type, i): Item => ({
      label: newTypeName(type), file: { kind: "file", value: type.ext }, disabled: !folder, line: i === 0,
      run: () => createNew(id, type.ext, type.template),
    })),
  ];
}

/** An analysis needs the columns, and This PC has no list. */
function canChangeView() {
  const tab = active();
  return tab !== undefined && !onDrives(tab) && !onAppFavorites(tab) && !analyzing(tab);
}

export function setView(view: View | undefined) {
  const tab = active();
  if (view && tab && canChangeView()) setTabView(tab.id, view);
}

/** The preview and details panes take the same place, as in Explorer. */
export function togglePreview() {
  const { previewPane, detailsPane } = layout.peek();
  if (!previewPane && !detailsPane) return openPreview();
  setLayout({ previewPane: false, detailsPane: false });
}

export function toggleDetails() {
  if (!layout.peek().detailsPane) return openDetails();
  setLayout({ detailsPane: false, previewPane: false });
}

/** Ctrl with the wheel, which grows or shrinks the icons before it moves to another view. */
export const stepView = (step: number) => {
  const tab = active();
  const to = tab && canChangeView() ? stepFrom(tab.view, tab.iconSize, step) : null;
  if (tab && to) setTabView(tab.id, to.view, to.size);
};

export function viewItems(): Item[] {
  const { compact, sidebar, checkboxes, extensions, previewPane, detailsPane, explorerPane, tagColumn } = layout.peek();
  const now = settings.peek();
  const tab = active();
  const shown = !tab || onDrives(tab) ? null : analyzing(tab) ? "details" : tab.view;
  const fixed = !canChangeView();
  const ownable = tab !== undefined && inFolder(tab) && !fixed;
  return [
    ...VIEWS.map((v, i): Item => ({
      label: t(`view_${v}`), text: `view_${v}`, icon: v, keys: `Ctrl+Shift+${i + 1}`, checked: v === shown,
      disabled: fixed && v !== shown, run: () => setView(v),
    })),
    {
      label: t("viewBelow"), text: "viewBelow", checked: ownable && appliesBelow(tab), disabled: !ownable, line: true,
      run: () => tab && toggleViewBelow(tab.id),
    },
    { label: t("viewToAll"), text: "viewToAll", disabled: !ownable, run: () => tab && applyViewToAll(tab.id) },
    { label: t("viewReset"), text: "viewReset", disabled: !ownable, run: () => tab && resetFolderView(tab.id) },
    {
      label: t("compact"), text: "compact", icon: "compact", checked: compact, line: true,
      run: () => setLayout({ compact: !compact }),
    },
    {
      label: t("navigation"), text: "navigation", icon: "sidebar", checked: sidebar, line: true,
      run: () => setLayout({ sidebar: !sidebar }),
    },
    {
      label: t("previewPane"), text: "previewPane", icon: "preview", keys: "Alt+P", checked: previewPane,
      run: togglePreview,
    },
    {
      label: t("detailsPane"), text: "detailsPane", icon: "info", keys: "Alt+Shift+P", checked: detailsPane,
      run: toggleDetails,
    },
    {
      label: t("splitView"), text: "splitView", icon: "splitView", keys: "Ctrl+\\", checked: explorerPane,
      run: toggleSplit,
    },
    {
      label: t("itemCheckboxes"), text: "itemCheckboxes", icon: "checkboxes", checked: checkboxes,
      run: () => setLayout({ checkboxes: !checkboxes }),
    },
    {
      label: t("extensions"), text: "extensions", icon: "extensions", checked: extensions,
      run: () => setLayout({ extensions: !extensions }),
    },
    {
      label: t("tagColumn"), text: "tagColumn", icon: "tag", checked: tagColumn,
      run: () => setLayout({ tagColumn: !tagColumn }),
    },
    {
      label: t("showHidden"), text: "showHidden", icon: "hidden", checked: now?.showHidden ?? false,
      run: () => now && saveSettings({ ...now, showHidden: !now.showHidden }).catch(fail),
    },
  ];
}

/** Explorer's "See more" menu, for what the toolbar has no room for. */
export function moreItems(id: number): Item[] {
  const tab = getTab(id);
  if (!tab) return [];
  const { undo: last, redo: next } = history.peek();
  const pc = onDrives(tab);
  const list = !pc && tab.total > 0;
  const starred = favorites.peek().some((f) => f.path === tab.path);
  return [
    {
      label: last ? t("undoOf", t(`change_${last}`)) : t("undo"), icon: "undo", keys: "Ctrl+Z", disabled: !last,
      run: () => undo(false),
    },
    {
      label: next ? t("redoOf", t(`change_${next}`)) : t("redo"), icon: "redo", keys: "Ctrl+Y", disabled: !next,
      run: () => undo(true),
    },
    {
      label: t(starred ? "removeFavorite" : "addFavorite"), icon: starred ? "unpin" : "pin", disabled: tab.path === THIS_PC,
      run: () => toggleFavorite(tab.path), line: true,
    },
    { label: t("selectAll"), icon: "checkboxes", keys: "Ctrl+A", disabled: !list, run: () => selectAll(id), line: true },
    { label: t("selectNone"), icon: "selectNone", disabled: tab.selected.size === 0, run: () => clearSelection(id) },
    { label: t("invertSelection"), icon: "invert", disabled: !list, run: () => invertSelection(id) },
    ...(pc && WINDOWS
      ? [
        { label: t("mapDrive"), icon: "network" as const, run: () => mapDrive(), line: true },
        { label: t("disconnectDrive"), icon: "disconnect" as const, run: () => mapDrive(true) },
      ]
      : []),
    {
      label: t("properties"), icon: "wrench", keys: "Alt+Enter", disabled: !pc && !inFolder(tab) && tab.selected.size === 0,
      run: () => (pc ? placeAt(THIS_PC).then(placeProperties) : showProperties(id)), line: true,
    },
    { label: t("options"), icon: "settings", run: () => openSettings() },
  ];
}
