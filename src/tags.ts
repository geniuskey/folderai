import { signal } from "@preact/signals";
import { api } from "./api";
import type { PathKey, TagColor, TagCount } from "./api";
import { t } from "./i18n";
import { active, fail, reload, selectedPaths, showSearch, THIS_PC } from "./store";
import type { Item } from "./ui/commands";

export const TAG_COLORS: readonly TagColor[] = ["red", "orange", "yellow", "green", "blue", "purple", "gray"];
export const TAG_HEX: Record<TagColor, string> = {
  red: "#e5484d", orange: "#f76b15", yellow: "#e2b400", green: "#30a46c", blue: "#0090ff", purple: "#8e4ec6", gray: "#8b8d98",
};

export const tagList = signal<TagCount[]>([]);
/** Changes whenever tags do, so that listed rows are read again. */
export const tagsChanged = signal(0);
/** Asks for the name of a new tag, which then goes on `paths`. */
export const tagPrompt = signal<{ paths: PathKey[] } | null>(null);

const same = (a: string, b: string) => a.toLowerCase() === b.toLowerCase();
export const tagQuery = (name: string) => `tag:${name}`;
export const tagOf = (query: string) => (/^tag:/i.test(query) ? query.slice(4).trim() : null);
export const tagColor = (name: string): TagColor => tagList.value.find((x) => same(x.name, name))?.color ?? "gray";

export async function loadTags() {
  tagList.value = await api.tagsList();
}

async function changed() {
  tagsChanged.value++;
  await loadTags();
  const tab = active();
  if (tab && tagOf(tab.query) !== null) await reload(tab.id, undefined, true);
}

/** Lists every item with this tag, wherever it is. */
export const showTag = (id: number, name: string) => showSearch(id, THIS_PC, tagQuery(name));

export async function setTag(paths: PathKey[], name: string, on: boolean) {
  if (!paths.length) return;
  await api.tagsAssign(paths, name, on).then(changed, fail);
}

/** Adds the tag if any of the items lacks it, or else takes it away. */
export async function toggleTag(id: number, name: string) {
  const paths = await selectedPaths(id);
  const all = await api.tagsOf(paths);
  await setTag(paths, name, !all.every((tags) => tags.some((x) => same(x, name))));
}

export async function newTag(name: string, paths: PathKey[]) {
  const tag = await api.tagDefine(name, null).catch(fail);
  if (tag) await (paths.length ? setTag(paths, tag.name, true) : changed());
}

export async function recolorTag(name: string, color: TagColor) {
  await api.tagDefine(name, color).then(changed, fail);
}

export async function deleteTag(name: string) {
  await api.tagDelete(name).then(changed, fail);
}

/** Checkable tags for the selection, and one to make a new tag. */
export async function tagItems(id: number): Promise<Item[]> {
  const paths = await selectedPaths(id);
  const [all] = await Promise.all([api.tagsOf(paths), loadTags()]);
  const has = (name: string) => all.length > 0 && all.every((tags) => tags.some((x) => same(x, name)));
  return [
    ...tagList.peek().map((tag): Item => {
      const on = has(tag.name);
      return { label: tag.name, dot: TAG_HEX[tag.color], checked: on, run: () => setTag(paths, tag.name, !on) };
    }),
    { label: t("newTag"), icon: "add", line: tagList.peek().length > 0, run: () => (tagPrompt.value = { paths }) },
  ];
}

/** For a tag in the navigation pane. */
export function tagMenuItems(id: number, tag: TagCount): Item[] {
  return [
    { label: t("open"), icon: "open", run: () => showTag(id, tag.name) },
    ...TAG_COLORS.map((color, i): Item => ({
      label: t(`tagColor_${color}`), dot: TAG_HEX[color], checked: tag.color === color, line: i === 0,
      run: () => recolorTag(tag.name, color),
    })),
    { label: t("deleteTag"), icon: "trash", line: true, run: () => deleteTag(tag.name) },
  ];
}

export async function promptNewTag(id: number) {
  tagPrompt.value = { paths: await selectedPaths(id) };
}
