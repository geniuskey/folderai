// Draws the intro GIF at the top of the README and the site from scripts/intro.html,
// as docs/images/intro-ko.gif and docs/site/intro.gif, with a still of each,
// docs/site/intro-ko.png and docs/site/intro.png, for those who ask for less motion.
// Its search and assistant scenes are frames of the GIFs that e2e/shots.mjs records,
// picked by the times in intro.html, so check those when the recordings are taken again.
// Needs ffmpeg on the PATH, and downloads the Korean font, Pretendard, the first time.
// Usage: node scripts/intro.mjs [ko|en]
import { chromium } from "playwright-core";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";

const root = path.resolve(import.meta.dirname, "..");
const FPS = 25;
const LANGS = {
  ko: { gif: "docs/images/intro-ko.gif", still: "docs/site/intro-ko.png", clips: ["docs/images/search-ko.gif", "docs/images/assistant-ko.gif"] },
  en: { gif: "docs/site/intro.gif", still: "docs/site/intro.png", clips: ["docs/site/search.gif", "docs/site/assistant.gif"] },
};
// Pretendard 1.3.9, under the SIL Open Font License 1.1.
const PRETENDARD = {
  url: "https://raw.githubusercontent.com/orioncactus/pretendard/v1.3.9/packages/pretendard/dist/web/variable/woff2/PretendardVariable.woff2",
  sha256: "9599f12fd42fc0bce1cd50b47a0c022e108d7aa64dd0d1bb0ed44f3282d900b4",
};

const langs = process.argv[2] ? [process.argv[2]] : Object.keys(LANGS);
assert(langs.every((lang) => lang in LANGS), "Usage: node scripts/intro.mjs [ko|en]");

const sha256 = (data) => crypto.createHash("sha256").update(data).digest("hex");
const fonts = path.join(os.tmpdir(), "folderai-intro-fonts");
const font = path.join(fonts, "PretendardVariable.woff2");
if (!fs.existsSync(font) || sha256(fs.readFileSync(font)) !== PRETENDARD.sha256) {
  const res = await fetch(PRETENDARD.url);
  assert(res.ok, `${res.status} for ${PRETENDARD.url}`);
  const data = Buffer.from(await res.arrayBuffer());
  assert.equal(sha256(data), PRETENDARD.sha256, "Pretendard is not the expected file");
  fs.mkdirSync(fonts, { recursive: true });
  fs.writeFileSync(font, data);
}

const temp = fs.mkdtempSync(path.join(os.tmpdir(), "folderai-intro-"));
try {
  // Every frame of the recordings, and the time each one starts at.
  const frames = path.join(temp, "frames");
  for (const gif of langs.flatMap((lang) => LANGS[lang].clips)) {
    const dir = path.join(frames, path.basename(gif, ".gif"));
    fs.mkdirSync(dir, { recursive: true });
    execFileSync("ffmpeg", ["-v", "error", "-i", path.join(root, gif), "-fps_mode", "passthrough", path.join(dir, "%04d.png")]);
    const times = execFileSync("ffprobe", ["-v", "error", "-select_streams", "v:0", "-show_entries", "frame=pts_time", "-of", "csv=p=0", path.join(root, gif)], { encoding: "utf8" });
    assert.equal(times.trim().split("\n").length, fs.readdirSync(dir).length, `the frames of ${gif}`);
    fs.writeFileSync(path.join(dir, "times.txt"), times);
  }

  const served = { "/site/": path.join(root, "docs/site"), "/fonts/": fonts, "/frames/": frames, "/": import.meta.dirname };
  const types = { ".html": "text/html", ".js": "text/javascript", ".svg": "image/svg+xml", ".png": "image/png", ".woff2": "font/woff2" };
  const server = http.createServer((req, res) => {
    const { pathname } = new URL(req.url, "http://localhost");
    const prefix = Object.keys(served).find((p) => pathname.startsWith(p));
    const file = path.join(served[prefix], decodeURIComponent(pathname.slice(prefix.length)));
    if (!file.startsWith(served[prefix] + path.sep) || !fs.statSync(file, { throwIfNoEntry: false })?.isFile()) return res.writeHead(404).end();
    res.writeHead(200, { "content-type": types[path.extname(file)] ?? "text/plain" });
    fs.createReadStream(file).pipe(res);
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));

  // Full Chromium draws as Chrome does. The headless shell's edges make the GIF a tenth larger.
  const browser = await chromium.launch({ channel: "chromium", args: ["--force-color-profile=srgb", "--hide-scrollbars"] });
  const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
  const failed = new Promise((_, reject) => page.on("pageerror", reject));
  failed.catch(() => {});
  const cdp = await page.context().newCDPSession(page);
  const shoot = async (t) => {
    await page.evaluate((t) => window.render(t), t);
    return Buffer.from((await cdp.send("Page.captureScreenshot", { format: "png" })).data, "base64");
  };

  for (const lang of langs) {
    const { gif, still } = LANGS[lang];
    await page.goto(`http://127.0.0.1:${server.address().port}/intro.html?lang=${lang}`);
    await Promise.race([page.waitForFunction(() => window.ready), failed]);
    const loaded = await page.evaluate(() => window.fonts);
    for (const family of ["Pretendard", "Anybody", "Hanken Grotesk"]) assert(loaded.includes(family), `${family} did not load`);

    // Frames that are the same as the one before make it last longer.
    const dir = path.join(temp, lang);
    fs.mkdirSync(dir);
    const count = Math.round((await page.evaluate(() => window.DURATION)) * FPS);
    const kept = [];
    let last;
    for (let i = 0; i < count; i++) {
      const png = await shoot(i / FPS);
      if (last?.equals(png)) { kept.at(-1).frames++; continue; }
      const name = `${String(kept.length).padStart(4, "0")}.png`;
      fs.writeFileSync(path.join(dir, name), png);
      kept.push({ name, frames: 1 });
      last = png;
    }
    const list = kept.flatMap(({ name, frames }) => [`file '${name}'`, `duration ${(frames / FPS).toFixed(2)}`]);
    // The last frame is otherwise shown only for an instant.
    fs.writeFileSync(path.join(dir, "list.txt"), [...list, list.at(-2)].join("\n"));
    const filter = "split[a][b];[a]palettegen=stats_mode=diff[p];[b][p]paletteuse=dither=none:diff_mode=rectangle";
    execFileSync("ffmpeg", ["-v", "error", "-y", "-f", "concat", "-i", "list.txt", "-vf", filter, "-fps_mode", "passthrough", "-loop", "0", path.join(root, gif)], { cwd: dir });
    fs.writeFileSync(path.join(root, still), await shoot(await page.evaluate(() => window.STILL)));
    console.log(`${gif} (${kept.length} frames, ${Math.round(fs.statSync(path.join(root, gif)).size / 1024)} KB), ${still}`);
  }
  await browser.close();
  server.close();
} finally {
  fs.rmSync(temp, { recursive: true, force: true });
}
