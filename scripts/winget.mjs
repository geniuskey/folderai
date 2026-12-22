// Writes the winget manifests of a published release: `node scripts/winget.mjs [version]`.
// They go to target/winget, laid out as in microsoft/winget-pkgs, which takes
// them in a pull request of their own for each version. The installer's hash is
// the one GitHub gives for the release's file.
import fs from "node:fs";
import path from "node:path";

const ID = "Euiyun.FolderAI";
const SCHEMA = "1.28.0";
const REPO = "https://github.com/geniuskey/folderai";
const SITE = "https://pages.euiyun.com/folderai";
const root = path.resolve(import.meta.dirname, "..");

const version = process.argv[2] || JSON.parse(fs.readFileSync(path.join(root, "src-tauri/tauri.conf.json"), "utf8")).version;
if (!/^\d+\.\d+\.\d+$/.test(version)) throw new Error("Not a version: " + version);

const headers = { Accept: "application/vnd.github+json", "User-Agent": "folderai-winget" };
if (process.env.GH_TOKEN) headers.Authorization = "Bearer " + process.env.GH_TOKEN;
const response = await fetch("https://api.github.com/repos/geniuskey/folderai/releases/tags/v" + version, { headers });
if (!response.ok) throw new Error("Release v" + version + ": HTTP " + response.status);
const release = await response.json();
const setup = release.assets.find((a) => a.name === "FolderAI_x64-setup.exe");
const sha256 = /^sha256:([0-9a-f]{64})$/.exec(setup?.digest ?? "")?.[1].toUpperCase();
if (!sha256) throw new Error("Release v" + version + " has no installer with a SHA-256 digest.");

const dir = path.join(root, "target/winget/manifests/e", ...ID.split("."), version);
fs.rmSync(dir, { recursive: true, force: true });
fs.mkdirSync(dir, { recursive: true });

function manifest(suffix, type, body) {
  const text = [
    "# yaml-language-server: $schema=https://aka.ms/winget-manifest." + type + "." + SCHEMA + ".schema.json",
    "",
    "PackageIdentifier: " + ID,
    "PackageVersion: " + version,
    body.trim(),
    "ManifestType: " + type,
    "ManifestVersion: " + SCHEMA,
    "",
  ].join("\n");
  fs.writeFileSync(path.join(dir, ID + suffix + ".yaml"), text);
}

manifest("", "version", "DefaultLocale: en-US");

manifest(".installer", "installer", `
Platform:
- Windows.Desktop
MinimumOSVersion: 10.0.17763.0
InstallerType: nullsoft
Scope: user
InstallModes:
- interactive
- silent
- silentWithProgress
UpgradeBehavior: install
ProductCode: FolderAI
ReleaseDate: ${release.published_at.slice(0, 10)}
Installers:
- Architecture: x64
  InstallerUrl: ${setup.browser_download_url}
  InstallerSha256: ${sha256}
`);

manifest(".locale.en-US", "defaultLocale", `
PackageLocale: en-US
Publisher: Euiyun
PublisherUrl: https://github.com/geniuskey
PublisherSupportUrl: ${REPO}/issues
PrivacyUrl: ${SITE}/privacy/
PackageName: FolderAI
PackageUrl: ${SITE}/
License: MIT
LicenseUrl: ${REPO}/blob/v${version}/LICENSE
ShortDescription: File explorer and disk space analyzer that shows folder sizes and finds files by description.
Description: |-
  FolderAI is an open-source file explorer for Windows with tabs, split view and previews.
  It shows what takes up space as a sunburst or treemap, and searches file names on all fixed drives as you type.
  An optional assistant, off by default, uses a local AI model such as one in Ollama or LM Studio to propose how to rename and tidy up files.
Moniker: folderai
Tags:
- disk-space
- disk-usage
- file-explorer
- file-manager
- file-search
- folder-size
- treemap
ReleaseNotesUrl: ${release.html_url}
Documentations:
- DocumentLabel: Help
  DocumentUrl: ${SITE}/help/
`);

manifest(".locale.ko-KR", "locale", `
PackageLocale: ko-KR
ShortDescription: 폴더 크기를 한눈에 보고, 파일은 말로 찾는 파일 탐색기
Description: |-
  FolderAI는 탭, 분할 보기, 미리 보기를 갖춘 오픈소스 Windows용 파일 탐색기입니다.
  용량을 많이 차지하는 항목을 선버스트나 트리맵으로 보여 주고, 고정 드라이브의 파일 이름을 입력하는 대로 검색합니다.
  AI 도우미는 기본으로 꺼져 있으며, 켜면 Ollama나 LM Studio 같은 로컬 AI 모델로 이름 변경과 폴더 정리를 제안합니다.
Documentations:
- DocumentLabel: 도움말
  DocumentUrl: ${SITE}/ko/help/
`);

console.log(path.relative(root, dir));
