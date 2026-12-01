// Takes the screenshots in docs/ from the real app, with invented files.
// Nothing about this PC may appear in them: the sample folder is shown as
// D:\Work, and drives and favorites are made up. It puts the app's settings
// back, but is best used with a build that has its own identifier.
// Usage: node e2e/shots.mjs <folderai.exe>
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import * as fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { nodes } from "../docs/site/sample.js";
import { launch } from "./harness.mjs";

const GB = 1024 ** 3;
const WORK = "D:\\Work";
const HOME = "C:\\Users\\Alex";
const KNOWN = {
  desktop: "Desktop", downloads: "Downloads", documents: "Documents", pictures: "Pictures", music: "Music", videos: "Videos",
};
const temp = fs.mkdtempSync(path.join(fs.realpathSync.native(os.tmpdir()), "folderai-shots-"));
// The chart shows the name of the folder itself.
const real = path.join(temp, path.win32.basename(WORK));
fs.mkdirSync(real);

/** Takes up no space, whatever its size. */
function write(file, size, date) {
  fs.writeFileSync(file, "");
  execFileSync("fsutil", ["sparse", "setflag", file]);
  fs.truncateSync(file, Math.round(size * GB));
  fs.utimesSync(file, date, date);
}
const onDisk = (n) => (n.parent ? path.join(onDisk(n.parent), n.name) : real);
for (const n of nodes.slice(1)) {
  const date = new Date(`${n.date ?? "2026-11-24"}T10:30:00`);
  if (!n.folder) write(onDisk(n), n.size, date);
  else {
    fs.mkdirSync(onDisk(n), { recursive: true });
    const parts = n.children.length ? 0 : 3;
    for (let i = 1; i <= parts; i++) write(path.join(onDisk(n), `${n.name.toLowerCase()}-${i}.bin`), n.size / parts, date);
  }
}
for (const n of [...nodes].reverse()) {
  if (n.folder) fs.utimesSync(onDisk(n), new Date("2026-11-24T10:30:00"), new Date("2026-11-24T10:30:00"));
}

const words = {
  en: {
    text: (a, b) => `Review [${a}] first, then [${b}].`, reasons: ["Largest old file", "Large and unchanged since 2023"],
    question: "Where are the large old files?",
  },
  ko: {
    text: (a, b) => `[${a}]부터 확인하고, 그다음 [${b}]도 살펴보세요.`, reasons: ["가장 큰 오래된 파일", "2023년 이후 바뀌지 않은 큰 파일"],
    question: "오래된 대용량 파일은 어디 있어?",
  },
};
let language = "en";
const stub = http.createServer((req, res) => {
  let body = "";
  req.on("data", (d) => (body += d));
  req.on("end", () => {
    const { candidates } = JSON.parse(JSON.parse(body).messages[1].content);
    const ids = ["win10-test.vhdx", "raw-001.mov"].map((name) => candidates.find((c) => c.path.endsWith(name)).id);
    const { text, reasons } = words[language];
    const content = JSON.stringify({ answer: text(...ids), items: ids.map((id, i) => ({ id, reason: reasons[i] })) });
    res.setHeader("content-type", "application/json");
    res.end(JSON.stringify({ choices: [{ message: { content } }] }));
  });
});
await new Promise((r) => stub.listen(0, "127.0.0.1", r));

