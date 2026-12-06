import { describe, expect, it } from "vitest";
import type { DiagnoseWhat, Drive, DriveReport, Finding } from "./api";
import { driveOf, findingAbout, findingName, masked, reclaimable, shareText, sizeLeft } from "./diagnose";
import { messages } from "./i18n";

const finding = (what: DiagnoseWhat, safety: Finding["safety"], parts: [string, number][], more: Partial<Finding> = {}): Finding => ({
  what, label: null, safety, size: parts.reduce((a, [, s]) => a + s, 0), parts: parts.map(([path, size]) => ({ path, size })),
  recycle: true, command: null, admin: false, tool: null, partial: false, ...more,
});

const GB = 1024 ** 3;
const me = "C:\\Users\\kim";

describe("drive diagnosis", () => {
  it("finds the fixed drive that holds a folder", () => {
    const drive = (path: string, kind: Drive["kind"]): Drive => ({ path, label: "", total: null, free: null, empty: false, kind });
    const drives = [drive("C:\\", "fixed"), drive("E:\\", "removable")];
    expect(driveOf("c:\\Users\\kim", drives)).toBe("C:\\");
    expect(driveOf("E:\\Photos", drives)).toBeNull();
    expect(driveOf("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}", drives)).toBeNull();
  });

  it("counts what is left once parts are gone, safe items apart from caches", () => {
    const temp = finding("userTemp", "safe", [[`${me}\\a`, 2], [`${me}\\b`, 3]]);
    const bin = finding("recycleBin", "safe", [], { size: 10, recycle: false, tool: "recycleBin" });
    const npm = finding("npm", "regenerated", [[`${me}\\npm-cache`, 7]]);
    const sxs = finding("winsxs", "system", [["C:\\Windows\\WinSxS", 100]], { recycle: false });
    const gone = new Set([`${me}\\a`]);
    expect(sizeLeft(temp, gone)).toBe(3);
    expect(sizeLeft(bin, gone)).toBe(10);
    expect(reclaimable([temp, bin, npm, sxs], gone)).toEqual({ safe: 13, regenerated: 7 });
  });

  it("leaves the user's name out of shared paths", () => {
    expect(masked(`${me}\\Videos`, me)).toBe("%USERPROFILE%\\Videos");
    expect(masked("c:\\users\\KIM", me)).toBe("%USERPROFILE%");
    expect(masked("C:\\Users\\kimberly\\x", me)).toBe("C:\\Users\\…\\x");
    expect(masked("C:\\Users\\other\\Videos", null)).toBe("C:\\Users\\…\\Videos");
    expect(masked("D:\\Games", me)).toBe("D:\\Games");
  });

  it("shares a short summary without full paths", () => {
    const report: DriveReport = {
      root: "C:\\", total: 500 * GB, free: 20 * GB, profile: me,
      findings: [finding("npm", "regenerated", [[`${me}\\AppData\\Local\\npm-cache`, 3 * GB]]), finding("installers", "safe", [[`${me}\\Downloads\\a.msi`, GB]])],
      largest: [{ path: `${me}\\AppData`, size: 90 * GB }], largestMs: 1,
      grown: [{ path: `${me}\\Videos`, size: 40 * GB, grew: 15 * GB }], grownSince: "2026-11-29",
    };
    const text = shareText(report);
    expect(text).not.toContain("kim");
    expect(text).toContain("%USERPROFILE%\\AppData: 90 GB");
    expect(text).toContain("%USERPROFILE%\\Videos: +15 GB");
    expect(text).toContain("- npm cache: 3 GB (Made again by its app)");
    expect(text).toContain("Safe to free 1 GB, 4 GB with caches");
    expect(shareText(report, new Set([`${me}\\Downloads\\a.msi`]))).not.toContain("Old installers");
  });

  it("names and explains every kind of finding in both languages", () => {
    const all: DiagnoseWhat[] = [
      "recycleBin", "userTemp", "windowsTemp", "hibernation", "pagefile", "swapfile", "windowsUpdate", "deliveryOptimization", "winsxs",
      "windowsOld", "windowsSetup", "systemDumps", "npm", "pnpm", "yarn", "pip", "uv", "cargo", "gradle", "maven", "nuget", "goModules",
      "conda", "huggingFace", "ollama", "lmStudio", "docker", "wsl", "android", "unity", "unreal", "browser", "crashDumps", "errorReports",
      "buildFolders", "installers", "appCaches",
    ];
    for (const what of all) {
      const f = finding(what, "safe", [], { label: "Edge" });
      expect(() => [findingName(f), findingAbout(f)]).not.toThrow();
      expect(Object.keys(messages.ko)).toContain(`diag_${what}`);
    }
    expect(findingName(finding("browser", "regenerated", [], { label: "Edge" }))).toBe("Edge cache");
  });
});
