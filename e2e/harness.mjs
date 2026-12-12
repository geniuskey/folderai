// Starts the packaged app and attaches Playwright to its WebView2 over CDP.
import { execFileSync, spawn } from "node:child_process";
import { setTimeout as sleep } from "node:timers/promises";
import { chromium } from "playwright-core";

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
  for (let i = 0; i < 120; i++) {
    if (exited !== null) throw new Error(`app exited early: ${exited}`);
    try {
      const browser = await chromium.connectOverCDP(`http://127.0.0.1:${port}`);
      const page = browser.contexts()[0]?.pages()[0];
      if (page) {
        await page.waitForSelector("#app > *", { timeout: 30000 });
        const startupMs = Math.round(performance.now() - started);
        // A fresh profile asks once about starting with Windows, in a corner
        // where it would cover rows and drop targets.
        await page.locator("#start-notice button.standard").click({ timeout: 3000 }).catch(() => {});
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
      if (i === 119) throw e;
    }
    await sleep(500);
  }
  throw new Error("WebView2 did not expose a page");
}
