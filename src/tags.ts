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
/** Asks for the name of a new tag, which then goes on `paths`, or a new name for the tag `rename`. */
export const tagPrompt = signal<{ paths: PathKey[]; rename?: string } | null>(null);

const same = (a: string, b: string) => a.toLowerCase() === b.toLowerCase();
/** Quoted when it has a space or a character that the search syntax uses. */
export const tagQuery = (name: string) => (/[\s|<>!]/.test(name) ? `tag:"${name}"` : `tag:${name}`);
/** The tag that a search is for, when it is for one tag and nothing else. */
export function tagOf(query: string): string | null {
  const found = /^tag:(?:"([^"]*)"?|(\S+))$/i.exec(query.trim());
  return found ? (found[1] ?? found[2]).trim() || null : null;
}
/** Whether a search has a `tag:` or `memo:` term, and so changes when tags or memos do. */
export const hasTagTerm = (query: string) => /(^|[\s|<!])(tag|memo|메모):/i.test(query);
export const tagColor = (name: string): TagColor => tagList.value.find((x) => same(x.name, name))?.color ?? "gray";

export async function loadTags() {
  tagList.value = await api.tagsList();
}

/** Reads the tags again after they changed, here or by an agent outside the app. */
export async function refreshTags() {
  tagsChanged.value++;
  await loadTags();
  const tab = active();
  if (tab && hasTagTerm(tab.query)) await reload(tab.id, undefined, true);
}

/** Lists every item with this tag, wherever it is. */
export const showTag = (id: number, name: string) => showSearch(id, THIS_PC, tagQuery(name));

export async function setTag(paths: PathKey[], name: string, on: boolean) {
  if (!paths.length) return;
  await api.tagsAssign(paths, name, on).then(refreshTags, fail);
}

/** Adds the tag if any of the items lacks it, or else takes it away. */
export async function toggleTag(id: number, name: string) {
  const paths = await selectedPaths(id);
  const all = await api.tagsOf(paths);
  await setTag(paths, name, !all.every((tags) => tags.some((x) => same(x, name))));
}

export async function newTag(name: string, paths: PathKey[]) {
  const tag = await api.tagDefine(name, null).catch(fail);
  if (tag) await (paths.length ? setTag(paths, tag.name, true) : refreshTags());
}

export async function recolorTag(name: string, color: TagColor) {
  await api.tagDefine(name, color).then(refreshTags, fail);
}

export async function renameTag(from: string, to: string) {
  const tag = await api.tagRename(from, to).catch(fail);
  if (!tag) return;
  const tab = active();
  // A list of the tag's items follows it to its new name.
  if (tab && tagOf(tab.query)?.toLowerCase() === from.toLowerCase()) await showTag(tab.id, tag.name);
  await refreshTags();
}

export async function deleteTag(name: string) {
  await api.tagDelete(name).then(refreshTags, fail);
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
    { label: t("renameTag"), icon: "rename", line: true, run: () => (tagPrompt.value = { paths: [], rename: tag.name }) },
    { label: t("deleteTag"), icon: "trash", run: () => deleteTag(tag.name) },
  ];
}

export async function promptNewTag(id: number) {
  tagPrompt.value = { paths: await selectedPaths(id) };
}

export const MAX_MEMO = 2000;
/** The item whose memo is being written, and what it said before. */
export const memoPrompt = signal<{ path: PathKey; text: string } | null>(null);

/** For the one selected item. */
export async function promptMemo(id: number) {
  const paths = await selectedPaths(id).catch(() => []);
  if (paths.length !== 1) return;
  const text = await api.memoOf(paths[0]).catch(fail);
  if (text !== undefined) memoPrompt.value = { path: paths[0], text: text ?? "" };
}

export async function saveMemo(path: PathKey, text: string) {
  await api.memoSet(path, text).then(refreshTags, fail);
}

/** Lists every item with a memo, wherever it is. */
export const showMemos = (id: number) => showSearch(id, THIS_PC, "memo:");
