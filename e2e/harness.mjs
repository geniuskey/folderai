// Starts the packaged app and attaches Playwright to its WebView2 over CDP.
import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { chromium } from "playwright-core";

const profiles = new Set();

/** Make a fresh portable or debug profile inside a unique test directory.
 * Run only when the same edition of the app isn't already running. */
export function testExecutable(root, source = process.argv[2]) {
  const exe = path.join(root, "folderai.exe");
  fs.copyFileSync(source, exe, fs.constants.COPYFILE_EXCL);
  fs.writeFileSync(path.join(root, "portable.txt"), "");
  const settings = {
    language: "ko", motion: "off", iconsOnly: true, gitStatus: false, hotkey: "", tray: false, confirmTrash: true,
    searchIndex: false, fullText: false, sizeRecords: false, ruleAlerts: false, autoUpdate: false, autostartAsked: true,
  };
  for (const dir of ["data", "folderai-dev-data"]) {
    fs.mkdirSync(path.join(root, dir));
    fs.writeFileSync(path.join(root, dir, "settings.json"), JSON.stringify(settings));
  }
  profiles.add(exe);
  return exe;
}

/** Ends the process that runs shell extensions, like one that crashes. */
export function killShellHelper(app) {
  const filter = `ParentProcessId=${app.child.pid} AND CommandLine LIKE '%--shell-host%'`;
  const script = `@(Get-CimInstance Win32_Process -Filter "${filter}") | ForEach-Object { Stop-Process -Id $_.ProcessId -Force; $_.ProcessId }`;
  return execFileSync("powershell", ["-NoProfile", "-Command", script], { encoding: "utf8" }).trim();
}

/** Waits until nothing on the page is moving, so a place read from it is where a click lands. Spinners never end, so they don't count. */
export const settled = (page) =>
  page.waitForFunction(() => document.getAnimations().every((a) => a.playState !== "running" || a.effect?.getComputedTiming().endTime === Infinity));

export async function launch(exe, { port = 9333, env = {} } = {}) {
  const isolated = profiles.has(exe);
  if (isolated && process.env.FOLDERAI_E2E_PORT) port = Number(process.env.FOLDERAI_E2E_PORT);
  const started = performance.now();
  const child = spawn(exe, [], {
    env: {
      ...process.env,
      ...env,
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
    },
    stdio: "ignore",
  });
  let exited = null;
  child.on("exit", (code) => (exited = code ?? "signal"));
  child.on("error", (e) => (exited = e.message));
  for (let i = 0; i < 120; i++) {
    if (exited !== null) throw new Error(`app exited early: ${exited}`);
    let browser;
    try {
      browser = await chromium.connectOverCDP(`http://127.0.0.1:${port}`, { timeout: 5000 });
      const page = browser.contexts()[0]?.pages()[0];
      if (page) {
        await page.waitForSelector("#app > *", { timeout: 30000 });
        const startupMs = Math.round(performance.now() - started);
        if (isolated) {
          // Never run against an unrelated window already using this port.
          const attached = await page.evaluate(() => window.__TAURI_INTERNALS__.invoke("mcp_exe"));
          if (path.relative(exe, attached)) throw new Error("WebView2 belongs to a different executable");
        } else {
          // The start notice would cover rows and drop targets.
          await page.locator("#start-notice button.standard").click({ timeout: 3000 }).catch(() => {});
        }
        return {
          page,
          child,
          startupMs,
          async close() {
            await browser.close().catch(() => {});
            if (exited === null) child.kill();
            await sleep(1500);
          },
        };
      }
      await browser.close();
    } catch (e) {
      if (browser || i === 119) {
        await browser?.close().catch(() => {});
        if (exited === null) child.kill();
        throw e;
      }
    }
    await sleep(500);
  }
  if (exited === null) child.kill();
  throw new Error("WebView2 did not expose a page");
}
