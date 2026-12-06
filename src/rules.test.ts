import { describe, expect, it } from "vitest";
import { isComplete, newRule, ruleName, shortPath } from "./rules";

describe("folder rules", () => {
  it("start out moving, and need a folder, a condition and a target", () => {
    const rule = newRule("C:\\Users\\me\\Downloads", { query: "ext:pdf 영수증" });
    expect(rule).toMatchObject({ id: 0, enabled: true, act: "move", waitMinutes: 2 });
    expect(isComplete(rule)).toBe(false);
    expect(isComplete({ ...rule, target: "  " })).toBe(false);
    expect(isComplete({ ...rule, target: "영수증\\{year}-{month}" })).toBe(true);
  });

  it("are named after what they do unless given a name", () => {
    const rule = newRule("D:\\", { query: " *.zip ", target: "압축 " });
    expect(ruleName(rule)).toBe("*.zip → 압축");
    expect(ruleName({ ...rule, name: " 압축 파일 " })).toBe("압축 파일");
  });

  it("show places within their folder from there", () => {
    const folder = "C:\\Users\\me\\Downloads";
    expect(shortPath("C:\\Users\\me\\downloads\\영수증\\a.pdf", folder)).toBe("영수증\\a.pdf");
    expect(shortPath("C:\\Users\\me\\Downloads2\\a.pdf", folder)).toBe("C:\\Users\\me\\Downloads2\\a.pdf");
    expect(shortPath("D:\\보관\\a.pdf", folder + "\\")).toBe("D:\\보관\\a.pdf");
    expect(shortPath("D:\\a.pdf", "D:\\")).toBe("a.pdf");
  });
});
