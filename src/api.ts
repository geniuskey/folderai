import { invoke } from "@tauri-apps/api/core";

/** Opaque native path. Never split or join it here; ask the core instead. */
export type PathKey = string;
export type FavoriteGroup = { name: string; folders: PathKey[] };
/** A folder in the favorites, or a named group of them. */
export type Favorite = PathKey | FavoriteGroup;
export type InstalledApp = { id: string; name: string };
export type Kind = "dir" | "file" | "link";
export type Issue = "denied" | "vanished" | "link" | "cloud" | "other";
export type Coverage = "computing" | "complete" | "partial" | "denied" | "skipped";
export type Twin = { id: number; path: PathKey; modified: number | null; links: number };
export type DuplicateGroup = { size: number; copies: Twin[]; wasted: number };
export type Duplicates = {
  scan: number; focus: number; groups: DuplicateGroup[]; wasted: number; compared: number; unread: number;
  truncated: boolean;
  /** Cancelled: these are the groups found until then, and `skipped` files were not compared. */
  stopped: boolean; skipped: number;
};
export type Strictness = "strict" | "normal" | "loose";
export type SimilarPhoto = {
  id: number; path: PathKey; size: number; modified: number | null; width: number | null; height: number | null;
  /** 0 to 100, against the others in its group. */
  score: number; blurry: boolean; dark: boolean; bright: boolean;
};
/** Best photo first: the one suggested to keep. */
export type SimilarGroup = { photos: SimilarPhoto[]; freed: number };
export type Similar = {
  scan: number; focus: number; groups: SimilarGroup[]; freed: number; photos: number; unread: number; truncated: boolean;
  /** Cancelled: these are the groups of photos measured until then, and `skipped` photos were not. */
  stopped: boolean; skipped: number;
};
export type CleanupReason = "installer" | "build" | "temp" | "cache";
export type CleanupItem = {
  id: number; path: PathKey; kind: Kind; size: number; modified: number | null; reason: CleanupReason; rule: string;
};
export type Cleanup = { scan: number; focus: number; days: number; items: CleanupItem[]; total: number; truncated: boolean };
export type DiagnoseWhat =
  | "recycleBin" | "userTemp" | "windowsTemp" | "hibernation" | "pagefile" | "swapfile" | "windowsUpdate" | "deliveryOptimization"
  | "winsxs" | "windowsOld" | "windowsSetup" | "systemDumps" | "npm" | "pnpm" | "yarn" | "pip" | "uv" | "cargo" | "gradle" | "maven"
  | "nuget" | "goModules" | "conda" | "huggingFace" | "ollama" | "lmStudio" | "docker" | "wsl" | "android" | "unity" | "unreal"
  | "browser" | "crashDumps" | "errorReports" | "buildFolders" | "installers" | "appCaches";
