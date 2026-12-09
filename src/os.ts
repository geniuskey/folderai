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
