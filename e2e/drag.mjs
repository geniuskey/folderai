// Drags files with the real mouse, within the app and to and from Explorer.
// It takes over the mouse and keyboard, so it only runs where that is expected.
// Usage: FOLDERAI_REAL_MOUSE=1 node e2e/drag.mjs <folderai.exe>
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import * as fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { createInterface } from "node:readline";
import { setTimeout as sleep } from "node:timers/promises";
import { killShellHelper, launch, settled } from "./harness.mjs";

if (process.env.FOLDERAI_REAL_MOUSE !== "1") {
  console.error("This test moves the real mouse. Set FOLDERAI_REAL_MOUSE=1 on a test PC that nobody is using.");
  process.exit(2);
}

const OUT = path.resolve("e2e/out");
fs.mkdirSync(OUT, { recursive: true });
// Short, so that it still fits in the address bar next to app.
const root = fs.mkdtempSync(path.join(fs.realpathSync.native(os.tmpdir()), "drag-"));
const at = (...p) => path.join(root, ...p);
for (const dir of ["app", "app/받는 곳", "tab", "explorer"]) fs.mkdirSync(at(dir));
for (const name of ["a", "b", "c", "d", "e", "f", "g", "h"]) fs.writeFileSync(at("app", `${name}.txt`), name);
for (const name of ["outside", "talk"]) fs.writeFileSync(at("explorer", `${name}.txt`), name);

const script = path.join(import.meta.dirname, "mouse.ps1");
const helper = spawn("powershell", ["-NoProfile", "-STA", "-ExecutionPolicy", "Bypass", "-File", script], {
  stdio: ["pipe", "pipe", "inherit"],
});
const answers = createInterface({ input: helper.stdout })[Symbol.asyncIterator]();
async function ask(command) {
  helper.stdin.write(`${JSON.stringify(command)}\n`);
  const { value, done } = await answers.next();
  assert.ok(!done, "the mouse helper stopped");
  const { ok, error } = JSON.parse(value);
  if (error) throw new Error(`${command.do}: ${error}`);
  return ok;
}

async function until(check, what) {
  for (let i = 0; i < 100; i++) {
    const found = await check();
    if (found) return found;
    await sleep(100);
  }
  throw new Error(`timed out: ${what}`);
}
const exists = (...p) => until(() => fs.existsSync(at(...p)), `${p.join("/")} exists`);
const gone = (...p) => until(() => !fs.existsSync(at(...p)), `${p.join("/")} is gone`);

const app = await launch(process.argv[2]);
const { page } = app;
const errors = [];
page.on("pageerror", (e) => errors.push(e.message));
page.setDefaultTimeout(10000);
const row = (name) => page.locator(`.row[data-name="${name}"]`);
let origin;
let explorer;

/** The middle of an element, in screen pixels. */
async function spot(locator) {
  await settled(page);
  // There is none while the list puts in its new rows.
  const box = await until(() => locator.boundingBox(), "a place on the screen");
  const scale = await page.evaluate(() => devicePixelRatio);
  return {
    x: Math.round(origin.x + (box.x + box.width / 2) * scale),
    y: Math.round(origin.y + (box.y + box.height / 2) * scale),
  };
}
const name = (file) => spot(row(file).locator(".name .text"));

async function glide(from, to) {
  for (let i = 1; i <= 15; i++) {
    const step = (a, b) => Math.round(a + ((b - a) * i) / 15);
    await ask({ do: "move", x: step(from.x, to.x), y: step(from.y, to.y) });
    await sleep(20);
  }
}

