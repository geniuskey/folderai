// End-to-end check of the installed Windows app against files on disk.
// Usage: node e2e/app.mjs <folderai.exe>
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import * as fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { killShellHelper, launch, settled } from "./harness.mjs";

const OUT = path.resolve("e2e/out");
fs.mkdirSync(OUT, { recursive: true });
const root = path.join(fs.realpathSync.native(os.tmpdir()), `폴더라이 테스트 🧪 ${process.pid}`);
const MB = 1024 * 1024;
const at = (...p) => path.join(root, ...p);

function write(size, ...p) {
  fs.mkdirSync(path.dirname(at(...p)), { recursive: true });
  fs.writeFileSync(at(...p), Buffer.alloc(size, 7));
}
write(6 * MB, "영상 모음", "큰 영상 🎬.bin");
write(3 * MB, "영상 모음", "여름 휴가", "clip one.bin");
write(1 * MB, "영상 모음", "여름 휴가", "clip two.bin");
write(2 * MB, "문서", "발표 자료.pptx");
write(5, "문서", "메모.txt");
write(0, "zero.txt");
write(4096, "비공개", "secret.bin");
for (let i = 0; i < 60; i++) write(1024, "작은 파일", `file${i}.txt`);
fs.mkdirSync(at("빈 폴더"));
fs.mkdirSync(at("받는 곳"));
fs.writeFileSync(at("받는 곳", "메모.txt"), "original");
fs.writeFileSync(at("문서", "메모.txt"), "fresh");
fs.utimesSync(at("영상 모음", "큰 영상 🎬.bin"), new Date("2020-01-02"), new Date("2020-01-02"));
execFileSync("cmd", ["/c", "mklink", "/J", at("문서", "순환 링크"), root]);
execFileSync("icacls", [at("비공개"), "/deny", "*S-1-1-0:(RD)"]);
const EXPECTED = 12 * MB + 5 + 60 * 1024 + 8;
// A page with a style and a picture beside it, a script and a picture from outside its folder.
// Apart from root, so that the totals stay as they are.
const web = `${root} 웹`;
const RED_DOT = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==";
fs.mkdirSync(path.join(web, "사이트", "그림"), { recursive: true });
fs.writeFileSync(path.join(web, "사이트", "index.html"), `<!doctype html><meta charset="utf-8"><link rel="stylesheet" href="style.css">
<h1>안녕 페이지</h1><img id="inside" src="그림/점.png"><img id="outside" src="../밖.png">
<script>document.body.append(Object.assign(document.createElement("p"), { id: "ran" }))</script>`);
fs.writeFileSync(path.join(web, "사이트", "style.css"), "h1 { color: rgb(255, 0, 0) }");
fs.writeFileSync(path.join(web, "사이트", "그림", "점.png"), Buffer.from(RED_DOT, "base64"));
fs.writeFileSync(path.join(web, "밖.png"), Buffer.from(RED_DOT, "base64"));
fs.writeFileSync(path.join(web, "메모 편집.txt"), "b\r\na\r\n");
// "한글 문서" in CP949 with Windows line ends, and "日本語" in Shift_JIS.
fs.writeFileSync(path.join(web, "한글 cp949.txt"), Buffer.from("c7d1b1db20b9aebcad0d0a0d0a", "hex"));
fs.writeFileSync(path.join(web, "japanese.txt"), Buffer.from("93fa967b8cea0d0a", "hex"));
// "名前,値" in Shift_JIS under a header, and an .ini in UTF-16 without a byte order mark.
fs.writeFileSync(path.join(web, "japanese.csv"), Buffer.from("612c620d0a96bc914f2c926c0d0a", "hex"));
fs.writeFileSync(path.join(web, "bomless.ini"), Buffer.from("[설정]\r\nname=value\r\n", "utf16le"));

// A stub that speaks the OpenAI protocol, for the AI settings to list its model.
const stub = http.createServer((req, res) => {
  res.setHeader("content-type", "application/json");
  res.end(JSON.stringify({ data: [{ id: "stub-model" }] }));
});
await new Promise((r) => stub.listen(0, "127.0.0.1", r));
const endpoint = `http://localhost:${stub.address().port}/v1`;

const app = await launch(process.argv[2]);
const { page } = app;
const results = [];
const errors = [];
page.on("pageerror", (e) => errors.push(e.message));
page.setDefaultTimeout(20000);

// The real clipboard is shared with every program. If someone cut files during
// the test, pasting would move them here, where they are deleted at the end.
let clip = null;
const clipboard = {
  clipboard_read: () => clip,
  clipboard_write: ({ paths, mode }) => void (clip = { paths, mode }),
  clipboard_clear: () => void (clip = null),
};
// WebView2 keeps its ipc.localhost requests from CDP, so page.route never sees
// them: the page's own fetch hands those commands to this process instead.
await page.exposeFunction("e2eClipboard", (command, args) => clipboard[command](args) ?? null);
const fakeClipboard = () => {
  const original = window.fetch;
  window.fetch = async (input, init) => {
    const command = /^http:\/\/ipc\.localhost\/(clipboard_\w+)$/.exec(String(input))?.[1];
    if (!command) return original(input, init);
    const result = await window.e2eClipboard(command, init?.body ? JSON.parse(init.body) : {});
    return new Response(JSON.stringify(result), { headers: { "Tauri-Response": "ok", "content-type": "application/json" } });
  };
};
await page.addInitScript(fakeClipboard);
await page.evaluate(fakeClipboard);

async function step(name, run) {
  try {
    const detail = await run();
    // Content must never push the window's layout out of place.
    const box = await page.locator(".toolbar").evaluate((el) => {
      const { left, width } = el.getBoundingClientRect();
      const inside = [...document.querySelectorAll(".scanbar, .details, .ai, .list, .chart")].every(
        (e) => e.getBoundingClientRect().right <= innerWidth + 1,
      );
      return { left, width, window: innerWidth, inside };
    });
    assert.deepEqual(box, { left: 0, width: box.window, window: box.window, inside: true }, "layout moved");
    results.push({ name, ok: true, ...(detail ? { detail } : {}) });
    console.log(`ok   ${name}${detail ? ` ${JSON.stringify(detail)}` : ""}`);
  } catch (e) {
    results.push({ name, ok: false, error: String(e.stack ?? e) });
    await page.screenshot({ path: path.join(OUT, "failure.png") }).catch(() => {});
    throw e;
  }
}
const shot = (name) => page.screenshot({ path: path.join(OUT, `${name}.png`) });
const row = (name) => page.locator(`.row[data-name="${name}"]`);
const arc = (name) => page.locator(`.arc[data-name="${name}"]`);
const location = () => page.locator("#address").getAttribute("title");
const scanId = () => page.locator(".scanbar").getAttribute("data-scan");
const waitAt = (p) => page.waitForFunction((want) => document.querySelector("#address")?.title === want, p);
const scanDone = () => page.waitForSelector('.scanbar[data-status="done"]', { timeout: 180000 });
/** Waits for the new scan; the old one already says it is done. */
async function rescan() {
  const old = await scanId();
  await page.click("#rescan");
  await page.waitForFunction((o) => document.querySelector(".scanbar")?.dataset.scan !== o, old);
  await scanDone();
}
async function go(typed, expected = typed) {
  await page.keyboard.press("Control+l");
  await page.locator("#address-input").fill(typed);
  await page.keyboard.press("Enter");
  await waitAt(expected);
}
async function choose(name) {
  await row(name).click();
  await page.waitForFunction((n) => document.querySelector(".row.selected")?.dataset.name === n, name);
}
/** Clicks inside a slice; the center of its box can lie outside a ring. */
async function clickArc(locator) {
  await settled(page);
  const p = await locator.evaluate((el) => {
    const mid = (Number(el.dataset.start) + Number(el.dataset.end)) * Math.PI;
    const r = 60 + (Number(el.dataset.depth) - 0.5) * 37;
    const q = new DOMPoint(r * Math.sin(mid), -r * Math.cos(mid)).matrixTransform(el.getScreenCTM());
    return { x: q.x, y: q.y };
  });
  await page.mouse.click(p.x, p.y);
}

