import { invoke } from "@tauri-apps/api/core";

/** Opaque native path. Never split or join it here; ask the core instead. */
export type PathKey = string;
export type Kind = "dir" | "file" | "link";
export type Issue = "denied" | "vanished" | "link" | "cloud" | "other";
export type Coverage = "computing" | "complete" | "partial" | "denied" | "skipped";
export type SortBy = "name" | "location" | "modified" | "type" | "size";
export type Mode = "copy" | "move";
export type Action = Mode | "link";
export type Labels = Record<Action, string>;
export type Clip = { mode: Mode; paths: PathKey[] };
export type Dropped = { sources: PathKey[]; action: Action; ask: boolean; actions: Action[] };
export type OnConflict = "skip" | "keepBoth" | "replace";

export type AppError = { code: string; detail: string };
export type Drive = {
  path: PathKey;
  label: string;
  total: number | null;
  free: number | null;
  /** It takes disks or cards, and has none. */
  empty: boolean;
};
export type AiSettings = { enabled: boolean; endpoint: string; model: string };
export type PreviewKind = "text" | "image" | "pdf" | "video" | "audio" | "thumbnail" | "none";
export type PreviewSettings = {
  /** Extensions, lowercase and without the dot, shown differently than by default. */
  types: Record<string, PreviewKind>;
  /** Files of unknown types are shown as text if they look like text. */
  sniffText: boolean;
};
export type TextPreview = { text: string; truncated: boolean; binary: boolean };
export type Settings = {
  language: "system" | "ko" | "en";
  showHidden: boolean;
  /** Protected operating system files, if hidden items are shown at all. */
  showSystem: boolean;
  start: "home" | "computer" | "restore";
  singleClick: boolean;
  fullPathTitle: boolean;
  expandToFolder: boolean;
  driveLetters: boolean;
  hideEmptyDrives: boolean;
  colorSpecial: boolean;
  tooltips: boolean;
  statusBar: boolean;
  typeToSearch: boolean;
  confirmTrash: boolean;
  searchSubfolders: boolean;
  searchContents: boolean;
  /** Looks for a new release at startup. */
  autoUpdate: boolean;
  favorites: PathKey[] | null;
  ai: AiSettings;
  preview: PreviewSettings;
};
export type Known = "profile" | "desktop" | "documents" | "downloads" | "pictures" | "music" | "videos";
export type Crumb = { name: string; path: PathKey; known: Known | null };
export type Boot = {
  settings: Settings;
  drives: Drive[];
  koreanSystem: boolean | null;
  home: PathKey;
  accent: { light: string; dark: string } | null;
  version: string;
  /** What `windowOpen` was given, if it opened this window. */
  handoff: unknown;
};
export type Place = {
  path: PathKey;
  display: string;
  name: string;
  parent: PathKey | null;
  known: Known | null;
  crumbs: Crumb[];
};
export type SizeCell =
  | { state: "known" | "partial" | "computing"; bytes: number }
  | { state: "uncomputed" | "denied" | "skipped" };
