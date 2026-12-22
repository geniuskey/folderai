import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { activeId, busy, createFolder, finish, renaming, start, tabs, type Tab } from "./store";
import { api, type Report } from "./api";

vi.mock("@tauri-apps/api/event", () => ({ emit: async () => {}, listen: async () => () => {} }));
vi.mock("@tauri-apps/api/window", () => ({ getCurrentWindow: () => ({ label: "main" }) }));

const here = "C:\\here";
const gone = "\\\\nas\\gone";
const report = { created: [`${here}\\new`], failures: [], skipped: 0, cancelled: false, done: 1 } as unknown as Report;
const tab = (id: number, path: string, loading = false) =>
  ({ id, path, query: "", place: { path, parent: null }, back: [], forward: [], queued: [], selected: new Set([0]), cursor: 0,
    listing: id, total: 1, groups: [], error: null, loading, sort: "name", desc: false, scan: null, search: null, git: null }) as unknown as Tab;

let asked: string[];
beforeEach(() => {
  vi.useFakeTimers();
  asked = [];
  let listing = 100;
  vi.spyOn(api, "places").mockImplementation(async (paths) => paths.map((path) => ({ path, parent: null }) as never));
  vi.spyOn(api, "listPaths").mockResolvedValue([]);
  vi.spyOn(api, "listFind").mockResolvedValue([0]);
  vi.spyOn(api, "listClose").mockResolvedValue(undefined);
  vi.spyOn(api, "listPage").mockResolvedValue([{ path: `${here}\\new`, name: "new", kind: "dir" } as never]);
  vi.spyOn(api, "gitStatus").mockResolvedValue(null);
  vi.spyOn(api, "drives").mockResolvedValue([]);
  vi.spyOn(api, "historyAvailable").mockResolvedValue({} as never);
  // The server never answers.
  vi.spyOn(api, "listOpen").mockImplementation((path) => {
    asked.push(path);
    return path === gone ? new Promise(() => {}) : Promise.resolve({ listing: listing++, total: 1, groups: [] });
  });
});

afterEach(() => {
  tabs.value = [];
  renaming.value = null;
  vi.useRealTimers();
  vi.restoreAllMocks();
});

it("does not hold up an operation for a server that is gone in another tab", async () => {
  tabs.value = [tab(1, here), tab(2, gone)];
  activeId.value = 1;
  const before = Date.now();
  await finish(1, report, here);
  expect(Date.now()).toBe(before);
  expect(tabs.peek()[0]).toMatchObject({ loading: false, listing: expect.any(Number) });
  expect(asked.toSorted()).toEqual([here, gone].toSorted());
  // It is not asked again while it has yet to answer.
  await finish(1, report, here);
  expect(asked.filter((path) => path === gone)).toHaveLength(1);
});

it("gives up waiting for the open folder, and does not rename an item of its old list", async () => {
  tabs.value = [tab(3, gone)];
  activeId.value = 3;
  vi.spyOn(api, "createFolder").mockResolvedValue(report);
  const made = createFolder(3);
  await vi.advanceTimersByTimeAsync(1000);
  expect(busy.peek()).toBe(true);
  await vi.advanceTimersByTimeAsync(2000);
  await made;
  expect(busy.peek()).toBe(false);
  expect(renaming.peek()).toBe(null);
  expect(tabs.peek()[0].loading).toBe(true);
});

it("names a new folder once it is listed", async () => {
  tabs.value = [tab(4, here), tab(5, gone)];
  activeId.value = 4;
  vi.spyOn(api, "createFolder").mockResolvedValue(report);
  await createFolder(4);
  expect(renaming.peek()).toMatchObject({ tab: 4, text: "new" });
});

it("starts with the folder in view while a restored tab waits for its server", async () => {
  const page = { documentElement: { style: { setProperty() {} }, dataset: {}, lang: "" }, hasFocus: () => false, addEventListener() {}, getElementById: () => null };
  const kept: Record<string, string> = { session: JSON.stringify({ paths: [gone, here], active: 1 }) };
  vi.stubGlobal("document", page);
  vi.stubGlobal("window", Object.assign(Object.create(globalThis), { addEventListener() {}, setTimeout: () => 0 }));
  vi.stubGlobal("localStorage", { getItem: (key: string) => kept[key] ?? null, setItem() {}, removeItem() {} });
  vi.spyOn(api, "boot").mockResolvedValue({
    settings: { start: "restore", language: "en", favorites: [], autoUpdate: false }, drives: [], home: here, koreanSystem: false,
    accent: null, version: "1", handoff: null, splash: true, first: true, portable: false, store: false, flatpak: false,
  } as never);
  vi.spyOn(api, "newTypes").mockResolvedValue([]);
  vi.spyOn(api, "watch").mockResolvedValue(undefined);
  vi.spyOn(api, "recentAdd").mockResolvedValue(undefined);
  vi.spyOn(api, "clipboardRead").mockResolvedValue(null as never);
  let started = false;
  void start().then(() => (started = true));
  await vi.advanceTimersByTimeAsync(2500);
  expect(started).toBe(true);
  expect(tabs.peek().map(({ path, loading }) => [path, loading])).toEqual([[gone, true], [here, false]]);
  expect(activeId.peek()).toBe(tabs.peek()[1].id);
  vi.unstubAllGlobals();
});
