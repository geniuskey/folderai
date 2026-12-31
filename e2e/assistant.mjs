// End-to-end check of the assistant, the command palette and the tab menus.
// It only changes its own files, and uses neither the Recycle Bin nor the
// clipboard. A private test profile keeps the model settings local to the test.
// Usage: node e2e/assistant.mjs <folderai.exe>
import assert from "node:assert/strict";
import * as fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { launch, testExecutable } from "./harness.mjs";

const OUT = path.resolve("e2e/out");
fs.mkdirSync(OUT, { recursive: true });
const base = fs.mkdtempSync(path.join(fs.realpathSync.native(os.tmpdir()), "folderai-assistant-"));
const root = path.join(base, "자료");
fs.mkdirSync(root);
const at = (...p) => path.join(root, ...p);
for (const dir of ["기존 폴더", "다른 폴더"]) fs.mkdirSync(at(dir));
for (const name of ["IMG_1.jpg", "IMG_2.jpg", "IMG_3.jpg", "보고서.pdf", "메모.txt"]) fs.writeFileSync(at(name), name);
fs.writeFileSync(at("기존 폴더", "보고서.pdf"), "original");
const files = () =>
  fs.readdirSync(root, { recursive: true, withFileTypes: true })
    .filter((e) => e.isFile())
    .map((e) => path.relative(root, path.join(e.parentPath, e.name)).replaceAll("\\", "/"))
    .sort();
const before = files();

