import { expect, it } from "vitest";
import type { Settings } from "./api";
import { autoLoadModels, folderLines, fullPath, mergeSettings, readingMatches } from "./settings";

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

it("accepts copied folder paths and removes duplicates without damaging drive or share roots", () => {
  expect(folderLines(['  "C:\\문서" ', "c:/문서/", "", "C:\\", "C:/", "\\\\nas\\a", "\\\\NAS\\A\\"], true))
    .toEqual(["C:\\문서", "C:\\", "\\\\nas\\a"]);
  expect(folderLines(["/", "/Work/", "/Work", "/work"], false)).toEqual(["/", "/Work/", "/work"]);
  for (const path of ["C:\\", "d:/work", "\\\\nas\\share", "\0ffff"]) expect(fullPath(path, true)).toBe(true);
  for (const path of ["C:work", "work", "\\\\nas", "..\\work"]) expect(fullPath(path, true)).toBe(false);
  expect(fullPath("/home/me", false)).toBe(true);
  expect(fullPath("home/me", false)).toBe(false);
});

it("does not send headers automatically to a new address or while editing them", () => {
  const saved = { ...opened.ai, endpoint: "http://localhost:9000", headers: "X-Test: saved" };
  expect(autoLoadModels(saved, saved)).toBe(true);
  expect(autoLoadModels({ ...saved, endpoint: "http://localhost:8000" }, saved)).toBe(false);
  expect(autoLoadModels({ ...saved, headers: "X-Test: editing" }, saved)).toBe(false);
  expect(autoLoadModels({ ...saved, endpoint: "http://localhost:8000", headers: "" }, saved)).toBe(true);
});

it("allows immediate indexing only for the displayed folder and model settings", () => {
  const ai = { ...opened.ai, enabled: true, semantic: true, embeddingModel: "e", semanticFolders: ["C:\\docs"] };
  const saved = { ...opened, fullText: true, fullTextFolders: ["C:\\docs"], ai };
  expect(readingMatches({ ...saved, fullTextFolders: [" C:\\docs ", ""] }, saved, "fullText", true)).toBe(true);
  expect(readingMatches({ ...saved, fullTextFolders: [] }, saved, "fullText", true)).toBe(false);
  expect(readingMatches({ ...saved, showHidden: true }, saved, "semantic", true)).toBe(false);
  expect(readingMatches({ ...saved, ai: { ...ai, embeddingModel: "e2" } }, saved, "semantic", true)).toBe(false);
  expect(readingMatches({ ...saved, ai: { ...ai, model: "other" } }, saved, "semantic", true)).toBe(true);
});
