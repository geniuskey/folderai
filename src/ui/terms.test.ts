import { afterEach, describe, expect, it } from "vitest";
import { locale } from "../i18n";
import { hasFilters, localToday, looksInside, termLabel, terms, withoutTerm } from "./terms";

afterEach(() => {
  locale.value = "en";
});

const read = (query: string) => terms(query).map(({ kind, value }) => [kind, value]);

describe("search terms", () => {
  it("are split the way the core reads them", () => {
    expect(read('보고서 EXT:pdf,docx size:>=1gb content:"net profit" "my file"x modified:2024-01-01..2024-12-31')).toEqual([
      ["name", "보고서"], ["ext", "pdf,docx"], ["size", ">=1gb"], ["content", "net profit"], ["name", "my file"],
      ["name", "x"], ["modified", "2024-01-01..2024-12-31"],
    ]);
    expect(read('"ext:pdf" xsize:1gb')).toEqual([["name", "ext:pdf"], ["name", "xsize:1gb"]]);
    expect(read('  "" a')).toEqual([["name", "a"]]);
    expect(read("dm:today DateModified:2024 dmx:1")).toEqual([["modified", "today"], ["modified", "2024"], ["name", "dmx:1"]]);
    expect(read('about:"계약서 초안" ext:pdf')).toEqual([["about", "계약서 초안"], ["ext", "pdf"]]);
    expect(hasFilters("report 2024")).toBe(false);
    expect(hasFilters("report type:folder")).toBe(true);
  });

  it("can be removed one at a time", () => {
    const query = 'invoice ext:pdf content:"net profit" size:>=1gb';
    const [name, ext, content] = terms(query);
    expect(withoutTerm(query, ext)).toBe('invoice content:"net profit" size:>=1gb');
    expect(withoutTerm(query, content)).toBe("invoice ext:pdf size:>=1gb");
    expect(withoutTerm(query, name)).toBe('ext:pdf content:"net profit" size:>=1gb');
    expect(withoutTerm("ext:pdf", terms("ext:pdf")[0])).toBe("");
  });

  it("have labels in both languages", () => {
    const label = (query: string) => terms(query).map(termLabel);
    expect(label("ext:pdf,.docx type:folder size:>=1gb size:<=512kb size:1mb..2mb")).toEqual([
      "Type: .pdf .docx", "Folders only", "Size: 1 GB or more", "Size: 512 KB or less", "Size: 1 MB – 2 MB",
    ]);
    expect(label("modified:>=2024-01-01 modified:..2023-12-31 modified:2024 content:a about:taxes")).toEqual([
      "Modified: since 2024-01-01", "Modified: until 2023-12-31", "Modified: 2024", "Contains: a", "About: taxes",
    ]);
    locale.value = "ko";
    expect(label("type:file size:>=100mb modified:<=2024-03-31")).toEqual([
      "파일만", "크기: 100 MB 이상", "수정한 날짜: 2024-03-31까지",
    ]);
    expect(label('about:"세금 신고"')).toEqual(["주제: 세금 신고"]);
  });

  it("tell whether files are looked into", () => {
    expect(["content:rent", 'ext:pdf CONTENT:"임대차 계약"'].every(looksInside)).toBe(true);
    expect(["", "content", "content:", 'content:""', '"content:rent"', "about:rent"].some(looksInside)).toBe(false);
  });

  it("use the local date", () => {
    expect(localToday(new Date(2026, 0, 5, 23, 59))).toBe("2026-01-05");
  });
});
