import type { Favorite, FavoriteGroup, PathKey } from "./api";

/** Where among the favorites something goes: before the `index`th entry at the top, or in the `group`th entry. */
export type Spot = { group: number | null; index: number };

export const isGroup = (f: Favorite): f is FavoriteGroup => typeof f !== "string";

export const favoritePaths = (list: Favorite[]) => list.flatMap((f) => (isGroup(f) ? f.folders : [f]));

/** The group a favorite is in, by its place at the top. */
export const groupOf = (list: Favorite[], path: PathKey) => list.findIndex((f) => isGroup(f) && f.folders.includes(path));

/** Takes folders out wherever they are, and says where `spot` has gone. */
function without(list: Favorite[], paths: Set<PathKey>, spot: Spot): { list: Favorite[]; spot: Spot } {
  let index = spot.index;
  let group = spot.group;
  let removed = 0;
  const out = list.flatMap((f, i): Favorite[] => {
    if (i === spot.group) group = i - removed;
    if (!isGroup(f)) {
      if (!paths.has(f)) return [f];
      removed++;
      if (spot.group === null && i < spot.index) index--;
      return [];
    }
    const folders = f.folders.filter((p, j) => {
      if (!paths.has(p)) return true;
      if (spot.group === i && j < spot.index) index--;
      return false;
    });
    return [{ ...f, folders }];
  });
  return { list: out, spot: { group, index } };
}

/** Puts folders at `spot`, taking them from where they were. */
export function placeFolders(list: Favorite[], paths: PathKey[], spot: Spot): Favorite[] {
  const adding = [...new Set(paths)];
  const { list: out, spot: at } = without(list, new Set(adding), spot);
  if (at.group === null) return [...out.slice(0, at.index), ...adding, ...out.slice(at.index)];
  return out.map((f, i) =>
    i === at.group && isGroup(f) ? { ...f, folders: [...f.folders.slice(0, at.index), ...adding, ...f.folders.slice(at.index)] } : f,
  );
}

export const removeFolders = (list: Favorite[], paths: PathKey[]) => without(list, new Set(paths), { group: null, index: 0 }).list;

/** Moves the `from`th entry before the `to`th one at the top. */
export function moveGroup(list: Favorite[], from: number, to: number): Favorite[] {
  const rest = list.filter((_, i) => i !== from);
  const at = to > from ? to - 1 : to;
  return [...rest.slice(0, at), list[from], ...rest.slice(at)];
}

/** A new group of these folders where the first of them was, or at the end. Its place comes back with it. */
export function addGroup(list: Favorite[], name: string, paths: PathKey[]): { list: Favorite[]; at: number } {
  const first = paths[0];
  const top = first === undefined ? -1 : list.findIndex((f) => f === first || (isGroup(f) && f.folders.includes(first)));
  const spot = { group: null, index: top < 0 ? list.length : top + Number(top >= 0 && isGroup(list[top])) };
  const { list: out, spot: at } = without(list, new Set(paths), spot);
  const group: FavoriteGroup = { name, folders: [...new Set(paths)] };
  return { list: [...out.slice(0, at.index), group, ...out.slice(at.index)], at: at.index };
}

export const renameGroup = (list: Favorite[], at: number, name: string) =>
  list.map((f, i) => (i === at && isGroup(f) ? { ...f, name } : f));

/** Puts a group's folders where it was. */
export const ungroup = (list: Favorite[], at: number) => list.flatMap((f, i) => (i === at && isGroup(f) ? f.folders : [f]));

export const mapFolders = (list: Favorite[], to: (path: PathKey) => PathKey) =>
  list.map((f) => (isGroup(f) ? { ...f, folders: f.folders.map(to) } : to(f)));
