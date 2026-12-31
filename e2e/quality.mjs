// Run each scenario in its own process and profile. The same app edition
// must be closed, since FolderAI intentionally has one instance per edition.
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const exe = path.resolve(process.argv[2] ?? "target/release/folderai.exe");
if (!fs.existsSync(exe)) throw new Error("Build FolderAI first. Missing " + exe);
const failed = [];
for (const name of ["operations", "analysis", "search", "settings", "rules", "assistant"]) {
  const script = fileURLToPath(new URL(name + ".mjs", import.meta.url));
  console.log("\n" + name);
  const result = spawnSync(process.execPath, [script, exe], { stdio: "inherit", windowsHide: true });
  if (result.error) throw result.error;
  if (result.status !== 0) failed.push(name);
}
if (failed.length) throw new Error("Checks failed for " + failed.join(", "));
console.log("\nAll six FolderAI scenarios passed.");
