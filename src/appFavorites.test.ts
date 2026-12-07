import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { addAppPin, appsIn, appTiles, groupAppTiles, moveAppTiles, removeAppTiles, renameAppFolder, sortAppTiles } from "./appFavorites";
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
    moveAppTiles([editor], null, null, 0);
    expect(names()).toEqual(["editor", "mail", "notes"]);
    groupAppTiles([notes], "Work", mail);
    expect(names()).toEqual(["editor", "Work"]);
    const work = appTiles.value[1] as AppFolder;
    expect(names(work.id)).toEqual(["mail", "notes"]);
    moveAppTiles([editor], null, work.id);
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
    groupAppTiles([editor], "Work", mail);
    const work = appTiles.value[0] as AppFolder;
    renameAppFolder(work.id, "Writing");
    expect(names()).toEqual(["Writing", "notes"]);
    moveAppTiles([mail], work.id, null);
    removeAppTiles([editor], work.id);
    expect(names()).toEqual(["notes", "mail"]);

    const [notes] = appTiles.value as AppPin[];
    groupAppTiles([mail], "Work", notes);
    removeAppTiles([appTiles.value[0]], null);
    expect(names()).toEqual(["notes", "mail"]);
  });

  it("sorts the current list once and persists the resulting manual order", () => {
    addAppPin(app("Zebra"), null);
    addAppPin(app("Editor 10"), null);
    addAppPin(app("Editor 2"), null);
    const [, ten, two] = appTiles.value as AppPin[];
    groupAppTiles([two], "Work", ten);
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
    moveAppTiles([first], work.id, work.id, 0);
    expect(names(work.id)).toEqual(["Editor 1", "Editor 10", "Editor 2"]);
    expect(storage.get("folderai.appFavorites")).toBe(JSON.stringify(appTiles.value));
  });

  it("moves, groups and removes several tiles at once", () => {
    for (const id of ["a", "b", "c", "d", "e"]) addAppPin(app(id), null);
    const [a, b, c, d, e] = appTiles.value as AppPin[];
    moveAppTiles([d, b], null, null, 0);
    expect(names()).toEqual(["b", "d", "a", "c", "e"]);
    const work = groupAppTiles([c, a], "Work")!;
    expect(names()).toEqual(["b", "d", "Work", "e"]);
    expect(names(work)).toEqual(["a", "c"]);
    moveAppTiles([e, b, appTiles.value[2]], null, work);
    expect(names()).toEqual(["d", "Work"]);
    expect(names(work)).toEqual(["a", "c", "b", "e"]);
    const more = groupAppTiles([appTiles.value[1]], "More", d)!;
    expect(names()).toEqual(["More"]);
    expect(names(more)).toEqual(["d", "a", "c", "b", "e"]);
    moveAppTiles([a, b], more, null);
    removeAppTiles([c, e], more);
    expect(names()).toEqual(["More", "a", "b"]);
    expect(names(more)).toEqual(["d"]);
  });
});
