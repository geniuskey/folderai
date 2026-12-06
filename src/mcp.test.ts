import { describe, expect, it } from "vitest";
import { locale } from "./i18n";
import { claudeCodeCommand, claudeDesktopConfig, mcpChangeText } from "./mcp";

const exe = "C:\\Users\\me\\AppData\\Local\\FolderAI\\folderai.exe";

describe("commands for agents", () => {
  it("quotes the program for Claude Code", () => {
    expect(claudeCodeCommand(exe)).toBe(`claude mcp add folderai -- "${exe}" --mcp`);
  });

  it("gives Claude Desktop JSON that names the program as it is", () => {
    const config = JSON.parse(claudeDesktopConfig(exe));
    expect(config).toEqual({ mcpServers: { folderai: { command: exe, args: ["--mcp"] } } });
  });
});

describe("what agents changed", () => {
  it("says how many items and how to undo file changes", () => {
    locale.value = "ko";
    expect(mcpChangeText({ tool: "move", count: 3 })).toBe("외부 에이전트가 3개 항목을 옮겼습니다 (Ctrl+Z로 되돌리기)");
    locale.value = "en";
    expect(mcpChangeText({ tool: "recycle", count: 2 })).toBe("An external agent moved 2 items to the Recycle Bin (Ctrl+Z to undo)");
    expect(mcpChangeText({ tool: "add_tag", count: 1 })).not.toContain("Ctrl+Z");
  });
});
