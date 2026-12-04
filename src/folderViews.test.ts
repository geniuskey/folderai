import { beforeEach, describe, expect, it } from "vitest";
import { forgetView, ownView, rememberView, viewFor } from "./folderViews";

const items = new Map<string, string>();
globalThis.localStorage = {
  getItem: (k: string) => items.get(k) ?? null,
  setItem: (k: string, v: string) => void items.set(k, v),
  removeItem: (k: string) => void items.delete(k),
  clear: () => items.clear(),
  key: () => null,
  length: 0,
} as Storage;

const tiles = { view: "tiles", sort: "modified", desc: true } as const;
const list = { view: "list", sort: "name", desc: false } as const;

describe("folder views", () => {
  beforeEach(() => items.clear());

  it("keeps a view for its own folder only", () => {
    rememberView("C:\\Photos", tiles);
    expect(viewFor("c:\\photos\\")).toEqual(tiles);
    expect(viewFor("C:\\Photos\\2024")).toBeNull();
  });

  it("passes a view down until a folder has its own", () => {
    rememberView("C:\\Photos", tiles, true);
    rememberView("C:\\Photos\\2024\\Raw", list);
    expect(viewFor("C:\\Photos\\2024")).toMatchObject(tiles);
    expect(viewFor("C:\\Photos\\2024\\Raw")).toEqual(list);
    expect(viewFor("C:\\Photos\\2024\\Raw\\x")).toMatchObject(tiles);
  });

  it("replaces the views below when applied to them", () => {
    rememberView("C:\\Photos\\2024", list);
    rememberView("C:\\Photos", tiles, true);
    expect(ownView("C:\\Photos\\2024")).toBeNull();
    expect(viewFor("C:\\Photos\\2024")).toMatchObject(tiles);
  });

  it("works from a drive root and keeps applying below after a change", () => {
    rememberView("D:\\", tiles, true);
    rememberView("D:\\", list);
    expect(viewFor("D:\\a\\b")).toMatchObject(list);
    forgetView("D:\\");
    expect(viewFor("D:\\a")).toBeNull();
  });

  it("ignores This PC and broken entries", () => {
    rememberView("", tiles);
    expect(viewFor("")).toBeNull();
    items.set("folderViews", JSON.stringify({ "c:\\x": { view: "icons", sort: "name", desc: false } }));
    expect(viewFor("C:\\x")).toBeNull();
  });

  it("keeps how a folder is grouped, and drops a grouping it does not know", () => {
    rememberView("C:\\Photos", { ...tiles, group: "modified" });
    expect(viewFor("C:\\Photos")).toMatchObject({ group: "modified" });
    items.set("folderViews", items.get("folderViews")!.replace('"modified"}', '"colour"}'));
    expect(viewFor("C:\\Photos")).toBeNull();
  });

  it("keeps the size of the icons only when it is not the view's own", () => {
    rememberView("C:\\Photos", { view: "large", sort: "name", desc: false, size: 128 });
    expect(viewFor("C:\\Photos")).toMatchObject({ view: "large", size: 128 });
    rememberView("C:\\Photos", { view: "large", sort: "name", desc: false, size: null });
    expect(viewFor("C:\\Photos")).not.toHaveProperty("size");
  });
});