export type Row = {
  index: number;
  path: PathKey;
  name: string;
  ext: string;
  kind: Kind;
  folder: boolean;
  /** The item can have an icon that differs from others of its type. */
  ownIcon: boolean;
  /** Windows' own name for this file type, if it has one. */
  typeName: string | null;
  size: SizeCell;
  modified: number | null;
  mark: "compressed" | "encrypted" | null;
  /** The folder it is in. Only search results have this. */
  location: string | null;
};
export type SearchSummary = { search: number; running: boolean; found: number; truncated: boolean; denied: number };
export type Point = { x: number; y: number };
/** What became of a dragged tab. A position means that it stays in this window. */
export type TabOutcome = { own: number } | "moved" | "opened" | "kept";
export type Summary = {
  scan: number;
  root: PathKey;
  status: "running" | "done" | "cancelled";
  stale: boolean;
  size: number;
  files: number;
  dirs: number;
  partial: boolean;
  rootIssue: Issue | null;
  issues: Partial<Record<Issue, number>>;
  firstMs: number | null;
  elapsedMs: number;
};
export type NodeView = {
  id: number;
  parent: number | null;
  name: string;
  kind: Kind;
  size: number;
  share: number;
  files: number;
  children: number;
  coverage: Coverage;
  issue: Issue | null;
  modified: number | null;
};
export type Located = NodeView & {
  scan: number;
  path: PathKey;
  folder: PathKey | null;
  ancestors: number[];
  ranks: number[];
};
export type TreePage = { scan: number; node: number; offset: number; total: number; rows: NodeView[] };
export type ArcData = {
  id: number | null;
  parent: number;
  depth: number;
  start: number;
  end: number;
  size: number;
  name: string;
  kind: Kind;
  count: number;
  offset: number;
};
export type ChartData = { scan: number; focus: NodeView; arcs: ArcData[] };
export type Failure = { path: string; error: AppError };
export type PlanItem = {
  path: PathKey;
  name: string;
  kind: Kind;
  size: number | null;
  conflict: boolean;
  replaceable: boolean;
};
export type PastePlan = {
  mode: Mode;
  dest: PathKey;
  items: PlanItem[];
  rejected: Failure[];
  recyclesSources: boolean;
};
export type TrashPlan = { items: PlanItem[]; rejected: Failure[] };
export type Change = Action | "rename" | "create" | "trash" | "organize" | "compress" | "extract" | "edit";
export type History = { undo: Change | null; redo: Change | null };
export type Preview = { id: number; kind: Change; recycles: PathKey[] };
export type Status = { done: number; items: number; copied: number; bytes: number | null; current: string };
/** `computer` is This PC. */
export type MenuTarget = { items: PathKey[] } | { background: PathKey } | "computer";
export type MenuCommand = "open" | "cut" | "copy" | "paste" | "link" | "delete" | "rename" | "newFolder";
export type Chosen = "nothing" | "done" | { created: PathKey } | { own: MenuCommand };
export type Report = { done: number; skipped: number; cancelled: boolean; failures: Failure[]; created: PathKey[] };
export type Pick = { item: Located; relative: string; reason: string | null };
export type Answer = {
  scan: number;
  focus: number;
  text: ({ type: "text"; text: string } | { type: "item"; id: number })[] | null;
  picks: Pick[];
  candidates: Pick[];
  pickedBytes: number;
  targetBytes: number | null;
  rejected: number;
  partial: boolean;
  stale: boolean;
};

/** One change that the assistant suggests. The app checked it, but has not made it. */
export type Step = {
  op: "create" | "move" | "trash";
  /** Nothing for a new folder. */
  path: PathKey | null;
  /** Where it is now, relative to the open folder. */
  from: string;
  /** Where it would be, relative to the open folder. Empty is the folder itself. */
  folder: string;
  name: string;
  kind: Kind;
  size: number | null;
  /** The name was taken, so it got a number. */
  renumbered: boolean;
  /** How many files a folder for the Recycle Bin has. */
  files: number | null;
};
export type Draft = {
  root: PathKey;
  steps: Step[];
  /** Folders that the steps would add. */
  newFolders: string[];
  /** Something comes from another drive, so its original goes to the Recycle Bin. */
  recyclesSources: boolean;
};
/** An earlier exchange, as the model is reminded of it. */
export type Turn = { user: string; reply: string; changes: string[]; applied: boolean };
export type AgentReply = {
  text: string;
  /** Folders it looked into, and names it searched for. */
  looked: string[];
  draft: { token: number; plan: Draft } | null;
  /** It suggested changes, whether or not any were left. */
  proposed: boolean;
  /** Suggestions that the app has turned down. */
  rejected: Failure[];
};
export type Organized = { report: Report; moved: [from: PathKey, to: PathKey][] };
export type Update = {
  version: string;
  notes: string;
  page: string;
  url: string;
  name: string;
  size: number;
  sha256: string | null;
};

