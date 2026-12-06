// Takes the screenshots in docs/ from the real app, with invented files.
// Nothing about this PC may appear in them: the sample folder is shown as
// D:\Work, and drives and favorites are made up. It puts the app's settings
// back, but is best used with a build that has its own identifier. The GIFs
// and the site's WebP screenshots need ffmpeg on the PATH. Names, such as analysis or ask-gif, take only those.
// The help pages' pictures are taken with the name help, or help-<scene>.
// Usage: node e2e/shots.mjs <folderai.exe> [name,...]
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
/** Folders get the same date, also after the assistant's changes are undone. */
function stamp() {
  for (const n of [...nodes].reverse()) {
    if (n.folder) fs.utimesSync(onDisk(n), new Date("2026-11-24T10:30:00"), new Date("2026-11-24T10:30:00"));
  }
}
stamp();

const words = {
  en: {
    text: (a, b) => `Review [${a}] first, then [${b}].`, reasons: ["Largest old file", "Large and unchanged since 2023"],
    question: "Where are the large old files?",
    search: "videos over 10 GB",
    request: "Put the archives in one folder and the videos in another",
    plan: "The two archives go into Archives and the video into Videos. The disk image stays where it is.",
    folders: ["Archives", "Videos"],
    next: ["Sort the rest by year", "Find what I haven't opened in a year"],
    command: "split",
    pattern: "launch-{n}",
  },
  ko: {
    text: (a, b) => `[${a}]부터 확인하고, 그다음 [${b}]도 살펴보세요.`, reasons: ["가장 큰 오래된 파일", "2023년 이후 바뀌지 않은 큰 파일"],
    question: "오래된 대용량 파일은 어디 있어?",
    search: "10GB 넘는 동영상",
    request: "압축 파일은 한 폴더에 모으고 동영상은 따로 빼 줘",
    plan: "압축 파일 2개는 ‘압축 파일’ 폴더로, 동영상은 ‘동영상’ 폴더로 옮깁니다. 디스크 이미지는 그대로 둡니다.",
    folders: ["압축 파일", "동영상"],
    next: ["나머지도 연도별로 정리해줘", "1년 넘게 안 연 파일을 찾아줘"],
    command: "분할",
    pattern: "발표 영상-{n}",
  },
};
let language = "en";

/** What the model says, by the instructions the app gives it. */
function reply(system, rest) {
  const w = words[language];
  if (system.startsWith("You turn a request")) {
    return {
      name: [], extensions: ["mp4", "mov"], kind: "file", modifiedAfter: null, modifiedBefore: null,
      minBytes: 10 * GB, maxBytes: null, scope: "here", content: null,
    };
  }
  if (system.startsWith("You are the assistant")) {
    const looked = rest.some((m) => m.role === "assistant" && m.content.includes('"survey"'));
    const empty = { items: [], pattern: "", changes: [], plan: [], choices: [], next: [] };
    if (!looked) return { ...empty, say: "", do: "survey" };
    const move = (items, folder) => ({ op: "move", items, folder, name: "" });
    return { ...empty, say: w.plan, do: "propose", changes: [move(["*.zip"], w.folders[0]), move(["*.mp4"], w.folders[1])], next: w.next };
  }
  const { candidates } = JSON.parse(rest[0].content);
  const ids = ["win10-test.vhdx", "raw-001.mov"].map((name) => candidates.find((c) => c.path.endsWith(name)).id);
  return { answer: w.text(...ids), items: ids.map((id, i) => ({ id, reason: w.reasons[i] })) };
}

