import type { PathKey } from "./api";

/**
 * What the navigation pane calls a network location, as Explorer does:
 * `share (server)` for `\\server\share`, the last folder for one inside it,
 * and the site alone for the root of a WebDAV site.
 */
export function networkName(path: PathKey): string {
  const parts = path.split(/[\\/]+/).filter(Boolean);
  const host = (parts[0] ?? path).split("@")[0];
  const rest = parts.slice(1).filter((p, i) => i > 0 || p.toLowerCase() !== "davwwwroot");
  return rest.length ? `${rest[rest.length - 1]} (${host})` : host;
}

/** The same location, as Windows compares UNC paths. */
export const sameNetworkPath = (a: PathKey, b: PathKey) =>
  a.replace(/[\\/]+$/, "").toLowerCase() === b.replace(/[\\/]+$/, "").toLowerCase();
