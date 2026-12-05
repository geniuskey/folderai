import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api } from "./api";
import type { Row } from "./api";
import { layout } from "./layout";
import { activeId, canReopenTab, closeOtherTabs, closeTab, tabs, type Tab } from "./store";
import { endTextEdit, textEdit } from "./ui/TextEditor";

vi.mock("./ui/Icon", () => ({ Glyph: () => null }));

const tab = (id: number) => ({ id, listing: id * 10, search: null, agent: null, scan: null, chat: [], query: "" }) as unknown as Tab;

beforeEach(() => {
  layout.value = { ...layout.peek(), previewPane: true };
  vi.spyOn(api, "listClose").mockResolvedValue(undefined);
});

afterEach(() => {
  endTextEdit();
  tabs.value = [];
  vi.restoreAllMocks();
});

/** Discards the changes, as the editor's button does. */
function discard() {
  const confirm = textEdit.peek()?.confirm;
  endTextEdit();
  if (typeof confirm === "function") confirm();
}

it("asks before closing a tab with unsaved text, and closes it once discarded", () => {
  tabs.value = [tab(1), tab(2)];
  activeId.value = 2;
  textEdit.value = { tab: 1, row: {} as Row, key: "", dirty: true };
  closeTab(1);
  expect(tabs.peek().map((x) => x.id)).toEqual([1, 2]);
  expect(activeId.peek()).toBe(1);
  expect(typeof textEdit.peek()?.confirm).toBe("function");
  expect(api.listClose).not.toHaveBeenCalled();

  discard();
  expect(tabs.peek().map((x) => x.id)).toEqual([2]);
  expect(api.listClose).toHaveBeenCalledExactlyOnceWith(10);
});

it("keeps the last tab and its listing while the window may still stay open", () => {
  tabs.value = [tab(1)];
  activeId.value = 1;
  textEdit.value = { tab: 1, row: {} as Row, key: "", dirty: true };
  const before = canReopenTab();
  closeTab(1);
  expect(tabs.peek().map((x) => x.id)).toEqual([1]);
  expect(api.listClose).not.toHaveBeenCalled();
  expect(canReopenTab()).toBe(before);
});

it("closes no other tab until unsaved text in one of them is discarded", () => {
  tabs.value = [tab(1), tab(2), tab(3)];
  activeId.value = 1;
  textEdit.value = { tab: 3, row: {} as Row, key: "", dirty: true };
  closeOtherTabs(1);
  expect(tabs.peek().map((x) => x.id)).toEqual([1, 2, 3]);
  expect(activeId.peek()).toBe(3);

  discard();
  expect(tabs.peek().map((x) => x.id)).toEqual([1]);
  expect(activeId.peek()).toBe(1);
});

it("closes a tab whose text is saved without asking", () => {
  tabs.value = [tab(1), tab(2)];
  textEdit.value = { tab: 1, row: {} as Row, key: "", dirty: false };
  closeTab(1);
  expect(tabs.peek().map((x) => x.id)).toEqual([2]);
});