const stub = http.createServer((req, res) => {
  let body = "";
  req.on("data", (d) => (body += d));
  req.on("end", () => {
    const { messages, stream } = JSON.parse(body);
    const content = JSON.stringify(reply(messages[0].content, messages.slice(1)));
    if (!stream) {
      res.setHeader("content-type", "application/json");
      res.end(JSON.stringify({ choices: [{ message: { content } }] }));
      return;
    }
    res.setHeader("content-type", "text/event-stream");
    res.write(`data: ${JSON.stringify({ choices: [{ delta: { content } }] })}\n\n`);
    res.end("data: [DONE]\n\n");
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
const [layout, split] = await page.evaluate(() => ["layout", "split"].map((key) => localStorage.getItem(key)));
const own = (await invoke("places", { paths: (before.favorites ?? []).flatMap((f) => (typeof f === "string" ? [f] : f.folders)) })).filter((p) => p.known);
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

async function scheme(value) {
  // Playwright's own calls for this would undo the scale.
  await cdp.send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value }] });
}

async function noLeaks(file) {
  const shown = await page.evaluate(() =>
    [...document.querySelectorAll("body, body *")].flatMap((el) => [el.textContent, el.title, el.value, el.placeholder]),
  );
  const leaks = shown.filter((text) => secrets.some((s) => String(text).toLowerCase().includes(s.toLowerCase())));
  assert.deepEqual(leaks, [], `${path.basename(file)} shows something from this PC`);
}

async function shot(file, value = "light") {
  await scheme(value);
  await page.mouse.move(640, 799);
  await sleep(400);
  await page.waitForFunction(() => [...document.images].every((i) => i.complete && i.naturalWidth > 0));
  await noLeaks(file);
  const { data } = await cdp.send("Page.captureScreenshot", { format: "png" });
  const png = Buffer.from(data, "base64");
  assert.equal(png.readUInt32BE(16), 1280 * scale, "width");
  if (file.endsWith(".webp")) {
    execFileSync("ffmpeg", ["-v", "error", "-y", "-f", "png_pipe", "-i", "-", "-c:v", "libwebp", "-lossless", "1", "-compression_level", "6", file], { input: png });
  } else {
    fs.writeFileSync(file, png);
  }
  console.log(path.relative(process.cwd(), file));
}

/** Runs in the page: a mouse pointer and a label for keys, as screenshots show neither. */
function overlay() {
  const pointer = document.createElement("div");
  pointer.innerHTML = '<svg width="24" height="24" viewBox="0 0 24 24"><path d="M3 2v17l4.6-4.2 3.1 7.1 3.2-1.4-3.1-7H17z" fill="#fff" stroke="#111" stroke-width="1.4" stroke-linejoin="round"/></svg>';
  const keys = document.createElement("div");
  for (const [el, style] of [
    [pointer, "left:0;top:0;transform:translate(-99px,-99px);filter:drop-shadow(0 1px 2px #0006)"],
    [keys, "left:50%;bottom:44px;translate:-50%;padding:8px 16px;border-radius:8px;background:#202020e6;color:#fff;font:600 17px 'Segoe UI';opacity:0;transition:opacity .2s"],
  ]) {
    el.style.cssText = `position:fixed;z-index:2147483647;pointer-events:none;${style}`;
    document.documentElement.append(el);
  }
  addEventListener("mousemove", (e) => (pointer.style.transform = `translate(${e.clientX - 3}px,${e.clientY - 2}px)`), true);
  let timer;
  window.__showKeys = (text) => {
    keys.textContent = text;
    keys.style.opacity = "1";
    clearTimeout(timer);
    timer = setTimeout(() => (keys.style.opacity = "0"), 1400);
  };
}

/** Moves the pointer to a part of the element that is really under it, as a person would. */
async function point(locator) {
  await locator.waitFor();
  const { x, y } = await locator.evaluate((el) => {
    const box = el.getBoundingClientRect();
    const hits = [];
    for (let i = 1; i < 16; i++) {
      for (let j = 1; j < 16; j++) {
        const [x, y] = [box.left + (box.width * i) / 16, box.top + (box.height * j) / 16];
        if (el.contains(document.elementFromPoint(x, y))) hits.push([x, y]);
      }
    }
    const [cx, cy] = [0, 1].map((k) => hits.reduce((sum, h) => sum + h[k], 0) / hits.length);
    const [x, y] = hits.sort((a, b) => Math.hypot(a[0] - cx, a[1] - cy) - Math.hypot(b[0] - cx, b[1] - cy))[0];
    return { x, y };
  });
  await page.mouse.move(x, y, { steps: 18 });
  await sleep(250);
  return { x, y };
}

