import type { GitState, GitView } from "./api";

/** As VS Code marks them. A folder with changes further down gets a dot instead. */
export const GIT_LETTERS: Readonly<Record<GitState, string>> = {
  modified: "M", added: "A", deleted: "D", renamed: "R", untracked: "U", ignored: "!", conflict: "C",
};

/** The search that shows only what Git reports as changed. */
export const CHANGED_QUERY = "git:changed";

/** What Git says about an item of the folder: its own state, or for a folder what is below it. */
export function gitMark(git: GitView, name: string, folder: boolean): { state: GitState; inside: boolean } | null {
  const key = name.toLowerCase();
  const own = git.items[key] ?? git.all;
  if (own) return { state: own, inside: false };
  const below = folder ? git.inside[key] : undefined;
  return below ? { state: below, inside: true } : null;
}

/** "main*", then commits ahead and behind the upstream branch when there are any: "main* ↑2 ↓1". */
export function branchText({ head, dirty, aheadBehind }: GitView): string {
  const [ahead, behind] = aheadBehind ?? [0, 0];
  return [`${head}${dirty ? "*" : ""}`, ...(ahead ? [`↑${ahead}`] : []), ...(behind ? [`↓${behind}`] : [])].join(" ");
}
