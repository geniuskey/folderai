import { afterEach, expect, it, vi } from "vitest";
import { api } from "./api";
import { goToText, patch, showAnswerItem, tabs, type Tab } from "./store";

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
