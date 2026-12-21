import { afterEach, describe, expect, it, vi } from "vitest";
import { api } from "./api";
import type { AgentReply, Batch, Step } from "./api";
import { askAgent, COMPACT_AT, decideAgent, KEEP_RECENT, MAX_CHAT, remember, stopAgent, tabs, tickAgent, toCompact } from "./store";
import type { Message, Tab } from "./store";

const reply: AgentReply = {
  text: "", trail: [], looked: [], batches: [], plan: [], next: [], choices: [], proposed: false, rejected: [], links: [],
};
const message = (id: number, root = "C:\\a"): Message => ({ id, root, user: `q${id}`, reply, error: null });
const chat = (n: number, root?: string) => Array.from({ length: n }, (_, i) => message(i + 1, root));
const step = (from: string, folder: string): Step =>
  ({ op: "move", path: from, from, folder, name: from, kind: "file", size: 1, renumbered: false, files: null });
const draft = (...steps: Step[]) => ({ root: "C:\\a", steps, newFolders: [], recyclesSources: false });
const batch = (change: Partial<Batch>, ...steps: Step[]): Batch =>
  ({ plan: draft(...steps), picked: steps.map((_, i) => i), done: steps.length, failures: [], declined: false, ...change });

afterEach(() => {
  tabs.value = [];
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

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

describe("what the model is reminded of", () => {
  const told = (...batches: Batch[]) =>
    remember({ user: "q", reply: { ...reply, text: "done", plan: [{ step: "one", done: true }], batches } });

  it("has the changes that were made, without those left out or turned down", () => {
    const made = batch({ picked: [1], done: 1 }, step("a", "x"), step("b", "x"));
    const declined = batch({ declined: true, picked: [], done: 0 }, step("c", "y"));
    expect(told(made, declined)).toEqual({ user: "q", reply: "done\nPlan: [x] one", changes: ["b -> x/b"], applied: true });
  });

  it("has what was turned down when nothing was made", () => {
    const declined = batch({ declined: true, picked: [], done: 0 }, step("c", "y"));
    expect(told(declined)).toMatchObject({ changes: ["c -> y/c"], applied: false });
    expect(remember({ user: "q", reply: null })).toEqual({ user: "q", reply: "", changes: [], applied: false });
  });
});

describe("a request to the assistant", () => {
  const tab = () => tabs.peek()[0];
  const start = () => {
    tabs.value = [{
      id: 1, path: "C:\\a", query: "", error: null, chat: [], summary: null, agent: null, queued: [], attached: [], prompt: "",
      selected: new Set(), onlySelected: true, listing: null,
    } as unknown as Tab];
    vi.spyOn(api, "agentStart").mockResolvedValue(7);
    vi.spyOn(api, "jobStatus").mockResolvedValue(null);
    vi.spyOn(api, "jobCancel").mockResolvedValue(undefined);
    const asked: ((reply: AgentReply) => void)[] = [];
    const ask = vi.spyOn(api, "agentAsk").mockImplementation(() => new Promise((resolve) => asked.push(resolve)));
    return { asked, ask };
  };

  it("waits its turn while another one runs, and is sent once that is done", async () => {
    const { asked, ask } = start();
    void askAgent(1, "first");
    void askAgent(1, "second");
    void askAgent(1, "third");
    const root = "C:\\a";
    expect(tab().queued).toEqual([{ text: "second", root }, { text: "third", root }]);
    await vi.waitFor(() => expect(asked.length).toBe(1));
    asked[0]({ ...reply, text: "one" });
    await vi.waitFor(() => expect(asked.length).toBe(2));
    expect(tab().queued).toEqual([{ text: "third", root }]);
    expect(tab().chat.map((m) => [m.user, m.reply?.text])).toEqual([["first", "one"], ["second", undefined]]);
    // The first exchange is part of what the second one starts from.
    expect(ask.mock.calls[1][5]).toEqual([{ user: "first", reply: "one", changes: [], applied: false }]);
    stopAgent(1);
    expect(tab()).toMatchObject({ agent: null, queued: [], prompt: "third" });
    expect(tab().chat[1].error?.code).toBe("cancelled");
  });

  it("is not sent about another folder than it was typed in", async () => {
    vi.stubGlobal("window", globalThis);
    for (const elsewhere of [{ path: "C:\\b" }, { query: "x" }]) {
      const { asked, ask } = start();
      ask.mockClear();
      void askAgent(1, "first");
      void askAgent(1, "delete the temp files");
      await vi.waitFor(() => expect(asked.length).toBe(1));
      tabs.value = [{ ...tab(), ...elsewhere, prompt: "typing" }];
      asked[0](reply);
      await vi.waitFor(() => expect(tab().agent).toBeNull());
      expect(tab()).toMatchObject({ queued: [], prompt: "delete the temp files\ntyping" });
      expect(ask).toHaveBeenCalledTimes(1);
    }
  });

  it("keeps only the latest exchanges, and asks only for events it has not seen", async () => {
    const { asked } = start();
    tabs.value = [{ ...tab(), chat: chat(MAX_CHAT) }];
    const status = vi.spyOn(api, "jobStatus").mockResolvedValue({
      done: 0, items: 0, copied: 0, bytes: null, current: "", trail: [{ type: "say", text: "hi" }],
    });
    vi.spyOn(api, "agentStart").mockResolvedValue(8);
    const seen = () => status.mock.calls.flatMap(([job, from]) => (job === 8 ? [from] : []));
    void askAgent(1, "more");
    expect(tab().chat.map((m) => m.id)).toEqual(Array.from({ length: MAX_CHAT }, (_, i) => i + 2));
    await vi.waitFor(() => expect(seen().length).toBeGreaterThan(1));
    expect(seen().slice(0, 2)).toEqual([0, 1]);
    asked[0](reply);
    await vi.waitFor(() => expect(tab().agent).toBeNull());
  });

  it("makes only the changes that stay ticked, once", async () => {
    const { asked } = start();
    const pending = draft(step("a", "x"), step("b", "x"), step("c", "x"));
    vi.spyOn(api, "jobStatus").mockResolvedValue({ done: 0, items: 0, copied: 0, bytes: null, current: "", pending: true });
    vi.spyOn(api, "agentPending").mockResolvedValue(pending);
    const decide = vi.spyOn(api, "agentDecide").mockResolvedValue(undefined);
    void askAgent(1, "sort");
    await vi.waitFor(() => expect(tab().agent?.pending).toBe(pending));
    tickAgent(1, [1], false);
    decideAgent(1, true);
    decideAgent(1, true);
    expect(decide).toHaveBeenCalledExactlyOnceWith(7, [0, 2]);
    // Until the app has taken the decision, the same changes are not shown again.
    await new Promise((r) => setTimeout(r, 300));
    expect(tab().agent?.pending).toBeNull();
    asked[0](reply);
    await vi.waitFor(() => expect(tab().agent).toBeNull());
  });
});