async function click(locator) {
  await point(locator);
  await page.mouse.down();
  await sleep(90);
  await page.mouse.up();
}

const keyName = (keys) =>
  keys.split("+").map((k) => (k === "Control" ? "Ctrl" : k.length === 1 ? k.toUpperCase() : k)).join(" + ");

async function press(keys, label = keyName(keys)) {
  await page.evaluate((text) => window.__showKeys(text), label);
  await sleep(350);
  await page.keyboard.press(keys);
}

const typing = (text) => page.keyboard.type(text, { delay: 75 });

/** Records the window while `act` runs, and makes a GIF of it. */
async function record(file, act) {
  await scheme("light");
  await page.evaluate(overlay);
  await page.mouse.move(980, 620);
  await sleep(300);
  const frames = [];
  const onFrame = ({ data, metadata, sessionId }) => {
    frames.push({ data, at: metadata.timestamp });
    cdp.send("Page.screencastFrameAck", { sessionId }).catch(() => {});
  };
  cdp.on("Page.screencastFrame", onFrame);
  await cdp.send("Page.startScreencast", { format: "png", maxWidth: 1280, maxHeight: 800 });
  await sleep(700);
  await act();
  await sleep(1800);
  await noLeaks(file);
  await cdp.send("Page.stopScreencast");
  cdp.off("Page.screencastFrame", onFrame);
  const dir = fs.mkdtempSync(path.join(temp, "frames-"));
  const list = frames.flatMap(({ data, at }, i) => {
    const name = `${String(i).padStart(4, "0")}.png`;
    fs.writeFileSync(path.join(dir, name), Buffer.from(data, "base64"));
    const seconds = i + 1 < frames.length ? frames[i + 1].at - at : 1.8;
    return [`file '${name}'`, `duration ${Math.max(seconds, 0.01).toFixed(3)}`];
  });
  // The last frame is otherwise shown only for an instant.
  fs.writeFileSync(path.join(dir, "list.txt"), [...list, list.at(-2)].join("\n"));
  const filter = "fps=15,split[a][b];[a]palettegen=stats_mode=diff[p];[b][p]paletteuse=dither=none:diff_mode=rectangle";
  execFileSync("ffmpeg", ["-v", "error", "-y", "-f", "concat", "-i", "list.txt", "-vf", filter, "-loop", "0", path.resolve(file)], { cwd: dir });
  console.log(`${path.relative(process.cwd(), file)} (${frames.length} frames)`);
}

