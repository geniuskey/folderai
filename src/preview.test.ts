import { describe, expect, it } from "vitest";
import { imageLabel } from "./preview";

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
