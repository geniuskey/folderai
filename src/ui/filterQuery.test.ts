import { describe, expect, it } from "vitest";
import { emptyFilters, extensions, filterQuery, readFilters, validRange } from "./filterQuery";
import { termLabel, terms } from "./terms";

describe("search filter picker", () => {
  it("round trips supported filters and leaves the name and other operators intact", () => {
    const first = '  보고서  EXT:PDF;hwp "최종 수정" dm:today size:>=1mb content:"납부 금액"   ';
    const draft = readFilters(first);
    expect(draft).toEqual({
      query: '보고서 "최종 수정"', type: "", ext: "pdf;hwp", modified: "today", size: ">=1mb", content: "납부 금액",
    });
    expect(filterQuery(draft)).toBe('보고서 "최종 수정" ext:pdf,hwp modified:today size:>=1mb content:"납부 금액"');
    expect(filterQuery(emptyFilters(draft.query))).toBe('보고서 "최종 수정"');
    expect(filterQuery(readFilters("tag:work type:file size:<1mb"))).toBe("tag:work type:file size:<1mb");
  });

  it("preserves complex syntax without reordering or simplifying it", () => {
    for (const query of [
      'ext:pdf|ext:hwp', '<doc|memo> !ext:pdf', 'regex:a|b', 'ext:txt ext:md', 'content:"not closed',
      'size:1gb..2gb', 'size:>=1mb size:<1mb', '"ext:pdf"', 'modified:2026-12-01..2026-12-15',
      'type:folder ext:pdf', 'content:"a b" type:folder', 'regex:"a b" ext:txt', 'ext:txt !<one|two>',
    ]) {
      expect(filterQuery(readFilters(query))).toBe(query);
    }
  });

  it("handles Korean extensions, wildcards, duplicates and invalid names", () => {
    expect(extensions("*.PDF, .HWP; txt 사진,pdf")).toBe("pdf,hwp,txt,사진");
    expect(extensions(" ")).toBe("");
    for (const ext of [".", "*.a.b", "x/y", "a|b", "a".repeat(17), ";;", "ext:png"]) {
      expect(extensions(ext)).toBeNull();
    }
  });

  it("quotes literal content, and omits file-only fields when looking for folders", () => {
    const draft = { ...emptyFilters("work"), ext: "txt", content: "a|b < 3", size: ">=1gb", modified: "thisweek" };
    const query = 'work ext:txt modified:thisweek size:>=1gb content:"a|b < 3"';
    expect(filterQuery(draft)).toBe(query);
    expect(filterQuery(readFilters(query))).toBe(query);
    expect(filterQuery({ ...draft, type: "folder" })).toBe("work type:folder modified:thisweek");
  });

  it("labels strict and inclusive comparisons distinctly", () => {
    expect(terms("size:<1mb size:>=1mb size:>1mb modified:today size:empty").map(termLabel)).toEqual([
      "Size: Less than 1 MB", "Size: 1 MB or more", "Size: More than 1 MB", "Modified: Today", "Size: Empty files",
    ]);
  });

  it("supports inclusive, open and mixed-unit ranges that can be edited again", () => {
    const query = '보고서 modified:2024-02-29.. size:1.5mb..2gb';
    const draft = readFilters(query);
    expect(draft.modified).toEqual({ min: "2024-02-29", max: "" });
    expect(draft.size).toEqual({ min: "1.5mb", max: "2gb" });
    expect(filterQuery(draft)).toBe(query);
    expect(filterQuery({ ...draft, size: { min: "", max: " 512 KB " } })).toBe('보고서 modified:2024-02-29.. size:..512kb');
    expect(validRange("size", { min: "1024 kb", max: "1 MB" })).toBe(true);
    expect(validRange("size", { min: "0", max: "0" })).toBe(true);
    expect(validRange("modified", { min: "2026-01-01", max: "2026-01-01" })).toBe(true);
    expect(validRange("modified", { min: "2026-01-02", max: "2026-01-01" })).toBe(false);
    expect(validRange("modified", { min: "2025-02-29", max: "" })).toBe(false);
    expect(validRange("size", { min: "2 MB", max: "512 KB" })).toBe(false);
    for (const min of ["", "-1", "  ", "abc", "1e5", "2 bytes", "1025tb", "0.1.2mb", "3|4"]) {
      expect(validRange("size", { min, max: "" })).toBe(false);
    }
  });
});
