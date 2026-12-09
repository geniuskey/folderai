import { expect, test } from "vitest";
import { shortcut } from "./os";

test("shortcuts read as each system writes them", () => {
  expect(shortcut("Ctrl+Shift+P", "windows")).toBe("Ctrl+Shift+P");
  expect(shortcut("Ctrl+Shift+P", "linux")).toBe("Ctrl+Shift+P");
  expect(shortcut("Ctrl+Shift+P", "macos")).toBe("⌘⇧P");
  expect(shortcut("Alt+←", "macos")).toBe("⌥←");
  expect(shortcut("Ctrl+\\", "macos")).toBe("⌘\\");
  expect(shortcut("F2", "macos")).toBe("F2");
});
