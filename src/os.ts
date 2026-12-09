export type Os = "windows" | "macos" | "linux";

/** Named by Tauri at build time; otherwise (`pnpm dev:web`, tests) read from
 * the browser, Windows unless it says otherwise. */
export const OS: Os =
  __PLATFORM__ === "windows" ? "windows"
  : __PLATFORM__ === "darwin" ? "macos"
  : __PLATFORM__ === "linux" ? "linux"
  : /Macintosh/.test(navigator.userAgent) ? "macos"
  : /X11|Wayland|Linux (x86|aarch|arm)/.test(navigator.userAgent) ? "linux"
  : "windows";

/** Explorer's menus and dialogs, network drives, sync providers and the like. */
export const WINDOWS = OS === "windows";
export const MAC = OS === "macos";

/** Finder on macOS, the desktop's file manager on Linux: what the app sits beside there. */
export const fileManager = (show: boolean) =>
  MAC ? (show ? "revealInFinder" : "openInFinder") : show ? "revealInFiles" : "openInFiles";

/** A shortcut as written in the code ("Ctrl+Shift+P") as this system shows
 * it: on macOS ⌘ stands for Ctrl, which the key handlers take as the same. */
export function shortcut(keys: string, os: Os = OS): string {
  if (os !== "macos") return keys;
  return keys.replace(/\b(Ctrl|Alt|Shift)\+/g, (_, k: string) => ({ Ctrl: "⌘", Alt: "⌥", Shift: "⇧" })[k]!);
}
