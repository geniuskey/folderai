import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { addAppPin, appsIn, appTiles, moveAppTile, nameAppFolder, removeAppTile, sortAppTiles } from "./appFavorites";
import type { AppFolder } from "./appFavorites";

const app = (id: string) => ({ id, name: id });

describe("app favorites", () => {
  const storage = new Map<string, string>();
  beforeEach(() => {
    storage.clear();
    vi.stubGlobal("localStorage", { setItem: (key: string, value: string) => storage.set(key, value) });
    appTiles.value = [];
  });
  afterEach(() => vi.unstubAllGlobals());

  it("adds uniquely, reorders and moves apps into folders", () => {
    addAppPin(app("mail"), null);
    addAppPin(app("editor"), null);
    nameAppFolder("Work");
    const [mail, editor, folder] = appTiles.value;
    const work = folder as AppFolder;
    moveAppTile(editor, null, null, 0);
    expect(appTiles.value.map((item) => item.name)).toEqual(["editor", "mail", "Work"]);
    moveAppTile(mail, null, work.id);
    addAppPin(app("mail"), null);
    expect(appTiles.value.map((item) => item.name)).toEqual(["editor", "Work"]);
    expect(appsIn(appTiles.value, work.id).map((item) => item.name)).toEqual(["mail"]);
    expect(storage.get("folderai.appFavorites")).toBe(JSON.stringify(appTiles.value));
  });

  it("puts pinned apps back on the home screen when ungrouping a folder", () => {
    addAppPin(app("mail"), null);
    nameAppFolder("Work");
    const work = appTiles.value[1] as AppFolder;
    addAppPin(app("editor"), work.id);
    nameAppFolder("Writing", work.id);
    expect(appTiles.value[1].name).toBe("Writing");
    removeAppTile(work, null);
    expect(appTiles.value.map((item) => item.name)).toEqual(["mail", "editor"]);
  });

  it("sorts the current list once and persists the resulting manual order", () => {
    addAppPin(app("Zebra"), null);
    nameAppFolder("Work");
    const work = appTiles.value[1] as AppFolder;
    addAppPin(app("Editor 10"), work.id);
    addAppPin(app("Editor 2"), work.id);

    sortAppTiles(null, false);
    expect(appTiles.value.map((item) => item.name)).toEqual(["Work", "Zebra"]);
    expect(appsIn(appTiles.value, work.id).map((item) => item.name)).toEqual(["Editor 10", "Editor 2"]);

    sortAppTiles(work.id, false);
    addAppPin(app("Editor 1"), work.id);
    expect(appsIn(appTiles.value, work.id).map((item) => item.name)).toEqual(["Editor 2", "Editor 10", "Editor 1"]);

    sortAppTiles(work.id, true);
    const [last, , first] = appsIn(appTiles.value, work.id);
    expect(last.name).toBe("Editor 10");
    moveAppTile(first, work.id, work.id, 0);
    expect(appsIn(appTiles.value, work.id).map((item) => item.name)).toEqual(["Editor 1", "Editor 10", "Editor 2"]);
    expect(storage.get("folderai.appFavorites")).toBe(JSON.stringify(appTiles.value));
  });
});
