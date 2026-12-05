import { convertFileSrc } from "@tauri-apps/api/core";
import type { Row } from "./api";
import type { View } from "./layout";

/** Views whose icons are large enough for a thumbnail, as in Explorer. */
const THUMB_VIEWS: ReadonlySet<View> = new Set(["huge", "large", "medium", "tiles"]);

export const showsThumbnails = (view: View, iconsOnly: boolean) => !iconsOnly && THUMB_VIEWS.has(view);

type Thumbed = Pick<Row, "path" | "folder" | "kind" | "size" | "modified">;

/**
 * Files whose size is known have thumbnails, and folders with pictures in
 * them, which Windows draws as a folder with one of them peeking out.
 */
export function thumbQuery(row: Thumbed, px: number): string | null {
  if (row.kind === "link" || (!row.folder && row.size.state !== "known")) return null;
  const len = row.folder ? 0 : row.size.state === "known" ? row.size.bytes : 0;
  const args = { path: row.path, modified: String(row.modified ?? 0), len: String(len), size: String(px) };
  return String(new URLSearchParams(args));
}

export function thumbSource(row: Thumbed, px: number): string | null {
  const query = thumbQuery(row, px);
  return query && `${convertFileSrc("", "thumb")}?${query}`;
}

type Done = (ok: boolean) => void;

/**
 * Loads a few thumbnails at a time, and remembers which ones exist. A request
 * that is cancelled before it starts is dropped, so rows scrolled past cost
 * nothing. One that has started still finishes and is remembered.
 */
export class ThumbQueue {
  private known = new Map<string, boolean>();
  private waiting = new Map<string, Set<Done>>();
  private running = new Map<string, Set<Done>>();

  constructor(
    private readonly load: (key: string) => Promise<boolean>,
    private readonly limit = 4,
    private readonly max = 2000,
  ) {}

  /** Whether it has a thumbnail, if that is known. */
  result(key: string): boolean | undefined {
    const ok = this.known.get(key);
    if (ok !== undefined) {
      this.known.delete(key);
      this.known.set(key, ok);
    }
    return ok;
  }

  /** Returns a function that cancels the request. */
  request(key: string, done: Done): () => void {
    const ok = this.result(key);
    if (ok !== undefined) {
      done(ok);
      return () => {};
    }
    const listeners = this.running.get(key) ?? this.waiting.get(key) ?? new Set<Done>();
    listeners.add(done);
    if (!this.running.has(key)) this.waiting.set(key, listeners);
    this.next();
    return () => {
      listeners.delete(done);
      if (listeners.size === 0 && this.waiting.get(key) === listeners) this.waiting.delete(key);
    };
  }

  get pending() {
    return this.waiting.size;
  }

  get active() {
    return this.running.size;
  }

  private next() {
    while (this.running.size < this.limit && this.waiting.size > 0) {
      const [key, listeners] = this.waiting.entries().next().value!;
      this.waiting.delete(key);
      this.running.set(key, listeners);
      this.load(key).then(
        (ok) => this.finish(key, ok),
        () => this.finish(key, false),
      );
    }
  }

  private finish(key: string, ok: boolean) {
    const listeners = this.running.get(key);
    this.running.delete(key);
    this.known.set(key, ok);
    while (this.known.size > this.max) this.known.delete(this.known.keys().next().value!);
    for (const done of listeners ?? []) done(ok);
    this.next();
  }
}

/** The image is decoded once here, so the list then shows it from the cache. */
const loadImage = (src: string) =>
  new Promise<boolean>((resolve) => {
    const img = new Image();
    img.onload = () => resolve(img.naturalWidth > 0);
    img.onerror = () => resolve(false);
    img.src = src;
  });

export const thumbs = new ThumbQueue(loadImage);
