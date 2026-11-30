import { mkdirSync, writeFileSync } from "node:fs";
import os from "node:os";
import { launch } from "./harness.mjs";

mkdirSync("e2e/out", { recursive: true });
const app = await launch(process.argv[2]);
const { page } = app;
try {
  await page.waitForSelector('.row[data-loaded="1"]');
  const scroll = await page.evaluate(async () => {
    const el = document.getElementById("list");
    const frame = () => new Promise((r) => requestAnimationFrame(r));
    const times = [];
    let prev = await frame();
    for (let i = 0; i < 240; i++) {
      el.scrollTop += 900;
      const now = await frame();
      times.push(now - prev);
      prev = now;
    }
    if (el.scrollTop < 200000) throw new Error(`list did not scroll: ${el.scrollTop}`);
    times.sort((a, b) => a - b);
    el.scrollTop = el.scrollHeight;
    const t = performance.now();
    while (![...document.querySelectorAll(".row")].some((r) => r.textContent.includes("099999"))) {
      if (performance.now() - t > 10000) throw new Error("last row never loaded");
      await frame();
    }
    return { frameP50: times[120], frameP95: times[228], frameMax: times[239], jumpToEndMs: performance.now() - t };
  });
  const clicks = [];
  for (let i = 0; i < 10; i++) {
    clicks.push(
      await page.evaluate(async (n) => {
        const t = performance.now();
        document.querySelectorAll(".arc")[n * 7].dispatchEvent(new MouseEvent("click", { bubbles: true }));
        while (document.getElementById("chart").dataset.focus !== String(n + 1)) {
          if (performance.now() - t > 5000) throw new Error("chart click had no effect");
          await new Promise((r) => requestAnimationFrame(r));
        }
        return performance.now() - t;
      }, i),
    );
  }
  // A real pointer click, hit-tested by the WebView rather than dispatched.
  await page.locator(".arc").nth(3).click();
  await page.waitForSelector('#chart[data-focus="11"]');
  const result = {
    os: `${os.version()} ${os.release()}`,
    hostArch: process.env.PROCESSOR_ARCHITEW6432 ?? process.env.PROCESSOR_ARCHITECTURE,
    cpu: os.cpus()[0].model,
    cores: os.cpus().length,
    memoryGiB: Math.round(os.totalmem() / 2 ** 30),
    webview: await page.evaluate(() => navigator.userAgent),
    startupMs: app.startupMs,
    arcs: await page.locator(".arc").count(),
    domRows: await page.locator(".row").count(),
    scroll,
    chartClickMs: { max: Math.max(...clicks), mean: clicks.reduce((a, b) => a + b) / clicks.length },
  };
  console.log(JSON.stringify(result, null, 2));
  writeFileSync("e2e/out/prototype.json", JSON.stringify(result, null, 2));
  await page.screenshot({ path: "e2e/out/prototype.png" });
} finally {
  await app.close();
}
