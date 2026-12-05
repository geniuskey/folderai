import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { addAppPin, appsIn, appTiles, groupAppTiles, moveAppTile, removeAppTile, renameAppFolder, sortAppTiles } from "./appFavorites";
import type { AppFolder, AppPin } from "./appFavorites";

const app = (id: string) => ({ id, name: id });
const names = (folder: string | null = null) => appsIn(appTiles.value, folder).map((item) => item.name);

describe("app favorites", () => {
  const storage = new Map<string, string>();
  beforeEach(() => {
    storage.clear();
    vi.stubGlobal("localStorage", { setItem: (key: string, value: string) => storage.set(key, value) });
    appTiles.value = [];
  });
  afterEach(() => vi.unstubAllGlobals());

  it("adds uniquely, reorders and groups apps into folders", () => {
    addAppPin(app("mail"), null);
    addAppPin(app("editor"), null);
    addAppPin(app("notes"), null);
    const [mail, editor, notes] = appTiles.value as AppPin[];
    moveAppTile(editor, null, null, 0);
    expect(names()).toEqual(["editor", "mail", "notes"]);
    groupAppTiles(notes, mail, "Work");
    expect(names()).toEqual(["editor", "Work"]);
    const work = appTiles.value[1] as AppFolder;
    expect(names(work.id)).toEqual(["mail", "notes"]);
    moveAppTile(editor, null, work.id);
    addAppPin(app("mail"), null);
    expect(names()).toEqual(["Work"]);
    expect(names(work.id)).toEqual(["mail", "notes", "editor"]);
    expect(storage.get("folderai.appFavorites")).toBe(JSON.stringify(appTiles.value));
  });

  it("drops a folder with its last app and ungroups a folder in place", () => {
    addAppPin(app("mail"), null);
    addAppPin(app("editor"), null);
    addAppPin(app("notes"), null);
    const [mail, editor] = appTiles.value as AppPin[];
    groupAppTiles(editor, mail, "Work");
    const work = appTiles.value[0] as AppFolder;
    renameAppFolder(work.id, "Writing");
    expect(names()).toEqual(["Writing", "notes"]);
    moveAppTile(mail, work.id, null);
    removeAppTile(editor, work.id);
    expect(names()).toEqual(["notes", "mail"]);

    const [notes] = appTiles.value as AppPin[];
    groupAppTiles(mail, notes, "Work");
    removeAppTile(appTiles.value[0], null);
    expect(names()).toEqual(["notes", "mail"]);
  });

  it("sorts the current list once and persists the resulting manual order", () => {
    addAppPin(app("Zebra"), null);
    addAppPin(app("Editor 10"), null);
    addAppPin(app("Editor 2"), null);
    const [, ten, two] = appTiles.value as AppPin[];
    groupAppTiles(two, ten, "Work");
    const work = appTiles.value[1] as AppFolder;

    sortAppTiles(null, false);
    expect(names()).toEqual(["Work", "Zebra"]);
    expect(names(work.id)).toEqual(["Editor 10", "Editor 2"]);

    sortAppTiles(work.id, false);
    addAppPin(app("Editor 1"), work.id);
    expect(names(work.id)).toEqual(["Editor 2", "Editor 10", "Editor 1"]);

    sortAppTiles(work.id, true);
    const [last, , first] = appsIn(appTiles.value, work.id);
    expect(last.name).toBe("Editor 10");
    moveAppTile(first, work.id, work.id, 0);
    expect(names(work.id)).toEqual(["Editor 1", "Editor 10", "Editor 2"]);
    expect(storage.get("folderai.appFavorites")).toBe(JSON.stringify(appTiles.value));
  });
});
