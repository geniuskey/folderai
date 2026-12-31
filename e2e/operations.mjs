// Exercise the native confirmation boundary using only a disposable folder.
// Usage: node e2e/operations.mjs <folderai.exe> with this edition closed.
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { launch, testExecutable } from "./harness.mjs";

const root = fs.mkdtempSync(path.join(fs.realpathSync.native(os.tmpdir()), "folderai-operations-"));
const source = path.join(root, "원본");
const dest = path.join(root, "대상");
const at = (name) => path.join(source, name);
const target = (name) => path.join(dest, name);
const read = (file) => fs.readFileSync(file, "utf8");
let app;
try {
  fs.mkdirSync(source);
  fs.mkdirSync(dest);
  const sample = at("단축키 테스트.txt");
  fs.writeFileSync(sample, "disposable");
  app = await launch(testExecutable(root), { port: 9476 });
  const { page } = app;
  page.setDefaultTimeout(10000);
  await page.keyboard.press("Control+l");
  await page.fill("#address-input", source);
  await page.press("#address-input", "Enter");
  const row = page.locator('.row[data-name="단축키 테스트.txt"]');
  const dialog = page.locator("dialog[open]");
  for (const [shortcut, key] of [["Delete", "Enter"], ["Shift+Delete", "Escape"], ["Shift+Delete", "Enter"]]) {
    await row.click();
    await page.focus("#list");
    await page.keyboard.press(shortcut);
    await dialog.locator(".targets").filter({ hasText: sample }).waitFor();
    const permanent = shortcut === "Shift+Delete";
    const expected = permanent ? "#confirm" : "button.standard";
    assert(await dialog.locator(expected).evaluate((button) => button === document.activeElement), shortcut);
    assert.equal(read(sample), "disposable");
    await page.keyboard.press(key);
    await dialog.waitFor({ state: "detached" });
    if (permanent && key === "Enter") {
      await row.waitFor({ state: "detached" });
      assert(!fs.existsSync(sample));
    } else {
      assert.equal(read(sample), "disposable");
    }
  }
  console.log("ok   Shift+Delete defaults to permanent deletion, Escape cancels, ordinary Delete still defaults to cancel");

  const invoke = (cmd, args) => app.page.evaluate(async ([command, input]) => {
    try {
      return await window.__TAURI_INTERNALS__.invoke(command, input);
    } catch (e) {
      throw new Error(e.code ?? String(e));
    }
  }, [cmd, args]);
  const move = (sources) => invoke("plan_paste", { sources, dest, mode: "move" });
  const run = ({ token }) => invoke("run_plan", { token, onConflict: "skip", deleteSources: false });
  const history = async (redo) => {
    const { id, recycles } = await invoke("history_preview", { redo });
    assert.deepEqual(recycles, []);
    assert.equal((await invoke("history_run", { id, redo })).done, 1);
  };

  fs.writeFileSync(at("a.txt"), "move");
  fs.writeFileSync(at("b.txt"), "skip");
  fs.writeFileSync(target("b.txt"), "keep");
  fs.writeFileSync(at("c.txt"), "old");
  const time = new Date(2019, 0, 1);
  fs.utimesSync(at("c.txt"), time, time);
  const plan = await move(["a.txt", "b.txt", "c.txt"].map(at));
  fs.renameSync(at("c.txt"), at("original.txt"));
  fs.writeFileSync(at("c.txt"), "new");
  fs.utimesSync(at("c.txt"), time, time);
  const report = await run(plan);
  assert.deepEqual([report.done, report.skipped, report.failures.length], [1, 1, 1]);
  assert.equal(report.failures[0].error.code, "changed");
  assert.deepEqual(report.movedSources, [at("a.txt")]);
  assert.equal(read(at("b.txt")), "skip");
  assert.equal(read(target("b.txt")), "keep");
  assert.equal(read(at("c.txt")), "new");
  await assert.rejects(run(plan), /expired/i);
  await history(false);
  assert.equal(read(at("a.txt")), "move");
  await history(true);
  assert.equal(read(target("a.txt")), "move");
  console.log("ok   partial move, file identity, single-use approval, undo and redo");

  const folder = at("검사");
  const inside = path.join(folder, "하위");
  fs.mkdirSync(inside, { recursive: true });
  fs.writeFileSync(path.join(inside, "before.txt"), "unchanged");
  const deletion = await invoke("plan_trash", { targets: [folder], permanent: true });
  fs.renameSync(path.join(inside, "before.txt"), path.join(inside, "after.txt"));
  const rejected = await run(deletion);
  assert.equal(rejected.done, 0);
  assert.equal(rejected.failures[0].error.code, "changed");
  assert.equal(read(path.join(inside, "after.txt")), "unchanged");
  console.log("ok   a nested rename invalidates the permanent deletion");
} finally {
  if (app) await app.close();
  // WebView2 may briefly keep its cache open after the test window exits.
  await fs.promises.rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
}
