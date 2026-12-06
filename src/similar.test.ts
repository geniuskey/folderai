import { describe, expect, it } from "vitest";
import type { SimilarGroup, SimilarPhoto } from "./api";
import { photoRow, present, suggested, toRecycle } from "./similar";

const photo = (path: string, size: number): SimilarPhoto => ({
  id: 1, path, size, modified: 5, width: null, height: null, score: 90, blurry: false, dark: false, bright: false,
});
const groups: SimilarGroup[] = [
  { photos: [photo("C:\\p\\a.jpg", 30), photo("C:\\p\\b.jpg", 20), photo("C:\\p\\c.jpg", 10)], freed: 30 },
  { photos: [photo("C:\\p\\d.heic", 5), photo("C:\\p\\e.heic", 4)], freed: 4 },
];

describe("similar photos", () => {
  it("suggests all but the best of each group", () => {
    expect([...suggested(groups)]).toEqual(["C:\\p\\b.jpg", "C:\\p\\c.jpg", "C:\\p\\e.heic"]);
  });

  it("never recycles a whole group", () => {
    const all = new Set(groups.flatMap((g) => g.photos.map((p) => p.path)));
    expect(toRecycle(groups, all).map((p) => p.path)).toEqual(["C:\\p\\b.jpg", "C:\\p\\c.jpg", "C:\\p\\e.heic"]);
    expect(toRecycle(groups, new Set(["C:\\p\\a.jpg"])).map((p) => p.path)).toEqual(["C:\\p\\a.jpg"]);
  });

  it("drops photos that are gone, and groups left with one", () => {
    const left = present(groups, new Set(["C:\\p\\a.jpg", "C:\\p\\e.heic"]));
    expect(left).toEqual([{ photos: [groups[0].photos[1], groups[0].photos[2]], freed: 10 }]);
  });

  it("makes rows that thumbnails and Quick Look can show", () => {
    const row = photoRow(photo("C:\\p\\IMG_1.HEIC", 7), 3);
    expect(row).toMatchObject({ index: 3, name: "IMG_1.HEIC", ext: "heic", folder: false, size: { state: "known", bytes: 7 } });
  });
});
