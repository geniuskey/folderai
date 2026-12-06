import { t } from "./i18n";
import type { Key } from "./i18n";

/** Adds FolderAI to Claude Code. */
export const claudeCodeCommand = (exe: string) => `claude mcp add folderai -- "${exe}" --mcp`;

/** FolderAI's entry in Claude Desktop's claude_desktop_config.json. */
export const claudeDesktopConfig = (exe: string) =>
  JSON.stringify({ mcpServers: { folderai: { command: exe, args: ["--mcp"] } } }, null, 2);

/** What the app says when an agent changed files or tags. */
export type McpChange = { tool: string; count: number };

const CHANGED: Record<string, Key> = {
  move: "mcpMoved", rename: "mcpRenamed", create_folder: "mcpCreated", recycle: "mcpRecycled",
  add_tag: "mcpTagged", remove_tag: "mcpTagged",
};

/** Tags are not in the undo history, so only file changes mention Ctrl+Z. */
export function mcpChangeText({ tool, count }: McpChange): string {
  const key = CHANGED[tool] ?? "mcpTagged";
  return key === "mcpTagged" ? t(key, count) : `${t(key, count)} ${t("mcpUndo")}`;
}

export const isTagChange = (tool: string) => tool === "add_tag" || tool === "remove_tag";
