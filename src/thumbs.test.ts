import { describe, expect, it } from "vitest";
import type { Row } from "./api";
import { fitPanes } from "./split";
import { showsThumbnails, thumbQuery, ThumbQueue } from "./thumbs";

function deferred() {
  const loads = new Map<string, (ok: boolean) => void>();
  const started: string[] = [];
  const load = (key: string) =>
    new Promise<boolean>((resolve) => {
      started.push(key);
      loads.set(key, resolve);
    });
  return { load, loads, started };
}

const flush = () => new Promise((r) => setTimeout(r, 0));

describe("thumbnail queue", () => {
  it("loads a few at a time and drops what is cancelled before it starts", async () => {
    const { load, loads, started } = deferred();
    const queue = new ThumbQueue(load, 2);
    const got: string[] = [];
    queue.request("a", () => got.push("a"));
    queue.request("b", () => got.push("b"));
    const cancelC = queue.request("c", () => got.push("c"));
    queue.request("d", () => got.push("d"));
    expect(started).toEqual(["a", "b"]);
    cancelC();
    loads.get("a")!(true);
    await flush();
    expect(started).toEqual(["a", "b", "d"]);
    expect(got).toEqual(["a"]);
    expect(queue.pending).toBe(0);
  });

  it("finishes a started request even if nobody waits, and remembers it", async () => {
    const { load, loads, started } = deferred();
    const queue = new ThumbQueue(load, 1);
    const cancel = queue.request("a", () => {
      throw new Error("not called");
    });
    cancel();
    loads.get("a")!(false);
    await flush();
    expect(queue.result("a")).toBe(false);
    let answer: boolean | undefined;
    queue.request("a", (ok) => (answer = ok));
    expect(answer).toBe(false);
    expect(started).toEqual(["a"]);
  });

  it("shares one load between requests for the same image", async () => {
    const { load, loads, started } = deferred();
    const queue = new ThumbQueue(load, 4);
    const got: boolean[] = [];
    queue.request("a", (ok) => got.push(ok));
    queue.request("a", (ok) => got.push(ok));
    loads.get("a")!(true);
    await flush();
    expect(started).toEqual(["a"]);
    expect(got).toEqual([true, true]);
  });

  it("forgets the least recently used results first", async () => {
    const queue = new ThumbQueue(async () => true, 4, 2);
    for (const key of ["a", "b"]) queue.request(key, () => {});
    await flush();
    expect(queue.result("a")).toBe(true);
    queue.request("c", () => {});
    await flush();
    expect(queue.result("b")).toBeUndefined();
    expect(queue.result("a")).toBe(true);
    expect(queue.result("c")).toBe(true);
  });
});

describe("thumbnails", () => {
  const row = (change: Partial<Row>): Row => ({
    index: 0, path: "C:\\a.jpg", name: "a.jpg", ext: "jpg", kind: "file", folder: false, ownIcon: false,
    typeName: null, size: { state: "known", bytes: 10 }, modified: 5, mark: null, cloud: null, location: null, ...change,
  });

  it("are only for icon views, unless icons are wanted", () => {
    expect(showsThumbnails("large", false)).toBe(true);
    expect(showsThumbnails("tiles", false)).toBe(true);
    expect(showsThumbnails("details", false)).toBe(false);
    expect(showsThumbnails("small", false)).toBe(true);
    expect(showsThumbnails("small", true)).toBe(false);
    expect(showsThumbnails("huge", true)).toBe(false);
  });

  it("change their address with the file, and folders have none", () => {
    const a = thumbQuery(row({}), 96)!;
    expect(a).toContain("size=96");
    expect(thumbQuery(row({ modified: 6 }), 96)).not.toBe(a);
    expect(thumbQuery(row({ size: { state: "known", bytes: 11 } }), 96)).not.toBe(a);
    expect(thumbQuery(row({ folder: true, size: { state: "uncomputed" } }), 96)).not.toBeNull();
    expect(thumbQuery(row({ kind: "link" }), 96)).toBeNull();
    expect(thumbQuery(row({ size: { state: "denied" } }), 96)).toBeNull();
  });
});

describe("split view", () => {
  it("puts a tab chosen elsewhere in the active pane", () => {
    expect(fitPanes([1, 2], 0, 3, [1, 2, 3])).toEqual([3, 2]);
    expect(fitPanes([1, 2], 1, 3, [1, 2, 3])).toEqual([1, 3]);
  });

  it("keeps the panes when one of them becomes active", () => {
    const now = [1, 2] as const;
    expect(fitPanes(now, 0, 2, [1, 2, 3])).toBe(now);
  });

  it("gives a closed pane the next tab, or ends the split", () => {
    expect(fitPanes([1, 2], 0, 1, [1, 3, 4])).toEqual([1, 3]);
    expect(fitPanes([1, 2], 1, 2, [3, 2])).toEqual([3, 2]);
    expect(fitPanes([1, 2], 0, 1, [1])).toBeNull();
  });
});
