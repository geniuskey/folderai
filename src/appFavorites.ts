import { signal } from "@preact/signals";
import type { InstalledApp } from "./api";
import { locale } from "./i18n";

export type AppPin = InstalledApp & { kind: "app" };
export type AppFolder = { kind: "folder"; id: string; name: string; apps: AppPin[] };
export type AppTile = AppPin | AppFolder;

const KEY = "folderai.appFavorites";
export const appTileKey = (tile: AppTile) => `${tile.kind}:${tile.id}`;

function read(): AppTile[] {
  try {
    const value: unknown = JSON.parse(localStorage.getItem(KEY) ?? "[]");
    if (!Array.isArray(value)) return [];
    const pin = (item: unknown): item is AppPin =>
      !!item && typeof item === "object" && "kind" in item && item.kind === "app" &&
      "id" in item && typeof item.id === "string" && "name" in item && typeof item.name === "string";
    return value.flatMap<AppTile>((item) => {
      if (pin(item)) return [item];
      if (item?.kind === "folder" && typeof item.id === "string" && typeof item.name === "string" && Array.isArray(item.apps)) {
        const apps = item.apps.filter(pin);
        return apps.length ? [{ kind: "folder", id: item.id, name: item.name, apps }] : [];
      }
      return [];
    });
  } catch {
    return [];
  }
}

export const appTiles = signal(read());
if (typeof window !== "undefined") window.addEventListener("storage", ({ key }) => {
  if (key === KEY || key === null) appTiles.value = read();
});

export const appsIn = (items: AppTile[], folder: string | null): AppTile[] =>
  folder === null ? items : items.find((item): item is AppFolder => item.kind === "folder" && item.id === folder)?.apps ?? [];

/** A folder goes away with its last app. */
function write(items: AppTile[]) {
  const kept = items.filter((item) => item.kind === "app" || item.apps.length > 0);
  localStorage.setItem(KEY, JSON.stringify(kept));
  appTiles.value = kept;
}

function changeApps(items: AppTile[], folder: string | null, change: (apps: AppTile[]) => AppTile[]): AppTile[] {
  if (folder === null) return change(items);
  return items.map((item) => item.kind === "folder" && item.id === folder
    ? { ...item, apps: change(item.apps).filter((tile): tile is AppPin => tile.kind === "app") }
    : item);
}

export function addAppPin(app: InstalledApp, folder: string | null) {
  const items = appTiles.peek();
  if (items.some((item) => item.kind === "app" ? item.id === app.id : item.apps.some((pin) => pin.id === app.id))) return;
  write(changeApps(items, folder, (apps) => [...apps, { ...app, kind: "app" }]));
}

export function sortAppTiles(folder: string | null, descending: boolean) {
  const { compare } = new Intl.Collator(locale.peek(), { numeric: true, sensitivity: "base" });
  const direction = descending ? -1 : 1;
  write(changeApps(appTiles.peek(), folder, (items) => items.toSorted((a, b) => direction * compare(a.name, b.name))));
}

export function renameAppFolder(id: string, name: string) {
  write(appTiles.peek().map((item) => item.kind === "folder" && item.id === id ? { ...item, name } : item));
}

/** Puts an app and the one it was dropped on into a new folder, where the latter was. */
export function groupAppTiles(app: AppPin, onto: AppPin, name: string) {
  const items = appTiles.peek();
  const [key, target] = [appTileKey(app), appTileKey(onto)];
  const keys = new Set(items.map(appTileKey));
  if (key === target || !keys.has(key) || !keys.has(target)) return;
  write(items.flatMap<AppTile>((item) => appTileKey(item) === key ? []
    : appTileKey(item) === target ? [{ kind: "folder", id: crypto.randomUUID(), name, apps: [onto, app] }] : [item]));
}

/** Removing a folder puts its apps back where the folder was. */
export function removeAppTile(tile: AppTile, folder: string | null) {
  write(changeApps(appTiles.peek(), folder, (apps) => apps.flatMap((item) =>
    appTileKey(item) !== appTileKey(tile) ? [item] : item.kind === "folder" ? item.apps : [])));
}

/** Inserts at a given position in the resulting list, or appends. */
export function moveAppTile(tile: AppTile, from: string | null, to: string | null, position?: number) {
  const items = appTiles.peek();
  if (to !== null && (tile.kind === "folder" || !items.some((item) => item.kind === "folder" && item.id === to))) return;
  const key = appTileKey(tile);
  const current = appsIn(items, from).find((item) => appTileKey(item) === key);
  if (!current) return;
  const without = changeApps(items, from, (apps) => apps.filter((item) => appTileKey(item) !== key));
  write(changeApps(without, to, (apps) => apps.toSpliced(position ?? apps.length, 0, current)));
}
