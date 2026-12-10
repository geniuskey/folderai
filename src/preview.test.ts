import { describe, expect, it, vi } from "vitest";
import { DEFAULT_TYPES, imageLabel, pageSource } from "./preview";

vi.mock("@tauri-apps/api/core", () => ({ convertFileSrc: (_: string, scheme: string) => `${scheme}://localhost/` }));

describe("pageSource", () => {
  it("puts the page beside the files it links to", () => {
    const url = new URL(pageSource("C:\\웹\\a b.html", "a b.html", "17"));
    const [, page, hex, name] = url.pathname.split("/");
    expect([url.protocol, page, decodeURIComponent(name), url.searchParams.get("v")]).toEqual(["preview:", "page", "a b.html", "17"]);
    const bytes = Uint8Array.from(hex.match(/../g)!.map((b) => parseInt(b, 16)));
    expect(new TextDecoder().decode(bytes)).toBe("C:\\웹\\a b.html");
    expect(new URL("img/x.png", url).pathname).toBe(`/page/${hex}/img/x.png`);
  });

  it("is how HTML files are shown", () => {
    expect([DEFAULT_TYPES.html, DEFAULT_TYPES.htm, DEFAULT_TYPES.css]).toEqual(["html", "html", "text"]);
  });
});

describe("imageLabel", () => {
  it("reads like an image viewer's", () => {
    expect(imageLabel({ width: 1024, height: 572, bits: 24, format: "webp" }, null, "webp")).toBe("1024x572 24b webp");
    expect(imageLabel({ width: 16, height: 16, bits: null, format: "avif" }, [16, 16], "avif")).toBe("16x16 avif");
  });

  it("falls back to what was drawn, then to the extension", () => {
    expect(imageLabel(null, [300, 150], "svg")).toBe("300x150 svg");
    expect(imageLabel(null, [0, 0], "svg")).toBe("svg");
    expect(imageLabel(null, null, "svg")).toBe("svg");
  });
});
