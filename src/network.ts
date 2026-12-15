import type { Row } from "./api";

/**
 * What the navigation pane calls a network location, as Explorer does:
 * `share (server)` for `\\server\share` or `smb://server/share`, the last
 * folder for one inside it, and the site alone for the root of a WebDAV site.
 */
export function networkName(address: string): string {
  const url = /^[a-z][a-z0-9+.-]*:\/\//i.exec(address);
  const path = url ? address.slice(url[0].length).replace(/^[^/]*@/, "") : address;
  const parts = path.split(/[\\/]+/).filter(Boolean).map((p) => (url ? decode(p) : p));
  const host = (parts[0] ?? path).split(url ? /[@:]/ : "@")[0];
  const rest = parts.slice(1).filter((p, i) => i > 0 || p.toLowerCase() !== "davwwwroot");
  return rest.length ? `${rest[rest.length - 1]} (${host})` : host;
}

function decode(part: string) {
  try {
    return decodeURIComponent(part);
  } catch {
    return part;
  }
}

/** The same location, as Windows compares UNC paths. */
export const sameNetworkPath = (a: string, b: string) =>
  a.replace(/[\\/]+$/, "").toLowerCase() === b.replace(/[\\/]+$/, "").toLowerCase();

/** `\\server` or `smb://server` alone, without a share. */
export function typedServer(text: string): string | null {
  const host = /^\s*"?(?:\\\\|smb:\/\/)([^\\/\s"?@]+)[\\/]?"?\s*$/i.exec(text)?.[1];
  return host && host !== "." ? host : null;
}

export type ServerShare = { name: string; address: string };

/** A server, a share, or a path inside a share. Keep WebDAV and device paths separate. */
export function smbLocation(address: string) {
  const match = /^(\\\\|smb:\/\/)([^\\/\s"?@]+)(?:[\\/](.*))?$/i.exec(address);
  if (!match || match[2] === ".") return null;
  const parts = (match[3] ?? "").split(/[\\/]+/).filter(Boolean);
  if (parts[0]?.toLowerCase() === "davwwwroot") return null;
  const unc = match[1] === "\\\\";
  const names = unc ? parts : parts.map(decode);
  return { host: match[2], names, name: names.join(unc ? "\\" : "/") };
}

export type NetworkServer = { host: string; saved?: string; folders: ServerShare[] };

/** Preserve standalone sites and the original addresses used to remove saved locations. */
export function networkTree(addresses: string[], current: string | null): (NetworkServer | string)[] {
  const items: (NetworkServer | string)[] = [];
  const hosts = new Map<string, NetworkServer>();
  function server(host: string) {
    const key = host.toLowerCase();
    let entry = hosts.get(key);
    if (!entry) {
      entry = { host, folders: [] };
      hosts.set(key, entry);
      items.push(entry);
    }
    return entry;
  }
  for (const address of addresses) {
    const smb = smbLocation(address);
    if (!smb) items.push(address);
    else if (!smb.name) server(smb.host).saved = address;
    else server(smb.host).folders.push({ address, name: smb.name });
  }
  if (current) server(current);
  return items;
}

/** A server may omit hidden shares, or deny enumeration but allow a saved path. */
export function mergeShares(saved: ServerShare[], listed: ServerShare[]) {
  const shares = [...saved, ...listed.filter((s) => !saved.some((p) => sameNetworkPath(p.address, s.address)))];
  return shares.sort((a, b) => a.name.localeCompare(b.name, undefined, { numeric: true }));
}

/** No metadata or thumbnail requests until a share is opened. */
export function shareRows(shares: ServerShare[], desc: boolean): Row[] {
  return (desc ? shares.toReversed() : shares).map(({ name, address }, index) => ({
    index, path: address, name, kind: "dir", folder: true, ext: "", ownIcon: false, typeName: null,
    size: { state: "uncomputed" }, modified: null, created: null, mark: null, cloud: null, location: null,
  }));
}
