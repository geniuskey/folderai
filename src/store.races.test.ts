import { afterEach, expect, it, vi } from "vitest";
import { api } from "./api";
import { goToText, navigate, patch, showAnswerItem, tabs, type Tab } from "./store";
import type { Located, Summary } from "./api";

afterEach(() => {
  tabs.value = [];
  vi.restoreAllMocks();
});

it("ignores an older address resolution after another address is submitted", async () => {
  tabs.value = [{ id: 1, path: "home" } as Tab];
  let finish!: (result: { folder: string; select: null }) => void;
  vi.spyOn(api, "resolve").mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce(null);
  const first = goToText(1, "first");
  await goToText(1, "second");
  finish({ folder: "first", select: null });
  expect(await first).toBe(false);
  expect(tabs.peek()[0].path).toBe("home");
});

it("drops a presence reply when the tab now shows another scan", async () => {
  tabs.value = [{ id: 2, scan: { scan: 10 } } as Tab];
  vi.spyOn(api, "scanPresence").mockResolvedValue("present");
  const lookup = vi.spyOn(api, "scanNode");
  const pending = showAnswerItem(2, 10, 4);
  patch(2, { scan: { scan: 11 } as NonNullable<Tab["scan"]> });
  await pending;
  expect(lookup).not.toHaveBeenCalled();
});

it("reuses covered folders and drops an automatic scan superseded by navigation", async () => {
  const root = "C:\\root";
  const child = `${root}\\child`;
  const outside = "C:\\outside";
  const old = { scan: 10, root, status: "done" } as Summary;
  const focus = { scan: 10, path: child } as Located;
  const id = 3;
  tabs.value = [{ id, path: root, query: "", back: [], sort: "size", analysis: true, scan: old, scanStarting: null, listing: null } as Tab];
  vi.spyOn(api, "places").mockResolvedValue([]);
  vi.spyOn(api, "listOpen").mockResolvedValue({ listing: 1, total: 0, groups: [] });
  vi.spyOn(api, "listClose").mockResolvedValue(undefined);
  vi.spyOn(api, "scanLocate").mockImplementation(async (_, path) => path === child ? focus : null);
  const release = vi.spyOn(api, "scanRelease").mockResolvedValue(undefined);
  let finish!: (summary: Summary) => void;
  const start = vi.spyOn(api, "scanStart").mockImplementation(() => new Promise(resolve => { finish = resolve; }));

  await navigate(id, child);
  expect(tabs.peek()[0].focus).toBe(focus);
  expect(start).not.toHaveBeenCalled();

  await navigate(id, outside);
  expect(start).toHaveBeenCalledExactlyOnceWith(outside);
  await navigate(id, child);
  finish({ scan: 11, root: outside, status: "running" } as Summary);
  await vi.waitFor(() => expect(release).toHaveBeenCalledExactlyOnceWith(11));
  expect(tabs.peek()[0].scan).toBe(old);
  expect(tabs.peek()[0].focus).toBe(focus);
});