export type Safety = "safe" | "regenerated" | "system" | "wanted";
/** Windows' own way to clear something. */
export type CleanupTool = "recycleBin" | "diskCleanup" | "storageSense";
export type DrivePart = { path: PathKey; size: number };
export type Finding = {
  what: DiagnoseWhat; label: string | null; size: number; safety: Safety; parts: DrivePart[];
  /** The parts may go to the Recycle Bin. `admin`: the command needs an administrator's rights. */
  recycle: boolean; command: string | null; admin: boolean; tool: CleanupTool | null; partial: boolean;
};
export type Grown = { path: PathKey; size: number; grew: number };
export type DriveReport = {
  root: PathKey; total: number | null; free: number | null; findings: Finding[];
  largest: DrivePart[]; largestMs: number | null; grown: Grown[]; grownSince: string | null; profile: PathKey | null;
};
export type SortBy = "name" | "location" | "modified" | "created" | "type" | "size" | "recent";
/** Explorer's "Group by". */
export type GroupBy = "name" | "modified" | "created" | "type" | "size";
/** `dates` are where Today, Yesterday and so on start, in local time. See `dateGroupStarts`. */
export type GroupSpec = { by: GroupBy; dates: number[] };
/** A run of items in a grouped list. `label` is Windows' name for a type of file. */
export type Group = { key: string; label: string | null; start: number; count: number };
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
  kind: "fixed" | "removable" | "optical" | "network" | "other";
};
export type AiSettings = {
  enabled: boolean; endpoint: string; model: string; sendContents: boolean;
  /** Extra HTTP headers for the endpoint, one `Name: value` a line. */
  headers: string;
  /** Small copies of pictures go to a model that understands images. */
  sendImages: boolean;
  /** Empty means `model`. */
  visionModel: string;
  /** The assistant's changes are made without asking, except what goes to the Recycle Bin. */
  autoApply: boolean;
  /** Documents are found by what they are about, with vectors from `embeddingModel`. Off while that is empty. */
  semantic: boolean;
  embeddingModel: string;
  /** Empty means Documents and the Desktop. */
  semanticFolders: PathKey[];
};
/** What agents outside the app may do through `folderai.exe --mcp`. All off by default. */
export type McpSettings = { enabled: boolean; allowChanges: boolean; sendContents: boolean };
/** One call of an agent, newest first. rgs is shortened. */
export type McpActivity = { at: number; tool: string; args: string; ok: boolean; error: string | null };
export type PreviewKind = "markdown" | "json" | "sqlite" | "font" | "hex" | "email" | "text" | "html" | "image" | "pdf" | "video" | "audio" | "thumbnail" | "none";
export type PreviewSettings = {
  /** Extensions, lowercase and without the dot, shown differently than by default. */
  types: Record<string, PreviewKind>;
  /** Files of unknown types are shown as text if they look like text. */
  sniffText: boolean;
};
/** `encoding` is a WHATWG name, or `system` for the Windows code page; empty if binary. */
export type TextPreview = { text: string; truncated: boolean; binary: boolean; encoding: string };
/** `utf8`, `utf8Bom`, `utf16Le`, `utf16Be`, `utf16LeNoBom` or `utf16BeNoBom`, or another encoding by its WHATWG name, such as `EUC-KR` for CP949. */
export type TextEncoding = string;
export type EditableText = { text: string; encoding: TextEncoding; revision: string };
/** Read from the file's header. `bits` is per pixel, over all channels. */
export type ImageInfo = { width: number; height: number; bits: number | null; format: string };
export type ArchiveEntry = {
  /** Parts joined by `/`, or the name as it is if it has a problem. */
  path: string;
  dir: boolean;
  size: number;
  packed: number;
  modified: number | null;
  encrypted: boolean;
  problem: "name" | "link" | "method" | "bomb" | null;
};
export type ArchiveContents = {
  entries: ArchiveEntry[];
  truncated: boolean;
  files: number;
  folders: number;
  size: number;
  packed: number;
  encrypted: number;
  problems: number;
};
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
  /** Explorer's "Always show icons, never thumbnails". */
  iconsOnly: boolean;
  statusBar: boolean;
  /** Whether the window animates what it does: as the system asks, or always or never. */
  motion: "system" | "on" | "off";
  hardwareAcceleration: boolean;
  /** Shows what Git says about the items of a working tree, and its branch. */
  gitStatus: boolean;
  typeToSearch: boolean;
  /** Space opens Quick Look instead of selecting the focused item. */
  spaceQuickLook: boolean;
  confirmTrash: boolean;
  searchSubfolders: boolean;
  searchContents: boolean;
  /** Keeps the text of files in `fullTextFolders` on this computer for searches. */
  fullText: boolean;
  /** Empty means Documents, the Desktop and Downloads. */
  fullTextFolders: PathKey[];
  /** Also keeps the words in scans and photos, which only Windows can read. */
  fullTextSeen: boolean;
  /** Keeps every name on the fixed local drives in memory for instant search. */
  searchIndex: boolean;
  /** Fixed drives the index leaves out. */
  indexSkipDrives: PathKey[];
  /** Folders whose contents the index leaves out: full paths, or names that count anywhere. */
  indexExclude: string[];
  /** Records once a day how big the biggest folders on each indexed drive are. */
  sizeRecords: boolean;
  /** Tells when a drive's free space goes fast or runs low. */
  sizeAlerts: boolean;
  /** Tells once for each run of the folder rules what they did. */
  ruleAlerts: boolean;
  /** Stays in the notification area after the last window closes. */
  tray: boolean;
  /** Starts in the notification area at sign-in. */
  autostart: boolean;
  /** Whether the user was asked once about `autostart`. */
  autostartAsked: boolean;
  /** Win+E and the taskbar's File Explorer open this app instead. */
  winE: boolean;
  /** Brings the app up from anywhere with the search box ready, such as "Alt+Space"; empty for none. */
  hotkey: string;
  /** Looks for a new release at startup. */
  autoUpdate: boolean;
  favorites: Favorite[] | null;
  /** Shared folders and WebDAV sites in the navigation pane: UNC paths on Windows, `smb://` addresses elsewhere. */
  network: string[];
  ai: AiSettings;
  mcp: McpSettings;
  preview: PreviewSettings;
};
export type IndexDrive = { root: string; state: "loading" | "building" | "ready" | "failed" | "off"; entries: number };
export type IndexStatus = { enabled: boolean; drives: IndexDrive[] };
export type SemanticStatus = {
  files: number; chunks: number; updated: number | null; folders: PathKey[];
  /** While updating: files done of those to read, and the one being read. */
  running: boolean; done: number; total: number; current: string;
  error: AppError | null;
};
/** Language tags: the one that is read, and the user's first one if it cannot be. */
export type OcrReading = { language: string | null; missing: string | null };
export type FullTextStatus = Omit<SemanticStatus, "chunks"> & {
  /** Bytes on the disk. */
  size: number;
  /** Not everything fits, and the rest is read when searched. */
  full: boolean;
};
export type Known = "profile" | "desktop" | "documents" | "downloads" | "pictures" | "music" | "videos";
export type Crumb = { name: string; path: PathKey; known: Known | null };
export type OpenApp = { name: string; path: PathKey; default: boolean };
export type Boot = {
  portable: boolean;
  /** The Microsoft Store edition, which the Store updates. */
  store: boolean;
  /** Installed with Flatpak, which updates it. */
  flatpak: boolean;
  settings: Settings;
  drives: Drive[];
  koreanSystem: boolean | null;
  home: PathKey;
  accent: { light: string; dark: string } | null;
  version: string;
  /** What `windowOpen` was given, if it opened this window. */
  handoff: unknown;
  /** The window stays hidden, under the app's own splash or until it is wanted, at least until `windowReady`. */
  splash: boolean;
  /** The app's first window, or its last one kept for later: it can restore the last session. */
  first: boolean;
};
export type Place = {
  path: PathKey;
  display: string;
  name: string;
  parent: PathKey | null;
  known: Known | null;
  crumbs: Crumb[];
  /** A local folder that may have an icon of its own. */
  ownIcon?: boolean;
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
  created: number | null;
  mark: "compressed" | "encrypted" | null;
  /** Where a sync provider such as OneDrive keeps it. */
  cloud: Cloud | null;
  /** A sync provider looks after it, even if its state is not known, as for a folder. */
  synced?: true;
  /** The folder it is in. Only search results have this. */
  location: string | null;
  /** What a file found by meaning says where it matched best. */
  note?: string;
  tags?: string[];
  /** What the user wrote on it. */
  memo?: string;
};
export type Cloud = "online" | "local" | "pinned";
/** From least to most worth seeing, as Git reports an item. */
export type GitState = "ignored" | "untracked" | "added" | "renamed" | "deleted" | "modified" | "conflict";
/** What Git says about a folder in a working tree. */
export type GitView = {
  root: PathKey;
  /** Watched too, since staging and committing change only what is in it. */
  gitDir: PathKey;
  /** The branch, or the commit when none is checked out. */
  head: string;
  detached: boolean;
  aheadBehind: [number, number] | null;
  dirty: boolean;
  /** Too much changed to show each item: only the branch is known. */
  partial: boolean;
  /** By lowercase name. */
  items: Record<string, GitState>;
  /** Folders with something reported further down: the most notable of it, and how many, not counting ignored ones. */
  inside: Record<string, { state: GitState; count: number }>;
  /** The folder is untracked or ignored as a whole. */
  all: GitState | null;
  /** VS Code's `code` command is installed. */
  code: boolean;
};
export type TagColor = "red" | "orange" | "yellow" | "green" | "blue" | "purple" | "gray";
export type Tag = { name: string; color: TagColor };
export type TagCount = Tag & { count: number };
export type SearchSummary = { search: number; running: boolean; found: number; truncated: boolean; denied: number };
/** A request in plain words, as search terms. */
export type Interpretation = {
  query: string;
  /** On all drives instead of the open folder. */
  everywhere: boolean;
  /** More than words for names. */
  understood: boolean;
  byModel: boolean;
  /** The model was asked, but the rules were used instead. */
  modelFailed: boolean;
  /** Waiting for the model was cancelled. */
  cancelled: boolean;
};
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
  /** Bytes only in the cloud, when this scan read them all itself. */
  cloud: number | null;
  firstMs: number | null;
  elapsedMs: number;
  /** When the saved results on screen were made, until they are read again. */
  cached: number | null;
  refreshing: boolean;
  live: boolean;
  version: number;
};
/** The totals of one folder in a scan, as the summary gives them for the root. */
export type Scope = {
  scan: number;
  node: number;
  size: number;
  files: number;
  dirs: number;
  partial: boolean;
  issue: Issue | null;
  issues: Partial<Record<Issue, number>>;
};
/** An earlier analysis, or with `day` a daily size record that holds the folder. */
/** A folder's sizes in the last month of daily records, oldest first, and its change in a week. */
export type RecentSize = {
  name: string; sizes: (number | null)[];
  /** The day of each size, as `2026-12-01`. */
  days: string[];
  week: number | null;
};
/** Free space that went fast within a week, measured from the record of `since`. */
export type SpaceAlert = { root: PathKey; since: string; lost: number; free: number; total: number; cause: PathKey | null };
export type SavedScan = { savedMs: number; size: number; files: number; dirs: number; day: string | null };
export type DiffRow = {
  id: number | null;
  name: string;
  kind: Kind;
  before: number | null;
  after: number | null;
  delta: number;
  change: "added" | "removed" | "grew" | "shrank";
  /** Stands for what a daily record leaves out: files and folders too small to record. */
  rest: boolean;
};
export type Comparison = {
  scan: number; node: number; savedMs: number; before: number | null; after: number; total: number; rows: DiffRow[];
  /** Compared with a daily size record, which holds only big folders. */
  coarse: boolean;
  /** The record left out part of what is inside, so changes may look bigger than they are. */
  partial: boolean;
  /** The folder is not in the record; the nearest folder that is. */
  recorded: string | null;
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
  merges: boolean;
};
export type PastePlan = {
  mode: Mode;
  dest: PathKey;
  items: PlanItem[];
  rejected: Failure[];
  recyclesSources: boolean;
  /** Some originals are on a drive without a Recycle Bin, so they are deleted for good. */
  deletesSources: boolean;
  replacedInside: PlanItem[];
};
export type TrashPlan = { items: PlanItem[]; rejected: Failure[] };
export type Change = Action | "rename" | "create" | "trash" | "organize" | "rule" | "compress" | "extract" | "edit" | "sync";
export type History = { undo: Change | null; redo: Change | null };
/**
 * Folders compared side by side: by size and time, or also by contents. With `text`, text that
 * reads the same whatever its line endings and encoding is the same; `names` is the filter of
 * what to compare, such as `*.ts -node_modules`.
 */
