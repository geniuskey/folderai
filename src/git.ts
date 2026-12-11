import type { GitState, GitView } from "./api";

/** As VS Code marks them. A folder with changes further down gets a dot instead, and an ignored item
 * none: it is only dimmed, since there is nothing in it to look at. */
export const GIT_LETTERS: Readonly<Record<GitState, string>> = {
  modified: "M", added: "A", deleted: "D", renamed: "R", untracked: "U", ignored: "", conflict: "C",
};

/** Git's own state of an item, or for a folder how many items further down are reported (`below`). */
export type GitMark = { state: GitState; below: number };

/** The search that shows only what Git reports as changed. */
export const CHANGED_QUERY = "git:changed";

/** What Git says about an item of the folder: its own state, or for a folder what is below it. */
export function gitMark(git: GitView, name: string, folder: boolean): GitMark | null {
  const key = name.toLowerCase();
  const own = git.items[key] ?? git.all;
  if (own) return { state: own, below: 0 };
  const below = folder ? git.inside[key] : undefined;
  return below ? { state: below.state, below: below.count } : null;
}

/** "main*", then commits ahead and behind the upstream branch when there are any: "main* ↑2 ↓1". */
export function branchText({ head, dirty, aheadBehind }: GitView): string {
  const [ahead, behind] = aheadBehind ?? [0, 0];
  return [`${head}${dirty ? "*" : ""}`, ...(ahead ? [`↑${ahead}`] : []), ...(behind ? [`↓${behind}`] : [])].join(" ");
}
