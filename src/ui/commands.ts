import type { SortBy } from "../api";
import { t } from "../i18n";
import { layout, setLayout } from "../layout";
import { active, fail, getTab, saveSettings, settings, sortBy } from "../store";
import type { GlyphName } from "./Icon";

export type Item = {
  label: string;
  icon?: GlyphName;
  keys?: string;
  run: () => unknown;
  disabled?: boolean;
  checked?: boolean;
  /** What happens by default, shown in bold. */
  main?: boolean;
  /** Draws a line above this item. */
  line?: boolean;
};

export function sortItems(id: number): Item[] {
  const tab = getTab(id);
  if (!tab) return [];
  const { sort, desc } = tab;
  const by = (key: SortBy): Item => ({ label: t(key), checked: sort === key, run: () => sortBy(id, key, desc) });
  return [
    by("name"), by("modified"), by("type"), by("size"),
    { label: t("ascending"), checked: !desc, run: () => sortBy(id, sort, false), line: true },
    { label: t("descending"), checked: desc, run: () => sortBy(id, sort, true) },
  ];
}

export function viewItems(): Item[] {
  const { view } = layout.peek();
  const now = settings.peek();
  const fixed = active()?.analysis;
  return [
    { label: t("viewIcons"), icon: "icons", checked: view === "icons" && !fixed, disabled: fixed, run: () => setLayout({ view: "icons" }) },
    { label: t("viewDetails"), icon: "details", checked: view === "details" || fixed, run: () => setLayout({ view: "details" }) },
    {
      label: t("showHidden"), checked: now?.showHidden ?? false, line: true,
      run: () => now && saveSettings({ ...now, showHidden: !now.showHidden }).catch(fail),
    },
  ];
}
