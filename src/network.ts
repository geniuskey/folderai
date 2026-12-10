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
  const host = /^\s*"?(?:\\\\|smb:\/\/)([^\\/\s"?]+)[\\/]?"?\s*$/i.exec(text)?.[1];
  return host && host !== "." ? host : null;
}
