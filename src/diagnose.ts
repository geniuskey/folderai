import type { DiagnoseWhat, Drive, DriveReport, Finding, PathKey } from "./api";
import { bytes } from "./format";
import { t } from "./i18n";
import type { Key } from "./i18n";

/** The fixed drive that holds `path`, if there is one. */
export function driveOf(path: PathKey, drives: Drive[]): PathKey | null {
  const lower = path.toLowerCase();
  return drives.find((d) => d.kind === "fixed" && lower.startsWith(d.path.toLowerCase()))?.path ?? null;
}

/** What a finding still holds once some of its parts are gone. */
export function sizeLeft(f: Finding, gone: ReadonlySet<PathKey>): number {
  return f.parts.length ? f.parts.reduce((a, p) => a + (gone.has(p.path) ? 0 : p.size), 0) : f.size;
}

/** What can go without a second thought, and what its apps would make again. */
export function reclaimable(findings: Finding[], gone: ReadonlySet<PathKey> = new Set()) {
  const sum = (safety: Finding["safety"]) =>
    findings.filter((f) => f.safety === safety).reduce((a, f) => a + sizeLeft(f, gone), 0);
  return { safe: sum("safe"), regenerated: sum("regenerated") };
}

export const findingName = (f: Finding) => t(`diag_${f.what}` as Key, f.label ?? "");

/** Package caches that tools fill again share one description. */
const PACKAGES = new Set<DiagnoseWhat>(["npm", "yarn", "pip", "uv", "cargo", "gradle", "maven", "nuget", "goModules"]);

export const findingAbout = (f: Finding) => t(PACKAGES.has(f.what) ? "diagAbout_packages" : (`diagAbout_${f.what}` as Key));

/** Leaves the user's name out: the profile becomes %USERPROFILE%, and other profiles lose their names. */
export function masked(path: PathKey, profile: PathKey | null): string {
  const home = profile?.replace(/\\+$/, "");
  const lower = path.toLowerCase();
  if (home && lower.startsWith(home.toLowerCase()) && /^(\\|$)/.test(path.slice(home.length))) {
    return `%USERPROFILE%${path.slice(home.length)}`;
  }
  return path.replace(/^([a-z]:\\users\\)[^\\]+/i, "$1…");
}

/** A few lines to paste where others can help, without full paths. */
export function shareText(r: DriveReport, gone: ReadonlySet<PathKey> = new Set()): string {
  const lines = [t("diagShareTitle", r.root)];
  if (r.total !== null && r.free !== null) lines.push(t("diagUsed", bytes(r.total - r.free), bytes(r.total), bytes(r.free)));
  const { safe, regenerated } = reclaimable(r.findings, gone);
  lines.push(t("diagShareFree", bytes(safe), bytes(safe + regenerated)));
  const shown = r.findings.map((f) => ({ f, size: sizeLeft(f, gone) })).filter((x) => x.size > 0).slice(0, 12);
  for (const { f, size } of shown) lines.push(`- ${findingName(f)}: ${bytes(size)} (${t(`safety_${f.safety}` as Key)})`);
  if (r.largest.length) {
    lines.push(t("diagLargest"));
    for (const p of r.largest.slice(0, 5)) lines.push(`- ${masked(p.path, r.profile)}: ${bytes(p.size)}`);
  }
  if (r.grown.length) {
    lines.push(t("diagGrown"));
    for (const g of r.grown.slice(0, 5)) lines.push(`- ${masked(g.path, r.profile)}: +${bytes(g.grew)}`);
  }
  return lines.join("\n");
}