async function drag(from, to, { window = origin.window, button = "left", key, rest = 700, shot, hovering, cancel } = {}) {
  assert.equal(await ask({ do: "at", ...from }), window, "another window is in the way");
  await ask({ do: "move", ...from });
  await sleep(200);
  await ask({ do: "down", button });
  await sleep(100);
  try {
    await glide(from, { x: from.x + 12, y: from.y + 6 });
    await sleep(300);
    await glide({ x: from.x + 12, y: from.y + 6 }, to);
    if (key) await ask({ do: "press", key });
    await sleep(rest);
    if (shot) await ask({ do: "shot", file: path.join(OUT, `${shot}.png`) });
    await hovering?.();
    if (cancel) {
      await ask({ do: "press", key: "escape" });
      await ask({ do: "release", key: "escape" });
      await sleep(300);
    }
  } finally {
    await ask({ do: "up", button });
    await sleep(200);
    if (key) await ask({ do: "release", key });
  }
}

let failed = false;
/** Each step uses its own files, so the others still say something if one fails. */
async function step(title, run) {
  try {
    await run();
    console.log(`ok   ${title}`);
  } catch (e) {
    failed = true;
    console.error(`FAIL ${title}`, e);
    await ask({ do: "shot", file: path.join(OUT, `failure-${title.replace(/\W+/g, "-")}.png`) });
    await page.keyboard.press("Escape");
  }
}

