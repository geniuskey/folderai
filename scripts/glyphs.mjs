// Remakes src/ui/glyphPaths.ts, the toolbar glyphs outside Windows, from
// Fluent UI System Icons (MIT): `node scripts/glyphs.mjs <dir of @fluentui/svg-icons>`.
// Windows draws the same names with Segoe Fluent Icons, which only it has.
import fs from "node:fs";
import path from "node:path";

const FLUENT = {
  back: "arrow_left", forward: "arrow_right", up: "arrow_up", refresh: "arrow_clockwise", settings: "settings",
  add: "add", close: "dismiss", cut: "cut", copy: "copy", paste: "clipboard_paste", rename: "rename", trash: "delete",
  sort: "arrow_sort", details: "text_bullet_list_ltr", huge: "grid", large: "square_multiple", medium: "grid",
  small: "apps_list", list: "list", tiles: "apps", content: "content_view", compact: "line_horizontal_3",
  sidebar: "panel_left", checkboxes: "checkbox_checked", extensions: "document", hidden: "eye_off", path: "link",
  pin: "pin", unpin: "pin_off", pinned: "pin", pinnedFill: "pin", right: "chevron_right", down: "chevron_down",
  ascending: "chevron_up", search: "search", smart: "sparkle", stop: "stop", chat: "chat", newWindow: "window_new",
  left: "chevron_left", location: "location", wrench: "wrench", undo: "arrow_undo", redo: "arrow_redo",
  more: "more_horizontal", monitor: "desktop", check: "checkmark", open: "open", launch: "rocket", newTab: "tab_add",
  pie: "data_pie", diagnose: "stethoscope", warning: "warning", palette: "color", preview: "eye", wrap: "text_wrap",
  terminal: "window_console", textFile: "document_text", fullscreen: "full_screen_maximize", selectNone: "select_all_off",
  archive: "archive", splitView: "split_vertical", tag: "tag", compare: "arrow_swap", edit: "edit", pen: "pen",
  highlighter: "highlight", rectangle: "rectangle_landscape", arrow: "arrow_right", text: "text_t", crop: "crop",
  rotate: "arrow_rotate_clockwise", save: "save", saveCopy: "save_copy", info: "info", help: "question_circle",
  link: "link", invert: "arrow_swap", network: "globe", disconnect: "plug_disconnected", openWith: "open",
  shield: "shield", picture: "image", eject: "arrow_eject", cloud: "cloud", onDevice: "checkmark_circle",
  keepOnDevice: "checkmark_circle", group: "group", folder: "folder", history: "history", fit: "arrow_fit",
  memo: "note", minimize: "subtract", maximize: "maximize", restore: "square_multiple", chromeClose: "dismiss",
  share: "share", actions: "flash",
};
const FILLED = new Set(["pinnedFill", "keepOnDevice"]);

const [dir] = process.argv.slice(2);
if (!dir) throw new Error("usage: node scripts/glyphs.mjs <@fluentui/svg-icons dir>");
const out = {};
const missing = [];
for (const [name, icon] of Object.entries(FLUENT)) {
  const file = path.join(dir, "icons", `${icon}_20_${FILLED.has(name) ? "filled" : "regular"}.svg`);
  if (!fs.existsSync(file)) { missing.push(`${name} → ${path.basename(file)}`); continue; }
  const svg = fs.readFileSync(file, "utf8");
  if (!svg.includes('viewBox="0 0 20 20"')) throw new Error(`${file}: not 20×20`);
  out[name] = [...svg.matchAll(/<path[^>]* d="([^"]+)"/g)].map((m) => m[1]).join(" ");
}
if (missing.length) throw new Error("no such icons:\n" + missing.join("\n"));
const version = JSON.parse(fs.readFileSync(path.join(dir, "package.json"), "utf8")).version;
const lines = Object.entries(out).map(([k, d]) => `  ${k}: ${JSON.stringify(d)},`);
fs.writeFileSync(path.resolve(import.meta.dirname, "../src/ui/glyphPaths.ts"),
  `// Made by scripts/glyphs.mjs from Fluent UI System Icons ${version} (MIT, Microsoft): do not edit.\n` +
  `import type { GlyphName } from "./Icon";\n\n/** 20×20 paths of the glyphs, for systems without Segoe Fluent Icons. */\n` +
  `export const GLYPH_PATHS: Record<GlyphName, string> = {\n${lines.join("\n")}\n};\n`);
console.log(`${lines.length} glyphs`);
