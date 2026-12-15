import { afterEach, expect, it, vi } from "vitest";
import { api } from "./api";
import { locale } from "./i18n";
import { createShortcuts } from "./store";

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it("leaves the place for the target's name in the shortcut's name", async () => {
  locale.value = "ko";
  // The call fails on purpose, before anything is reloaded, and the failure is shown.
  vi.stubGlobal("window", { setTimeout: () => 0 });
  const made = vi.spyOn(api, "createShortcuts").mockRejectedValue(new Error("not run"));
  await createShortcuts(1, ["C:\\보고서.docx"], "C:\\");
  expect(made).toHaveBeenCalledWith(["C:\\보고서.docx"], "C:\\", "{0} - 바로 가기");
});
