// Packs target/release/folderai.exe into an MSIX for the Microsoft Store: `pnpm msix`.
// It is left unsigned, as the Store signs what it publishes, so it cannot be
// installed from here. The identity comes from Partner Center's Product identity
// page into src-tauri/store/identity.json, or from FOLDERAI_MSIX_IDENTITY (the same
// JSON). Set FOLDERAI_MSIX_VERSION to assign a Store package version independently.
// Exits with SKIP if identity is missing or a 0.x app has no Store version.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

const SKIP = 78;
const root = path.resolve(import.meta.dirname, "..");
const store = path.join(root, "src-tauri/store");
const out = path.join(root, "target/msix");
const stage = path.join(out, "package");

function skip(reason) {
  console.log(`${process.env.GITHUB_ACTIONS ? "::notice::" : ""}Store MSIX skipped: ${reason}`);
  process.exit(SKIP);
}

const identity = JSON.parse(process.env.FOLDERAI_MSIX_IDENTITY || fs.readFileSync(path.join(store, "identity.json"), "utf8"));
const missing = ["name", "publisher", "publisherDisplayName"].filter((k) => !identity[k]?.trim());
if (missing.length) skip(`${missing.join(", ")} not set in src-tauri/store/identity.json (Partner Center > Product identity).`);
if (!/^[A-Za-z0-9.-]{3,50}$/.test(identity.name)) throw new Error(`identity.name is not a package name: ${identity.name}`);
if (!identity.publisher.startsWith("CN=")) throw new Error(`identity.publisher must start with CN=: ${identity.publisher}`);

// The Store wants four parts, the first not 0 and the last 0.
const { version } = JSON.parse(fs.readFileSync(path.join(root, "src-tauri/tauri.conf.json"), "utf8"));
if (!/^\d+\.\d+\.\d+$/.test(version)) throw new Error(`Version must be x.y.z for MSIX: ${version}`);
const storeVersion = process.env.FOLDERAI_MSIX_VERSION;
if (!storeVersion && version.startsWith("0.")) skip(`set FOLDERAI_MSIX_VERSION to package the ${version} app for the Store.`);
const packageVersion = storeVersion || `${version}.0`;
if (!/^[1-9]\d*\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.0$/.test(packageVersion) ||
    packageVersion.split(".").some((part) => Number(part) > 65535)) {
  throw new Error(`Invalid Store package version: ${packageVersion}. Use x.y.z.0 with x ≥ 1 and each part ≤ 65535.`);
}

const exe = path.join(root, "target/release/folderai.exe");
if (!fs.existsSync(exe)) throw new Error(`${exe} not found: run \`pnpm tauri build\` first.`);

const xml = (s) => s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
const manifest = fs.readFileSync(path.join(store, "AppxManifest.xml"), "utf8")
  .replace("{{NAME}}", xml(identity.name.trim()))
  .replace("{{PUBLISHER}}", xml(identity.publisher.trim()))
  .replace("{{PUBLISHER_DISPLAY_NAME}}", xml(identity.publisherDisplayName.trim()))
  .replace("{{VERSION}}", packageVersion);

fs.rmSync(stage, { recursive: true, force: true });
fs.mkdirSync(path.join(stage, "Assets"), { recursive: true });
fs.writeFileSync(path.join(stage, "AppxManifest.xml"), manifest);
fs.copyFileSync(exe, path.join(stage, "folderai.exe"));
// Beside the exe, where the installer puts them (bundle.resources).
fs.copyFileSync(path.join(root, "LICENSE"), path.join(stage, "LICENSE.txt"));
fs.copyFileSync(path.join(root, "THIRD_PARTY_LICENSES.md"), path.join(stage, "THIRD_PARTY_LICENSES.md"));
for (const name of ["StoreLogo", "Square44x44Logo", "Square71x71Logo", "Square150x150Logo"])
  fs.copyFileSync(path.join(root, "src-tauri/icons", `${name}.png`), path.join(stage, "Assets", `${name}.png`));

function makeappx() {
  try {
    return execFileSync("where", ["makeappx.exe"], { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] }).split(/\r?\n/)[0];
  } catch {}
  const bin = path.join(process.env["ProgramFiles(x86)"] || "C:\\Program Files (x86)", "Windows Kits/10/bin");
  const found = (fs.existsSync(bin) ? fs.readdirSync(bin) : [])
    .filter((v) => /^\d+(\.\d+)+$/.test(v) && fs.existsSync(path.join(bin, v, "x64/makeappx.exe")))
    .sort((a, b) => a.localeCompare(b, undefined, { numeric: true }));
  if (!found.length) throw new Error("makeappx.exe not found: install the Windows SDK.");
  return path.join(bin, found.at(-1), "x64/makeappx.exe");
}

const msix = path.join(out, `FolderAI_${packageVersion.slice(0, -2)}_x64.msix`);
execFileSync(makeappx(), ["pack", "/o", "/d", stage, "/p", msix], { stdio: "inherit" });
console.log(msix);
