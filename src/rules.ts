import type { PathKey, Rule } from "./api";

/** Files changed within this many minutes may still be downloading. */
export const DEFAULT_WAIT = 2;

export function newRule(folder: PathKey, from: Partial<Rule> = {}): Rule {
  return { id: 0, name: "", enabled: true, folder, query: "", act: "move", target: "", waitMinutes: DEFAULT_WAIT, ...from };
}

/** What a rule needs before it can be tried or saved. */
export const isComplete = (rule: Rule) => [rule.folder, rule.query, rule.target].every((x) => x.trim() !== "");

/** The name a rule gets when none is given. */
export const ruleName = (rule: Rule) => rule.name.trim() || `${rule.query.trim()} → ${rule.target.trim()}`;

/** A path within `folder` is shown from there, any other in full. */
export function shortPath(path: PathKey, folder: PathKey): string {
  const base = folder.replace(/[\\/]+$/, "");
  const within = base !== "" && path.toLowerCase().startsWith(base.toLowerCase()) && /[\\/]/.test(path[base.length] ?? "");
  return within ? path.slice(base.length + 1) : path;
}
