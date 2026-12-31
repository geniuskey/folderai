// Regression test for the background scheduler, including the real folder
// watcher. Only run against a test build, with no instance of its edition open.
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { launch, testExecutable } from "./harness.mjs";

const root = fs.mkdtempSync(path.join(fs.realpathSync.native(os.tmpdir()), "folderai-rule-"));
const folder = path.join(root, "inbox");
const dest = path.join(folder, "정리");
const at = (name) => path.join(folder, name);
const moved = (name) => path.join(dest, name);
const text = "납부 금액 1000";
const waitFor = async (file) => {
  for (let i = 0; i < 120 && !fs.existsSync(file); i++) await sleep(100);
  assert.equal(fs.existsSync(file), true, "background rule did not move " + path.basename(file));
};

let app;
try {
  const exe = testExecutable(root);
  fs.mkdirSync(folder);
  fs.writeFileSync(at("하나.txt"), text);
  fs.writeFileSync(at("제외.txt"), "draft");
  app = await launch(exe, { port: 9474 });
  const invoke = (command, args = {}) => app.page.evaluate(([cmd, data]) => Promise.race([
    window.__TAURI_INTERNALS__.invoke(cmd, data),
    new Promise((_, reject) => setTimeout(() => reject(new Error(cmd + " timed out")), 6000)),
  ]), [command, args]);
  const rule = { id: 0, name: "test", folder, enabled: true, query: 'ext:txt content:"납부 금액"', act: "move", target: "정리", waitMinutes: 0 };
  assert.equal((await invoke("rules_preview", { rule })).steps.length, 1);
  const { id } = await invoke("rules_save", { rule });
  await waitFor(moved("하나.txt"));
  fs.writeFileSync(at("둘.txt"), text);
  await waitFor(moved("둘.txt"));
  const { log } = await invoke("rules_list");
  assert.equal(log.length, 2);
  assert.equal(log[0].rule, id);
  const undo = await invoke("rules_undo", { id: log[0].id });
  assert.equal(undo.done, 1);
  assert.equal(fs.readFileSync(at("둘.txt"), "utf8"), text);
  assert.equal(fs.readFileSync(at("제외.txt"), "utf8"), "draft");
  assert.equal(await invoke("rules_run", { id }), null, "undo must not be repeated");
  fs.renameSync(at("둘.txt"), at("보관.bin"));
  fs.writeFileSync(at("둘.txt"), text + " 새 문서");
  await waitFor(moved("둘.txt"));
  assert.equal(fs.readFileSync(moved("둘.txt"), "utf8"), text + " 새 문서");
  assert.equal(fs.readFileSync(at("보관.bin"), "utf8"), text);
  await invoke("rules_delete", { id });
  assert.equal((await invoke("rules_list")).rules.length, 0);
  console.log("ok   preview, background rule, watcher, activity, undo, a new arrival at the same path and removal");
} finally {
  if (app) await app.close();
  fs.rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
}