const reply = (say, act, more = {}) => ({ say, do: act, items: [], pattern: "", changes: [], ...more });
const change = (op, items, folder = "", name = "", text = "") => ({ op, items, folder, name, text });
let replies = [];
let hang = false;
let hungUp = false;
const requests = [];
const stub = http.createServer((req, res) => {
  let body = "";
  req.on("data", (d) => (body += d));
  req.on("end", () => {
    requests.push(JSON.parse(body));
    res.setHeader("content-type", "text/event-stream");
    if (hang) {
      const timer = setInterval(() => res.write(": thinking\n\n"), 50);
      res.on("close", () => {
        clearInterval(timer);
        hungUp = true;
      });
      return;
    }
    const content = JSON.stringify(replies.shift());
    for (const part of [content.slice(0, 20), content.slice(20)]) {
      res.write(`data: ${JSON.stringify({ choices: [{ delta: { content: part } }] })}\n\n`);
    }
    res.end("data: [DONE]\n\n");
  });
});
let app;
try {
  app = await launch(testExecutable(base), { port: 9666 });
  await new Promise((resolve, reject) => stub.once("error", reject).listen(0, "127.0.0.1", resolve));
} catch (error) {
  if (app) await app.close();
  fs.rmSync(base, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
  throw error;
}
const { page } = app;
page.setDefaultTimeout(10000);
const errors = [];
page.on("pageerror", (e) => errors.push(e.message));
const invoke = (command, args = {}) =>
  page.evaluate(([c, a]) => window.__TAURI_INTERNALS__.invoke(c, a), [command, args]);
const { settings } = await invoke("boot");
const layout = await page.evaluate(() => localStorage.getItem("layout"));
const row = (name) => page.locator(`.row[data-name="${name}"]`);
const last = page.locator("#assistant .message").last();
const shot = (name) => page.screenshot({ path: path.join(OUT, `${name}.png`) });
const focused = () => page.evaluate(() => document.activeElement?.id);

async function step(name, run) {
  await run();
  const fits = await page.evaluate(() =>
    [...document.querySelectorAll(".toolbar, .commands > *, .list, .assistant, .status")].every(
      (e) => e.getBoundingClientRect().right <= innerWidth + 1,
    ));
  assert.ok(fits, "something is outside the window");
  console.log(`ok   ${name}`);
}

/** Sends a request and waits until the assistant is done, or wants a decision. */
async function ask(text, ...answers) {
  replies = answers;
  await page.fill("#prompt", text);
  await page.keyboard.press("Enter");
  await last.locator(".asked", { hasText: text }).waitFor();
  // The one that loses the race times out later, which is fine.
  const timeout = 30_000;
  const either = [last.locator('.proposal[data-state="open"]').waitFor({ timeout }),
    page.locator("#agent-stop").waitFor({ state: "detached", timeout })];
  await Promise.any(either);
  for (const waited of either) waited.catch(() => {});
}

const done = () => page.locator("#agent-stop").waitFor({ state: "detached" });

async function go(to) {
  await page.keyboard.press("Control+l");
  await page.locator("#address-input").fill(to);
  await page.keyboard.press("Enter");
  await page.waitForFunction((want) => document.querySelector("#address")?.title === want, to);
}

let failed = false;
try {
  await invoke("save_settings", { settings: { ...settings, language: "ko", ai: { ...settings.ai, enabled: false } } });
  await page.evaluate(() => localStorage.removeItem("layout"));
  await page.reload();
  await page.locator(".row").first().waitFor();
  // The shortcuts only work a moment after the page is drawn.
  await page.waitForTimeout(500);
  await go(root);
  await row("IMG_1.jpg").waitFor();

  await step("the assistant opens with a key, and explains that AI is off", async () => {
    await page.keyboard.press("Control+i");
    await page.getByText("AI가 꺼져 있습니다.").waitFor();
    assert.ok(await page.locator("#prompt").isDisabled());
    const endpoint = `http://127.0.0.1:${stub.address().port}/v1`;
    await invoke("save_settings", {
      settings: { ...settings, language: "ko", ai: { enabled: true, endpoint, model: "stub" } },
    });
    await page.locator("#prompt:enabled").waitFor();
    await shot("assistant-intro");
  });

  await step("changes wait for a decision, and those unticked stay off after a tab switch", async () => {
    await ask(
      "정리해줘",
      reply("", "list", { items: ["기존 폴더"] }),
      reply("사진은 한곳에 모으고, 문서는 기존 폴더로 옮깁니다.", "propose", {
        changes: [
          change("move", ["*.jpg"], "사진/여행", "여행 {n}"), change("move", ["보고서.pdf"], "기존 폴더"),
          change("trash", ["메모.txt"]), change("create", [], "보관"),
        ],
      }),
      reply("**정리했습니다.**", "answer"),
    );
    await last.locator('.proposal[data-state="open"]').waitFor();
    assert.ok(await page.locator("#agent-stop").isVisible(), "the assistant is not waiting");
    assert.deepEqual(files(), before, "something changed before it was applied");
    assert.equal(requests.length, 2);
    assert.ok(!JSON.stringify(requests).includes(path.basename(path.dirname(root))), "a full path was sent");
    const text = await last.innerText();
    for (const part of ["여행 1.jpg", "보고서 (2).pdf", "번호 추가", "휴지통으로 1개"]) {
      assert.ok(text.includes(part), `${part} in ${text}`);
    }
    assert.ok((await last.locator(".trail").textContent()).includes("폴더 살펴봄: 기존 폴더"));
    await shot("assistant-proposal");
    await last.locator(".group.trash input").first().click();
    await last.locator("li", { hasText: "IMG_2.jpg" }).locator("input").click();
    await page.keyboard.press("Control+t");
    await page.keyboard.press("Control+w");
    await last.locator(".apply", { hasText: "4개 적용" }).waitFor();
    assert.equal(await last.locator("li input:not(:checked)").count(), 2);
  });

  await step("only ticked changes are made, the assistant goes on, and one undo takes them all back", async () => {
    await last.locator(".apply").click();
    await done();
    await last.locator(".answer strong", { hasText: "정리했습니다." }).waitFor();
    await last.locator('.proposal[data-state="applied"]', { hasText: "변경 4개를 적용했습니다." }).waitFor();
    assert.equal(requests.length, 3, "the model was not told what was done");
    await row("사진").waitFor();
    assert.deepEqual(files(), [
      "IMG_2.jpg", "기존 폴더/보고서 (2).pdf", "기존 폴더/보고서.pdf", "메모.txt", "사진/여행/여행 1.jpg", "사진/여행/여행 3.jpg",
    ].sort());
    assert.ok(fs.existsSync(at("보관")));
    assert.equal(fs.readFileSync(at("기존 폴더", "보고서.pdf"), "utf8"), "original");
    await row("메모.txt").click();
    await shot("assistant-applied");
    await page.keyboard.press("Control+z");
    await row("IMG_1.jpg").waitFor();
    await row("사진").waitFor({ state: "detached" });
    assert.deepEqual(files(), before);
    assert.ok(!fs.existsSync(at("보관")) && !fs.existsSync(at("사진")));
  });

  await step("with a selection, nothing else can change", async () => {
    await row("메모.txt").click();
    await page.getByText("선택한 항목 1개만 변경").waitFor();
    const outside = reply("", "propose", { changes: [change("trash", ["IMG_1.jpg"])] });
    const inside = change("rename", ["메모.txt"], "", "할 일");
    const both = reply("이름을 바꿉니다.", "propose", { changes: [change("trash", ["IMG_1.jpg"]), inside] });
    await ask("이름 바꿔줘", outside, outside, both);
    assert.equal(await last.locator(".proposal li").count(), 1);
    assert.ok(JSON.stringify(requests.at(-1)).includes("여행 1.jpg"), "earlier changes are remembered");
    const asked = requests.length;
    await last.locator(".dismiss").click();
    await done();
    await last.getByText("변경 1개를 적용하지 않았습니다.").waitFor();
    await last.getByText("제외한 제안 1개").waitFor();
    assert.equal(requests.length, asked, "the model went on after the changes were turned down");
    assert.deepEqual(files(), before);
  });

  await step("a request can be cancelled, which also stops the model", async () => {
    hang = true;
    await page.fill("#prompt", "오래 걸리는 일");
    await page.keyboard.press("Enter");
    await last.locator(".spinner").waitFor();
    await page.waitForTimeout(600);
    await page.click("#agent-stop");
    await last.getByText("취소했습니다.").waitFor();
    for (let i = 0; i < 50 && !hungUp; i++) await page.waitForTimeout(100);
    assert.ok(hungUp, "the model is still working");
    hang = false;
    await page.click("#new-chat");
    await page.locator(".message").first().waitFor({ state: "detached" });
  });

  await step("tabs follow a folder that the assistant renames", async () => {
    await page.keyboard.press("Control+t");
    await go(at("다른 폴더"));
    await page.keyboard.press("Control+Shift+Tab");
    await page.locator("#only-selected").uncheck();
    await ask(
      "폴더 이름 바꿔줘",
      reply("바꿉니다.", "propose", { changes: [change("rename", ["다른 폴더"], "", "새 이름")] }),
      reply("바꿨습니다.", "answer"),
    );
    await last.locator(".apply").click();
    await done();
    await row("새 이름").waitFor();
    await page.locator(".tab", { hasText: "새 이름" }).waitFor();
    await page.keyboard.press("Control+Tab");
    await page.waitForFunction((want) => document.querySelector("#address")?.title === want, at("새 이름"));
    await page.keyboard.press("Control+w");
    await row("새 이름").waitFor();
  });

  await step("with automatic changes nothing is asked, and requests sent meanwhile wait their turn", async () => {
    await page.click("#agent-mode");
    await page.locator('#agent-mode[aria-pressed="true"]').waitFor();
    hang = true;
    const sent = requests.length;
    await page.fill("#prompt", "기다려");
    await page.keyboard.press("Enter");
    await last.locator(".spinner").waitFor();
    // Until the model has the request, it could still get the replies below.
    while (requests.length === sent) await page.waitForTimeout(50);
    await page.fill("#prompt", "목록을 만들어줘");
    await page.keyboard.press("Enter");
    await page.locator(".queued .scope-chip", { hasText: "목록을 만들어줘" }).waitFor();
    hang = false;
    replies = [
      reply("목록 파일을 만듭니다.", "propose", { changes: [change("write", [], "", "목록.md", "- IMG_1.jpg\n")] }),
      reply("만들었습니다.", "answer"),
    ];
    // Stopping puts what was waiting back, to send again.
    await page.locator("#prompt").press("Escape");
    await last.getByText("취소했습니다.").waitFor();
    assert.equal(await page.inputValue("#prompt"), "목록을 만들어줘");
    await page.keyboard.press("Enter");
    await last.locator(".asked", { hasText: "목록을 만들어줘" }).waitFor();
    await done();
    await last.getByText("만들었습니다.").waitFor();
    await last.locator('.proposal[data-state="applied"]').waitFor();
    await row("목록.md").waitFor();
    assert.equal(fs.readFileSync(at("목록.md"), "utf8"), "- IMG_1.jpg\n");
    await row("목록.md").click();
    // Undoing it would send the new file to the Recycle Bin, which asks first.
    await page.keyboard.press("Control+z");
    await page.locator("dialog .targets", { hasText: "목록.md" }).waitFor();
    await page.keyboard.press("Escape");
    await page.locator("dialog").waitFor({ state: "detached" });
    fs.rmSync(at("목록.md"));
    await row("목록.md").waitFor({ state: "detached" });
    await page.click("#agent-mode");
    await page.locator('#agent-mode[aria-pressed="false"]').waitFor();
    await page.keyboard.press("Control+i");
    await page.locator("#assistant").waitFor({ state: "detached" });
  });

  await step("the command palette finds commands in both languages and by initials", async () => {
    for (const [keys, text, command] of [
      ["Control+Shift+P", "new folder", "newFolder"], ["Control+k", "ㅅㅍㄷ", "newFolder"],
      ["Control+p", "큰 아이콘", "view.view_large"],
    ]) {
      await page.keyboard.press(keys);
      await page.fill("#palette-input", text);
      const options = page.locator(".palette .option");
      const found = await options.evaluateAll((all) => all.slice(0, 3).map((e) => e.dataset.command));
      assert.ok(found.includes(command), `${text}: ${found}`);
      if (keys === "Control+Shift+P") {
        assert.equal(found[0], command);
        await shot("palette");
      }
      await page.keyboard.press("Escape");
      await page.locator(".palette").waitFor({ state: "detached" });
      assert.equal(await focused(), "list");
    }
    await page.keyboard.press("Control+Shift+P");
    await page.fill("#palette-input", "ㅅㅍㄷ");
    await page.locator('.option[data-command="newFolder"]').click();
    await page.locator("#name-input").fill("팔레트");
    await page.keyboard.press("Enter");
    await row("팔레트").waitFor();
    assert.ok(fs.existsSync(at("팔레트")));
  });

  await step("the palette goes to paths, and hands requests to the assistant", async () => {
    await page.keyboard.press("Control+k");
    await page.fill("#palette-input", at("기존 폴더"));
    await page.keyboard.press("Enter");
    // The folder holds a file of the same name, so the address tells when it has moved.
    await page.waitForFunction((want) => document.querySelector("#address")?.title === want, at("기존 폴더"));
    await row("보고서.pdf").waitFor();
    await page.keyboard.press("Alt+ArrowLeft");
    await page.waitForFunction((want) => document.querySelector("#address")?.title === want, root);
    await row("메모.txt").waitFor();
    replies = [reply("네, 파일이 있습니다.", "answer")];
    await page.keyboard.press("Control+k");
    await page.fill("#palette-input", "무슨 파일이 있어?");
    await page.locator('.option[data-command="askAssistant"]').click();
    await page.getByText("네, 파일이 있습니다.").waitFor();
    await page.keyboard.press("Control+i");
  });

  await step("tabs have a menu, from the mouse and the keyboard", async () => {
    await page.keyboard.press("Control+t");
    await page.keyboard.press("Control+t");
    await page.locator(".tab").nth(2).waitFor();
    const tab = page.locator(".tab").nth(1);
    await tab.click({ button: "right" });
    await page.locator(".menu").getByText("왼쪽 탭 닫기").waitFor();
    await shot("tab-menu");
    await page.keyboard.press("Escape");
    await tab.locator('[role="tab"]').focus();
    await page.keyboard.press("Shift+F10");
    await page.locator(".menu").getByText("왼쪽 탭 닫기").click();
    await page.waitForFunction(() => document.querySelectorAll(".tab").length === 2);
    await page.locator(".drag").click({ button: "right" });
    await page.locator(".menu").getByText("닫은 탭 다시 열기").click();
    await page.waitForFunction(() => document.querySelectorAll(".tab").length === 3);
  });

  await step("everything fits in the smallest window", async () => {
    await page.keyboard.press("Control+i");
    await page.locator("#assistant").waitFor();
    await page.setViewportSize({ width: 760, height: 480 });
    await page.waitForTimeout(300);
    await shot("assistant-small");
  });

  assert.deepEqual(errors, [], "page errors");
} catch (e) {
  failed = true;
  console.error(e);
  console.error("page errors:", errors);
  await shot("failure").catch(() => {});
} finally {
  await invoke("save_settings", { settings }).catch(console.error);
  await page
    .evaluate((saved) => (saved ? localStorage.setItem("layout", saved) : localStorage.removeItem("layout")), layout)
    .catch(console.error);
  await app.close();
  stub.closeAllConnections();
  stub.close();
  fs.rmSync(base, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
}
process.exit(failed ? 1 : 0);
