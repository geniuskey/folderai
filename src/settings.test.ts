import { expect, it } from "vitest";
import type { Settings } from "./api";
import { mergeSettings } from "./settings";

const opened = {
  showHidden: false, tray: true, network: ["\\\\nas\\a"], indexExclude: ["x"],
  ai: { autoApply: true, model: "a", headers: "" }, preview: { types: { ini: "text", log: "text" } },
} as unknown as Settings;

it("keeps what changed elsewhere while the settings were open", () => {
  const now = {
    ...opened, network: ["\\\\nas\\a", "\\\\nas\\b"], showHidden: true, ai: { ...opened.ai, autoApply: false },
    preview: { ...opened.preview, types: { ...opened.preview.types, cfg: "text" } },
  } as Settings;
  expect(mergeSettings(opened, opened, now)).toEqual(now);
  const draft = { ...opened, tray: false, ai: { ...opened.ai, model: "b" } };
  expect(mergeSettings(opened, draft, now)).toEqual({ ...now, tray: false, ai: { ...now.ai, model: "b" } });
});

it("takes what the user changed, also to less than there was", () => {
  const { log: _, ...types } = opened.preview.types;
  const draft = { ...opened, indexExclude: [], preview: { ...opened.preview, types } } as Settings;
  const now = { ...opened, indexExclude: ["x", "y"] } as Settings;
  expect(mergeSettings(opened, draft, now)).toEqual({ ...opened, indexExclude: [], preview: { ...opened.preview, types: { ini: "text" } } });
});