/** Runs in the page, between it and the app. */
function disguise({ real, WORK, HOME, KNOWN, icons }) {
  const inJson = (s) => JSON.stringify(s).slice(1, -1);
  const known = Object.fromEntries([
    [HOME, "profile"], ...Object.entries(KNOWN).map(([name, dir]) => [`${HOME}\\${dir}`, name]),
  ]);
  const place = (full) => {
    const parts = full.split("\\").filter(Boolean);
    const at = (i) => (i === 0 ? `${parts[0]}\\` : parts.slice(0, i + 1).join("\\"));
    const crumbs = parts.map((name, i) => ({ name: i ? name : at(0), path: at(i), known: known[at(i)] ?? null }));
    const last = crumbs.at(-1);
    return { ...last, display: full, parent: crumbs.at(-2)?.path ?? null, crumbs };
  };
  const GB = 1024 ** 3;
  const drives = [
    { path: "C:\\", label: "Windows", total: 476 * GB, free: 131 * GB, empty: false },
    { path: "D:\\", label: "Data", total: 465 * GB, free: 58 * GB, empty: false },
  ];
  const { fetch } = window;
  const answer = (value, headers) => new Response(JSON.stringify(value), { headers });
  window.fetch = async (url, options) => {
    const command = /^http:\/\/ipc\.localhost\/(\w+)$/.exec(String(url))?.[1];
    if (!command || command === "save_settings" || typeof options?.body !== "string") return fetch(url, options);
    const ok = { "Tauri-Response": "ok", "content-type": "application/json" };
    if (command === "places") return answer(JSON.parse(options.body).paths.map(place), ok);
    if (command === "drives") return answer(drives, ok);
    const body = options.body.replaceAll(inJson(WORK), () => inJson(real));
    const response = await fetch(url, { ...options, body });
    if (!response.headers.get("content-type")?.startsWith("application/json")) return response;
    // Windows names file types in its own language and after installed programs.
    const text = (await response.text())
      .replaceAll(inJson(real), () => inJson(WORK))
      .replace(/"typeName":"(?:[^"\\]|\\.)*"/g, '"typeName":null');
    const headers = { ...ok, "Tauri-Response": response.headers.get("Tauri-Response") };
    if (command !== "boot") return new Response(text, { headers });
    return answer({ ...JSON.parse(text), drives, home: WORK }, headers);
  };
  // Known folders keep the icons that Windows gives them.
  const { set, get } = Object.getOwnPropertyDescriptor(HTMLImageElement.prototype, "src");
  Object.defineProperty(HTMLImageElement.prototype, "src", {
    get,
    set(value) {
      const url = new URL(value, location.href);
      const own = icons[url.searchParams.get("value")];
      if (own) url.searchParams.set("value", own);
      set.call(this, own ? url.href : value);
    },
  });
}

const app = await launch(process.argv[2], { port: 9555 });
const { page } = app;
page.setDefaultTimeout(20000);
const invoke = (command, args = {}) =>
  page.evaluate(([c, a]) => window.__TAURI_INTERNALS__.invoke(c, a), [command, args]);
const { settings: before, drives } = await invoke("boot");
const layout = await page.evaluate(() => localStorage.getItem("layout"));
const own = (await invoke("places", { paths: before.favorites ?? [] })).filter((p) => p.known);
const icons = Object.fromEntries(own.filter((p) => KNOWN[p.known]).map((p) => [`${HOME}\\${KNOWN[p.known]}`, p.path]));
/** Must not be in any picture. */
const secrets = [os.userInfo().username, ...drives.map((d) => d.label), path.basename(temp)]
  .filter((s) => s.length > 2);

const row = (name) => page.locator(`.row[data-name="${name}"]`);
const images = path.resolve("docs/images");
const site = path.resolve("docs/site");

async function go(to) {
  await page.keyboard.press("Control+l");
  await page.locator("#address-input").fill(to);
  await page.keyboard.press("Enter");
  await page.waitForFunction((want) => document.querySelector("#address")?.title === want, to);
  await page.locator(".row[data-name]").first().waitFor();
}

const cdp = await page.context().newCDPSession(page);
let scale = 1;
async function setScale(to) {
  scale = to;
  const deviceMetrics = { width: 1280, height: 800, deviceScaleFactor: to, mobile: false };
  await cdp.send("Emulation.setDeviceMetricsOverride", deviceMetrics);
}

