// Measures a large synthetic folder in the installed app.
// Usage: node e2e/perf.mjs <folderai.exe> [items]
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import * as fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { launch } from "./harness.mjs";

const FILES = Number(process.argv[3] ?? 120000);
const FLAT = Math.floor(FILES / 4);
const root = path.join(fs.realpathSync.native(os.tmpdir()), `대량 폴더 ${process.pid}`);
let bytes = 0;
let dirs = 1;
const data = Buffer.alloc(100, 1);
fs.mkdirSync(path.join(root, "평평한 폴더"), { recursive: true });
for (let i = 0; i < FILES; i++) {
  let dir = path.join(root, "평평한 폴더");
  if (i >= FLAT) {
    dir = path.join(root, `그룹 ${i % 30}`, `하위 ${Math.floor(i / 30) % 40}`);
    if (!fs.existsSync(dir)) {
      dirs += fs.existsSync(path.dirname(dir)) ? 1 : 2;
      fs.mkdirSync(dir, { recursive: true });
    }
  }
  const size = i % 101;
  fs.writeFileSync(path.join(dir, `file${i}.dat`), data.subarray(0, size));
  bytes += size;
}

/** Peak working set of the app and of its WebView2 processes, in MiB. */
function memory(pid) {
  const script = `
    $all = Get-CimInstance Win32_Process | Select-Object ProcessId, ParentProcessId, Name, PeakWorkingSetSize
    $ids = @(${pid}); do { $n = $ids.Count; $ids = @($all | ? { $ids -contains $_.ProcessId -or $ids -contains $_.ParentProcessId } | % ProcessId) } while ($ids.Count -gt $n)
    $all | ? { $ids -contains $_.ProcessId } | % { [pscustomobject]@{ name = $_.Name; kib = [int64]$_.PeakWorkingSetSize } } | ConvertTo-Json -Compress`;
  const list = [JSON.parse(execFileSync("powershell", ["-NoProfile", "-Command", script], { encoding: "utf8" }))].flat();
  const sum = (f) => Math.round(list.filter(f).reduce((a, p) => a + p.kib, 0) / 1024);
  return {
    appPeakMiB: sum((p) => /^folderai/i.test(p.name)),
    webviewPeaksSumMiB: sum((p) => /webview/i.test(p.name)),
    processes: list.length,
  };
}

const app = await launch(process.argv[2]);
const { page } = app;
let code = 0;
try {
  const before = memory(app.child.pid);
  await page.keyboard.press("Control+l");
  await page.locator("#address-input").fill(root);
  await page.keyboard.press("Enter");
  await page.waitForFunction((p) => document.querySelector("#address")?.title === p, root);

  const runs = [];
  for (let i = 0; i < 3; i++) {
    const old = await page.evaluate(() => document.querySelector(".scanbar")?.dataset.scan ?? "");
    const started = await page.evaluate((again) => {
      window.seen = null;
      const t = performance.now();
      const watch = () => {
        const bar = document.querySelector(".scanbar");
        const root = document.querySelector('.node[data-id="0"]');
        if (bar && bar.dataset.scan !== again && Number(root?.dataset.bytes) > 0) window.seen = performance.now() - t;
        else requestAnimationFrame(watch);
      };
      document.getElementById(again ? "rescan" : "analyze").click();
      watch();
      return true;
    }, old);
    assert.ok(started);
    await page.waitForFunction((o) => {
      const bar = document.querySelector(".scanbar");
      return bar && bar.dataset.scan !== o && bar.dataset.status === "done" && window.seen !== null;
    }, old, { timeout: 300000 });
    const core = await page.evaluate((scan) => window.__TAURI_INTERNALS__.invoke("scan_summary", { scan }),
      Number(await page.locator(".scanbar").getAttribute("data-scan")));
    assert.deepEqual([core.size, core.files, core.dirs, core.partial], [bytes, FILES, dirs, false]);
    runs.push({
      coreFirstResultMs: core.firstMs, coreTotalMs: core.elapsedMs,
      firstShownOnScreenMs: Math.round(await page.evaluate(() => window.seen)),
    });
  }

  // The large flat folder as a list.
  await page.keyboard.press("Control+Shift+U");
  const flat = path.join(root, "평평한 폴더");
  await page.keyboard.press("Control+l");
  await page.locator("#address-input").fill(flat);
  const t0 = performance.now();
  await page.keyboard.press("Enter");
  await page.waitForSelector('.row[data-name="file0.dat"]');
  const listOpenMs = Math.round(performance.now() - t0);
  await page.focus("#list");
  const t1 = performance.now();
  await page.keyboard.press("End");
  await page.waitForSelector(`.row[data-name="file${FLAT - 1}.dat"]`);
  const result = {
    environment: {
      os: `${os.version()} ${os.release()}`, cpu: os.cpus()[0].model, cores: os.cpus().length,
      memoryGiB: Math.round(os.totalmem() / 2 ** 30), tempDrive: path.parse(root).root,
      webview: await page.evaluate(() => /Edg\/[\d.]+/.exec(navigator.userAgent)?.[0]),
    },
    items: { files: FILES, dirs, total: FILES + dirs, bytes },
    note: "Files were created just before measuring, so run 1 is not a cold-cache measurement.",
    runs,
    list: { rows: FLAT, openMs: listOpenMs, jumpToEndMs: Math.round(performance.now() - t1),
      domRows: await page.locator("#list .row").count() },
    memory: { beforeScan: before, afterThreeScans: memory(app.child.pid) },
  };
  console.log(JSON.stringify(result, null, 2));
  fs.mkdirSync("e2e/out", { recursive: true });
  fs.writeFileSync("e2e/out/perf.json", JSON.stringify(result, null, 2));
} catch (e) {
  console.error(e);
  await page.screenshot({ path: "e2e/out/perf-failure.png" }).catch(() => {});
  code = 1;
} finally {
  await app.close();
  fs.rmSync(root, { recursive: true, force: true });
}
process.exit(code);
