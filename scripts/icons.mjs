// Remakes src-tauri/icons from assets/: `pnpm icons`.
// `tauri icon` draws every size from icon.svg, which goes soft when small, so
// icon.ico is then put together from the layers drawn for each size.
import { chromium } from "playwright-core";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const root = path.resolve(import.meta.dirname, "..");
const icons = path.join(root, "src-tauri/icons");
const assets = path.join(root, "assets");

const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "folderai-icons-"));
execFileSync("pnpm", ["tauri", "icon", path.join(assets, "icon.svg"), "-o", tmp], { cwd: root, stdio: "inherit", shell: true });
for (const name of fs.readdirSync(icons)) fs.copyFileSync(path.join(tmp, name), path.join(icons, name));
fs.rmSync(tmp, { recursive: true });
fs.copyFileSync(path.join(assets, "icon.svg"), path.join(root, "docs/site/icon.svg"));
fs.copyFileSync(path.join(assets, "icon-small.svg"), path.join(root, "public/favicon.svg"));

// Below 256 px as bitmaps, which every reader of .ico files understands.
const layers = [[16, "icon-small"], [20, "icon-small-20"], [24, "icon-small-24"], [32, "icon-small-32"],
  [40, "icon-small-40"], [48, "icon-small-48"], [64, "icon"], [256, "icon"]];
const b = await chromium.launch(); const p = await b.newPage();
const images = [];
for (const [size, name] of layers) {
  const svg = fs.readFileSync(path.join(assets, `${name}.svg`), "utf8");
  const res = await p.evaluate(async ([svg, size]) => {
    const img = new Image(); img.src = "data:image/svg+xml;base64," + btoa(svg); await img.decode();
    const c = document.createElement("canvas"); c.width = c.height = size;
    const g = c.getContext("2d"); g.drawImage(img, 0, 0, size, size);
    return { rgba: Array.from(g.getImageData(0, 0, size, size).data), png: c.toDataURL("image/png").split(",")[1] };
  }, [svg, size]);
  let data;
  if (size === 256) data = Buffer.from(res.png, "base64");
  else {
    const rowMask = Math.ceil(size / 32) * 4, hdr = Buffer.alloc(40);
    hdr.writeUInt32LE(40, 0); hdr.writeInt32LE(size, 4); hdr.writeInt32LE(size * 2, 8);
    hdr.writeUInt16LE(1, 12); hdr.writeUInt16LE(32, 14); hdr.writeUInt32LE(size * size * 4 + rowMask * size, 20);
    const px = Buffer.alloc(size * size * 4), mask = Buffer.alloc(rowMask * size);
    for (let y = 0; y < size; y++) for (let x = 0; x < size; x++) {
      const s = (y * size + x) * 4, d = ((size - 1 - y) * size + x) * 4, [r, g, bl, a] = res.rgba.slice(s, s + 4);
      px[d] = bl; px[d + 1] = g; px[d + 2] = r; px[d + 3] = a;
      if (a === 0) mask[(size - 1 - y) * rowMask + (x >> 3)] |= 0x80 >> (x & 7);
    }
    data = Buffer.concat([hdr, px, mask]);
  }
  images.push([size, data]);
}
await b.close();
const head = Buffer.alloc(6 + 16 * images.length);
head.writeUInt16LE(1, 2); head.writeUInt16LE(images.length, 4);
let off = head.length;
images.forEach(([size, data], i) => {
  const e = 6 + 16 * i; head[e] = size & 255; head[e + 1] = size & 255;
  head.writeUInt16LE(1, e + 4); head.writeUInt16LE(32, e + 6); head.writeUInt32LE(data.length, e + 8); head.writeUInt32LE(off, e + 12);
  off += data.length;
});
fs.writeFileSync(path.join(icons, "icon.ico"), Buffer.concat([head, ...images.map(([, d]) => d)]));
