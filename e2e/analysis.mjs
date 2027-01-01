// Verify the analysis columns with a disposable profile and known local dates.
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { launch, testExecutable } from "./harness.mjs";

const base = fs.mkdtempSync(path.join(fs.realpathSync.native(os.tmpdir()), "folderai-analysis-"));
const root = path.join(base, "용량 분석");
let app;
try {
  fs.mkdirSync(root);
  const dates = [["폴더", "2022-04-03"], ["이전.txt", "2021-05-12"], ["최신.txt", "2025-11-07"]];
  for (const [name, day] of dates) {
    const file = path.join(root, name);
    if (name === "폴더") fs.mkdirSync(file);
    else fs.writeFileSync(file, name);
    const date = new Date(day + "T14:30:00");
    fs.utimesSync(file, date, date);
  }
  app = await launch(testExecutable(base), { port: 9478 });
  const { page } = app;
  page.setDefaultTimeout(10000);
  const header = page.locator(".head .modified");
  const open = async () => {
    await page.locator("#search").waitFor();
    await page.keyboard.press("Control+l");
    await page.fill("#address-input", root);
    await page.press("#address-input", "Enter");
    await page.locator('.row[data-name="최신.txt"]').waitFor();
  };
  const analyze = async () => {
    await page.click("#analyze");
    await page.locator('.scanbar[data-status="done"]').waitFor();
    await page.locator(".head .share").waitFor();
  };
  const toggle = async (checked) => {
    await page.locator(".head .name").click({ button: "right" });
    const item = page.getByRole("menuitemcheckbox", { name: "수정한 날짜", exact: true });
    assert.equal(await item.getAttribute("aria-checked"), String(checked));
    await item.click();
  };
  await open();
  await header.waitFor();
  await analyze();
  assert.equal(await header.count(), 0);
  await toggle(false);
  await header.waitFor();
  for (const [name, day] of dates) {
    const cell = page.locator(`.row[data-name="${name}"] .modified`);
    assert((await cell.innerText()).startsWith(day), name);
  }
  await header.locator("button").click();
  await page.locator('.head .modified[aria-sort="descending"]').waitFor();
  // Sorting can invalidate the virtual rows before the new page of results arrives.
  const expectOrder = async (expected) => {
    await page.waitForFunction((names) => {
      const rows = document.querySelectorAll('#list .row[data-name$=".txt"]');
      return rows.length === names.length && names.every((name, i) => rows[i].dataset.name === name);
    }, expected);
  };
  await expectOrder(["최신.txt", "이전.txt"]);
  await header.locator("button").click();
  await page.locator('.head .modified[aria-sort="ascending"]').waitFor();
  await expectOrder(["이전.txt", "최신.txt"]);
  await page.screenshot({ path: "e2e/out/analysis-dates.png" });
  await page.keyboard.press("Control+Shift+U");
  await page.locator(".head .share").waitFor({ state: "detached" });
  await page.reload();
  await open();
  await analyze();
  await header.waitFor();
  await toggle(true);
  await header.waitFor({ state: "detached" });
  await page.keyboard.press("Control+Shift+U");
  await header.waitFor();
  console.log("ok   analysis dates are opt-in, sortable, saved and separate from ordinary details");
} finally {
  if (app) await app.close();
  await fs.promises.rm(base, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
}
