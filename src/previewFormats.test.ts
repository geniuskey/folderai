import { describe, expect, it } from "vitest";
import { childPath, hexDump, jsonHits, markdownHtml } from "./previewFormats";
import { previewKind } from "./preview";
import PostalMime from "postal-mime";

describe("document preview", () => {
  it("chooses the new viewers but allows explicit overrides", () => {
    expect(["md", "json", "db", "woff2", "bin", "eml"].map(ext => previewKind(ext, undefined)))
      .toEqual(["markdown", "json", "sqlite", "font", "hex", "email"]);
    expect(previewKind("json", { types: { json: "text" }, sniffText: true })).toBe("text");
  });

  it("renders local Markdown assets and tables without links or raw HTML", () => {
    const html = markdownHtml([
      "# Report", "", "a | b", "---|---", "1|2", "", "![ok](./images/a.png)", "",
      "<script>alert(1)</script>", "[off](http://example.com)", "![bad](//example.com/x.png)",
      "![bad](../a.png)", "![bad](https://example.com/a.png)", "![bad](data:image/svg+xml;base64,AAAA)",
    ].join("\n"), "http://preview.localhost/page/61/readme.md");
    expect(html).toContain("<table>");
    expect(html).toContain('src="http://preview.localhost/page/61/images/a.png"');
    expect(html.match(/<img/g)).toHaveLength(1);
    expect(html).not.toMatch(/<script|<a |example\.com/);
  });

  it("searches collapsed JSON keys and values with unambiguous paths", () => {
    expect(jsonHits({ data: [{ "a.b": "Needle" }] }, "needle")).toEqual([
      { path: '$.data[0]["a.b"]', text: '"Needle"' },
    ]);
    expect(childPath("$", "0", false)).toBe('$["0"]');
    expect(jsonHits({ link: null }, "LINK")).toHaveLength(1);
    expect(jsonHits(Array(4000).fill(123), "123")).toHaveLength(2000);
  });

  it("aligns the last hex line and displays only printable ASCII", () => {
    const lines = hexDump(Uint8Array.from([...Array(16).fill(65), 0, 66, 255]), 0x1000).split("\n");
    expect(lines[0]).toContain("00001000  41 41");
    expect(lines[1]).toMatch(/^00001010  00 42 FF +\.B\.$/);
    expect(lines[0].indexOf("AAAA")).toBe(lines[1].indexOf(".B."));
  });

  it("decodes the subject and identifies HTML-only mail", async () => {
    const email = await PostalMime.parse("Subject: =?UTF-8?B?7JWI64WV?=\r\nContent-Type: text/html\r\n\r\n<p>Test</p><img src='https://example.com'>");
    expect(email.subject).toBe("안녕");
    expect(email.html).toContain("Test");
  });
});