try {
  origin = await until(() => ask({ do: "place", process: app.child.pid, x: 0, y: 0, width: 1000, height: 800 }), "app");
  await page.keyboard.press("Control+l");
  await page.locator("#address-input").fill(at("app"));
  await page.keyboard.press("Enter");
  await row("a.txt").waitFor();

  await step("selected files move to a folder together, and the page follows the pointer", async () => {
    await row("a.txt").click();
    await row("b.txt").click({ modifiers: ["Control"] });
    await drag(await name("a.txt"), await name("받는 곳"), {
      shot: "drag-move",
      // This needs the page to answer while Windows runs the drag.
      hovering: () => page.waitForSelector('.row[data-over][data-name="받는 곳"]'),
    });
    for (const file of ["a.txt", "b.txt"]) {
      await exists("app", "받는 곳", file);
      await gone("app", file);
      await row(file).waitFor({ state: "detached" });
    }
    assert.equal(await page.locator("[data-over]").count(), 0);
  });

  await step("Escape cancels, and the app still responds", async () => {
    await drag(await name("g.txt"), await name("받는 곳"), { cancel: true });
    await sleep(500);
    assert.ok(fs.existsSync(at("app", "g.txt")) && !fs.existsSync(at("app", "받는 곳", "g.txt")));
    await row("d.txt").click();
    await page.waitForSelector('.row.selected[data-name="d.txt"]');
  });

  await step("Ctrl copies to a folder in the address bar", async () => {
    const parent = page.locator(`.crumb button[data-drop-name="${path.basename(root)}"]`);
    await drag(await name("c.txt"), await spot(parent), { key: "ctrl", shot: "drag-copy" });
    await exists("c.txt");
    assert.ok(fs.existsSync(at("app", "c.txt")));
  });

  await step("the right button asks what to do", async () => {
    await drag(await name("d.txt"), await name("받는 곳"), { button: "right" });
    await page.locator(".menu .main-item").waitFor();
    await ask({ do: "shot", file: path.join(OUT, "drag-menu.png") });
    assert.ok(!fs.existsSync(at("app", "받는 곳", "d.txt")));
    // Copy, move, shortcut, cancel.
    assert.equal(await page.locator(".menu button").count(), 4);
    await page.locator(".menu button").nth(2).click();
    await until(() => fs.readdirSync(at("app", "받는 곳")).some((n) => n.endsWith(".lnk")), "shortcut");
    assert.ok(fs.existsSync(at("app", "d.txt")));
  });

  await step("a drop never replaces a file without asking", async () => {
    fs.writeFileSync(at("app", "받는 곳", "e.txt"), "original");
    await drag(await name("e.txt"), await name("받는 곳"));
    await page.locator("dialog #keep-both").click();
    await exists("app", "받는 곳", "e (2).txt");
    assert.equal(fs.readFileSync(at("app", "받는 곳", "e.txt"), "utf8"), "original");
    // The rows below move up, and later steps aim at them.
    await row("e.txt").waitFor({ state: "detached" });
  });

  const menuShown = (shown) =>
    until(async () => (await ask({ do: "menus" })) > 0 === shown, shown ? "a menu" : "no menu");
  /** Focus is back if the page itself gets the next key. */
  const keysWork = async () => {
    await ask({ do: "tap", key: "f2" });
    await page.locator("#name-input").waitFor();
    await ask({ do: "tap", key: "escape" });
    await page.locator("#name-input").waitFor({ state: "detached" });
  };

  await step("Explorer's menu opens from the keyboard, and gives the focus back", async () => {
    const g = await name("g.txt");
    await ask({ do: "move", ...g });
    await ask({ do: "down", button: "left" });
    await ask({ do: "up", button: "left" });
    await page.waitForSelector('.row.selected[data-name="g.txt"]');
    await ask({ do: "press", key: "shift" });
    await ask({ do: "tap", key: "f10" });
    await ask({ do: "release", key: "shift" });
    await menuShown(true);
    await sleep(500);
    await ask({ do: "shot", file: path.join(OUT, "menu.png") });
    await ask({ do: "tap", key: "escape" });
    await menuShown(false);
    await sleep(300);
    await keysWork();
  });

  await step("a click outside closes the menu", async () => {
    await page.keyboard.press("Shift+F10");
    await menuShown(true);
    await sleep(300);
    const away = { x: origin.x + 700, y: origin.y + 650 };
    await ask({ do: "move", ...away });
    await ask({ do: "down", button: "left" });
    await ask({ do: "up", button: "left" });
    await menuShown(false);
    assert.ok(fs.existsSync(at("app", "g.txt")));
  });

  await step("a crash while the menu is open is reported, and the next menu works", async () => {
    await row("g.txt").click();
    await page.keyboard.press("Shift+F10");
    await menuShown(true);
    assert.match(killShellHelper(app), /^\d+$/);
    await page.locator(".toast").waitFor();
    await menuShown(false);
    await page.keyboard.press("Shift+F10");
    await menuShown(true);
    await sleep(300);
    await ask({ do: "tap", key: "escape" });
    await menuShown(false);
  });

  await step("Alt+Enter opens the Properties window", async () => {
    await row("g.txt").click();
    await page.keyboard.press("Alt+Enter");
    // Windows may hide the extension.
    await until(() => ask({ do: "dialog", title: "g" }), "Properties window");
    await ask({ do: "shot", file: path.join(OUT, "properties.png") });
    await until(async () => !(await ask({ do: "dialog", title: "g", close: true })), "it closes");
  });

  await step("a tab can be dragged out of the window, and back into it", async () => {
    const tabs = (count) =>
      page.waitForFunction((n) => document.querySelectorAll(".tab").length === n, count);
    await page.keyboard.press("Control+t");
    await tabs(2);
    const out = { x: 1300, y: 300 };
    const opened = page.context().waitForEvent("page");
    await drag(await spot(page.locator(".tab.on .text")), out, {
      shot: "tab-out",
      hovering: () => page.locator(".tab.out").waitFor(),
    });
    const other = await opened;
    other.on("pageerror", (e) => errors.push(e.message));
    await other.waitForSelector(".tab");
    await tabs(1);
    const window = await until(async () => {
      const found = await ask({ do: "at", ...out });
      return found !== origin.window && found;
    }, "the new window");
    await sleep(1000);
    await ask({ do: "shot", file: path.join(OUT, "tab-window.png") });
    // It was dropped by its tab, so that is still where the pointer is.
    const closed = other.waitForEvent("close");
    await drag(out, { x: origin.x + 600, y: origin.y + 15 }, {
      window,
      shot: "tab-back",
      hovering: () => page.locator(".tab.after").waitFor(),
    });
    await closed;
    await tabs(2);
    await page.keyboard.press("Control+w");
    await tabs(1);
  });

  await step("a drop on a tab in the background moves a file to its folder", async () => {
    const tabs = page.locator('.tab [role="tab"]');
    await page.keyboard.press("Control+t");
    await tabs.nth(1).waitFor();
    try {
      await page.keyboard.press("Control+l");
      await page.locator("#address-input").fill(at("tab"));
      await page.keyboard.press("Enter");
      const tab = page.locator('.tab[data-drop-name="tab"]');
      await tab.waitFor();
      await tabs.first().click();
      await drag(await name("h.txt"), await spot(tab), {
        // Resting there for longer would show the tab.
        rest: 100,
        hovering: () => page.waitForSelector('.tab:not(.on)[data-drop-name="tab"][data-over]'),
      });
      await exists("tab", "h.txt");
      await gone("app", "h.txt");
      await row("h.txt").waitFor({ state: "detached" });
      assert.equal(await page.locator("[data-over]").count(), 0);
      await tabs.nth(1).click();
      await row("h.txt").waitFor();
    } finally {
      await page.locator(".tab .close").nth(1).click();
      await tabs.nth(1).waitFor({ state: "detached" });
      await row("g.txt").waitFor();
    }
  });

  spawn("explorer.exe", [at("explorer")], { detached: true, stdio: "ignore" });
  explorer = await until(
    () => ask({ do: "place", folder: at("explorer"), x: 1050, y: 0, width: 800, height: 800 }), "Explorer window",
  );
  const item = (name) => until(
    async () =>
      (await ask({ do: "item", window: explorer.window, name: `${name}.txt` })) ??
      (await ask({ do: "item", window: explorer.window, name })),
    `${name} in Explorer`,
  );
  const outside = await item("outside");

  await step("a file dragged to Explorer moves there, and leaves the list", async () => {
    await drag(await name("f.txt"), { x: 1500, y: 600 }, { shot: "drag-to-explorer" });
    await exists("explorer", "f.txt");
    await gone("app", "f.txt");
    await row("f.txt").waitFor({ state: "detached" });
  });

  await step("a file dragged from Explorer to the chat is attached, and stays where it is", async () => {
    const chat = page.locator("#assistant");
    await page.keyboard.press("Control+i");
    await chat.waitFor();
    try {
      const talk = await item("talk");
      await drag({ x: talk.x + 40, y: talk.y + Math.round(talk.height / 2) }, await spot(chat), {
        window: explorer.window,
        shot: "drag-to-chat",
        hovering: () => page.waitForSelector("#assistant[data-over]"),
      });
      await page.locator("#assistant .attached [data-path]", { hasText: "talk.txt" }).waitFor();
      await sleep(500);
      assert.equal(fs.readFileSync(at("explorer", "talk.txt"), "utf8"), "talk");
      assert.ok(!fs.existsSync(at("app", "talk.txt")) && !fs.existsSync(at("app", "받는 곳", "talk.txt")));
      assert.equal(await page.locator("[data-over]").count(), 0);
    } finally {
      // It covers part of the list.
      await page.keyboard.press("Control+i");
      await chat.waitFor({ state: "hidden" });
    }
  });

  await step("a file dragged from Explorer moves here", async () => {
    const from = { x: outside.x + 40, y: outside.y + Math.round(outside.height / 2) };
    await drag(from, await name("받는 곳"), {
      window: explorer.window,
      shot: "drag-from-explorer",
      hovering: () => page.waitForSelector('.row[data-over][data-name="받는 곳"]'),
    });
    await exists("app", "받는 곳", "outside.txt");
    await gone("explorer", "outside.txt");
    assert.equal(fs.readFileSync(at("app", "받는 곳", "outside.txt"), "utf8"), "outside");
  });

  assert.deepEqual(errors, [], "page errors");
} catch (e) {
  failed = true;
  console.error(e);
  console.error("page errors:", errors);
  await ask({ do: "shot", file: path.join(OUT, "failure.png") }).catch(() => {});
} finally {
  helper.stdin.end();
  await app.close();
  // Explorer may still hold its folder. The test machine is thrown away.
  try {
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 3 });
  } catch (e) {
    console.error(`could not remove ${root}: ${e.message}`);
  }
}
process.exit(failed ? 1 : 0);