let failed = false;
try {
  await step("starts offline with AI off, and switches language", async () => {
    const first = await page.locator("#analyze").innerText();
    await page.click("#settings");
    await page.click("#page-ai");
    assert.equal(await page.locator("#ai-enabled").isChecked(), false);
    await page.click("#page-general");
    await page.selectOption("#language", "en");
    await page.click("#save-settings");
    await page.getByText("Analyze size").waitFor();
    // The text changes before saving ends, and the pane closes only then.
    await page.locator(".settings-pane").waitFor({ state: "detached" });
    await page.click("#settings");
    for (const name of ["general", "view", "search", "ai"]) {
      await page.click(`#page-${name}`);
      await shot(`settings-${name}-en`);
    }
    await page.getByText("Information sent to the model").waitFor();
    await shot("settings-en");
    await page.click("#page-general");
    await page.selectOption("#language", "ko");
    // Recycling asks first only when chosen, and later steps check that dialog.
    await page.check("#option-confirmTrash");
    await page.click("#save-settings");
    await page.getByText("용량 분석").waitFor();
    await page.locator(".settings-pane").waitFor({ state: "detached" });
    return { firstLabel: first };
  });

  await step("opens a pasted path with Korean, spaces and emoji", async () => {
    // Explorer's "Copy as path" adds quotes; the address bar removes them.
    await go(`"${root}"`, root);
    await row("영상 모음").waitFor();
    assert.equal(await page.title(), `${path.basename(root)} - FolderAI`);
  });

  await step("keeps not calculated and zero bytes apart", async () => {
    assert.equal(await row("빈 폴더").locator(".size").innerText(), "미계산");
    assert.equal(await row("zero.txt").locator(".size").innerText(), "0바이트");
  });

  await step("Windows supplies the icons, and both views keep the selection", async () => {
    await choose("zero.txt");
    const loaded = () => page.waitForFunction(() => [...document.images].every((i) => i.complete && i.naturalWidth > 0));
    await loaded();
    await page.click("#view");
    await page.getByRole("menuitemcheckbox", { name: /^큰 아이콘/ }).click();
    await page.waitForSelector('.list.icons .row.selected[data-name="zero.txt"]');
    await loaded();
    await shot("icons-ko");
    await page.focus("#list");
    await page.keyboard.press("ArrowLeft");
    await page.waitForFunction(() => document.querySelector(".row.selected")?.dataset.name !== "zero.txt");
    await page.click("#view");
    await page.getByRole("menuitemcheckbox", { name: "자세히" }).click();
    await page.waitForSelector(".list.table .row.selected");
  });

  await step("every view shows the items where a click selects them", async () => {
    await go(at("작은 파일"));
    const looks = ["icons", "icons", "icons", "names", "names", "table", "cards", "content"];
    for (const [i, look] of looks.entries()) {
      await page.keyboard.press(`Control+Shift+Digit${i + 1}`);
      await page.waitForSelector(`.list.${look}${i === 4 ? ".columns" : ":not(.columns)"} #row-1[data-name]`);
      await page.locator("#row-1").click();
      await page.waitForSelector("#row-1.selected");
      await page.keyboard.press("End");
      await page.waitForSelector("#row-59.selected[data-name]");
      const inside = await page.locator("#row-59").evaluate((el) => {
        const [item, list] = [el, el.closest(".rows")].map((x) => x.getBoundingClientRect());
        return item.left < list.right && item.right > list.left && item.top < list.bottom && item.bottom > list.top;
      });
      assert.equal(inside, true, look);
      await shot(`view-${i + 1}`);
      await page.keyboard.press("Home");
      await page.waitForSelector("#row-0.selected[data-name]");
    }
    await page.keyboard.press("Control+Shift+Digit5");
    await page.waitForSelector(".list.columns");
    await page.keyboard.press("ArrowDown");
    await page.waitForSelector("#row-1.selected");
    await page.locator("#list").hover();
    await page.keyboard.down("Control");
    await page.mouse.wheel(0, 120);
    await page.keyboard.up("Control");
    await page.waitForSelector(".list.table");
  });

  await step("the view menu hides extensions, adds check boxes and hides the navigation pane", async () => {
    const toggle = async (name) => {
      await page.click("#view");
      await page.getByRole("menuitemcheckbox", { name }).click();
    };
    await go(root);
    await toggle("파일 확장명");
    await row("zero.txt").locator(".text", { hasText: /^zero$/ }).waitFor();
    await choose("zero.txt");
    await page.keyboard.press("F2");
    assert.equal(await page.locator("#name-input").inputValue(), "zero");
    await page.locator("#name-input").fill("none");
    await page.keyboard.press("Enter");
    await row("none.txt").waitFor();
    assert.equal(fs.existsSync(at("none.txt")), true);
    await page.keyboard.press("Control+z");
    await row("zero.txt").waitFor();
    await toggle("파일 확장명");
    await row("zero.txt").locator(".text", { hasText: "zero.txt" }).waitFor();

    await toggle("항목 확인란");
    await choose("문서");
    await row("zero.txt").hover();
    await row("zero.txt").locator(".checkbox").click();
    await page.waitForFunction(() => document.querySelectorAll(".row.selected").length === 2);
    await shot("check-boxes-ko");
    await toggle("항목 확인란");

    await toggle("간단히 보기");
    await page.waitForFunction(() => document.querySelector("#row-0").offsetHeight === 22);
    await toggle("간단히 보기");

    await toggle("탐색 창");
    await page.locator(".sidebar").waitFor({ state: "detached" });
    await toggle("탐색 창");
    await page.locator(".sidebar").waitFor();
  });

  await step("This PC lists drives and accepts no file commands", async () => {
    await page.locator("#drives .place").first().click();
    await page.locator('.drive[data-drive="C:\\\\"]').waitFor();
    for (const id of ["new-folder", "paste", "analyze", "up"]) {
      assert.equal(await page.locator(`#${id}`).isDisabled(), true, id);
    }
    await page.keyboard.press("Control+Shift+U");
    await page.keyboard.press("Control+Shift+N");
    await sleep(300);
    assert.equal(await page.locator("dialog, .analysis").count(), 0);
    await page.locator('.drive[data-drive="C:\\\\"]').dblclick();
    await waitAt("C:\\");
    await page.keyboard.press("Alt+ArrowUp");
    await page.locator(".this-pc").waitFor();
    await go(root);
    await row("zero.txt").waitFor();
  });

  /** Adds the folder that is open to the favorites, from its tab's menu. */
  const pinFolder = async () => {
    await page.locator('[data-tab][aria-selected="true"]').click({ button: "right" });
    await page.getByRole("menuitem", { name: "즐겨찾기에 추가", exact: true }).click();
  };

  await step("favorites and tabs are independent", async () => {
    await pinFolder();
    const favorite = page.locator("#favorites .place", { hasText: path.basename(root) });
    await favorite.waitFor();
    await page.keyboard.press("Control+t");
    await page.waitForFunction(() => document.querySelectorAll("[data-tab]").length === 2);
    await go(at("문서"));
    await row("메모.txt").waitFor();
    await page.keyboard.press("Control+Shift+Tab");
    await waitAt(root);
    assert.equal(await page.locator("#back").isDisabled(), false);
    await page.keyboard.press("Control+Tab");
    await waitAt(at("문서"));
    await favorite.click();
    await waitAt(root);
    await page.keyboard.press("Alt+ArrowLeft");
    await waitAt(at("문서"));
    await page.keyboard.press("Alt+ArrowRight");
    await waitAt(root);
    await page.keyboard.press("Control+w");
    await page.waitForFunction(() => document.querySelectorAll("[data-tab]").length === 1);
    await waitAt(root);
  });

  await step("the navigation pane has its own menu, apart from the selection", async () => {
    const place = (name) => page.locator("#favorites .entry", { hasText: name });
    const item = (name) => page.getByRole("menuitem", { name, exact: true });
    const menu = async (locator) => {
      await locator.click({ button: "right" });
      await page.locator(".menu").waitFor();
    };
    fs.mkdirSync(at("옮길 폴더", "안쪽"), { recursive: true });
    await go(at("옮길 폴더"));
    await pinFolder();
    await place("옮길 폴더").waitFor();
    await go(root);
    await choose("zero.txt");

    await menu(place("옮길 폴더"));
    await shot("place-menu-ko");
    await item("복사").click();
    assert.deepEqual(clip, { paths: [at("옮길 폴더")], mode: "copy" });
    await page.waitForSelector('.row.selected[data-name="zero.txt"]');

    clip = { paths: [at("문서", "메모.txt")], mode: "copy" };
    await menu(place("옮길 폴더"));
    await item("붙여넣기").click();
    for (let i = 0; i < 50 && !fs.existsSync(at("옮길 폴더", "메모.txt")); i++) await sleep(100);
    assert.equal(fs.readFileSync(at("옮길 폴더", "메모.txt"), "utf8"), "fresh");
    clip = null;

    // A favorite and an open folder inside it follow the new name.
    await go(at("옮길 폴더", "안쪽"));
    await menu(place("옮길 폴더"));
    await item("이름 바꾸기").click();
    assert.equal(await page.locator(".sidebar #name-input").inputValue(), "옮길 폴더");
    await page.locator("#name-input").fill("새 이름");
    await page.keyboard.press("Enter");
    await waitAt(at("새 이름", "안쪽"));
    await place("새 이름").waitFor();
    assert.equal(fs.existsSync(at("새 이름", "안쪽")), true);

    await menu(place("새 이름"));
    await item("새 폴더").click();
    await waitAt(at("새 이름"));
    await page.locator(".list #name-input").fill("추가");
    await page.keyboard.press("Enter");
    await row("추가").waitFor();

    // Once the open folder is gone, its parent takes its place.
    await go(at("새 이름", "안쪽"));
    await menu(place("새 이름"));
    await item("휴지통으로 이동").click();
    await page.locator("dialog .targets li").waitFor();
    await page.click("#confirm");
    await waitAt(root);
    assert.equal(fs.existsSync(at("새 이름")), false);
    await menu(place("새 이름"));
    await item("즐겨찾기에서 제거").click();
    await place("새 이름").waitFor({ state: "detached" });
    fs.rmSync(at("옮길 폴더"), { recursive: true, force: true });

    // Drives stay as they are, and This PC has no file commands at all.
    await menu(page.locator("#drives .entry").nth(1));
    for (const name of ["잘라내기", "복사", "이름 바꾸기", "휴지통으로 이동"]) {
      assert.equal(await item(name).isDisabled(), true, name);
    }
    await page.keyboard.press("Escape");
    await menu(page.locator("#drives .entry").first());
    assert.equal(await page.locator(".menu .strip").count(), 0);
    await item("접기").click();
    await page.waitForFunction(() => document.querySelectorAll("#drives .entry").length === 1);
    await menu(page.locator("#drives .entry").first());
    await item("펼치기").click();
    await page.locator("#drives .entry").nth(1).waitFor();
  });

  await step("columns change places when their headers are dragged", async () => {
    const order = () => page.locator(".head .cell").evaluateAll((all) => all.map((el) => el.classList[1]));
    const drag = async (from, to, side) => {
      const [a, b] = await Promise.all([from, to].map((c) => page.locator(`.head .${c}`).boundingBox()));
      await page.mouse.move(a.x + 30, a.y + 14);
      await page.mouse.down();
      await page.mouse.move(b.x + (side === "before" ? 5 : b.width - 5), b.y + 14, { steps: 5 });
      await page.locator(".column-mark").waitFor();
      await shot("column-drag-ko");
      await page.mouse.up();
      await page.locator(".column-mark").waitFor({ state: "detached" });
    };
    assert.deepEqual(await order(), ["name", "modified", "type", "size"]);
    await drag("size", "name", "before");
    assert.deepEqual(await order(), ["size", "name", "modified", "type"]);
    const cells = await page.locator("#row-0 .cell").evaluateAll((all) => all.map((el) => el.classList[1]));
    assert.deepEqual(cells, ["size", "name", "modified", "type"]);
    const [head, cell] = await Promise.all([".head .name", "#row-0 .name"].map((x) => page.locator(x).boundingBox()));
    assert.ok(Math.abs(head.x - cell.x) < 3, `${head.x} ${cell.x}`);
    // The drag did not also sort.
    assert.equal(await page.locator(".head .name").getAttribute("aria-sort"), "ascending");
    await drag("size", "type", "after");
    assert.deepEqual(await order(), ["name", "modified", "type", "size"]);
    await page.locator(".head .name button").click();
    await page.waitForSelector('.head .name[aria-sort="descending"]');
    await page.locator(".head .name button").click();
    await page.waitForSelector('.head .name[aria-sort="ascending"]');
  });

  await step("search finds items in subfolders, and works like any other list", async () => {
    await go(root);
    await page.keyboard.press("Control+f");
    await page.keyboard.type("clip");
    await row("clip one.bin").waitFor();
    await row("clip two.bin").waitFor();
    await page.waitForFunction(() => !document.querySelector(".tab.on .spinner"));
    assert.equal(await page.locator(".row").count(), 2);
    assert.equal(await row("clip one.bin").locator(".location").innerText(), at("영상 모음", "여름 휴가"));
    for (const id of ["new-folder", "paste", "analyze"]) assert.equal(await page.locator(`#${id}`).isDisabled(), true, id);
    await shot("search-ko");

    await page.fill("#search", "*.TXT 메모");
    await row("메모.txt").first().waitFor();
    await page.waitForFunction(() => document.querySelectorAll(".row").length === 2);
    await page.fill("#search", "없는 이름 zzz");
    await page.getByText("검색 결과가 없습니다.").waitFor();

    await page.fill("#search", "clip one");
    await row("clip one.bin").waitFor();
    await choose("clip one.bin");
    await page.keyboard.press("F2");
    await page.locator("#name-input").fill("clip one renamed.bin");
    await page.keyboard.press("Enter");
    await row("clip one renamed.bin").waitFor();
    await page.keyboard.press("F2");
    await page.locator("#name-input").fill("clip one.bin");
    await page.keyboard.press("Enter");
    await page.waitForSelector('.row.selected[data-name="clip one.bin"]');

    await row("clip one.bin").click({ button: "right" });
    await page.getByRole("menuitem", { name: "파일 위치 열기" }).click();
    await waitAt(at("영상 모음", "여름 휴가"));
    await page.waitForSelector('.row.selected[data-name="clip one.bin"]');
    assert.equal(await page.inputValue("#search"), "");
    await page.keyboard.press("Alt+ArrowLeft");
    await row("clip one.bin").locator(".location").waitFor();
    assert.equal(await page.inputValue("#search"), "clip one");
    await page.focus("#search");
    await page.keyboard.press("Escape");
    await row("zero.txt").waitFor();
    assert.equal(await page.locator(".head .location").count(), 0);
  });

  await step("Tab completes the address as a shell does and lists what the folder holds", async () => {
    const input = page.locator("#address-input");
    const valueIs = (v) => page.waitForFunction((v) => document.querySelector("#address-input")?.value === v, v);
    const options = () => page.locator("#address-suggestions [role=option] .text").allInnerTexts();
    await page.keyboard.press("Control+l");
    await input.fill(at("영"));
    await page.keyboard.press("Tab");
    await valueIs(`${at("영상 모음")}\\`);
    await page.waitForFunction(() => document.querySelectorAll("#address-suggestions [role=option]").length === 2);
    assert.deepEqual(await options(), [at("영상 모음", "여름 휴가"), at("영상 모음", "큰 영상 🎬.bin")]);
    await input.fill(at("받"));
    await page.keyboard.press("Tab");
    await valueIs(`${at("받는 곳")}\\`);
    await page.keyboard.press("Tab");
    await valueIs(at("받는 곳", "메모.txt"));
    await page.keyboard.press("Escape");
    await input.waitFor({ state: "detached" });
  });

  await step("the address bar runs commands in the open folder", async () => {
    const run = async (text) => {
      await page.keyboard.press("Control+l");
      await page.locator("#address-input").fill(text);
      await page.keyboard.press("Enter");
    };
    // Must never be started instead of the real one.
    fs.copyFileSync(path.join(process.env.SystemRoot, "System32", "whoami.exe"), at("문서", "cmd.exe"));
    await go(at("문서"));
    await run("cmd /c cd> 위치.txt");
    for (let i = 0; i < 50 && !fs.existsSync(at("문서", "위치.txt")); i++) await sleep(100);
    assert.equal(fs.existsSync(at("문서", "위치.txt")), true);
    await page.locator("#address-input").waitFor({ state: "detached" });
    assert.equal(await location(), at("문서"));
    await sleep(500);
    fs.rmSync(at("문서", "cmd.exe"));
    fs.rmSync(at("문서", "위치.txt"));
    await run("..\\영상 모음");
    await waitAt(at("영상 모음"));
    await run("folderai-no-such-command");
    await page.locator(".address-error").waitFor();
    await page.keyboard.press("Escape");
    await go(root);
  });

  await step("folder options apply at once, and can be restored", async () => {
    const save = async (...changes) => {
      await page.click("#settings");
      for (const change of changes) await change();
      await page.click("#save-settings");
      await page.locator(".settings-pane").waitFor({ state: "detached" });
    };
    const show = (name) => () => page.click(`#page-${name}`);
    await save(
      () => page.check('input[name="singleClick"][value="true"]'), show("view"),
      () => page.uncheck("#option-statusBar"), () => page.check("#option-fullPathTitle"),
      () => page.uncheck("#option-driveLetters"), () => page.check('input[name="typeToSearch"][value="true"]'),
      () => page.check("#option-checkboxes"),
    );
    assert.equal(await page.locator(".status").count(), 0);
    assert.equal(await page.title(), `${root} - FolderAI`);
    assert.equal(await page.locator("#drives .place", { hasText: "(C:)" }).count(), 0);
    await page.locator(".list.checkable").waitFor();
    await page.focus("#list");
    await page.keyboard.press("z");
    await page.waitForFunction(() => document.activeElement.id === "search" && document.activeElement.value === "z");
    await page.keyboard.press("Escape");
    await row("문서").waitFor();
    await row("영상 모음").locator(".text").hover();
    await page.waitForSelector('.row.selected[data-name="영상 모음"]');
    await row("영상 모음").locator(".text").click();
    await waitAt(at("영상 모음"));
    await save(
      () => page.click("#restore-defaults"), () => page.selectOption("#language", "ko"),
      () => page.check("#option-confirmTrash"), show("view"), () => page.click("#restore-defaults"),
    );
    await page.locator(".status").waitFor();
    assert.equal(await page.locator(".list.checkable").count(), 0);
    assert.equal(await page.title(), "영상 모음 - FolderAI");
    await go(root);
  });

  await step("tabs move within the window, close together and come back", async () => {
    const names = async () => {
      const read = () => [...document.querySelectorAll(".tab [role=tab]")].map((el) => el.innerText.trim());
      // A new tab has no name until its folder is known.
      await page.waitForFunction(() =>
        [...document.querySelectorAll(".tab [role=tab]")].every((el) => el.innerText.trim() !== "…"));
      return page.evaluate(read);
    };
    const item = (name) => page.getByRole("menuitem", { name });
    const tab = (name) => page.locator(".tab", { hasText: name });
    for (const name of ["문서", "영상 모음"]) {
      await page.keyboard.press("Control+t");
      await go(at(name));
    }
    const first = path.basename(root);
    assert.deepEqual(await names(), [first, "문서", "영상 모음"]);
    // At the screen edge even the space above the close button selects the tab.
    await page.click(".window-button.maximize");
    await page.waitForSelector(".window-button.restore");
    const close = await tab(first).locator(".close").boundingBox();
    await page.mouse.click(close.x + close.width / 2, 0);
    await waitAt(root);
    const last = await tab("영상 모음").boundingBox();
    await page.mouse.click(last.x + last.width / 2, 0);
    await waitAt(at("영상 모음"));
    await page.click(".window-button.restore");
    await page.waitForSelector(".window-button.maximize");
    await settled(page);
    const [from, to] = await Promise.all([tab("영상 모음"), tab(first)].map((x) => x.boundingBox()));
    await page.mouse.move(from.x + 60, from.y + 16);
    await page.mouse.down();
    await page.mouse.move(to.x + 20, to.y + 16, { steps: 12 });
    await shot("tab-drag-ko");
    assert.ok((await tab("영상 모음").boundingBox()).x >= 0);
    await page.mouse.up();
    assert.deepEqual(await names(), ["영상 모음", first, "문서"]);
    await page.keyboard.press("Control+2");
    await waitAt(root);
    await page.keyboard.press("Control+9");
    await waitAt(at("문서"));
    await tab("영상 모음").click({ button: "right" });
    await shot("tab-menu-ko");
    await item("오른쪽 탭 닫기").click();
    await page.waitForFunction(() => document.querySelectorAll(".tab").length === 1);
    await page.keyboard.press("Control+Shift+T");
    await page.waitForFunction(() => document.querySelectorAll(".tab").length === 2);
    await page.keyboard.press("Control+Shift+T");
    await page.waitForFunction(() => document.querySelectorAll(".tab").length === 3);
    assert.deepEqual((await names()).sort(), ["문서", "영상 모음", first].sort());
    await tab(first).click({ button: "right" });
    await item("다른 탭 닫기").click();
    await page.waitForFunction(() => document.querySelectorAll(".tab").length === 1);
    await tab(first).click({ button: "right" });
    await item("탭 복제").click();
    await page.waitForFunction(() => document.querySelectorAll(".tab").length === 2);
    await waitAt(root);
    await page.keyboard.press("Control+w");
    await page.waitForFunction(() => document.querySelectorAll(".tab").length === 1);
  });

  await step("a tab dragged out gets its own window, and can be dragged back", async () => {
    const context = page.context();
    const drag = async (source, el, x, y, check) => {
      const box = await el.boundingBox();
      await source.mouse.move(box.x + 60, box.y + 16);
      await source.mouse.down();
      await source.mouse.move(box.x + 60, 70, { steps: 3 });
      await source.mouse.move(x, y, { steps: 8 });
      await check?.();
      await source.mouse.up();
    };
    await page.keyboard.press("Control+t");
    await go(at("문서"));
    await choose("메모.txt");
    await page.keyboard.press("Control+Shift+U");
    await scanDone();
    const scan = await scanId();
    const opened = context.waitForEvent("page");
    await drag(page, page.locator(".tab.on"), 500, 400, () => page.locator(".tab.out").waitFor());
    const other = await opened;
    other.on("pageerror", (e) => errors.push(e.message));
    await other.waitForSelector(".tab");
    await page.waitForFunction(() => document.querySelectorAll(".tab").length === 1);
    await waitAt(root);
    await other.waitForFunction((want) => document.querySelector("#address")?.title === want, at("문서"));
    // The analysis moved along, without another scan.
    await other.waitForSelector(`.scanbar[data-scan="${scan}"][data-status="done"]`);
    await other.waitForSelector('.row.selected[data-name="메모.txt"]');
    await other.screenshot({ path: path.join(OUT, "window-2-ko.png") });

    // Settings reach every window.
    await other.evaluate(() => document.querySelector("#settings").click());
    await other.click("#page-view");
    await other.uncheck("#option-statusBar");
    await other.click("#save-settings");
    await page.locator(".status").waitFor({ state: "detached" });
    await other.click("#settings");
    await other.click("#page-view");
    await other.check("#option-statusBar");
    await other.click("#save-settings");
    await page.locator(".status").waitFor();
    // Settings take the analysis's place, and it comes back with the same scan.
    await other.keyboard.press("Control+Shift+U");
    await other.waitForSelector(`.scanbar[data-scan="${scan}"][data-status="done"]`);

    const place = (p) => p.evaluate(() => ({ x: screenX, y: screenY }));
    await page.evaluate(() => window.__TAURI_INTERNALS__.invoke("plugin:window|set_focus", {}));
    const [a, b] = [await place(page), await place(other)];
    const gone = other.waitForEvent("close");
    await drag(other, other.locator(".tab"), a.x - b.x + 700, a.y - b.y + 20, async () => {
      await page.locator(".tab.after").waitFor();
      const mark = () => getComputedStyle(document.querySelector(".tab.after"), "::after").width;
      assert.equal(await page.evaluate(mark), "3px");
      await shot("tab-merge-ko");
    });
    await gone;
    await page.waitForFunction(() => document.querySelectorAll(".tab").length === 2);
    await waitAt(at("문서"));
    await page.waitForSelector(`.scanbar[data-scan="${scan}"][data-status="done"]`);
    await page.keyboard.press("Control+w");
    await page.waitForFunction(() => document.querySelectorAll(".tab").length === 1);
    await waitAt(root);

    // Escape leaves everything as it was.
    await page.keyboard.press("Control+t");
    await page.waitForFunction(() => document.querySelectorAll(".tab").length === 2);
    await drag(page, page.locator(".tab.on"), 500, 400, () => page.keyboard.press("Escape"));
    await sleep(500);
    assert.equal(context.pages().length, 1);
    assert.equal(await page.locator(".tab").count(), 2);
    await page.keyboard.press("Control+w");
    await page.waitForFunction(() => document.querySelectorAll(".tab").length === 1);
  });

  await step("the split view shows another tab, and takes turns with the other panes", async () => {
    await go(root);
    const head = () => page.locator("#explorer-pane .pane-head .text").textContent();
    await page.click("#toggle-explorer");
    await page.locator('#explorer-pane .row[data-name="문서"]').waitFor();
    assert.equal(await page.locator(".tab").count(), 2);
    // It goes its own way, and the toolbar follows the pane in use.
    await page.locator('#explorer-pane .row[data-name="문서"] .text').dblclick();
    await page.waitForFunction(() => document.querySelector("#explorer-pane .pane-head .text")?.textContent === "문서");
    await waitAt(at("문서"));
    await page.locator('.main .row[data-name="zero.txt"] .text').click();
    await waitAt(root);
    await shot("split-view-ko");
    await page.click("#toggle-preview");
    await page.locator("#explorer-pane").waitFor({ state: "detached" });
    await page.click("#toggle-explorer");
    await page.locator(".preview-pane").waitFor({ state: "detached" });
    await page.locator("#explorer-pane .pane-head").waitFor();
    assert.equal(await head(), "문서");
    assert.equal(await page.locator(".tab").count(), 2);
    await page.click("#close-explorer");
    await page.locator("#explorer-pane").waitFor({ state: "detached" });
    await page.locator(".tab", { hasText: "문서" }).click();
    await waitAt(at("문서"));
    await page.keyboard.press("Control+w");
    await page.waitForFunction(() => document.querySelectorAll(".tab").length === 1);
    await waitAt(root);
  });

  await step("HTML files are drawn as pages, with what is beside them and without their scripts", async () => {
    await go(path.join(web, "사이트"));
    await choose("index.html");
    await page.click("#toggle-preview");
    const frame = page.frameLocator(".preview-pane iframe.preview-frame");
    await frame.locator("h1").waitFor();
    assert.equal(await frame.locator("h1").evaluate((h) => getComputedStyle(h).color), "rgb(255, 0, 0)");
    const width = (id) => frame.locator(`#${id}`).evaluate((img) => img.complete && img.naturalWidth);
    for (let i = 0; i < 50 && (await width("inside")) !== 1; i++) await sleep(100);
    assert.equal(await width("inside"), 1);
    assert.equal(await width("outside"), 0);
    assert.equal(await frame.locator("#ran").count(), 0);
    await shot("html-preview-ko");
    await page.click("#preview-html-source");
    await page.locator(".preview-pane pre code", { hasText: "안녕 페이지" }).waitFor();
    await page.click("#preview-html-source");
    await frame.locator("h1").waitFor();
    await page.click("#close-preview");
    await page.locator(".preview-pane").waitFor({ state: "detached" });
    await go(root);
  });

  await step("text previews name their encoding and line ends, and read again in another encoding", async () => {
    await go(web);
    await choose("한글 cp949.txt");
    await page.click("#toggle-preview");
    await page.locator(".preview-pane pre code", { hasText: "한글 문서" }).waitFor();
    await page.locator(".preview-pane .preview-bar", { hasText: "CRLF" }).waitFor();
    assert.match(await page.locator("#preview-encoding option:checked").textContent(), /CP949/);
    await choose("japanese.txt");
    await page.selectOption("#preview-encoding", "Shift_JIS");
    await page.locator(".preview-pane pre code", { hasText: "日本語" }).waitFor();
    await shot("preview-encoding-ko");
    await page.click("#preview-edit-text");
    await page.locator("#text-editor-status").waitFor();
    assert.equal(await page.locator("#text-editor-encoding").inputValue(), "Shift_JIS");
    await page.locator(".monaco-editor .view-lines").click();
    await page.keyboard.press("Control+End");
    await page.keyboard.type("東京");
    await page.keyboard.press("Control+s");
    await page.locator(".text-editor-notice", { hasText: "저장했습니다" }).waitFor();
    assert.equal(fs.readFileSync(path.join(web, "japanese.txt")).toString("hex"), "93fa967b8cea0d0a938c8b9e");
    await page.locator(".preview-bar button", { hasText: "편집 마치기" }).click();
    await page.locator("#text-editor-status").waitFor({ state: "detached" });
    await page.locator(".preview-pane pre code", { hasText: "東京" }).waitFor();
    await page.selectOption("#preview-encoding", "");
    await page.locator(".preview-pane pre code", { hasText: "日本語" }).waitFor({ state: "detached" });

    await choose("bomless.ini");
    await page.locator(".preview-pane pre code", { hasText: "name=value" }).waitFor();
    await page.click("#preview-edit-text");
    await page.locator("#text-editor-status").waitFor();
    assert.equal(await page.locator("#text-editor-encoding").inputValue(), "utf16LeNoBom");
    await page.locator(".preview-bar button", { hasText: "편집 마치기" }).click();
    await page.locator("#text-editor-status").waitFor({ state: "detached" });

    await choose("japanese.csv");
    await page.selectOption("#data-encoding", "Shift_JIS");
    await page.locator(".preview-pane", { hasText: "名前" }).waitFor();
    await page.click("#preview-edit-table");
    assert.equal(await page.locator("#table-editor-encoding").inputValue(), "Shift_JIS");
    await page.selectOption("#table-editor-encoding", "utf8");
    await page.keyboard.press("Control+s");
    await page.locator(".text-editor-notice", { hasText: "저장했습니다" }).waitFor();
    assert.equal(fs.readFileSync(path.join(web, "japanese.csv"), "utf8"), "a,b\r\n名前,値\r\n");
    await page.locator(".preview-bar button", { hasText: "편집 마치기" }).click();
    await page.click("#close-preview");
    await page.locator(".preview-pane").waitFor({ state: "detached" });
    await go(root);
  });

  await step("the text editor duplicates a line with Ctrl+D and saves with the line ends chosen", async () => {
    const file = path.join(web, "메모 편집.txt");
    await go(web);
    await choose("메모 편집.txt");
    await page.click("#toggle-preview");
    await page.click("#preview-edit-text");
    await page.locator("#text-editor-status").waitFor();
    assert.equal(await page.locator("#text-editor-encoding").inputValue(), "utf8");
    assert.equal(await page.locator("#text-editor-ending").inputValue(), "\r\n");
    await page.locator(".monaco-editor .view-lines").click();
    await page.keyboard.press("Control+Home");
    await page.keyboard.press("Control+d");
    await page.locator("#text-editor-status", { hasText: "4줄" }).waitFor();
    await page.selectOption("#text-editor-ending", "\n");
    await shot("text-editor-ko");
    await page.keyboard.press("Control+s");
    await page.locator(".text-editor-notice", { hasText: "저장했습니다" }).waitFor();
    assert.equal(fs.readFileSync(file, "utf8"), "b\nb\na\n");
    await page.locator(".preview-bar button", { hasText: "편집 마치기" }).click();
    await page.locator("#text-editor-status").waitFor({ state: "detached" });
    await page.click("#close-preview");
    await page.locator(".preview-pane").waitFor({ state: "detached" });
    await go(root);
  });

  await step("the text editor finds all, bookmarks what it found and writes a column", async () => {
    const file = path.join(web, "메모 편집.txt");
    await go(web);
    await choose("메모 편집.txt");
    await page.click("#toggle-preview");
    await page.click("#preview-edit-text");
    await page.locator("#text-editor-status").waitFor();
    await page.locator(".monaco-editor .view-lines").click();
    await page.keyboard.press("Control+Home");
    await page.keyboard.press("Control+Shift+f");
    await page.locator("#text-editor-find-all").fill("b");
    await page.locator(".find-summary", { hasText: "2줄에서 2개 찾음" }).waitFor();
    await page.locator(".find-all button", { hasText: "줄 북마크" }).click();
    await shot("text-editor-find-all-ko");
    await page.keyboard.press("Escape");
    await page.locator("#text-editor-find-all").waitFor({ state: "detached" });
    await page.locator(".text-editor-bookmark").nth(1).waitFor();
    await page.keyboard.press("Alt+c");
    await page.locator("#text-editor-column-text").fill("- ");
    await page.keyboard.press("Enter");
    await page.keyboard.press("Control+s");
    await page.locator(".text-editor-notice", { hasText: "저장했습니다" }).waitFor();
    assert.equal(fs.readFileSync(file, "utf8"), "- b\n- b\n- a\n");
    await page.locator(".preview-bar button", { hasText: "편집 마치기" }).click();
    await page.locator("#text-editor-status").waitFor({ state: "detached" });
    await page.click("#close-preview");
    await page.locator(".preview-pane").waitFor({ state: "detached" });
    await go(root);
  });

  await step("bad addresses report an error and stay put", async () => {
    await page.keyboard.press("Control+l");
    await page.locator("#address-input").fill(at("없는 폴더"));
    await page.keyboard.press("Enter");
    await page.locator(".address-error").waitFor();
    await page.keyboard.press("Escape");
    assert.equal(await location(), root);
  });

  await step("analysis totals match the disk, the list and the chart", async () => {
    await page.keyboard.press("Control+Shift+U");
    await scanDone();
    await page.waitForFunction((n) => document.querySelector("#chart")?.dataset.bytes === String(n), EXPECTED);
    // There is one list, with the largest items first.
    await page.waitForFunction(() => document.querySelector("#row-0")?.dataset.name === "영상 모음");
    assert.equal(await page.locator(".tree, .node").count(), 0);
    const list = await page.locator(".row").evaluateAll((els) =>
      els.map((e) => [e.dataset.name, Number(e.dataset.bytes ?? 0)]),
    );
    assert.equal(list.reduce((a, [, n]) => a + n, 0), EXPECTED);
    assert.equal(await row("영상 모음").locator(".pct").innerText(), "82.9%");
    // Its colors match the chart.
    const color = (selector, property) =>
      page.locator(selector).evaluate((el, p) => getComputedStyle(el)[p], property);
    assert.equal(
      await color('.row[data-name="영상 모음"] .bar i', "backgroundColor"),
      await color('.arc[data-name="영상 모음"]', "fill"),
    );
    assert.deepEqual(list.slice(0, 3), [["영상 모음", 10 * MB], ["문서", 2 * MB + 5], ["작은 파일", 60 * 1024]]);
    const arcs = await page.locator(".arc").evaluateAll((els) => els.map((e) => ({ ...e.dataset })));
    const inner = arcs.filter((a) => a.depth === "1");
    assert.equal(inner.reduce((a, x) => a + Number(x.bytes), 0), EXPECTED);
    for (const a of arcs) {
      assert.ok(Math.abs(a.end - a.start - a.bytes / EXPECTED) < 1e-9, a.name);
      const shown = list.find(([name]) => a.depth === "1" && name === a.name);
      if (shown) assert.equal(Number(a.bytes), shown[1]);
    }
    assert.equal(await page.locator(".scanbar").getAttribute("data-partial"), "true");
    assert.equal(await row("빈 폴더").locator(".size").innerText(), "0바이트");
    await page.waitForFunction(() => document.querySelector('.row[data-name="비공개"]')?.dataset.size === "denied");
    await page.locator(".scanbar .link").click();
    await page.locator("#issues li").nth(1).waitFor();
    const issues = await page.locator("#issues li").evaluateAll((els) => els.map((e) => e.dataset.issue).sort());
    assert.deepEqual(issues, ["denied", "link"]);
    await page.keyboard.press("Escape");
    await page.locator("dialog").waitFor({ state: "detached" });
    await shot("analysis-ko");
    return { bytes: EXPECTED, arcs: arcs.length };
  });

  await step("the 'other' slice shows its items in the list, without selecting any", async () => {
    await clickArc(page.locator('.arc[data-id="other"][data-depth="1"]'));
    await page.waitForFunction(() => document.querySelector(".row.cursor")?.dataset.name === "작은 파일");
    assert.equal(await page.locator(".row.selected").count(), 0);
    assert.equal(await location(), root);
  });

  await step("turning the analysis off restores the order and the view", async () => {
    const first = (name) => page.waitForFunction((n) => document.querySelector("#row-0")?.dataset.name === n, name);
    await page.keyboard.press("Control+Shift+U");
    await first("문서");
    assert.equal(await page.locator(".row .share").count(), 0);
    await page.locator(".view-button").last().click();
    await page.locator(".list.icons").waitFor();
    await page.keyboard.press("Control+Shift+U");
    await first("영상 모음");
    assert.equal(await page.locator(".list.icons").count(), 0);
    await row("영상 모음").locator(".pct").waitFor();
    await page.keyboard.press("Control+Shift+U");
    await page.locator(".list.icons").waitFor();
    await page.locator(".view-button").first().click();
    await page.keyboard.press("Control+Shift+U");
    await first("영상 모음");
    await page.waitForSelector("#chart");
  });

  await step("chart and list share one location and one scan", async () => {
    const scan = await scanId();
    await clickArc(arc("영상 모음"));
    await waitAt(at("영상 모음"));
    await row("큰 영상 🎬.bin").waitFor();
    await page.waitForFunction((n) => document.querySelector("#chart")?.dataset.bytes === String(n), 10 * MB);
    assert.equal(await scanId(), scan, "entering a scanned folder must reuse its result");
    await clickArc(arc("큰 영상 🎬.bin"));
    await page.waitForSelector('.row.selected[data-name="큰 영상 🎬.bin"]');
    await page.waitForSelector('.arc.selected[data-name="큰 영상 🎬.bin"]');
    const details = await page.locator("#details").innerText();
    assert.ok(details.includes("6 MB") && details.includes("60%"), details);
    await page.click("#chart-center");
    await waitAt(root);
    assert.equal(await scanId(), scan);
  });

  await step("the treemap shows the same items, with names, and stays on", async () => {
    await page.waitForFunction((n) => document.querySelector("#chart")?.dataset.bytes === String(n), EXPECTED);
    await page.locator(".label", { hasText: "영상 모음" }).waitFor();
    await page.click('[data-view="treemap"]');
    await page.waitForSelector('.treemap rect[data-name="영상 모음"]');
    await page.locator(".treemap .label", { hasText: "영상 모음" }).waitFor();
    await shot("treemap-ko");
    // Its name is the part of a folder that its items do not cover.
    await arc("영상 모음").click({ position: { x: 20, y: 8 } });
    await waitAt(at("영상 모음"));
    await arc("큰 영상 🎬.bin").click();
    await page.waitForSelector('.row.selected[data-name="큰 영상 🎬.bin"]');
    await page.waitForSelector('rect.selected[data-name="큰 영상 🎬.bin"]');
    await page.click("#chart-up");
    await waitAt(root);
    await page.keyboard.press("Control+Shift+U");
    await page.locator("#chart").waitFor({ state: "detached" });
    await page.keyboard.press("Control+Shift+U");
    await page.waitForSelector('[data-view="treemap"][aria-pressed="true"]');
    await page.click('[data-view="sunburst"]');
    await page.waitForSelector(".sunburst #chart-center");
  });

  await step("the keyboard reaches the same place through the list", async () => {
    await row("영상 모음").waitFor();
    await page.focus("#list");
    await page.keyboard.press("Home");
    await page.waitForSelector('.row.selected[data-name="영상 모음"]');
    await page.waitForSelector('.arc.selected[data-name="영상 모음"]');
    await page.keyboard.press("Enter");
    await waitAt(at("영상 모음"));
    await page.keyboard.press("Alt+ArrowUp");
    await waitAt(root);
  });

  await step("a deep selection never makes its parent folder a delete target", async () => {
    await row("영상 모음").waitFor();
    await page.waitForFunction((n) => document.querySelector("#chart")?.dataset.bytes === String(n), EXPECTED);
    await clickArc(arc("clip one.bin"));
    await page.waitForSelector('.row.contains[data-name="영상 모음"]');
    assert.equal(await page.locator(".row.selected").count(), 0);
    await page.focus("#list");
    await page.keyboard.press("Delete");
    await sleep(700);
    assert.equal(await page.locator("dialog").count(), 0);
    assert.ok(fs.existsSync(at("영상 모음")));
  });

  await step("file changes reach the live analysis, and a rescan matches the disk", async () => {
    const folders = () => page.evaluate(() =>
      Number(/폴더 ([\d,]+)개/.exec(document.querySelector(".scanbar .scaninfo")?.textContent ?? "")?.[1].replace(/,/g, "")));
    await clickArc(arc("문서"));
    await waitAt(at("문서"));
    await page.locator(".scanbar .note", { hasText: "자동 갱신" }).waitFor();
    const before = await folders();
    // An item selected earlier must not take the selection from a new one.
    await clickArc(arc("발표 자료.pptx"));
    await page.waitForSelector('.row.selected[data-name="발표 자료.pptx"]');
    await page.keyboard.press("Control+Shift+N");
    // The folder exists before it is named.
    await page.waitForSelector('.row.selected[data-name="새 폴더"] #name-input');
    assert.ok(fs.statSync(at("문서", "새 폴더")).isDirectory());
    await page.locator("#name-input").fill("새 폴더 ✨");
    await page.keyboard.press("Enter");
    await page.waitForSelector('.row.selected[data-name="새 폴더 ✨"]');
    assert.ok(fs.statSync(at("문서", "새 폴더 ✨")).isDirectory());
    // The watcher brings the change in, so the results never go out of date.
    for (let i = 0; i < 50 && (await folders()) === before; i++) await sleep(100);
    assert.equal(await folders(), before + 1);
    assert.equal(await page.locator(".scanbar").getAttribute("data-stale"), "false");
    await choose("새 폴더 ✨");
    await page.focus("#list");
    await page.keyboard.press("F2");
    await page.locator("#name-input").fill("메모.txt");
    await page.keyboard.press("Enter");
    await page.locator(".toast").waitFor();
    assert.equal(fs.readFileSync(at("문서", "메모.txt"), "utf8"), "fresh");
    assert.equal(await page.locator("#name-input").inputValue(), "메모.txt");
    await page.locator("#name-input").fill("정리함");
    await page.keyboard.press("Enter");
    await page.waitForSelector('.row.selected[data-name="정리함"]');

    await choose("발표 자료.pptx");
    await page.focus("#list");
    await page.keyboard.press("Delete");
    await page.locator("dialog .targets", { hasText: "발표 자료.pptx" }).waitFor();
    await shot("confirm-recycle");
    await page.keyboard.press("Escape");
    await page.locator("dialog").waitFor({ state: "detached" });
    assert.ok(fs.existsSync(at("문서", "발표 자료.pptx")), "cancel must not recycle");
    await page.focus("#list");
    // Shift+Delete skips the Recycle Bin, and always asks.
    await page.keyboard.press("Shift+Delete");
    await page.locator("dialog", { hasText: "영구" }).waitFor();
    await page.click("#confirm");
    await row("발표 자료.pptx").waitFor({ state: "detached" });
    assert.ok(!fs.existsSync(at("문서", "발표 자료.pptx")));

    await rescan();
    await page.waitForFunction(() => document.querySelector("#chart")?.dataset.bytes === "5");
    // The bar shows the totals of the folder the chart is in, and the whole scan at its top.
    await page.waitForSelector('.scanbar[data-bytes="5"]');
    await page.click("#chart-center");
    await waitAt(root);
    await page.waitForSelector(`.scanbar[data-bytes="${EXPECTED - 2 * MB}"]`);
    assert.equal(await page.locator(".scanbar").getAttribute("data-stale"), "false");
  });

  await step("paste never replaces a file without confirmation", async () => {
    const target = at("받는 곳", "메모.txt");
    const paste = async (button) => {
      await go(at("문서"));
      await choose("메모.txt");
      await page.focus("#list");
      clip = null;
      await page.keyboard.press("Control+c");
      for (let i = 0; i < 50 && !clip; i++) await sleep(50);
      assert.deepEqual(clip, { mode: "copy", paths: [at("문서", "메모.txt")] });
      await go(at("받는 곳"));
      await row("메모.txt").waitFor();
      await page.focus("#list");
      await page.keyboard.press("Control+v");
      await page.locator("dialog .targets", { hasText: "메모.txt" }).waitFor();
      assert.equal(fs.readFileSync(target, "utf8"), "original");
      if (button) await page.click(button);
      else await page.keyboard.press("Escape");
    };
    await paste(null);
    await page.locator("dialog").waitFor({ state: "detached" });
    assert.equal(fs.readFileSync(target, "utf8"), "original");
    await paste("#skip");
    await page.locator("#report").waitFor();
    await page.click("#confirm");
    assert.equal(fs.readFileSync(target, "utf8"), "original");
    await paste("#keep-both");
    await row("메모 (2).txt").waitFor();
    assert.equal(fs.readFileSync(at("받는 곳", "메모 (2).txt"), "utf8"), "fresh");
    assert.equal(fs.readFileSync(target, "utf8"), "original");
    await paste("#replace");
    await page.locator("dialog").waitFor({ state: "detached" });
    // The replaced file goes to the Recycle Bin first, so for a moment there is none.
    const now = () => { try { return fs.readFileSync(target, "utf8"); } catch { return null; } };
    for (let i = 0; i < 50 && now() !== "fresh"; i++) await sleep(100);
    assert.equal(fs.readFileSync(target, "utf8"), "fresh");
    // The app selects what it has pasted once it is done.
    await page.waitForSelector('.row.selected[data-name="메모.txt"]');
    await choose("메모 (2).txt");
    await page.focus("#list");
    await page.keyboard.press("Control+x");
    await row("메모 (2).txt").and(page.locator(".cut")).waitFor();
    assert.equal(clip.mode, "move");
    await go(at("빈 폴더"));
    await page.focus("#list");
    await page.keyboard.press("Control+v");
    await row("메모 (2).txt").waitFor();
    assert.ok(!fs.existsSync(at("받는 곳", "메모 (2).txt")));
    assert.equal(clip, null, "files can only be moved once");
  });

  await step("the mouse selects and renames like Explorer", async () => {
    await go(at("작은 파일"));
    await row("file5.txt").waitFor();
    const selected = () => page.locator(".row.selected").evaluateAll((els) => els.map((e) => e.dataset.name));
    const box = (name, cell) => row(name).locator(cell).boundingBox();
    const from = await box("file1.txt", ".size");
    const to = await box("file4.txt", ".size");
    await page.mouse.move(from.x + 30, from.y + 5);
    await page.mouse.down();
    await page.mouse.move(to.x + 20, to.y + 5, { steps: 5 });
    await page.locator(".band").waitFor();
    await shot("selecting");
    await page.mouse.up();
    await page.locator(".band").waitFor({ state: "detached" });
    assert.deepEqual(await selected(), ["file1.txt", "file2.txt", "file3.txt", "file4.txt"]);
    // Pressing a selected item keeps the selection until the button is up.
    await row("file2.txt").locator(".name .text").hover();
    await page.mouse.down();
    await sleep(100);
    assert.equal((await selected()).length, 4);
    await page.mouse.up();
    await page.waitForFunction(() => document.querySelectorAll(".row.selected").length === 1);
    await sleep(600);
    assert.equal(await page.locator("#name-input").count(), 0);
    await page.locator("#list").focus();
    await row("file2.txt").locator(".name .text").click();
    await page.locator("#name-input").fill("file2 renamed.txt");
    await row("file5.txt").click();
    await page.waitForFunction(() => document.querySelector(".row.selected")?.dataset.name === "file5.txt");
    await row("file2 renamed.txt").waitFor();
    await page.waitForFunction(() => document.querySelector(".row.selected")?.dataset.name === "file5.txt");
    assert.ok(fs.existsSync(at("작은 파일", "file2 renamed.txt")));
    fs.renameSync(at("작은 파일", "file2 renamed.txt"), at("작은 파일", "file2.txt"));
  });

  await step("changes by other programs appear, and keep the selection and position", async () => {
    await row("file2.txt").waitFor();
    await choose("file5.txt");
    await page.locator("#list").evaluate((el) => (el.scrollTop = 300));
    write(1024, "작은 파일", "0 new.txt");
    await page.waitForFunction(() => document.querySelector(".status span").textContent.includes("61"));
    assert.equal(await page.locator("#list").evaluate((el) => el.scrollTop), 300);
    await page.locator("#list").evaluate((el) => (el.scrollTop = 0));
    await row("0 new.txt").waitFor();
    await page.waitForFunction(() => document.querySelector(".row.selected")?.dataset.name === "file5.txt");
    fs.rmSync(at("작은 파일", "0 new.txt"));
    await row("0 new.txt").waitFor({ state: "detached" });
    // An open folder must not keep other programs from renaming its parent.
    await go(at("영상 모음", "여름 휴가"));
    await sleep(500);
    fs.renameSync(at("영상 모음"), at("옮긴 영상"));
    fs.renameSync(at("옮긴 영상"), at("영상 모음"));
  });

  await step("undo and redo ask before they take anything away", async () => {
    await go(at("받는 곳"));
    await row("메모.txt").waitFor();
    await page.focus("#list");
    await page.keyboard.press("Control+Shift+N");
    await page.locator("#name-input").fill("되돌릴 폴더");
    await page.keyboard.press("Enter");
    await page.waitForSelector('.row.selected[data-name="되돌릴 폴더"]');
    await page.keyboard.press("Control+z");
    await row("새 폴더").waitFor();
    assert.ok(!fs.existsSync(at("받는 곳", "되돌릴 폴더")));
    await page.keyboard.press("Control+y");
    await row("되돌릴 폴더").waitFor();
    await page.keyboard.press("Control+z");
    await row("새 폴더").waitFor();
    // This undo would recycle the folder itself.
    await page.keyboard.press("Control+z");
    await page.locator("dialog .targets", { hasText: "새 폴더" }).waitFor();
    await page.keyboard.press("Escape");
    await page.locator("dialog").waitFor({ state: "detached" });
    assert.ok(fs.existsSync(at("받는 곳", "새 폴더")));
    await page.keyboard.press("Control+z");
    await page.click("#confirm");
    await row("새 폴더").waitFor({ state: "detached" });

    await choose("메모.txt");
    await page.focus("#list");
    await page.keyboard.press("Delete");
    await page.click("#confirm");
    await row("메모.txt").waitFor({ state: "detached" });
    await page.locator("#list").click({ button: "right", position: { x: 60, y: 300 } });
    await page.getByRole("menuitem", { name: "실행 취소: 휴지통으로 이동" }).click();
    await row("메모.txt").waitFor();
    assert.equal(fs.readFileSync(at("받는 곳", "메모.txt"), "utf8"), "fresh");
  });

  await step("a long copy shows its progress and can be cancelled", async () => {
    const size = 4096 * MB;
    const big = fs.openSync(at("큰 파일.bin"), "w");
    try {
      // Reserve a regular file without writing gigabytes before the test starts.
      fs.ftruncateSync(big, size);
    } finally {
      fs.closeSync(big);
    }
    await go(root);
    await choose("큰 파일.bin");
    await page.focus("#list");
    await page.keyboard.press("Control+c");
    for (let i = 0; i < 50 && clip?.paths[0] !== at("큰 파일.bin"); i++) await sleep(50);
    await go(at("빈 폴더"));
    await page.focus("#list");
    await page.keyboard.press("Control+v");
    await page.locator("#job").waitFor();
    await shot("copying");
    await go(at("문서"));
    await row("메모.txt").waitFor();
    await page.click("#stop-job");
    await page.locator("#job").waitFor({ state: "detached" });
    await page.locator(".toast").waitFor();
    assert.deepEqual(fs.readdirSync(at("빈 폴더")).filter((n) => n !== "메모 (2).txt"), []);
    assert.equal(fs.statSync(at("큰 파일.bin")).size, size);
    fs.rmSync(at("큰 파일.bin"));
  });

  await step("a crash in the shell helper leaves the app running", async () => {
    // Nothing opens for an item that does not exist.
    const properties = (p) =>
      page.evaluate(
        (p) => window.__TAURI_INTERNALS__.invoke("properties", { target: { items: [p] } }).then(() => null, (e) => e.code),
        p,
      );
    assert.equal(await properties(at("없는 파일")), "notFound");
    const first = killShellHelper(app);
    assert.match(first, /^\d+$/, "there should be one helper");
    assert.equal(await properties(at("없는 파일")), "notFound");
    const second = killShellHelper(app);
    assert.match(second, /^\d+$/);
    assert.notEqual(second, first);
    await row("메모.txt").waitFor();
  });

  await step("AI settings accept only http and https addresses", async () => {
    await page.click("#settings");
    await page.click("#page-ai");
    await page.check("#ai-enabled");
    await page.fill("#ai-endpoint", "ftp://example.com/v1");
    await page.click("#save-settings");
    await page.getByText("http 또는 https 주소를").waitFor();
    // The list loads by itself once the address is there.
    await page.fill("#ai-endpoint", endpoint);
    await page.getByText("모델 1개를 찾았습니다.").waitFor();
    assert.equal(await page.inputValue("#ai-model"), "stub-model");
    await shot("settings-ko");
    await page.click("#save-settings");
    await page.locator(".settings-pane").waitFor({ state: "detached" });
  });

  await step("a lost model connection leaves browsing and analysis working", async () => {
    stub.closeAllConnections();
    await new Promise((r) => stub.close(r));
    await go(root);
    // The settings in the step before took the analysis's place.
    await page.keyboard.press("Control+Shift+U");
    await scanDone();
    await go(at("작은 파일"));
    await row("file2.txt").waitFor();
    await rescan();
    await page.waitForFunction(() => document.querySelector("#chart")?.dataset.bytes === String(60 * 1024));
  });

  await step("a busy scan allows tab switches, and a cancelled scan stays frozen", async () => {
    await page.keyboard.press("Control+Shift+U");
    await page.keyboard.press("Control+t");
    await go("C:\\");
    await page.keyboard.press("Control+Shift+U");
    await page.waitForSelector('.scanbar[data-status="running"]');
    const first = await scanId();
    const t0 = performance.now();
    await page.keyboard.press("Control+Shift+Tab");
    await waitAt(at("작은 파일"));
    const switchMs = Math.round(performance.now() - t0);
    await page.keyboard.press("Control+Tab");
    await waitAt("C:\\");
    const status = await page.locator(".scanbar").getAttribute("data-status");
    assert.equal(status, "running", "C:\\ finished before it could be cancelled");
    const t1 = performance.now();
    await page.click("#cancel-scan");
    await page.waitForSelector('.scanbar[data-status="cancelled"]');
    const cancelMs = Math.round(performance.now() - t1);
    await sleep(600);
    const bytes = () => page.locator(".scanbar").getAttribute("data-bytes");
    const frozen = await bytes();
    await sleep(1500);
    assert.equal(await bytes(), frozen);

    // Moving to an uncovered folder starts a small scan automatically.
    await go(at("받는 곳"));
    await page.waitForFunction((old) => {
      const scan = document.querySelector(".scanbar")?.dataset.scan;
      return scan && scan !== old;
    }, first);
    await scanDone();
    const now = await scanId();
    await sleep(1500);
    assert.equal(await scanId(), now);
    assert.equal(await page.locator("#chart").getAttribute("data-bytes"), "5");
    assert.equal(await page.locator("#chart").getAttribute("data-scan"), now);
    return { switchMs, cancelMs };
  });

  await step("closing the last window keeps it ready, so that the app opens again at once", async () => {
    // The app's visible windows of some size, which helper windows are not, or how long it
    // took them to appear once the app was started again.
    const script = path.join(os.tmpdir(), `folderai-windows-${process.pid}.ps1`);
    fs.writeFileSync(script, `param([int]$Id, [string]$Start)
Add-Type @"
using System; using System.Collections.Generic; using System.Runtime.InteropServices; using System.Text;
public static class Shown {
  public delegate bool Each(IntPtr h, IntPtr l);
  [StructLayout(LayoutKind.Sequential)] public struct Box { public int L, T, R, B; }
  [DllImport("user32")] static extern bool EnumWindows(Each each, IntPtr l);
  [DllImport("user32")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint id);
  [DllImport("user32")] static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32")] static extern bool GetWindowRect(IntPtr h, out Box b);
  [DllImport("user32", CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  public static List<string> Of(uint want) {
    var found = new List<string>();
    EnumWindows((h, l) => {
      uint id; Box b; GetWindowThreadProcessId(h, out id);
      if (id == want && IsWindowVisible(h) && GetWindowRect(h, out b) && b.R - b.L > 100 && b.B - b.T > 100) {
        var c = new StringBuilder(256); var t = new StringBuilder(256);
        GetClassName(h, c, 256); GetWindowText(h, t, 256);
        found.Add(c + " '" + t + "' " + (b.R - b.L) + "x" + (b.B - b.T));
      }
      return true;
    }, IntPtr.Zero);
    return found;
  }
}
"@
if ($Start) {
  $clock = [Diagnostics.Stopwatch]::StartNew()
  Start-Process -FilePath $Start
  while ([Shown]::Of($Id).Count -eq 0 -and $clock.ElapsedMilliseconds -lt 15000) { Start-Sleep -Milliseconds 20 }
  $clock.ElapsedMilliseconds
} else { ConvertTo-Json -Compress @([Shown]::Of($Id)) }
`);
    const ps = (...args) => execFileSync("powershell", ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", script,
      "-Id", String(app.child.pid), ...args], { encoding: "utf8" }).trim();
    const shown = () => JSON.parse(ps() || "[]");
    try {
      assert.equal(shown().length, 1, "the window before it is closed");
      assert.equal(await page.evaluate(() => document.querySelectorAll(".tab").length > 1), true);
      await page.evaluate(() => (window.oldPage = true));
      await page.locator(".window-button.chromeClose").click();
      // The page starts over while the window is hidden, where animation frames may not run.
      await page.waitForFunction(() => !window.oldPage && document.querySelector("#app .tab"), null,
        { polling: 100, timeout: 30000 });
      await sleep(1000);
      assert.equal(app.child.exitCode, null, "the app ended");
      assert.deepEqual(shown(), [], "the closed window is still on the screen");
      const reopenMs = Number(ps("-Start", path.resolve(process.argv[2])));
      assert.ok(reopenMs < 2000, `the window took ${reopenMs} ms to open again`);
      // As a new window would be.
      assert.equal(await page.locator(".tab").count(), 1);
      await page.locator(".row").first().waitFor();
      return { reopenMs };
    } finally {
      fs.rmSync(script, { force: true });
    }
  });

  assert.deepEqual(errors, [], "page errors");
} catch (e) {
  failed = true;
  console.error(e);
  console.error("page errors:", errors);
} finally {
  await app.close();
  stub.closeAllConnections();
  stub.close();
  execFileSync("icacls", [at("비공개"), "/remove:d", "*S-1-1-0"]);
  // Remove the junction itself before deleting the folder around it.
  if (fs.existsSync(at("문서", "순환 링크"))) fs.rmdirSync(at("문서", "순환 링크"));
  fs.rmSync(root, { recursive: true, force: true });
  fs.rmSync(web, { recursive: true, force: true });
  const environment = {
    os: `${os.version()} ${os.release()}`, cpu: os.cpus()[0].model, cores: os.cpus().length,
    memoryGiB: Math.round(os.totalmem() / 2 ** 30), ai: "stub server, not a real model",
  };
  fs.writeFileSync(path.join(OUT, "app.json"), JSON.stringify({ environment, failed, results, errors }, null, 2));
}
process.exit(failed ? 1 : 0);