async function start(lang) {
  language = lang;
  await invoke("save_settings", {
    settings: {
      ...before, autostartAsked: true, language: lang, start: "home", showHidden: false, statusBar: true, tooltips: true,
      favorites: [WORK, ...["desktop", "downloads", "documents", "pictures"].map((k) => `${HOME}\\${KNOWN[k]}`)],
      ai: { enabled: true, endpoint: `http://127.0.0.1:${stub.address().port}/v1`, model: "sample" },
    },
  });
  await page.evaluate(() => ["layout", "split"].forEach((key) => localStorage.removeItem(key)));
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

/** Recorded in Korean for the README, and in English for the site, which has its own chart demo. */
const movies = {
  async "analysis-gif"() {
    await click(page.locator("#analyze"));
    await page.waitForSelector('.scanbar[data-status="done"]');
    await sleep(1500);
    await click(page.locator('.plot .arc[data-name="Footage"]'));
    await page.waitForFunction(() => document.querySelector("#chart-center .name")?.textContent === "Footage");
    await sleep(1500);
    await click(page.locator("#chart-center"));
    await page.waitForFunction(() => document.querySelector("#chart-center .name")?.textContent === "Work");
    await sleep(800);
    await click(page.locator("#question"));
    await typing(words[language].question);
    await page.keyboard.press("Enter");
    await sleep(900);
    await click(page.locator("#answer .chip").first());
    await page.waitForSelector(".arc.selected");
  },
  async "search-gif"() {
    await press("Control+f");
    await sleep(300);
    await typing(words[language].search);
    await press("Control+Enter");
    await row("raw-001.mov").waitFor();
    await page.waitForFunction(() => !document.querySelector(".tab.on .spinner"));
    await sleep(800);
    await point(row("raw-001.mov"));
  },
  async "assistant-gif"() {
    const { x, y } = await point(row("Downloads").locator(".name"));
    await page.mouse.dblclick(x, y);
    await row("dataset.zip").waitFor();
    await sleep(600);
    await press("Control+i");
    await click(page.locator("#prompt"));
    await typing(words[language].request);
    await page.keyboard.press("Enter");
    const last = page.locator("#assistant .message").last();
    await last.locator(".proposal").waitFor();
    await sleep(2800);
    await click(last.locator(".apply"));
    await last.locator('.proposal[data-state="applied"]').waitFor();
    await row(words[language].folders[0]).waitFor();
  },
};

/** For the help pages, in both languages: what each part of the app looks like in use. */
const NOTES = path.join(real, "Documents", "meeting-notes.md");
const helpScreens = {
  async overview() {
    await tab(`${WORK}\\Footage`);
    await tab(`${WORK}\\Photos`);
    await page.keyboard.press("Control+1");
    await row("Footage").click();
  },
  async menu() {
    await row("Footage").click({ button: "right" });
    await page.locator(".menu").waitFor();
  },
  async palette() {
    await page.keyboard.press("Control+k");
    await page.locator("#palette-input").fill(words[language].command);
    await page.locator("#palette-list .option").first().waitFor();
  },
  async split() {
    await page.keyboard.press("Control+\\");
    await page.locator("#explorer-pane .row[data-name]").first().waitFor();
    await go(`${WORK}\\Photos`);
    await page.keyboard.press("F6");
    await row("Footage").first().click();
  },
  async rename() {
    await go(`${WORK}\\Footage\\Launch video`);
    await page.keyboard.press("Control+a");
    await page.keyboard.press("F2");
    await page.locator(".batch-pattern input").fill(words[language].pattern);
    await page.locator(".batch-preview input").first().waitFor();
  },
  async preview() {
    await go(`${WORK}\\Documents`);
    await row("meeting-notes.md").click();
    await page.keyboard.press("Alt+p");
    await page.locator("#preview").waitFor();
    await sleep(800);
  },
};

const helpMovies = {
  async palette() {
    await press("Control+k");
    await sleep(400);
    await typing(words[language].command);
    await sleep(900);
    await press("Enter");
    await page.locator("#explorer-pane .row[data-name]").first().waitFor();
    await sleep(600);
    const { x, y } = await point(page.locator('#explorer-pane .row[data-name="Photos"] .name'));
    await page.mouse.dblclick(x, y);
    await page.locator('#explorer-pane .row[data-name="2025"]').waitFor();
    await sleep(600);
    await press("F6");
  },
  async rename() {
    await go(`${WORK}\\Footage\\Launch video`);
    await sleep(600);
    await click(row("launch-final.mp4").locator(".name"));
    await page.keyboard.down("Shift");
    await click(row("launch-FINAL-ok.mp4").locator(".name"));
    await page.keyboard.up("Shift");
    await sleep(400);
    await press("F2");
    await page.locator(".batch-pattern input").waitFor();
    await sleep(600);
    await click(page.locator(".batch-pattern input"));
    await page.keyboard.press("Control+a");
    await typing(words[language].pattern);
    await sleep(1200);
    await click(page.locator("#confirm"));
    await row(words[language].pattern.replace("{n}", "01") + ".mp4").waitFor();
  },
};

const only = process.argv[3]?.split(",");
const wanted = (name) => !only || only.includes(name) || (name.startsWith("help-") && only.includes("help"));

try {
  await page.addInitScript(disguise, { real, WORK, HOME, KNOWN, icons });

  await setScale(1);
  for (const lang of ["en", "ko"]) {
    for (const [name, act] of Object.entries(movies)) {
      if (!wanted(name) || (lang === "en" && name === "analysis-gif")) continue;
      await start(lang);
      await sleep(500);
      const file = lang === "en" ? path.join(site, `${name.replace("-gif", "")}.gif`) : path.join(images, `${name.replace("-gif", "")}-ko.gif`);
      await record(file, act);
      if (name === "assistant-gif") {
        await page.keyboard.press("Control+z");
        await row("dataset.zip").waitFor();
        stamp();
      }
    }
  }

  await setScale(2);
  for (const [name, open] of Object.entries(screens)) {
    if (!wanted(name)) continue;
    await start("en");
    await open();
    for (const scheme of ["light", "dark"]) await shot(path.join(site, `${name}-${scheme}.webp`), scheme);
  }

  await setScale(1.5);
  for (const [name, open] of Object.entries(screens)) {
    if (!wanted(name)) continue;
    await start("ko");
    await open();
    const png = path.join(images, `${name}-ko.png`);
    await shot(png);
    execFileSync("ffmpeg", ["-v", "error", "-y", "-i", png, "-c:v", "libwebp", "-lossless", "1", "-compression_level", "6", path.join(site, `${name}-ko.webp`)]);
  }
  if (wanted("views")) {
    await start("ko");
    await page.keyboard.press("Control+Shift+7");
    await page.locator(".list.cards").waitFor();
    await page.click("#view");
    await page.locator(".menu").waitFor();
    await shot(path.join(images, "views-ko.png"));
    await page.keyboard.press("Escape");
  }
  if (wanted("settings")) {
    if (!wanted("views")) await start("ko");
    await page.keyboard.press("Control+Shift+6");
    await page.click("#settings");
    await page.click("#page-view");
    await shot(path.join(images, "settings-ko.png"));
    await page.keyboard.press("Escape");
  }

  const help = path.resolve("docs/help/img");
  fs.mkdirSync(help, { recursive: true });
  fs.writeFileSync(NOTES, [
    "# Weekly sync", "", "- Launch video: pick the final cut", "- Move old footage to the archive drive",
    "- Photos: back up 2025 before Friday", "",
  ].join("\n"));
  fs.utimesSync(NOTES, new Date("2026-11-24T10:30:00"), new Date("2026-11-24T10:30:00"));
  for (const lang of ["en", "ko"]) {
    await setScale(1);
    for (const [name, act] of Object.entries(helpMovies)) {
      if (!wanted(`help-${name}-gif`)) continue;
      await start(lang);
      await sleep(500);
      await record(path.join(help, `${name}-${lang}.gif`), act);
      if (name === "rename") {
        await page.keyboard.press("Control+z");
        await row("launch-final.mp4").waitFor();
        stamp();
      }
    }
    await setScale(1.5);
    for (const [name, open] of Object.entries(helpScreens)) {
      if (!wanted(`help-${name}`)) continue;
      await start(lang);
      await open();
      const png = path.join(temp, `${name}.png`);
      await shot(png);
      execFileSync("ffmpeg", ["-v", "error", "-y", "-i", png, "-c:v", "libwebp", "-quality", "88", "-compression_level", "6", path.join(help, `${name}-${lang}.webp`)]);
      await page.keyboard.press("Escape");
    }
  }
} catch (e) {
  fs.mkdirSync("e2e/out", { recursive: true });
  await page.screenshot({ path: "e2e/out/failure.png" }).catch(() => {});
  throw e;
} finally {
  await invoke("save_settings", { settings: before }).catch(console.error);
  await page
    .evaluate((saved) => Object.entries(saved).forEach(([key, value]) => (value ? localStorage.setItem(key, value) : localStorage.removeItem(key))), { layout, split })
    .catch(console.error);
  await app.close();
  stub.close();
  fs.rmSync(temp, { recursive: true, force: true, maxRetries: 3 });
}