export type CompareOptions = { by: "time" | "content"; ignoreHour: boolean; text: boolean; names: string };
/** `pending` counts the files whose contents are still to be read. */
export type CompareSummary = {
  leftOnly: number; rightOnly: number; leftNewer: number; rightNewer: number; differs: number; same: number; skipped: number; pending: number;
};
export type Side = "left" | "right";
/** How an item compares, from the side that shows it. `here` is not on the other side. */
export type CompareMark = "here" | "newer" | "older" | "same" | "differs" | "inside" | "skipped" | "pending";
/** `bytes` when the opener knew the size. */
export type ComparedFile = Pick<Row, "path" | "name" | "ext" | "modified"> & { bytes?: number };
export type CompareState = keyof CompareSummary | "inside";
/** For a folder, `size` is all files below it, and only for one that is on one side. */
export type CompareItem = { name: string; folder: boolean; size: number | null; modified: number | null; online: boolean };
/** `key` tells it from the other rows of its folder; `sub` is the folder to list below a pair of folders; `at` names it to sync only some items. */
export type CompareEntry = {
  key: string; items: [CompareItem | null, CompareItem | null]; state: CompareState; sub: number | null; at: [number, number];
};
export type CompareRows = { paths: [PathKey, PathKey]; entries: CompareEntry[] };
export type ResultItem = Pick<Row, "path" | "kind" | "modified"> & { relative: string; size: number; online: boolean };
export type CompareResults = {
  total: number;
  rows: { key: string; state: keyof CompareSummary; at: [number, number]; sides: [ResultItem | null, ResultItem | null] }[];
};
/** `changed` are the folders, as `compareRows` numbers them, with a state that changed after the revision asked about. */
/** A stretch of two files beside each other: `len` bytes of each from `at`. Where they differ either side may be shorter. */
export type ByteRun = { at: [number, number]; len: [number, number]; same: boolean };
/** `differing` counts the places where a byte differs or only one file has one. */
export type ByteAlignment = { runs: ByteRun[]; sizes: [number, number]; differing: number };
export type CompareStatus = { summary: CompareSummary; revision: number; changed: number[] };
export type CompareView = { side: Side; items: Record<string, CompareMark>; other: PathKey; missing: number };
export type SyncDirection = "toRight" | "toLeft" | "both";
export type SyncAction = "copy" | "replace" | "remove";
export type SyncStep = {
  path: string; folder: boolean; action: SyncAction;
  /** The side it changes; both for a conflict that the user settles. */
  to: Side[];
  sizes: [number | null, number | null];
  conflict: boolean;
  /** A folder that replaces a file with only what the name filter lets through. */
  partial: boolean;
};
/** `leftOut`: below the roots, what the name filter could not be held to and is left alone. */
export type SyncPlan = { direction: SyncDirection; mirror: boolean; steps: SyncStep[]; online: number; leftOut: string[] };
export type SyncPick = { step: number; to: Side };
export type Preview = { id: number; kind: Change; recycles: PathKey[] };
/** Something the assistant did during a request, in order. */
export type AgentEvent =
  | { type: "say"; text: string }
  /** A tool it used. An empty target is the open folder. `found` counts what it listed, found, read or surveyed. */
  | {
    type: "look"; action: "list" | "find" | "peek" | "survey" | "view" | "trend" | "read" | "grep" | "about" | "skim"; target: string;
    found: number | null;
  }
  /** Changes that were decided on. `batch` is their place in `AgentReply.batches`. `moved` has only folders that went elsewhere. */
  | {
    type: "changes"; batch: number; steps: number; done: number; failed: number; declined: boolean;
    moved: [from: PathKey, to: PathKey][];
  };
