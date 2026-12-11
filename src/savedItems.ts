import { signal } from "@preact/signals";

type Item =
  | { kind: "search"; name: string; path: string; query: string; folder?: string; display?: string }
  | { kind: "workspace"; name: string; tabs: { path: string; query: string }[]; active: number }
  | { kind: "recipe"; name: string; prompt: string };

const prefix = "folderai.saved.";
function read() {
  const items: (Item & { key: string })[] = [];
  for (let i = 0; i < localStorage.length; i++) {
    const key = localStorage.key(i);
    if (!key?.startsWith(prefix)) continue;
    try {
      const item = JSON.parse(localStorage.getItem(key) ?? "null");
      if (typeof item?.name !== "string") continue;
      if (item.kind === "search" && typeof item.path === "string" && typeof item.query === "string" ||
          item.kind === "workspace" && Number.isInteger(item.active) && Array.isArray(item.tabs) &&
          item.tabs.length > 0 && item.tabs.every((tab: { path?: unknown; query?: unknown } | null) =>
            typeof tab?.path === "string" && typeof tab.query === "string") ||
          item.kind === "recipe" && typeof item.prompt === "string") items.push({ ...item, key });
    } catch { /* Ignore a damaged entry. */ }
  }
  return items.sort((a, b) => a.name.localeCompare(b.name));
}

export const savedItems = signal(typeof localStorage === "undefined" ? [] : read());
if (typeof window !== "undefined") window.addEventListener("storage", (event) => {
  if (!event.key || event.key.startsWith(prefix)) savedItems.value = read();
});

export function saveItem(item: Item) {
  localStorage.setItem(prefix + crypto.randomUUID(), JSON.stringify(item));
  savedItems.value = read();
}

/** Changes what is kept under a key, such as a workspace's name or tabs. */
export function updateItem(key: string, change: Partial<Item>) {
  const item = savedItems.peek().find((saved) => saved.key === key);
  if (!item) return;
  const { key: _, ...kept } = item;
  localStorage.setItem(key, JSON.stringify({ ...kept, ...change }));
  savedItems.value = read();
}

export function removeItem(key: string) {
  localStorage.removeItem(key);
  savedItems.value = read();
}
