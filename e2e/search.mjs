// Usage: node e2e/search.mjs <folderai.exe> with no instance of its edition open.
// Uses only its own files. Leaves the clipboard and the Recycle Bin alone.
import assert from "node:assert/strict";
import * as fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { launch, settled, testExecutable } from "./harness.mjs";

const base = fs.mkdtempSync(path.join(fs.realpathSync.native(os.tmpdir()), "folderai-search-"));
const root = path.join(base, "문서");
fs.mkdirSync(root);
const out = path.resolve("e2e/out");
fs.mkdirSync(out, { recursive: true });
const write = (name, contents) => fs.writeFileSync(path.join(root, name), contents);
write("보고서 최종.txt", "납부 금액 1000");
write("보고서 초안.txt", "draft");
write("보고서 표.csv", "납부 금액,1000");
fs.mkdirSync(path.join(root, "보고서 모음"));
let app;
try {
  app = await launch(testExecutable(base), { port: 9473 });
} catch (error) {
  fs.rmSync(base, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
  throw error;
}
const { page } = app;
page.setDefaultTimeout(7000);
const errors = [];
page.on("pageerror", (e) => errors.push(e.message));
const search = page.locator("#search");
const filters = page.locator("#search-filters");
const edit = page.locator("#edit-filters");
const submit = filters.locator('button[type="submit"]');
const result = async (name) => {
  await page.locator('.row[data-name="' + name + '"]').waitFor();
  await page.waitForFunction(() => document.querySelectorAll(".row").length === 1 && !document.querySelector(".tab.on .spinner"));
};
try {
  await search.waitFor();
  await page.keyboard.press("Control+l");
  await page.locator("#address-input").fill(root);
  await page.keyboard.press("Enter");
  await page.locator('.row[data-name="보고서 표.csv"]').waitFor();

  await edit.click();
  await page.selectOption("#filter-modified", "custom");
  await page.fill("#filter-modified-min", "2020-01-02");
  await page.fill("#filter-modified-max", "2020-01-01");
  assert(await submit.isDisabled());
  await page.fill("#filter-modified-max", "2099-01-01");
  await page.selectOption("#filter-size", "custom");
  await page.fill("#filter-size-min", "1 MB");
  await page.fill("#filter-size-max", "5 B");
  assert(await submit.isDisabled());
  await page.fill("#filter-size-min", "5");
  await filters.screenshot({ path: path.join(out, "search-ranges.png") });
  await submit.click();
  await result("보고서 초안.txt");
  assert.equal(await search.inputValue(), "modified:2020-01-02..2099-01-01 size:5..5b");
  await edit.click();
  assert.equal(await page.inputValue("#filter-modified-min"), "2020-01-02");
  assert.equal(await page.inputValue("#filter-size-max"), "5b");
  await page.keyboard.press("Escape");

  await search.fill("보고서");
  await search.press("Alt+ArrowDown");
  await filters.waitFor();
  assert.equal(await page.inputValue("#filter-query"), "보고서");
  await page.fill("#filter-ext", "txt|pdf");
  assert.equal(await submit.isDisabled(), true);
  await page.fill("#filter-ext", "*.TXT");
  await page.selectOption("#filter-modified", "today");
  await page.fill("#filter-content", "납부 금액");
  await settled(page);
  await filters.screenshot({ path: path.join(out, "search-filters.png") });
  await submit.click();
  await result("보고서 최종.txt");
  assert.equal(await search.inputValue(), '보고서 ext:txt modified:today content:"납부 금액"');
  await edit.click();
  assert.equal(await page.inputValue("#filter-content"), "납부 금액");
  await page.selectOption("#filter-type", "folder");
  assert.equal(await page.locator("#filter-content").count(), 0);
  await page.keyboard.press("Escape");
  await filters.waitFor({ state: "hidden" });
  assert.equal(await search.inputValue(), '보고서 ext:txt modified:today content:"납부 금액"');
  await edit.click();
  await page.selectOption("#filter-type", "folder");
  await submit.click();
  await result("보고서 모음");
  assert.equal(await search.inputValue(), "보고서 type:folder modified:today");
  await edit.click();
  await filters.locator("button.link").click();
  await submit.click();
  assert.equal(await search.inputValue(), "보고서");
  await page.waitForFunction(() => document.querySelectorAll(".row").length === 4);
  await search.fill("보고서 ext:pdf");
  await page.locator(".empty-search .reset-filters").click();
  await page.waitForFunction(() => document.querySelectorAll(".row").length === 4);
  assert.equal(await search.inputValue(), "보고서");
  // Dismissing the draft should still search what was typed before it opened.
  await search.fill("찾을수없는이름");
  await search.press("Alt+ArrowDown");
  await page.fill("#filter-query", "보내지 않을 초안");
  await page.keyboard.press("Escape");
  await page.locator(".empty-search .edit-search").click();
  assert.equal(await search.inputValue(), "찾을수없는이름");
  assert(await search.evaluate((el) => document.activeElement === el && el.selectionEnd === el.value.length && el.selectionStart === 0));
  await search.press("Escape");
  assert.equal(await search.inputValue(), "");
  await page.keyboard.press("Control+Shift+P");
  await page.fill("#palette-input", "검색 조건");
  await page.click('.palette [data-command="searchFilters"]');
  await filters.waitFor();
  await page.keyboard.press("Escape");
  await filters.waitFor({ state: "hidden" });

  const session = await page.context().newCDPSession(page);
  await session.send("Emulation.setDeviceMetricsOverride", { width: 760, height: 480, deviceScaleFactor: 1, mobile: false });
  await edit.click();
  await settled(page);
  assert(await filters.evaluate((el) => {
    const rect = el.getBoundingClientRect();
    const fields = el.querySelector(".filter-fields");
    return rect.left >= 0 && rect.right <= innerWidth && rect.bottom <= innerHeight && el.scrollWidth === el.clientWidth
      && fields.scrollHeight === fields.clientHeight && fields.scrollWidth === fields.clientWidth;
  }), "filters overflow the smallest window");
  await page.screenshot({ path: path.join(out, "search-narrow.png") });
  await page.keyboard.press("Escape");
  await session.send("Emulation.clearDeviceMetricsOverride");
  assert.deepEqual(errors, []);
  console.log("ok   search filters, content phrases, cancellation, no results, reset and small windows");
} catch (error) {
  await page.screenshot({ path: path.join(out, "search-failure.png") }).catch(() => {});
  throw error;
} finally {
  await app.close();
  fs.rmSync(base, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
}
