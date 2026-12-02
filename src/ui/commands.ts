import type { SortBy } from "../api";
import { t } from "../i18n";
import type { Key } from "../i18n";
import { layout, setLayout, VIEWS } from "../layout";
import type { View } from "../layout";
import { active, analyzing, fail, getTab, onDrives, saveSettings, settings, sortBy } from "../store";
import type { GlyphName } from "./Icon";
import { toggleSplit } from "../split";
import { panes } from "../store";

export type Item = {
  label: string;
  /** Where the label comes from, for items that are also in the command palette. */
  text?: Key;
  icon?: GlyphName;
  keys?: string;
  run: () => unknown;
  disabled?: boolean;
  checked?: boolean;
  /** What happens by default, shown in bold. */
  main?: boolean;
  /** Draws a line above this item. */
  line?: boolean;
  /** A colored dot in place of an icon, as for tags. */
  dot?: string;
};

export function sortItems(id: number): Item[] {
  const tab = getTab(id);
  if (!tab) return [];
  const { sort, desc } = tab;
  const by = (key: SortBy): Item => ({
    label: t(key), text: key, checked: sort === key, run: () => sortBy(id, key, desc),
  });
  return [
    by("name"), ...(tab.query ? [by("location")] : []), by("modified"), by("type"), by("size"),
    { label: t("ascending"), text: "ascending", checked: !desc, run: () => sortBy(id, sort, false), line: true },
    { label: t("descending"), text: "descending", checked: desc, run: () => sortBy(id, sort, true) },
  ];
}

/** An analysis needs the columns, and This PC has no list. */
function canChangeView() {
  const tab = active();
  return tab !== undefined && !onDrives(tab) && !analyzing(tab);
}

export function setView(view: View | undefined) {
  if (view && canChangeView()) setLayout({ view });
}

export function togglePreview() {
  setLayout({ previewPane: !layout.peek().previewPane });
}

export const stepView = (step: number) => setView(VIEWS[VIEWS.indexOf(layout.peek().view) + step]);

export function viewItems(): Item[] {
  const { view, compact, sidebar, checkboxes, extensions, previewPane, tagColumn } = layout.peek();
  const now = settings.peek();
  const tab = active();
  const shown = !tab || onDrives(tab) ? null : analyzing(tab) ? "details" : view;
  const fixed = !canChangeView();
  return [
    ...VIEWS.map((v, i): Item => ({
      label: t(`view_${v}`), text: `view_${v}`, icon: v, keys: `Ctrl+Shift+${i + 1}`, checked: v === shown,
      disabled: fixed && v !== shown, run: () => setView(v),
    })),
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
      label: t("splitView"), text: "splitView", icon: "splitView", keys: "Ctrl+\\", checked: panes.peek() !== null,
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