async function shot(file, scheme = "light") {
  // Playwright's own calls for this would undo the scale.
  await cdp.send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: scheme }] });
  await page.mouse.move(640, 799);
  await sleep(400);
  await page.waitForFunction(() => [...document.images].every((i) => i.complete && i.naturalWidth > 0));
  const shown = await page.evaluate(() =>
    [...document.querySelectorAll("body, body *")].flatMap((el) => [el.textContent, el.title, el.value, el.placeholder]),
  );
  const leaks = shown.filter((text) => secrets.some((s) => String(text).toLowerCase().includes(s.toLowerCase())));
  assert.deepEqual(leaks, [], `${path.basename(file)} shows something from this PC`);
  const { data } = await cdp.send("Page.captureScreenshot", { format: "png" });
  const png = Buffer.from(data, "base64");
  assert.equal(png.readUInt32BE(16), 1280 * scale, "width");
  fs.writeFileSync(file, png);
  console.log(path.relative(process.cwd(), file));
}

async function start(lang) {
  language = lang;
  await invoke("save_settings", {
    settings: {
      ...before, language: lang, start: "home", showHidden: false, statusBar: true, tooltips: true,
      favorites: [WORK, ...["desktop", "downloads", "documents", "pictures"].map((k) => `${HOME}\\${KNOWN[k]}`)],
      ai: { enabled: true, endpoint: `http://127.0.0.1:${stub.address().port}/v1`, model: "sample" },
    },
  });
  await page.evaluate(() => localStorage.removeItem("layout"));
  await page.reload();
  await row("Footage").waitFor();
}

async function tab(to) {
  await page.keyboard.press("Control+t");
  await go(to);
}

/** Each screen is also taken in dark mode for the site. */
const screens = {
  async analysis() {
    await page.click("#analyze");
    await page.waitForSelector('.scanbar[data-status="done"]');
    await page.fill("#question", words[language].question);
    await page.keyboard.press("Enter");
    await page.locator("#answer .chip").first().click();
    await page.waitForSelector(".arc.selected");
  },
  async treemap() {
    await page.click("#analyze");
    await page.waitForSelector('.scanbar[data-status="done"]');
    await page.locator(".chart-views .view-button").last().click();
    await page.waitForSelector(".plot.treemap .label");
    await row("Photos").click();
    await page.waitForSelector(".arc.selected");
  },
  async search() {
    await tab(`${WORK}\\Photos`);
    await tab(WORK);
    await page.keyboard.press("Control+f");
    await page.keyboard.type("*.mp4");
    await row("launch-final-v2.mp4").waitFor();
    await page.waitForFunction(() => !document.querySelector(".tab.on .spinner"));
    await row("launch-final-v2.mp4").click();
    await row("launch-final-v2.mp4").and(page.locator(".selected")).waitFor();
  },
};

try {
  await page.addInitScript(disguise, { real, WORK, HOME, KNOWN, icons });

  await setScale(2);
  for (const [name, open] of Object.entries(screens)) {
    await start("en");
    await open();
    for (const scheme of ["light", "dark"]) await shot(path.join(site, `${name}-${scheme}.png`), scheme);
  }

  await setScale(1.5);
  for (const [name, open] of Object.entries(screens)) {
    await start("ko");
    await open();
    await shot(path.join(images, `${name}-ko.png`));
  }
  await start("ko");
  await page.keyboard.press("Control+Shift+7");
  await page.locator(".list.cards").waitFor();
  await page.click("#view");
  await page.locator(".menu").waitFor();
  await shot(path.join(images, "views-ko.png"));
  await page.keyboard.press("Escape");
  await page.keyboard.press("Control+Shift+6");
  await page.click("#settings");
  await page.click("#page-view");
  await shot(path.join(images, "settings-ko.png"));
  await page.keyboard.press("Escape");
} catch (e) {
  fs.mkdirSync("e2e/out", { recursive: true });
  await page.screenshot({ path: "e2e/out/failure.png" }).catch(() => {});
  throw e;
} finally {
  await invoke("save_settings", { settings: before }).catch(console.error);
  await page
    .evaluate((saved) => (saved ? localStorage.setItem("layout", saved) : localStorage.removeItem("layout")), layout)
    .catch(console.error);
  await app.close();
  stub.close();
  fs.rmSync(temp, { recursive: true, force: true, maxRetries: 3 });
}