export type PlanStep = { step: string; done: boolean };
/** All but the first five only come from the assistant, while it works. */
export type Status = {
  done: number; items: number; copied: number; bytes: number | null; current: string;
  trail?: AgentEvent[];
  /** What the model is saying right now. */
  writing?: string;
  plan?: PlanStep[];
  /** Changes wait for the user to decide. */
  pending?: boolean;
};
/** `computer` is This PC. */
export type MenuTarget = { items: PathKey[] } | { background: PathKey } | "computer";
export type MenuCommand = "open" | "cut" | "copy" | "paste" | "link" | "delete" | "rename" | "newFolder";
export type Chosen = "preview" | "nothing" | "done" | { created: PathKey } | { own: MenuCommand };
export type Report = {
  done: number; skipped: number; cancelled: boolean; failures: Failure[]; created: PathKey[];
  movedSources?: PathKey[];
  movedFolders?: [PathKey, PathKey][];
};

/** One change that the assistant suggests. The app checked it, but has not made it. */
export type Step = {
  /** `write` makes a new text file. */
  op: "create" | "move" | "trash" | "write";
  /** Nothing for a new folder or file. */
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
  /** What a new text file holds. */
  text?: string;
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
/** Changes the user decided on, and what came of them. */
export type Batch = { plan: Draft; picked: number[]; done: number; failures: Failure[]; declined: boolean };
/** An item an answer is about. */
export type Link = { path: PathKey; folder: PathKey; name: string; kind: Kind };
export type AgentReply = {
  /** The final answer. Empty after changes were declined. */
  text: string;
  /** Folders it looked into, and names it searched for. */
  looked: string[];
  /** Everything before the final answer. */
  trail: AgentEvent[];
  batches: Batch[];
  /** Its last act was to suggest changes, of which none were left. */
  proposed: boolean;
  /** Suggestions that the app has turned down. */
  rejected: Failure[];
  /** Its to-do list for work in several steps. */
  plan: PlanStep[];
  /** The text is a question, and each choice is a request that answers it. */
  choices: string[];
  /** Requests that could come next. */
  next: string[];
  /** Items the answer is about, to show in the list. */
  links: Link[];
  /** A folder rule it suggests, which is not saved yet. */
  rule: Rule | null;
  /** Why it stopped before it was done. What it saw and did until then is kept. */
  stopped?: AppError;
};
/** What a folder rule does to the files that match its search. */
export type RuleAct = "move" | "rename" | "tag";
export type Rule = {
  /** 0 until it is saved. */
  id: number;
  name: string;
  enabled: boolean;
  folder: PathKey;
  /** In the search syntax, such as `ext:pdf receipt`. */
  query: string;
  act: RuleAct;
  /** The folder to move to (full, or below `folder`), the new name without its extension, or the tag. */
  target: string;
  /** Files changed more recently are left for later. */
  waitMinutes: number;
};
/** What a rule would do now. */
export type RulePlan = {
  steps: { path: PathKey; target: PathKey; renumbered: boolean }[];
  /** Matching files that are still too new. */
  waiting: number;
  failures: Failure[];
};
/** One run of a rule, in the activity log. */
export type RuleRun = {
  id: number;
  rule: number;
  name: string;
  act: RuleAct;
  atMs: number;
  items: [from: PathKey, to: PathKey][];
  tag: string | null;
  failed: number;
  /** Its entry in the undo history, until the app ends. */
  history: number | null;
  undone: boolean;
};
/** An address that the typed text may be heading for. */
export type Completion = { text: string; path: PathKey; folder: boolean };
/** A type of document in Explorer's "New" menu. */
/** What the desktop lets users add to its file manager's menu. */
export type DesktopAction = { id: string; name: string };
/** `template` is a file of the templates folder, on macOS and Linux. */
export type NewType = { ext: string; name: string; template?: string };
export type Attribute = "readOnly" | "hidden" | "system" | "archive" | "compressed" | "encrypted";
/** What the details pane shows of any item. `target` is where a shortcut or link leads. */
export type ItemInfo = {
  created: number | null; accessed: number | null; modified: number | null; size: number | null;
  attributes: Attribute[]; target: PathKey | null;
};
/** One of the properties that Windows shows for a type of file, as Windows words it. */
export type Property = { name: string; label: string; value: string };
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
  windowReady: () => invoke<void>("window_ready"),
  drives: () => invoke<Drive[]>("drives"),
  saveSettings: (settings: Settings) => invoke<void>("save_settings", { settings }),
  places: (paths: PathKey[]) => invoke<Place[]>("places", { paths }),
  /** Nothing if the text was a command, which has been started in `dir`. */
  resolve: (text: string, dir: PathKey | null) =>
    invoke<{ folder: PathKey; select: PathKey | null } | null>("resolve", { text, dir }),
  /** Moves paths that are in `from` to the same place in `to`. */
  rebase: (paths: PathKey[], from: PathKey, to: PathKey) => invoke<PathKey[]>("rebase", { paths, from, to }),
  openFile: (path: PathKey) => invoke<void>("open_file", { path }),
  /** Remembers an opened folder among the app's own recent items. */
  recentAdd: (path: PathKey) => invoke<void>("recent_add", { path }),
  /** Takes items off the recent items, also off Windows' list. */
  recentRemove: (paths: PathKey[]) => invoke<void>("recent_remove", { paths }),
  /** Empties the recent items, also Windows' list. */
  recentClear: () => invoke<void>("recent_clear"),
  /** Windows' settings page that turns the list of recent items on or off. */
  openRecentSettings: () => invoke<void>("open_recent_settings"),
  installedApps: (refresh = false) => invoke<InstalledApp[]>("installed_apps", { refresh }),
  launchInstalledApp: (id: string) => invoke<void>("launch_installed_app", { id }),
  /** With `force`, shows even a file that does not look like text. */
  /** In `encoding`, a WHATWG label, rather than the one it looks to be in. */
  previewText: (path: PathKey, force: boolean, encoding?: string) => invoke<TextPreview>("preview_text", { path, force, encoding }),
  previewWindow: (path: PathKey, offset: number, length: number) => invoke<ArrayBuffer>("preview_window", { path, offset, length }),
  sqliteSample: (path: PathKey, table: string | null, offset: number) => invoke<{
    tables: string[]; columns: [string, string][]; rows: string[][]; more: boolean;
  }>("sqlite_sample", { path, table, offset }),
  previewAi: (excerpt: string, translate: boolean, korean: boolean) => invoke<string>("preview_ai", { excerpt, translate, korean }),
  previewLength: (path: PathKey) => invoke<number>("preview_length", { path }),
  pdfRange: (path: PathKey, begin: number, end: number) => invoke<ArrayBuffer>("pdf_range", { path, begin, end }),
  /** `encoding` as for `previewText`; empty for Parquet. */
  dataSample: (job: number, path: PathKey, encoding?: string) => invoke<{
    columns: string[]; types: string[]; rows: string[][]; totalRows: number | null; limited: boolean; encoding: string;
  }>("data_sample", { job, path, encoding }),
  dataCount: (job: number, path: PathKey) => invoke<number>("data_count", { job, path }),
  logTail: (path: PathKey) => invoke<string>("log_tail", { path }),
  logSearch: (job: number, path: PathKey, query: string) =>
    invoke<{ lines: [number, string][]; limited: boolean }>("log_search", { job, path, query }),
  storageUsage: (job: number, paths: PathKey[]) => invoke<{
    logical: number; allocated: number; reclaimable: number; cloudOnly: number; skipped: number;
  }>("storage_usage", { job, paths }),
  projectUsage: (job: number, scan: number, saved: number | null, rules: string[]) => invoke<{
    totals: number[]; before: number[] | null; folders: { path: PathKey; size: number; before: number | null }[]; partial: boolean;
  }>("project_usage", { job, scan, saved, rules }),
  resumeCopy: (job: number, sources: PathKey[], destination: string, verify: boolean) => invoke<{
    copied: number; reused: number; failed: number; cancelled: boolean;
    problems: { source: PathKey; destination: PathKey; error: AppError }[];
  }>("resume_copy", { job, sources, destination, verify }),
  /** In `encoding` if given, which fails as unsupported unless it reads the file without loss. */
  openTextEditor: (path: PathKey, encoding?: TextEncoding) => invoke<EditableText>("open_text_editor", { path, encoding }),
  /** The text of an Office, Hangul or OpenDocument file, a paragraph or a sheet's row to a line. */
  documentText: (path: PathKey) => invoke<string>("document_text", { path }),
  saveTextEditor: (path: PathKey, revision: string, text: string, encoding: TextEncoding) =>
    invoke<string>("save_text_editor", { path, revision, text, encoding }),
  /** A new file, numbered if the name is taken. */
  createTextFile: (path: PathKey, text: string, encoding: TextEncoding) =>
    invoke<{ path: PathKey; revision: string }>("create_text_file", { path, text, encoding }),
  /** Nothing if the bytes are not an image that the core can read the header of. */
  imageInfo: (path: PathKey) => invoke<ImageInfo | null>("image_info", { path }),
  imageBytes: (path: PathKey) => invoke<ArrayBuffer>("image_bytes", { path }),
  /** Replaces the file if it is still as listed, or saves a copy next to it. */
  saveImage: (path: PathKey, bytes: Uint8Array, as: { size: number; modified: number } | { ext: string; label: string }) => {
    const args = new URLSearchParams({ path });
    for (const [k, v] of Object.entries(as)) args.set(k, String(v));
    return invoke<Report>("save_image", bytes, { headers: { "x-args": args.toString() } });
  },
  /** With `search`, lists what that has found so far instead. */
  listOpen: (
    path: PathKey, sort: SortBy, desc: boolean, scan: number | null, search: number | null = null, group: GroupSpec | null = null,
    differences: number | null = null,
  ) =>
    // This PC has no path of its own; its searches are listed by `search` alone.
    invoke<{ listing: number; total: number; groups: Group[] }>(
      "list_open", { path: path || null, sort, desc, scan, search, group, differences },
    ),
  listPage: (listing: number, offset: number, limit: number, scan: number | null) =>
    invoke<Row[]>("list_page", { listing, offset, limit, scan }),
  listPaths: (listing: number, indices: number[]) => invoke<PathKey[]>("list_paths", { listing, indices }),
  listFind: (listing: number, paths: PathKey[]) => invoke<number[]>("list_find", { listing, paths }),
  typeAhead: (listing: number, prefix: string, from: number) =>
    invoke<number | null>("list_type_ahead", { listing, prefix, from }),
  listClose: (listing: number) => invoke<void>("list_close", { listing }),
  /** Folders first. `null` if listing it would make a sync provider fetch it. */
  previewFolder: (path: PathKey) => invoke<{ listing: number; total: number } | null>("preview_folder", { path }),
  archiveList: (path: PathKey) => invoke<ArchiveContents>("archive_list", { path }),
  /** Extracts entries to a private folder as job `job` (from `agentStart`). `created` has what came out. */
  archiveStage: (job: number, path: PathKey, entries: string[]) =>
    invoke<Report>("archive_stage", { job, path, entries }),
  searchStart: (roots: PathKey[], text: string) => invoke<SearchSummary>("search_start", { roots, text }),
  searchSummary: (search: number) => invoke<SearchSummary>("search_summary", { search }),
  searchRelease: (search: number) => invoke<void>("search_release", { search }),
  indexStatus: () => invoke<IndexStatus>("index_status"),
  trendClear: () => invoke<void>("trend_clear"),
  fullTextStatus: () => invoke<FullTextStatus>("full_text_status"),
  ocrReading: () => invoke<OcrReading>("ocr_reading"),
  /** Reads new and changed files in the background. */
  fullTextUpdate: () => invoke<void>("full_text_update"),
  fullTextCancel: () => invoke<void>("full_text_cancel"),
  semanticStatus: () => invoke<SemanticStatus>("semantic_status"),
  /** Reads new and changed documents in the background. */
  semanticUpdate: () => invoke<void>("semantic_update"),
  semanticCancel: () => invoke<void>("semantic_cancel"),
  semanticClear: () => invoke<void>("semantic_clear"),
  spaceAlerts: () => invoke<SpaceAlert[]>("space_alerts"),
  spaceAlertSeen: (root: PathKey) => invoke<void>("space_alert_seen", { root }),
  trendRecent: (folder: PathKey) => invoke<RecentSize[]>("trend_recent", { folder }),
  hotkeyOk: () => invoke<boolean>("hotkey_ok"),
  /** `today` is the local date as YYYY-MM-DD. With `force`, the model is asked even if the rules see nothing. */
  /** Waiting for the model is job `job` (from `agentStart`), which can be cancelled. */
  searchInterpret: (job: number, text: string, today: string, force: boolean) =>
    invoke<Interpretation>("search_interpret", { job, text, today, force }),
  scanStart: (path: PathKey) => invoke<Summary>("scan_start", { path }),
  scanCancel: (scan: number) => invoke<Summary>("scan_cancel", { scan }),
  scanRelease: (scan: number) => invoke<void>("scan_release", { scan }),
  scanSummary: (scan: number) => invoke<Summary>("scan_summary", { scan }),
  scanChildren: (scan: number, node: number, offset: number, limit: number) =>
    invoke<TreePage>("scan_children", { scan, node, offset, limit }),
  scanChart: (scan: number, node: number) => invoke<ChartData>("scan_chart", { scan, node }),
  scanNode: (scan: number, node: number) => invoke<Located>("scan_node", { scan, node }),
  scanLocate: (scan: number, path: PathKey) => invoke<Located | null>("scan_locate", { scan, path }),
  scanIssues: (scan: number, node: number, offset: number, limit: number) =>
    invoke<{ issue: Issue; path: string }[]>("scan_issues", { scan, node, offset, limit }),
  scanScope: (scan: number, node: number) => invoke<Scope>("scan_scope", { scan, node }),
  scanPresence: (scan: number, node: number) =>
    invoke<"present" | "changed" | "missing">("scan_presence", { scan, node }),
  scanSaved: (scan: number) => invoke<SavedScan[]>("scan_saved", { scan }),
  /** A saved analysis by `saved`, a daily size record by `day`, or neither. */
  scanCompare: (scan: number, saved: number | null, day: string | null) =>
    invoke<void>("scan_compare", { scan, saved, day }),
  scanDiff: (scan: number, node: number) => invoke<Comparison>("scan_diff", { scan, node }),
  /** `job` comes from `agentStart`, and can be followed and cancelled like any other. */
  scanDuplicates: (job: number, scan: number, node: number) =>
    invoke<Duplicates>("scan_duplicates", { job, scan, node }),
  /** `job` comes from `agentStart`, and can be followed and cancelled like any other. */
  scanSimilar: (job: number, scan: number, node: number, strictness: Strictness) =>
    invoke<Similar>("scan_similar", { job, scan, node, strictness }),
  scanCleanup: (scan: number, node: number, days: number) => invoke<Cleanup>("scan_cleanup", { scan, node, days }),
  /** `job` comes from `agentStart`, and can be followed and cancelled like any other. */
  driveDiagnose: (job: number, root: PathKey) => invoke<DriveReport>("drive_diagnose", { job, root }),
  /** Permanent: only after the user agreed. */
  recycleBinEmpty: (root: PathKey) => invoke<void>("recycle_bin_empty", { root }),
  cleanupToolOpen: (tool: CleanupTool, root: PathKey) => invoke<void>("cleanup_tool_open", { tool, root }),
  pathsPresent: (paths: PathKey[]) => invoke<boolean[]>("paths_present", { paths }),
  pathsAreFolders: (paths: PathKey[]) => invoke<boolean[]>("paths_are_folders", { paths }),
  createFolder: (parent: PathKey, name: string) => invoke<Report>("create_folder", { parent, name }),
  createFile: (parent: PathKey, name: string) => invoke<Report>("create_file", { parent, name }),
  /** What Explorer's "New" menu offers, besides folders and shortcuts. */
  newTypes: () => invoke<NewType[]>("new_types"),
  /** `label` names it ("New {0}") if Windows has no name for it. `lnk` starts the Create Shortcut wizard. */
  createNew: (parent: PathKey, ext: string, label: string, template?: string) =>
    invoke<Report>("create_new", { parent, ext, label, template: template ?? null }),
  completePath: (text: string, dir: PathKey | null) => invoke<Completion[]>("complete_path", { text, dir }),
  openWith: (path: PathKey) => invoke<unknown>("open_with", { path }),
  /** In Finder, or the desktop's file manager, with these items selected. */
  reveal: (paths: PathKey[]) => invoke<void>("reveal", { paths }),
  /** The apps that can open it, the default one first. Only on macOS. */
  appsFor: (path: PathKey) => invoke<OpenApp[]>("apps_for", { path }),
  openWithApp: (path: PathKey, app: PathKey) => invoke<void>("open_with_app", { path, with: app }),
  runAsAdmin: (path: PathKey) => invoke<void>("run_as_admin", { path }),
  setWallpaper: (path: PathKey) => invoke<void>("set_wallpaper", { path }),
  /** Quick Actions on macOS, the file managers' scripts on Linux. */
  actionsFor: (paths: PathKey[]) => invoke<DesktopAction[]>("actions_for", { paths }),
  runAction: (id: string, paths: PathKey[]) => invoke<void>("run_action", { id, paths }),
  /** Finder's Share menu, by the pointer. */
  share: (paths: PathKey[]) => invoke<void>("share", { paths }),
  /** Only `eject`, for removable drives. */
  shellVerb: (target: MenuTarget, verb: "eject") => invoke<unknown>("shell_verb", { target, verb }),
  itemInfo: (path: PathKey) => invoke<ItemInfo>("item_info", { path }),
  /** Can take a moment: other programs read them. */
  itemProperties: (path: PathKey) => invoke<Property[]>("item_properties", { path }),
  mapDrive: () => invoke<void>("map_drive"),
  disconnectDrive: () => invoke<void>("disconnect_drive"),
  /** A shared folder or WebDAV site, as drive `letter` or without one. Returns where to open it. */
  /** What Network keeps of it, and where to open it. */
  addNetworkLocation: (input: string, letter: string | null) =>
    invoke<{ address: string; path: PathKey }>("add_network_location", { input, letter }),
  /** Mounts it first outside Windows, if it must be, which may ask for a password. */
  openNetworkLocation: (address: string) => invoke<PathKey>("open_network_location", { address }),
  /** A server's shares, or on macOS the one picked in Finder's window, mounted. */
  serverShares: (host: string) =>
    invoke<{ list: { name: string; address: string }[] } | { opened: PathKey }>("server_shares", { host }),
  /** Where each is mounted now, asking no server. */
  networkMounts: (addresses: string[]) => invoke<(PathKey | null)[]>("network_mounts", { addresses }),
  /** As job `job` (from `agentStart`). Not undoable: nothing in the files changes. */
  cloudPin: (job: number, items: PathKey[], keep: boolean) => invoke<Report>("cloud_pin", { job, items, keep }),
  /** Like Explorer: "name (1).jpg", "name (2).png" and so on, in this order. `name` has no extension. */
  /** Each item gets its own name in its own folder. Names may be swapped among them; nothing else is replaced. */
  renameEach: (items: { path: PathKey; name: string }[]) => invoke<Report>("rename_each", { items }),
  openTerminal: (dir: PathKey) => invoke<void>("open_terminal", { dir }),
  /** Null outside a working tree, without Git, or when that is turned off. */
  gitStatus: (dir: PathKey) => invoke<GitView | null>("git_status", { dir }),
  gitDiff: (path: PathKey) => invoke<{
    path: string; staged: string; unstaged: string; untracked: string | null; limited: boolean;
  }>("git_diff", { path }),
  gitRelative: (root: PathKey, selected: PathKey[]) => invoke<string[]>("git_relative", { root, selected }),
  openHelp: (korean: boolean) => invoke<void>("open_help", { korean }),
  compress: (items: PathKey[]) => invoke<Report>("compress", { items }),
  /** As job `job` (from `agentStart`), which can be followed and cancelled. */
  extract: (path: PathKey, job: number) => invoke<Report>("extract", { path, job }),
  rename: (path: PathKey, name: string) => invoke<Report>("rename", { path, name }),
  createShortcuts: (targets: PathKey[], dest: PathKey, label: string) =>
    invoke<Report>("create_shortcuts", { targets, dest, label }),
  planPaste: (sources: PathKey[], dest: PathKey, mode: Mode) =>
    invoke<{ token: number; plan: PastePlan }>("plan_paste", { sources, dest, mode }),
  /** `permanent` skips the Recycle Bin. */
  planTrash: (targets: PathKey[], permanent = false) =>
    invoke<{ token: number; plan: TrashPlan }>("plan_trash", { targets, permanent }),
  runPlan: (token: number, onConflict: OnConflict, deleteSources = false) =>
    invoke<Report>("run_plan", { token, onConflict, deleteSources }),
  discardPlan: (token: number) => invoke<void>("discard_plan", { token }),
  /** `job` comes from `agentStart`, and can be followed and cancelled like any other. */
  compareRoots: (left: string, right: string) => invoke<[PathKey, PathKey]>("compare_roots", { left, right }),
  /**
   * Names, sizes and times only: files left `pending` are read by `compareContents`, but for
   * those that comparison `before` of the same folders read as they still are.
   */
  compareFolders: (job: number, left: PathKey, right: PathKey, options: CompareOptions, before: number | null = null) =>
    invoke<{ id: number; summary: CompareSummary; revision: number; archives: [PathKey | null, PathKey | null] }>(
      "compare_folders", { job, left, right, options, before }),
  compareContents: (job: number, id: number) => invoke<void>("compare_contents", { job, id }),
  compareStatus: (id: number, since: number) => invoke<CompareStatus>("compare_status", { id, since }),
  /** Null for a folder that is not on both sides of the comparison. */
  compareView: (id: number, path: PathKey) => invoke<CompareView | null>("compare_view", { id, path }),
  compareResults: (id: number, filter: { state: keyof CompareSummary | null; differences: boolean; orphans: boolean; query: string; offset: number }) =>
    invoke<CompareResults>("compare_results", { id, filter }),
  compareBytes: (job: number, left: PathKey, right: PathKey, start = 0, reverse = false) =>
    invoke<number | null>("compare_bytes", { job, left, right, start, reverse }),
  /** Two files side by side for a byte view, what follows bytes put in or taken out beside what it was. */
  compareAlignment: (job: number, left: PathKey, right: PathKey) => invoke<ByteAlignment>("compare_alignment", { job, left, right }),
  compareRelease: (id: number) => invoke<void>("compare_release", { id }),
  compareRows: (id: number, folder: number) => invoke<CompareRows | null>("compare_rows", { id, folder }),
  /** With `only`, just those items and what is below them. It keeps to the names the comparison was made with. */
  planSync: (id: number, direction: SyncDirection, mirror: boolean, only: [number, number][] | null = null) =>
    invoke<{ token: number; plan: SyncPlan }>("plan_sync", { id, direction, mirror, only }),
  runSync: (token: number, picks: SyncPick[]) => invoke<Report>("run_sync", { token, picks }),
  /** With `from`, the trail has only the events after that many. */
  jobStatus: (job: number, from?: number) => invoke<Status | null>("job_status", { job, from }),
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
  shellMenu: (target: MenuTarget, at: { x: number; y: number; extended: boolean; preview?: string }) =>
    invoke<Chosen>("shell_menu", { target, at }),
  properties: (target: MenuTarget) => invoke<null>("properties", { target }),
  clipboardRead: () => invoke<Clip | null>("clipboard_read"),
  clipboardWrite: (paths: PathKey[], mode: Mode) => invoke<void>("clipboard_write", { paths, mode }),
  clipboardClear: (original: PathKey[], moved: PathKey[]) => invoke<void>("clipboard_clear", { original, moved }),
  watch: (folders: PathKey[]) => invoke<void>("watch", { folders }),
  windowOpen: (handoff: unknown, scan: number | null, at: Point | null) =>
    invoke<void>("window_open", { handoff, scan, at }),
  windowEditing: (editing: boolean) => invoke<void>("window_editing", { editing }),
  windowPark: (tabs: unknown) => invoke<boolean>("window_park", { tabs }),
  tabHover: (drag: number, step: number, at: Point, title: string) =>
    invoke<void>("tab_hover", { drag, step, at, title }),
  tabDrop: (drag: number, step: number, at: Point, handoff: unknown, scan: number | null, alone: boolean) =>
    invoke<TabOutcome>("tab_drop", { drag, step, at, handoff, scan, alone }),
  tabCancel: (drag: number, step: number) => invoke<void>("tab_cancel", { drag, step }),
  agentStart: () => invoke<number>("agent_start"),
  /**
   * `job` comes from `agentStart`, and can be followed and cancelled like any other. It lasts until the assistant is
   * done, also while changes wait for a decision. `summary` sums up the exchanges before `history`, as
   * `agentCompact` made it.
   */
  agentAsk: (
    job: number, root: PathKey, scope: PathKey[], text: string, korean: boolean, history: Turn[], summary: string | null,
  ) => invoke<AgentReply>("agent_ask", { job, root, scope, text, korean, history, summary }),
  /** Sums up `turns` with the summary of those before them. */
  agentCompact: (job: number, summary: string, turns: Turn[], korean: boolean) =>
    invoke<string>("agent_compact", { job, summary, turns, korean }),
  /** Requests that suit what is in the folder, made without the model. */
  agentSuggest: (root: PathKey, korean: boolean) => invoke<string[]>("agent_suggest", { root, korean }),
  /** The changes of job `job` that wait for a decision. */
  agentPending: (job: number) => invoke<Draft | null>("agent_pending", { job }),
  /** Runs only the steps at these positions, or none of them for `null`, which ends the request. */
  agentDecide: (job: number, picked: number[] | null) => invoke<void>("agent_decide", { job, picked }),
  aiModels: (endpoint: string, headers: string) => invoke<string[]>("ai_models", { endpoint, headers }),
  /** The latest release on GitHub, if it is newer than this app. */
  updateCheck: () => invoke<Update | null>("update_check"),
  /** Downloads it as job `job` (from `agentStart`), starts the installer and closes the app. */
  updateInstall: (job: number, update: Update) => invoke<void>("update_install", { job, update }),
  /** The release page in the browser, or the latest release's without one. */
  updatePage: (page: string | null) => invoke<void>("update_page", { page }),
  updateDiagnose: () => invoke<string>("update_diagnose"),
  tagsList: () => invoke<TagCount[]>("tags_list"),
  tagsOf: (paths: PathKey[]) => invoke<string[][]>("tags_of", { paths }),
  /** Adding a tag that does not exist yet creates it. */
  tagsAssign: (paths: PathKey[], name: string, on: boolean) => invoke<void>("tags_assign", { paths, name, on }),
  /** Creates a tag or changes its color. Without a color, a new one gets an unused one. */
  tagDefine: (name: string, color: TagColor | null) => invoke<Tag>("tag_define", { name, color }),
  /** Into another tag of that name, if there is one. */
  tagRename: (from: string, to: string) => invoke<Tag>("tag_rename", { from, to }),
  tagDelete: (name: string) => invoke<void>("tag_delete", { name }),
  memoOf: (path: PathKey) => invoke<string | null>("memo_of", { path }),
  /** Blank text takes the memo away. */
  memoSet: (path: PathKey, text: string) => invoke<void>("memo_set", { path, text }),
  /** The log is newest first. */
  rulesList: () => invoke<{ rules: Rule[]; log: RuleRun[] }>("rules_list"),
  /** Adds a rule, or changes the one with its id. */
  rulesSave: (rule: Rule) => invoke<Rule>("rules_save", { rule }),
  rulesDelete: (id: number) => invoke<void>("rules_delete", { id }),
  /** What the rule would do now, without doing it. */
  rulesPreview: (rule: Rule) => invoke<RulePlan>("rules_preview", { rule }),
  rulesRun: (id: number) => invoke<RuleRun | null>("rules_run", { id }),
  /** Puts back what one run did. */
  rulesUndo: (id: number) => invoke<Report>("rules_undo", { id }),
  /** The last calls of external agents, newest first. */
  mcpActivity: () => invoke<McpActivity[]>("mcp_activity"),
  /** The program that agents start with `--mcp`. */
  mcpExe: () => invoke<PathKey>("mcp_exe"),
};
