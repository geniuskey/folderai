import { describe, expect, it } from "vitest";
import { COMPACT_AT, KEEP_RECENT, toCompact } from "./store";
import type { Message } from "./store";

const reply = { text: "", trail: [], looked: [], plan: [], next: [], choices: [], proposed: false, rejected: [], draft: null };
const message = (id: number, root = "C:\\a"): Message =>
  ({ id, root, user: `q${id}`, reply, error: null, state: "open", off: [], done: 0 }) as unknown as Message;
const chat = (n: number, root?: string) => Array.from({ length: n }, (_, i) => message(i + 1, root));

describe("when the chat is summed up", () => {
  it("waits until there are more exchanges than it keeps, then sums up all but the recent ones", () => {
    expect(toCompact(chat(COMPACT_AT), null, "C:\\a").old).toEqual([]);
    const { open, old } = toCompact(chat(COMPACT_AT + 1), null, "C:\\a");
    expect(open.length).toBe(COMPACT_AT + 1);
    expect(old.map((m) => m.id)).toEqual(Array.from({ length: COMPACT_AT + 1 - KEEP_RECENT }, (_, i) => i + 1));
  });

  it("counts only what the summary of the same folder does not cover", () => {
    const summary = { root: "C:\\a", text: "s", upTo: 5 };
    const { open, old } = toCompact(chat(COMPACT_AT + 1), summary, "C:\\a");
    expect(open.map((m) => m.id)).toEqual([6, 7, 8, 9]);
    expect(old).toEqual([]);
    // Another folder's summary does not count, nor do its exchanges.
    expect(toCompact(chat(3), summary, "C:\\b").open).toEqual([]);
    expect(toCompact(chat(3), { ...summary, root: "C:\\b" }, "C:\\a").open.length).toBe(3);
  });

  it("sums up all but the last when asked", () => {
    expect(toCompact(chat(3), null, "C:\\a", true).old.map((m) => m.id)).toEqual([1, 2]);
    expect(toCompact(chat(1), null, "C:\\a", true).old).toEqual([]);
  });
});
