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

/**
 * Puts apps into a new folder where the tile they were dropped on, or the first of them, was.
 * Folders among them give up their apps to it.
 */
export function groupAppTiles(tiles: AppTile[], name: string, onto?: AppPin): string | undefined {
  const items = appTiles.peek();
  const keys = new Set([...(onto ? [onto] : []), ...tiles].map(appTileKey));
  const chosen = items.filter((item) => keys.has(appTileKey(item)));
  const anchor = onto ? appTileKey(onto) : chosen[0] && appTileKey(chosen[0]);
  const lead = chosen.find((item) => appTileKey(item) === anchor);
  if (!lead) return;
  const apps = [lead, ...chosen.filter((item) => item !== lead)].flatMap((item) => item.kind === "app" ? [item] : item.apps);
  if (apps.length < 2) return;
  const id = crypto.randomUUID();
  write(items.flatMap<AppTile>((item) => item === lead ? [{ kind: "folder", id, name, apps }]
    : keys.has(appTileKey(item)) ? [] : [item]));
  return id;
}

/** Removing a folder puts its apps back where the folder was. */
export function removeAppTiles(tiles: AppTile[], folder: string | null) {
  const keys = new Set(tiles.map(appTileKey));
  write(changeApps(appTiles.peek(), folder, (apps) => apps.flatMap((item) =>
    !keys.has(appTileKey(item)) ? [item] : item.kind === "folder" ? item.apps : [])));
}

/** Keeps the tiles' order and inserts them at a given position in the resulting list, or appends; folders only go to the home screen. */
export function moveAppTiles(tiles: AppTile[], from: string | null, to: string | null, position?: number) {
  const items = appTiles.peek();
  if (to !== null && !items.some((item) => item.kind === "folder" && item.id === to)) return;
  const keys = new Set(tiles.map(appTileKey));
  const moving = appsIn(items, from).filter((item) => keys.has(appTileKey(item)) && (to === null || item.kind === "app"));
  if (!moving.length) return;
  const moved = new Set(moving.map(appTileKey));
  const without = changeApps(items, from, (apps) => apps.filter((item) => !moved.has(appTileKey(item))));
  write(changeApps(without, to, (apps) => apps.toSpliced(position ?? apps.length, 0, ...moving)));
}

/** Where the toolbar holds room for the app favorites' search box and commands. */
export const appSlots = { search: signal<HTMLElement | null>(null), commands: signal<HTMLElement | null>(null) };

/** Apps on the home screen and in folders whose names hold the text, with where each is. */
export type FoundApp = { tile: AppPin; folder: string | null; index: number };

export function findApps(items: AppTile[], text: string): FoundApp[] {
  const match = text.trim().toLocaleLowerCase();
  if (!match) return [];
  return items.flatMap<FoundApp>((item, index) => item.kind === "app"
    ? [{ tile: item, folder: null, index }]
    : item.apps.map((tile, at) => ({ tile, folder: item.id, index: at })))
    .filter(({ tile }) => tile.name.toLocaleLowerCase().includes(match));
}
