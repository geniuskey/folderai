import type { Draft, Step } from "../api";

/** The steps that put something in the same folder, or that remove things. */
export type Group = { key: string; folder: string; trash: boolean; indices: number[] };

/** Shows the folders as they would become, with what is removed at the end. */
export function stepGroups({ steps }: Pick<Draft, "steps">): Group[] {
  const groups = new Map<string, Group>();
  steps.forEach(({ op, folder }, i) => {
    const trash = op === "trash";
    const key = trash ? "trash" : `in ${folder}`;
    const group = groups.get(key) ?? { key, folder: trash ? "" : folder, trash, indices: [] };
    group.indices.push(i);
    groups.set(key, group);
  });
  return [...groups.values()].sort((a, b) => Number(a.trash) - Number(b.trash) || a.folder.localeCompare(b.folder));
}

export const lastPart = (path: string) => path.split(/[\\/]/).at(-1) ?? path;

/** Items from elsewhere have a full path, which the model must not see. */
const told = (path: string) => (/^([a-z]:|[\\/])/i.test(path) ? lastPart(path) : path);

/** Reminds the model of a change in a later request. */
export function describeStep({ op, from, folder, name }: Pick<Step, "op" | "from" | "folder" | "name">): string {
  const to = [told(folder), name].filter(Boolean).join("/").replaceAll("\\", "/");
  const old = told(from).replaceAll("\\", "/");
  return op === "create" ? `create ${to}` : op === "write" ? `write ${to}` : op === "trash" ? `trash ${old}` : `${old} -> ${to}`;
}
