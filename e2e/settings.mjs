// Local model stub and disposable profile. No real documents or credentials.
// Usage: node e2e/settings.mjs <folderai.exe> with this edition closed.
import assert from "node:assert/strict";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { launch, testExecutable } from "./harness.mjs";

const root = fs.mkdtempSync(path.join(fs.realpathSync.native(os.tmpdir()), "folderai-settings-"));
const docs = path.join(root, "문서");
const out = path.resolve("e2e/out");
fs.mkdirSync(out, { recursive: true });
fs.mkdirSync(docs);
const documentPath = path.join(docs, "보험.txt");
const modified = new Date(2021, 0, 2);
fs.writeFileSync(documentPath, "납부 금액 1000");
fs.utimesSync(documentPath, modified, modified);
const requests = [];
let finishOld;
const stub = http.createServer(async (req, res) => {
  let body = "";
  for await (const data of req) body += data;
  requests.push({ url: req.url, header: req.headers["x-test"], body });
  res.setHeader("Content-Type", "application/json");
  if (req.url === "/old/models") {
    finishOld = () => res.end(JSON.stringify({ data: [{ id: "old" }] }));
  } else if (req.url.endsWith("/models")) {
    res.end(JSON.stringify({ data: [{ id: "chat" }, { id: "embed" }] }));
  } else if (req.url.endsWith("/embeddings")) {
    res.end(JSON.stringify({ data: JSON.parse(body).input.map((_, index) => ({ index, embedding: [1, 0] })) }));
  } else {
    res.writeHead(404).end();
  }
});
await new Promise((resolve) => stub.listen(0, "127.0.0.1", resolve));
const base = "http://127.0.0.1:" + stub.address().port;
const errors = [];
let app;
try {
  app = await launch(testExecutable(root), { port: 9475 });
  const { page } = app;
  page.setDefaultTimeout(9000);
  page.on("pageerror", (e) => errors.push(e.message));
  const invoke = (cmd) => page.evaluate((c) => window.__TAURI_INTERNALS__.invoke(c), cmd);
  const open = async (name) => {
    await page.click("#settings");
    await page.click("#page-" + name);
  };
  const save = async () => {
    await page.click("#save-settings");
    await page.locator(".settings-pane").waitFor({ state: "detached" });
  };
  await page.locator("#search").waitFor();
  await page.keyboard.press("Control+l");
  await page.fill("#address-input", docs);
  await page.keyboard.press("Enter");
  await page.locator('.row[data-name="보험.txt"]').waitFor();

  await open("search");
  await page.check("#option-fullText");
  await page.click("#full-text-add");
  assert.equal(await page.inputValue("#full-text-folders"), docs);
  assert.equal(await page.locator("#full-text-add").isDisabled(), true);
  assert.equal(await page.locator("#full-text-update").count(), 0);
  await page.fill("#full-text-folders", "relative");
  await page.click("#save-settings");
  await page.locator(".settings-error").waitFor();
  assert.equal(await page.locator("#page-search").getAttribute("aria-selected"), "true");
  const pasted = '"' + docs + '"\n' + docs.toLowerCase() + "\\";
  await page.fill("#full-text-folders", pasted);
  await page.locator(".settings-error").waitFor({ state: "hidden" });
  assert.equal(await page.inputValue("#full-text-folders"), pasted);
  await save();
  assert.deepEqual((await invoke("boot")).settings.fullTextFolders, [docs]);
  await open("search");
  await page.locator("#full-text-state").filter({ hasText: "파일 1개" }).waitFor();
  await page.locator("#full-text-update").scrollIntoViewIfNeeded();
  await page.locator(".settings-pane").screenshot({ path: path.join(out, "settings-index.png") });
  await page.fill("#full-text-folders", docs + "\\changed");
  assert.equal(await page.locator("#full-text-update").count(), 0);
  await page.fill("#full-text-folders", docs);
  console.log("ok   current folder, invalid paths, copied paths, indexing and unsaved changes");

  await page.click("#page-ai");
  await page.check("#ai-enabled");
  await page.fill("#ai-endpoint", "ftp://invalid");
  await page.click("#save-settings");
  await page.locator(".settings-error").filter({ hasText: "http" }).waitFor();
  await page.fill("#ai-endpoint", base + "/old");
  for (let i = 0; i < 100 && !finishOld; i++) await delay(40);
  assert(finishOld, "first request did not start");
  await page.fill("#ai-endpoint", base + "/new");
  finishOld();
  await page.locator("#settings-message").filter({ hasText: "모델 2개" }).waitFor();
  assert.equal(await page.inputValue("#ai-model"), "chat");
  await page.fill("#ai-headers", "X-Test: local");
  await page.fill("#ai-endpoint", base + "/private");
  await delay(650);
  assert(!requests.some((r) => r.header || r.url.startsWith("/private/")));
  await page.click("#load-models");
  await page.locator("#settings-message").filter({ hasText: "모델 2개" }).waitFor();
  assert.equal(requests.at(-1).header, "local");
  assert.equal(requests.at(-1).url, "/private/models");
  console.log("ok   invalid endpoint, delayed responses and explicit refresh for changed headers");

  await page.check("#ai-semantic");
  await page.selectOption("#ai-embedding-model", "embed");
  await page.click("#semantic-add");
  assert.equal(await page.inputValue("#semantic-folders"), docs);
  assert.equal(await page.locator("#semantic-update").count(), 0);
  await save();
  await open("ai");
  await page.locator("#semantic-state").filter({ hasText: "문서 1개" }).waitFor();
  const sent = requests.filter((r) => r.url.endsWith("/embeddings"));
  assert.equal(sent.length, 1);
  assert.deepEqual(JSON.parse(sent[0].body), { model: "embed", input: ["보험.txt\n납부 금액 1000"] });
  await save();

  const search = async (query, expected) => {
    await page.fill("#search", query);
    await page.press("#search", "Enter");
    await page.waitForFunction(([query, expected]) => {
      const list = document.querySelector("#list");
      return document.querySelector("#search").value === query && document.querySelector(".filter-chips")
        && !document.querySelector(".tab.on .spinner")
        && (expected ? list.querySelector('.row[data-name="보험.txt"]') : list.querySelector(".empty-search"));
    }, [query, expected], { timeout: 10000 });
  };
  await search("about:보험", true);
  const old = fs.statSync(documentPath);
  fs.renameSync(documentPath, path.join(root, "이전.txt"));
  fs.writeFileSync(documentPath, "납부 금액 2000");
  fs.utimesSync(documentPath, modified, modified);
  const current = fs.statSync(documentPath);
  assert.deepEqual([current.size, current.mtimeMs], [old.size, old.mtimeMs]);
  await search("content:1000", false);
  await search("content:2000", true);
  await search("about:금액", false);
  const inputs = requests.filter((r) => r.url.endsWith("/embeddings")).flatMap((r) => JSON.parse(r.body).input);
  assert(inputs.includes("보험") && inputs.includes("금액"));
  assert(!inputs.some((text) => text.includes("2000")));
  console.log("ok   replaced files stop matching old text and cached snippets before reindexing");

  await page.press("#search", "Escape");
  await open("search");
  await page.uncheck("#option-fullText");
  await page.click("#page-ai");
  await page.uncheck("#ai-enabled");
  await save();
  await open("ai");
  await page.click("#semantic-clear");
  await page.locator("#semantic-state").filter({ hasText: "지웠습니다" }).waitFor();
  assert.equal((await invoke("semantic_status")).files, 0);
  assert.deepEqual(errors, []);
  console.log("ok   embedding inputs, saved scope and clearing the cache with AI off");
} catch (error) {
  await app?.page.screenshot({ path: path.join(out, "settings-failure.png") }).catch(() => {});
  console.error(errors);
  throw error;
} finally {
  stub.closeAllConnections();
  stub.close();
  if (app) await app.close();
  fs.rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
}