export const api = {
  boot: () => invoke<Boot>("boot"),
  drives: () => invoke<Drive[]>("drives"),
  saveSettings: (settings: Settings) => invoke<void>("save_settings", { settings }),
  places: (paths: PathKey[]) => invoke<Place[]>("places", { paths }),
  /** Nothing if the text was a command, which has been started in `dir`. */
  resolve: (text: string, dir: PathKey | null) =>
    invoke<{ folder: PathKey; select: PathKey | null } | null>("resolve", { text, dir }),
  /** Moves paths that are in `from` to the same place in `to`. */
  rebase: (paths: PathKey[], from: PathKey, to: PathKey) => invoke<PathKey[]>("rebase", { paths, from, to }),
  openFile: (path: PathKey) => invoke<void>("open_file", { path }),
  /** With `force`, shows even a file that does not look like text. */
  previewText: (path: PathKey, force: boolean) => invoke<TextPreview>("preview_text", { path, force }),
  imageBytes: (path: PathKey) => invoke<ArrayBuffer>("image_bytes", { path }),
  /** Replaces the file if it is still as listed, or saves a copy next to it. */
  saveImage: (path: PathKey, bytes: Uint8Array, as: { size: number; modified: number } | { ext: string; label: string }) => {
    const args = new URLSearchParams({ path });
    for (const [k, v] of Object.entries(as)) args.set(k, String(v));
    return invoke<Report>("save_image", bytes, { headers: { "x-args": args.toString() } });
  },
  /** With `search`, lists what that has found so far instead. */
  listOpen: (path: PathKey, sort: SortBy, desc: boolean, scan: number | null, search: number | null = null) =>
    invoke<{ listing: number; total: number }>("list_open", { path, sort, desc, scan, search }),
  listPage: (listing: number, offset: number, limit: number, scan: number | null) =>
    invoke<Row[]>("list_page", { listing, offset, limit, scan }),
  listPaths: (listing: number, indices: number[]) => invoke<PathKey[]>("list_paths", { listing, indices }),
  listFind: (listing: number, paths: PathKey[]) => invoke<number[]>("list_find", { listing, paths }),
  typeAhead: (listing: number, prefix: string, from: number) =>
    invoke<number | null>("list_type_ahead", { listing, prefix, from }),
  listClose: (listing: number) => invoke<void>("list_close", { listing }),
  searchStart: (roots: PathKey[], text: string) => invoke<SearchSummary>("search_start", { roots, text }),
  searchSummary: (search: number) => invoke<SearchSummary>("search_summary", { search }),
  searchRelease: (search: number) => invoke<void>("search_release", { search }),
  scanStart: (path: PathKey) => invoke<Summary>("scan_start", { path }),
  scanCancel: (scan: number) => invoke<Summary>("scan_cancel", { scan }),
  scanRelease: (scan: number) => invoke<void>("scan_release", { scan }),
  scanSummary: (scan: number) => invoke<Summary>("scan_summary", { scan }),
  scanChildren: (scan: number, node: number, offset: number, limit: number) =>
    invoke<TreePage>("scan_children", { scan, node, offset, limit }),
  scanChart: (scan: number, node: number) => invoke<ChartData>("scan_chart", { scan, node }),
  scanNode: (scan: number, node: number) => invoke<Located>("scan_node", { scan, node }),
  scanLocate: (scan: number, path: PathKey) => invoke<Located | null>("scan_locate", { scan, path }),
  scanIssues: (scan: number, offset: number, limit: number) =>
    invoke<{ issue: Issue; path: string }[]>("scan_issues", { scan, offset, limit }),
  scanPresence: (scan: number, node: number) =>
    invoke<"present" | "changed" | "missing">("scan_presence", { scan, node }),
  createFolder: (parent: PathKey, name: string) => invoke<Report>("create_folder", { parent, name }),
  createFile: (parent: PathKey, name: string) => invoke<Report>("create_file", { parent, name }),
  openTerminal: (dir: PathKey) => invoke<void>("open_terminal", { dir }),
  compress: (items: PathKey[]) => invoke<Report>("compress", { items }),
  extract: (path: PathKey) => invoke<Report>("extract", { path }),
  rename: (path: PathKey, name: string) => invoke<Report>("rename", { path, name }),
  createShortcuts: (targets: PathKey[], dest: PathKey, label: string) =>
    invoke<Report>("create_shortcuts", { targets, dest, label }),
  planPaste: (sources: PathKey[], dest: PathKey, mode: Mode) =>
    invoke<{ token: number; plan: PastePlan }>("plan_paste", { sources, dest, mode }),
  planTrash: (targets: PathKey[]) => invoke<{ token: number; plan: TrashPlan }>("plan_trash", { targets }),
  runPlan: (token: number, onConflict: OnConflict) => invoke<Report>("run_plan", { token, onConflict }),
  discardPlan: (token: number) => invoke<void>("discard_plan", { token }),
  jobStatus: (job: number) => invoke<Status | null>("job_status", { job }),
  jobCancel: (job: number) => invoke<void>("job_cancel", { job }),
  historyAvailable: () => invoke<History>("history_available"),
  historyPreview: (redo: boolean) => invoke<Preview | null>("history_preview", { redo }),
  historyRun: (id: number, redo: boolean) => invoke<Report>("history_run", { id, redo }),
  dragStart: (paths: PathKey[]) => invoke<void>("drag_start", { paths }),
  dragHover: (
    session: number, answer: number, attach: boolean, folder: PathKey | null, name: string, labels: Labels,
  ) => invoke<void>("drag_hover", { session, answer, attach, folder, name, labels }),
  dragTake: (session: number, dest: PathKey) => invoke<Dropped | null>("drag_take", { session, dest }),
  /** The dropped files, which stay as they are. `null` if they cannot be attached. */
  dragAttach: (session: number) => invoke<PathKey[] | null>("drag_attach", { session }),
  dragRelease: (session: number) => invoke<void>("drag_release", { session }),
  shellMenu: (target: MenuTarget, at: { x: number; y: number; extended: boolean }) =>
    invoke<Chosen>("shell_menu", { target, at }),
  properties: (target: MenuTarget) => invoke<null>("properties", { target }),
  clipboardRead: () => invoke<Clip | null>("clipboard_read"),
  clipboardWrite: (paths: PathKey[], mode: Mode) => invoke<void>("clipboard_write", { paths, mode }),
  clipboardClear: (moved: PathKey[]) => invoke<void>("clipboard_clear", { moved }),
  watch: (folders: PathKey[]) => invoke<void>("watch", { folders }),
  windowOpen: (handoff: unknown, scan: number | null, at: Point | null) =>
    invoke<void>("window_open", { handoff, scan, at }),
  tabHover: (drag: number, step: number, at: Point, title: string) =>
    invoke<void>("tab_hover", { drag, step, at, title }),
  tabDrop: (drag: number, step: number, at: Point, handoff: unknown, scan: number | null, alone: boolean) =>
    invoke<TabOutcome>("tab_drop", { drag, step, at, handoff, scan, alone }),
  tabCancel: (drag: number, step: number) => invoke<void>("tab_cancel", { drag, step }),
  agentStart: () => invoke<number>("agent_start"),
  /** `job` comes from `agentStart`, and can be followed and cancelled like any other. */
  agentAsk: (job: number, root: PathKey, scope: PathKey[], text: string, korean: boolean, history: Turn[]) =>
    invoke<AgentReply>("agent_ask", { job, root, scope, text, korean, history }),
  /** Only runs the steps at these positions. */
  organize: (token: number, picked: number[]) => invoke<Organized>("organize", { token, picked }),
  aiModels: (endpoint: string) => invoke<string[]>("ai_models", { endpoint }),
  aiAsk: (scan: number, node: number, question: string, korean: boolean) =>
    invoke<Answer>("ai_ask", { scan, node, question, korean }),
  /** The latest release on GitHub, if it is newer than this app. */
  updateCheck: () => invoke<Update | null>("update_check"),
  /** Downloads it as job `job` (from `agentStart`), starts the installer and closes the app. */
  updateInstall: (job: number, update: Update) => invoke<void>("update_install", { job, update }),
};
