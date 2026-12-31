import { selectedRows } from "./selectedRows";
import { batch, computed, effect, signal } from "@preact/signals";
import { emit, listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { api } from "./api";
import type {
  AgentEvent, AgentReply, AppError, ArcData, ChartData, Chosen, Clip, ComparedFile, CompareOptions, CompareSummary, CompareView, Draft, Drive, Favorite, GitView, Group, GroupBy, History, Located, MenuCommand, MenuTarget, Mode, NewType, OnConflict, PastePlan, PathKey, Place, PlanStep, Preview, Report, Row,
  Rule, SearchSummary, Settings, SortBy, Status, Summary, SyncPlan, TextEncoding, TrashPlan, Turn, Update,
} from "./api";
import { withIds } from "./batchRename";
import { addGroup, favoritePaths, mapFolders, moveGroup, placeFolders, removeFolders, renameGroup, ungroup } from "./favorites";
import type { Spot } from "./favorites";
import type { Source } from "./batchRename";
import { splitName } from "./format";
import { CHANGED_QUERY } from "./git";
import { errorText, loadLanguage, locale, t } from "./i18n";
import { forgetAllViews, forgetView, ownView, rememberView, viewFor } from "./folderViews";
import type { FolderView } from "./folderViews";
import { iconSizeIn, layout, setLayout } from "./layout";
import { mcpChangeText } from "./mcp";
import { sameNetworkPath, smbLocation, typedServer, type ServerShare } from "./network";
import type { McpChange } from "./mcp";
import type { Layout, View } from "./layout";
import { saveItem, savedItems, updateItem } from "./savedItems";
import { splashStep } from "./splash";
import { describeStep } from "./ui/proposal";
import { dateGroupStarts } from "./ui/groups";
import { MAC, WINDOWS } from "./os";

/** The "This PC" page. It holds no files, so no file command accepts it. */
export const THIS_PC: PathKey = "";
const thisPc: Place = { path: THIS_PC, display: "", name: "", parent: null, known: null, crumbs: [] };

/** What a tab shows: a folder, or a search in it. */
export type Stop = { path: PathKey; query: string };

/** A request that waits for the assistant, and the folder it is about. */
export type Queued = { text: string; root: PathKey };

export type Tab = Stop & {
  id: number;
  place: Place | null;
  back: Stop[];
  forward: Stop[];
  /** Runs while there is a query, and holds its results. */
  search: SearchSummary | null;
  listing: number | null;
  /** A server lists share addresses, which are not file-operation targets. */
  shares?: ServerShare[];
  total: number;
  error: AppError | null;
  loading: boolean;
  sort: SortBy;
  desc: boolean;
  view: View;
  /** Of the icons, when Ctrl with the wheel has made them other than the view's own. */
  iconSize: number | null;
  /** Explorer's "Group by", and the groups of the list as it is now. */
  group: GroupBy | null;
  groups: Group[];
  selected: ReadonlySet<number>;
  anchor: number;
  cursor: number;
  /** The list changed on its own, so it must not scroll to the cursor. */
  still: boolean;
  /**
   * Row that contains the analyzed item, when that item is deeper. It is only
   * highlighted: it must never become the target of a file operation.
   */
  contains: number | null;
  analysis: boolean;
  /** The order from before the analysis, which sorts by size. */
  order: { sort: SortBy; desc: boolean } | null;
  scan: Summary | null;
  /** Root requested while the scan is being opened. */
  scanStarting: PathKey | null;
  /** Current folder within the scan, if the scan covers it. */
  focus: Located | null;
  /** The folder changed and where it is in the scan is not known yet. */
  locating: boolean;
  /** Item selected across list, tree and chart. */
  node: Located | null;
  chat: Message[];
  /** The earlier part of the chat in a folder, summed up by the model. */
  summary: ChatSummary | null;
  /** The assistant is summing up the earlier chat before it answers. */
  compacting: boolean;
  /** What is being typed to the assistant. */
  prompt: string;
  /** The assistant at work, if it is. */
  agent: Agent | null;
  /** Requests sent while it works, which go to it one by one once it is done. */
  queued: Queued[];
  /** Dropped on the chat, as the only items to work on. */
  attached: Place[];
  /** The assistant may only work on the selected items, if there are any. */
  onlySelected: boolean;
  /** What Git says about the folder, once asked, if it is in a working tree. */
  git: GitView | null;
};

/** The assistant's running job, and what it has done and said so far. */
export type Agent = {
  job: number | null;
  /** What it is looking at. */
  current: string;
  trail: AgentEvent[];
  /** What the model is saying right now. */
  writing: string;
  plan: PlanStep[];
  /** Changes that wait for the user to decide. */
  pending: Draft | null;
  /** Positions of those steps that the user does not want. */
  off: number[];
  /** How many changes were decided on when the last decision was sent, so that it is not asked for again. */
  decided: number | null;
};

const idle: Agent = { job: null, current: "", trail: [], writing: "", plan: [], pending: null, off: [], decided: null };

export type Message = {
  id: number;
  /** Where it was asked. */
  root: PathKey;
  user: string;
  /** While both are missing, the assistant is still at it. */
  reply: AgentReply | null;
  error: AppError | null;
};

export type ChatSummary = {
  /** The folder whose exchanges it sums up. */
  root: PathKey;
  text: string;
  /** The last message it covers. */
  upTo: number;
};

export type Dialog =
  | { type: "trash"; token: number; plan: TrashPlan; permanent: boolean }
  /** `cut` holds the files to take off the clipboard afterwards. */
  | { type: "paste"; token: number; plan: PastePlan; cut: PathKey[] | null }
  | { type: "undo"; preview: Preview; redo: boolean }
  | { type: "report"; report: Report }
  | { type: "issues"; scan: number; node: number; total: number }
  | { type: "clearRecent" }
  | { type: "networkLocation" }
  | { type: "batchRename"; tab: number; items: Source[] }
  | { type: "compareFolders"; left: string; right: string }
  | { type: "mergeFiles"; left: string; base: string; right: string }
  | { type: "sync"; token: number; plan: SyncPlan };

export const tabs = signal<Tab[]>([]);
export const activeId = signal(0);

/** File comparisons are window-local. They never replace a split pane or enter
 * the folder history, workspace or cross-window folder handoff. */
export type ComparisonTab = {
  id: number;
  /** The two items compared: for folders, their roots. */
  files: [ComparedFile, ComparedFile];
  /** The folder comparison it shows, instead of two files. */
  folders?: { id: number; roots: readonly [PathKey, PathKey] };
  /**
   * A merge of the two files, each a version of `base`: the result is saved in place of `into`, or as a new file at
   * `output`, which once made is saved again by `written`, its revision.
   */
  merge?: { base: ComparedFile; into: "left" | "base" | "right" | "new"; output?: PathKey; written?: string };
  dirty: boolean;
  saving: boolean;
  discard: false | "tab" | "window";
};
export const comparisons = signal<ComparisonTab[]>([]);
export const comparisonId = signal<number | null>(null);
export const selectedTabId = computed(() => comparisonId.value ?? activeId.value);
export const tabIds = () => [...tabs.peek(), ...comparisons.peek()].map(x => x.id);
let nextComparison = -1;

export function selectTab(id: number) {
  batch(() => {
    comparisonId.value = id < 0 ? id : null;
    if (id >= 0) activeId.value = id;
  });
}

export function openComparison(files: ComparisonTab["files"], folders?: ComparisonTab["folders"], merge?: ComparisonTab["merge"]) {
  const id = nextComparison--;
  batch(() => {
    comparisons.value = [...comparisons.peek(), { id, files, folders, merge, dirty: false, saving: false, discard: false }];
    selectTab(id);
  });
}

export function patchComparison(id: number, patch: Partial<Omit<ComparisonTab, "id">>) {
  const list = comparisons.peek();
  const tab = list.find(x => x.id === id);
  if (!tab || Object.entries(patch).every(([k, v]) => tab[k as keyof ComparisonTab] === v)) return;
  comparisons.value = list.map(x => x === tab ? { ...x, ...patch } : x);
}

export function closeComparison(id: number, discard = false) {
  const list = comparisons.peek();
  const index = list.findIndex(x => x.id === id);
  const tab = list[index];
  if (!tab || tab.saving) return;
  batch(() => {
    if (tab.dirty && !discard) {
      selectTab(id);
      patchComparison(id, { discard: "tab" });
      return;
    }
    comparisons.value = list.filter(x => x.id !== id);
    if (comparisonId.peek() === id) comparisonId.value = list[index + 1]?.id ?? list[index - 1]?.id ?? null;
  });
  if (discard && tab.discard === "window") void getCurrentWindow().close().catch(fail);
}

/** The tabs side by side in a split view, left first. One of them is active. See `split.ts`. */
export const panes = signal<readonly [number, number] | null>(null);
/** The folders of the split view compared item by item. See `folderCompare.ts`. */
export type Comparing = {
  /** The comparison in the core, once there is one. */
  id: number | null;
  /** The folders it compared, left first. */
  roots: readonly [PathKey, PathKey] | null;
  summary: CompareSummary | null;
  /** Counts on as the contents are read and states change. */
  revision?: number;
  options: CompareOptions;
  differencesOnly: boolean;
  /** A sync in one direction also sends what is only on the target side to the Recycle Bin. */
  mirror: boolean;
  /** The job comparing, while it runs. */
  job: number | null;
  error: AppError | null;
  /** Compared apart from the split view, as archives are: it shows only in its tab. */
  detached?: boolean;
  /** How long the last comparison took, in milliseconds. */
  took?: number;
  /** The archive each side is in, which a sync never changes. */
  archives?: readonly [PathKey | null, PathKey | null];
};
export const comparing = signal<Comparing | null>(null);
/** What the comparison says about the folder each pane shows, by tab. */
export const compareViews = signal<ReadonlyMap<number, CompareView>>(new Map());
export const settings = signal<Settings | null>(null);
export const drives = signal<Drive[]>([]);
export const favorites = signal<Place[]>([]);
/** Files on the Windows clipboard, as of the last look. */
export const clipboard = signal<Clip | null>(null);
/**
 * The row whose name is being edited. `text` is what the editor starts with,
 * and `hidden` is the extension it leaves out.
 */
export const renaming = signal<{ tab: number; row: Row; text: string; hidden: string } | null>(null);
/** The parts of the navigation pane. The same folder can be in both. */
export type Section = "favorites" | "network" | "tree";
/** The same as `renaming`, for the navigation pane. */
export const renamingPlace = signal<{ place: Place; section: Section; text: string } | null>(null);
/** The mouse is dragging something, so the list must not change beneath it. */
export const held = signal(false);
export const dialog = signal<Dialog | null>(null);
export const toast = signal<string | null>(null);
export const busy = signal(false);
export type Job = {
  id: number;
  kind: Mode | "trash" | "delete" | "undo" | "redo" | "organize" | "extract" | "keepOnDevice" | "freeUpSpace" | "compare" | "sync";
  status: Status;
  /** Bytes per second lately. */
  speed: number | null;
  stopping: boolean;
};
/** The running file operation, once it has taken a moment. */
export const job = signal<Job | null>(null);
/** What Ctrl+Z and Ctrl+Y would do. */
export const history = signal<History>({ undo: null, redo: null });
/**
 * Address being edited. Kept here, not in the address bar, so a shortcut
 * pressed before a new tab is drawn still works.
 */
export const address = signal<{ tab: number; text: string } | null>(null);
/** Rises when folders in the navigation pane may have changed. */
export const foldersChanged = signal(0);
/** Rises when live scan data should be fetched again. */
export const tick = signal(0);
/** Use `chartMatches` first: it may belong to another tab or folder. */
export const chart = signal<ChartData | null>(null);
/** A row to bring to the top of the list, once. */
export const topRow = signal<{ tab: number; row: number } | null>(null);
/** Rises when the navigation pane should open up to the current folder. */
export const reveal = signal(0);
/** Types of documents that "New" can make, besides folders and shortcuts. */
export const newTypes = signal<NewType[]>([]);

let home: PathKey = "";
let nextTab = 1;
let koreanSystem: boolean | null = null;
/** Latest request per tab and purpose; older replies are dropped. */
const latest = new Map<string, number>();

function begin(tab: number, purpose: string): () => boolean {
  const key = `${tab}:${purpose}`;
  const mine = (latest.get(key) ?? 0) + 1;
  latest.set(key, mine);
  return () => latest.get(key) === mine && tabs.peek().some((x) => x.id === tab);
}

export const getTab = (id: number) => tabs.peek().find((x) => x.id === id);
export const active = () => tabs.value.find((x) => x.id === activeId.value);

export function patch(id: number, change: Partial<Tab>) {
  tabs.value = tabs.peek().map((x) => (x.id === id ? { ...x, ...change } : x));
}

/** Only a folder has room for new items, and sizes to analyze. */
/** Lists what was opened lately, on This PC, opened last first. */
export const RECENT = "recent:";
export const isRecent = (query: string) => query.trim().toLowerCase() === RECENT;
/** An internal tab location that is never sent to the file search engine. */
const APP_FAVORITES = "\0apps";
export const onAppFavorites = ({ path, query }: Stop) => path === THIS_PC && query === APP_FAVORITES;
const SERVER = "\0server:";
/** The server whose shares are shown, as Explorer shows `\\server`. */
export const serverOf = ({ path, query }: Stop) => (path === THIS_PC && query.startsWith(SERVER) ? query.slice(SERVER.length) : null);
/** How the address bar writes a server on this system. */
export const serverAddress = (host: string) => (WINDOWS ? `\\\\${host}` : `smb://${host}`);
/** Whether a search has a `recent:` term, and so has an order of its own. */
export const hasRecentTerm = (query: string) => /(^|[\s|<!])recent:/i.test(query);
/** Whether a search looks for files by meaning, which come closest first. */
export const hasAboutTerm = (query: string) => /(^|[\s|<!])about:/i.test(query);
export const hasOwnOrder = (query: string) => hasRecentTerm(query) || hasAboutTerm(query);
export const inFolder = ({ path, query }: Stop) => path !== THIS_PC && !query;
export const onDrives = ({ path, query }: Stop) => path === THIS_PC && !query;
export const analyzing = (tab: Tab) => tab.analysis && inFolder(tab);

function openFolder(id: number): PathKey | undefined {
  const tab = getTab(id);
  return tab && inFolder(tab) ? tab.path : undefined;
}

export function driveName(d: Drive) {
  const label = d.label || t("localDisk");
  return settings.value?.driveLetters === false ? label : `${label} (${d.path.replace(/\\$/, "")})`;
}

export const shownDrives = () => drives.value.filter((d) => !d.empty || settings.value?.hideEmptyDrives === false);

export function tabTitle(tab: Tab): string {
  const { place, query } = tab;
  if (onAppFavorites(tab)) return t("appFavorites");
  const server = serverOf(tab);
  if (server !== null) return serverAddress(server);
  if (!place) return "…";
  if (isRecent(query)) return t("recentItems");
  if (query) return t("resultsIn", query, placeName(place));
  return settings.value?.fullPathTitle && place.display ? place.display : placeName(place);
}

/** Name as Explorer shows it: known folders are translated, drives have labels. */
export function placeName({ path, name, known }: Pick<Place, "path" | "name" | "known">): string {
  if (path === THIS_PC) return t("thisPc");
  if (known && known !== "profile") return t(known);
  const drive = drives.value.find((d) => d.path === path);
  return drive ? driveName(drive) : name;
}

export function asError(e: unknown): AppError {
  if (e && typeof e === "object" && "code" in e) return e as AppError;
  return { code: "io", detail: String(e) };
}

let toastTimer = 0;
export function notify(text: string) {
  toast.value = text;
  clearTimeout(toastTimer);
  toastTimer = window.setTimeout(() => (toast.value = null), 6000);
}

export function fail(e: unknown) {
  const { code, detail } = asError(e);
  notify(detail ? `${errorText(code)} ${detail}` : errorText(code));
}

/**
 * How long anything else waits for folders to be listed. A server that is gone
 * can take a minute to say so, and its tab shows that it is loading meanwhile.
 */
const PATIENCE = 2000;
const briefly = (work: Promise<unknown>) => Promise.race([work, new Promise((r) => setTimeout(r, PATIENCE))]);

// ---- Startup and settings

/** The page says it at once, and the text follows once its language is loaded, unless another was chosen meanwhile. */
async function applyLanguage(s: Settings) {
  const system = koreanSystem ?? navigator.language.toLowerCase().startsWith("ko");
  const language = s.language === "system" ? (system ? "ko" : "en") : s.language;
  document.documentElement.lang = language;
  await loadLanguage(language);
  if (document.documentElement.lang === language) locale.value = language;
}

/** Whether the app's own splash hides this window until `windowReady`. */
export async function start() {
  const boot = await api.boot();
  koreanSystem = boot.koreanSystem;
  home = boot.home;
  const language = applyLanguage(boot.settings);
  if (boot.accent) {
    document.documentElement.style.setProperty("--accent-light", boot.accent.light);
    document.documentElement.style.setProperty("--accent-dark", boot.accent.dark);
  }
  batch(() => {
    portable.value = boot.portable;
    storeEdition.value = boot.store;
    flatpakEdition.value = boot.flatpak;
    settings.value = boot.settings;
    drives.value = boot.drives;
  });
  splashStep("places");
  refreshNewTypes(true);
  // Templates are added in another app, so the list is read again on coming back.
  if (!WINDOWS) window.addEventListener("focus", () => refreshNewTypes());
  const [places] = await Promise.all([api.places(favoritePaths(boot.settings.favorites ?? [])), followOtherWindows(), language]);
  favorites.value = places;
  splashStep("tabs");
  const handoff = boot.handoff as Handoff | { parked: Parked } | null;
  const parked = handoff && "parked" in handoff ? handoff.parked.workspace : undefined;
  const resumed = parked ?? (boot.first && boot.settings.start === "restore" ? lastWorkspace() : null);
  // It places the tabs at once, and then lists their folders.
  await briefly(openFirstTabs(handoff, boot.settings.start, boot.first, resumed));
  keepSession();
  keepWorkspace(resumed, boot.first);
  keepOnePanel();
  await watchFolders();
  void readClipboard();
  window.addEventListener("focus", () => void readClipboard());
  void poll();
  appVersion.value = boot.version;
  if (!import.meta.env.DEV && !boot.portable && !boot.store && thisWindow() === "main") {
    window.setTimeout(() => void (settings.peek()?.autoUpdate && checkUpdate(true)), 8000);
  }
  return boot.splash;
}

export async function saveSettings(next: Settings) {
  await api.saveSettings(next);
  await useSettings(next);
}

async function useSettings(next: Settings) {
  const before = settings.peek();
  if (JSON.stringify(before) === JSON.stringify(next)) return;
  settings.value = next;
  await applyLanguage(next);
  favorites.value = await api.places(favoritePaths(next.favorites ?? []));
  if (before && before.gitStatus !== next.gitStatus) for (const x of tabs.peek()) void refreshGit(x.id);
  if (before?.showHidden === next.showHidden && before.showSystem === next.showSystem) return;
  foldersChanged.value++;
  await briefly(Promise.all(tabs.peek().map((x) => reload(x.id, undefined, true))));
}

type Renamed = { window: string; from: PathKey; to: PathKey };
const thisWindow = () => getCurrentWindow().label;

/** All windows share their settings, and see each other's changes to files. */
async function followOtherWindows() {
  await Promise.all([
    listen<Settings>("settings", ({ payload }) => void useSettings(payload).catch(fail)),
    listen<Renamed>("renamed", ({ payload: { window, from, to } }) => {
      if (window !== thisWindow()) void followRename(from, to).catch(fail);
    }),
    // The folders follow by themselves, but what can be undone does not.
    listen("rules-done", () => void afterOperation()),
    listen("confirm-close", confirmWindowClose),
    listen("park", () => void park().catch(() => {})),
    listen<McpChange>("mcp-changed", ({ payload }) => {
      notify(mcpChangeText(payload));
      void afterOperation();
    }),
    listen<string>("operated", ({ payload }) => {
      if (payload === thisWindow()) return;
      for (const { id, query } of tabs.peek()) if (query) outdated.add(id);
      void afterOperation();
    }),
  ]);
}

/** A favorite group whose name is being edited, by its place among the favorites. */
export const renamingGroup = signal<number | null>(null);

async function changeFavorites(change: (list: Favorite[]) => Favorite[]) {
  const s = settings.peek();
  if (!s) return;
  const list = s.favorites ?? [];
  const next = change(list);
  if (JSON.stringify(next) !== JSON.stringify(list)) await saveSettings({ ...s, favorites: next }).catch(fail);
}

export async function toggleFavorite(path: PathKey) {
  if (path === THIS_PC) return;
  await changeFavorites((list) =>
    favoritePaths(list).includes(path) ? removeFolders(list, [path]) : [...list, path],
  );
}

/** Moves favorites, or puts folders among them, taking them from where they were. */
export async function placeFavorites(paths: PathKey[], spot: Spot) {
  const known = new Set(favoritePaths(settings.peek()?.favorites ?? []));
  const fresh = paths.filter((p) => !known.has(p));
  const folders = fresh.length ? await api.pathsAreFolders(fresh) : [];
  const adding = paths.filter((p) => p !== THIS_PC && (known.has(p) || folders[fresh.indexOf(p)]));
  if (!adding.length) return void notify(t("favoriteFoldersOnly"));
  await changeFavorites((list) => placeFolders(list, adding, spot));
}

export const moveFavoriteGroup = (from: number, to: number) => changeFavorites((list) => moveGroup(list, from, to));

/** Makes a group of these favorites, and starts naming it. */
export async function newFavoriteGroup(paths: PathKey[]) {
  let at = -1;
  await changeFavorites((list) => {
    const made = addGroup(list, t("newGroup"), paths);
    at = made.at;
    return made.list;
  });
  if (at >= 0) renamingGroup.value = at;
}

export async function endRenameGroup(name: string | null) {
  const at = renamingGroup.peek();
  renamingGroup.value = null;
  const trimmed = name?.trim();
  if (at !== null && trimmed) await changeFavorites((list) => renameGroup(list, at, trimmed));
}

export const ungroupFavorites = (at: number) => changeFavorites((list) => ungroup(list, at));

// ---- Tabs and navigation

/** What a tab keeps when it moves to another window, or comes back. */
type Handoff = Partial<
  Pick<Tab, "back" | "forward" | "sort" | "desc" | "view" | "iconSize" | "group" | "analysis" | "order" | "scan" | "chat" | "summary" | "prompt" | "attached">
> & Stop & { selected?: PathKey[] };

/** Opens a tab at `index`, or after the last one. */
async function addTab({ selected, ...kept }: Handoff, index = tabs.peek().length) {
  const id = nextTab++;
  const { view, size, sort, desc, group = null } = (!kept.query && viewFor(kept.path)) || defaultView();
  const tab: Tab = {
    id, place: null, back: [], forward: [], search: null, listing: null, total: 0, error: null, loading: true,
    sort, desc, view, iconSize: iconSizeIn(view, size), group, groups: [], selected: new Set(), anchor: 0, cursor: 0, still: false, contains: null,
    analysis: false,
    order: null, scan: null, scanStarting: null, focus: null, locating: false, node: null,
    chat: [], summary: null, compacting: false, prompt: "", agent: null, queued: [], attached: [], onlySelected: true, git: null,
    ...kept,
  };
  batch(() => {
    tabs.value = tabs.peek().toSpliced(index, 0, tab);
    selectTab(id);
  });
  await load(id, tab, selected);
  return id;
}

export async function newTab(path = active()?.path ?? home) {
  await addTab({ path, query: "" });
}

/**
 * Opens a workspace's tabs in place of the open ones, which can be reopened as closed tabs,
 * or after them if `keep` is set. `opened` runs once no unsaved edit holds the switch back.
 */
export async function openWorkspace(stops: readonly Stop[], focused: number, keep = false, opened?: () => void) {
  const old = keep ? [] : tabs.peek();
  if (old.some((tab) => holding(tab.id, () => void openWorkspace(stops, focused, keep, opened).catch(fail)))) return;
  opened?.();
  const first = tabs.peek().length;
  // Each tab is placed at once, so they keep their order while they load.
  const loading = Promise.all(stops.map((stop) => addTab(stop)));
  activeId.value = tabs.peek()[first + focused]?.id ?? activeId.peek();
  for (const tab of old) closeTab(tab.id);
  await loading;
}

async function pack(id: number): Promise<Handoff | null> {
  const selected = await selectedPaths(id).catch(() => []);
  const tab = getTab(id);
  if (!tab) return null;
  const { path, query, back, forward, sort, desc, view, iconSize, group, analysis, order, scan, summary, prompt, attached } = tab;
  // What is still running only reports back to this window.
  const chat = tab.chat.map((m): Message => (m.reply || m.error ? m : { ...m, error: { code: "cancelled", detail: "" } }));
  return {
    path, query, back, forward, sort, desc, view, iconSize, group, analysis, order, scan, chat, summary, prompt,
    attached, selected,
  };
}

/** Another tab cannot share the analysis, which ends with its own tab. */
function withoutAnalysis({ path, query, back, forward, sort, desc, view, iconSize, group, order }: Tab): Handoff {
  return { path, query, back, forward, sort, desc, view, iconSize, group, ...order };
}

type Closed = { tab: Handoff; index: number; title: string; place: Place | null };
const closed: Closed[] = [];
const MAX_CLOSED = 25;

/**
 * Set by the text editor. True if the tab holds unsaved text, which it then asks about,
 * going on with `then` if the changes are discarded.
 */
let holding: (id: number, then?: () => void) => boolean = () => false;
export const holdTabs = (hold: typeof holding) => void (holding = hold);

/** A tray close reloads the page in Rust. Guard it in the same place as a
 * regular close, with one decision for all editors, including hidden ones. */
export const previewDirty = signal(false);
const unsaved = computed(() => previewDirty.value || comparisons.value.some(x => x.dirty || x.saving));

export function guardWindow() {
  const unload = (event: BeforeUnloadEvent) => {
    if (!unsaved.peek()) return;
    event.preventDefault();
    event.returnValue = "";
  };
  window.addEventListener("beforeunload", unload);
  const stop = effect(() => { void api.windowEditing(unsaved.value).catch(fail); });
  return () => {
    window.removeEventListener("beforeunload", unload);
    stop();
  };
}

export function confirmWindowClose() {
  const tab = comparisons.peek().find(x => x.dirty || x.saving);
  if (tab) {
    selectTab(tab.id);
    if (!tab.saving) patchComparison(tab.id, { discard: "window" });
    return;
  }
  const close = () => void getCurrentWindow().close().catch(fail);
  if (!tabs.peek().some(x => holding(x.id, close))) close();
}

/** Takes a tab out of this window, which closes along with the last one. */
function removeTab(id: number) {
  const list = tabs.peek();
  const index = list.findIndex((x) => x.id === id);
  const tab = list[index];
  if (!tab) return;
  if (tab.listing !== null) void api.listClose(tab.listing).catch(() => {});
  if (tab.search) void api.searchRelease(tab.search.search).catch(() => {});
  if (typeof tab.agent?.job === "number") void api.jobCancel(tab.agent.job).catch(() => {});
  outdated.delete(id);
  nextRefresh.delete(id);
  for (const key of latest.keys()) if (key.startsWith(`${id}:`)) latest.delete(key);
  if (list.length === 1) return void getCurrentWindow().close().catch(fail);
  batch(() => {
    tabs.value = list.filter((x) => x.id !== id);
    if (activeId.peek() === id) {
      const rest = tabs.peek();
      activeId.value = rest[Math.min(index, rest.length - 1)].id;
    }
  });
}

export function closeTab(id: number) {
  if (id < 0) return closeComparison(id);
  if (holding(id, () => closeTab(id))) return;
  if (tabs.peek().length === 1 && comparisons.peek().length && getTab(id)) {
    // Keep a folder available behind the comparisons.
    const selected = comparisonId.peek() ?? comparisons.peek()[0].id;
    batch(() => {
      void newTab(home);
      selectTab(selected);
    });
  }
  const index = tabs.peek().findIndex((x) => x.id === id);
  const tab = tabs.peek()[index];
  if (!tab) return;
  closed.push({ tab: withoutAnalysis(tab), index, title: tabTitle(tab), place: tab.query ? null : tab.place });
  if (closed.length > MAX_CLOSED) closed.shift();
  if (tab.scan) void api.scanRelease(tab.scan.scan).catch(() => {});
  removeTab(id);
}

/** Only those on one side, if it is given. */
export function closeOtherTabs(id: number, side?: "left" | "right") {
  const list = tabs.peek();
  const at = list.findIndex((x) => x.id === id);
  if (at < 0) return;
  const others = list.filter((_, i) => (side === "left" ? i < at : side === "right" ? i > at : i !== at));
  if (others.some((other) => holding(other.id, () => closeOtherTabs(id, side)))) return;
  selectTab(id);
  for (const other of others) closeTab(other.id);
  if (side !== "left") for (const other of comparisons.peek()) closeComparison(other.id);
}

export const canReopenTab = () => closed.length > 0;

/** The last closed first. */
export const closedTabs = (): readonly Closed[] => closed.toReversed();

export async function reopenTab(which = closed.at(-1)) {
  const at = which ? closed.indexOf(which) : -1;
  if (at < 0) return;
  closed.splice(at, 1);
  await addTab(which!.tab, Math.min(which!.index, tabs.peek().length));
}

export async function duplicateTab(id: number) {
  const tab = getTab(id);
  if (tab) await addTab(withoutAnalysis(tab), tabs.peek().indexOf(tab) + 1);
}

/** `index` counts the other tabs only. */
export function moveTab(id: number, index: number) {
  const tab = getTab(id);
  if (!tab || tabs.peek().indexOf(tab) === index) return;
  tabs.value = tabs.peek().filter((x) => x.id !== id).toSpliced(index, 0, tab);
}

export function newWindow(path = active()?.path ?? home) {
  const handoff: Handoff = { path, query: "" };
  return api.windowOpen(handoff, null, null).catch(fail);
}

export async function tabToNewWindow(id: number) {
  if (tabs.peek().length === 1 || holding(id, () => void tabToNewWindow(id))) return;
  const handoff = await pack(id);
  if (!handoff || tabs.peek().length === 1) return;
  try {
    await api.windowOpen(handoff, handoff.scan?.scan ?? null, null);
    removeTab(id);
  } catch (e) {
    fail(e);
  }
}

/** Ends a drag of this tab. Returns a position if it stays in this window. */
export async function dropTab(id: number, drag: number, step: number, x: number, y: number): Promise<number | null> {
  try {
    const handoff = holding(id) ? null : await pack(id);
    if (!handoff) {
      await api.tabCancel(drag, step);
      return null;
    }
    const alone = tabs.peek().length === 1;
    const outcome = await api.tabDrop(drag, step, physical(x, y), handoff, handoff.scan?.scan ?? null, alone);
    if (typeof outcome === "object") return outcome.own;
    if (outcome !== "kept") removeTab(id);
  } catch (e) {
    fail(e);
  }
  return null;
}

/** Parts of the page that would lose work along with it, such as an edit. */
const keepers = new Set<() => boolean>();

/** Keeps the page while `busy` says so. Returns what ends that. */
export function keepPageWhile(busy: () => boolean) {
  keepers.add(busy);
  return () => void keepers.delete(busy);
}

/**
 * The window has stayed minimized a while, so the page hands its tabs over
 * and is let go, unless something is under way that it would lose.
 */
async function park() {
  const list = tabs.peek();
  const working = busy.peek() || job.peek() || dialog.peek() || renaming.peek() || renamingPlace.peek() || held.peek()
    || comparisons.peek().length || panes.peek() || comparing.peek() || [...keepers].some((busy) => busy())
    || list.some((x) => x.agent || x.compacting || x.queued.length);
  if (working) return;
  const packed = await Promise.all(list.map((x) => pack(x.id)));
  if (packed.some((x) => !x)) return;
  await api.windowPark({
    tabs: packed, active: list.findIndex((x) => x.id === activeId.peek()), workspace: currentWorkspace.peek() ?? undefined,
  });
}

/** Takes over a tab from another window. */
export const receiveTab = (handoff: unknown, index: number) => addTab(handoff as Handoff, index);

const SESSION = "session";

/** What a page left when its minimized window let it go. */
type Parked = { tabs: Handoff[]; active: number; summon?: boolean; workspace?: string };

/** The window was brought back to search in, so its page was made for that. */
export let summonedAtStart = false;

async function openFirstTabs(
  handoff: Handoff | { parked: Parked } | null, start: Settings["start"], first: boolean, resumed: string | null,
) {
  if (handoff && "parked" in handoff) {
    const { tabs: kept, active, summon } = handoff.parked;
    summonedAtStart = summon ?? false;
    // Each tab is placed at once, so they keep their order while they load.
    const loading = Promise.all(kept.map((tab) => addTab(tab)));
    activeId.value = tabs.peek()[active]?.id ?? activeId.peek();
    return void (await loading);
  }
  if (handoff) return addTab(handoff);
  if (start === "computer") return newTab(THIS_PC);
  const kept = !handoff && workspaceOf(resumed);
  if (kept) {
    const loading = Promise.all(kept.tabs.map((stop) => addTab(stop)));
    activeId.value = (tabs.peek()[kept.active] ?? tabs.peek()[0]).id;
    return void (await loading);
  }
  if (start === "restore" && first) {
    try {
      const saved: { paths: PathKey[]; active: number } = JSON.parse(localStorage.getItem(SESSION) ?? "{}");
      if (saved.paths.length) {
        const loading = Promise.all(saved.paths.map((path) => newTab(path)));
        activeId.value = (tabs.peek()[saved.active] ?? tabs.peek()[0]).id;
        return void (await loading);
      }
    } catch {
      // Nothing usable was saved.
    }
    if (tabs.peek().length) return;
  }
  await newTab(home);
}

/** Saves the tabs of the window used last, if they are to be restored. */
function keepSession() {
  const open = computed(() => {
    if (settings.value?.start !== "restore") return null;
    return JSON.stringify({
      paths: tabs.value.map((x) => x.path), active: tabs.value.findIndex((x) => x.id === activeId.value),
    });
  });
  const save = () => {
    const now = open.value;
    try {
      if (now === null) localStorage.removeItem(SESSION);
      else if (document.hasFocus()) localStorage.setItem(SESSION, now);
    } catch {
      // The tabs are just not restored.
    }
  };
  effect(save);
  window.addEventListener("focus", save);
}

// ---- Workspaces

type Workspace = Extract<typeof savedItems.value[number], { kind: "workspace" }>;

/** The workspace this window works in: its tabs are kept there as they change. */
export const currentWorkspace = signal<string | null>(null);

const LAST_WORKSPACE = "folderai.workspace";

const workspaceOf = (key: string | null) =>
  savedItems.peek().find((item): item is Workspace => item.kind === "workspace" && item.key === key);

function lastWorkspace() {
  try {
    const key = localStorage.getItem(LAST_WORKSPACE);
    return workspaceOf(key) ? key : null;
  } catch {
    return null;
  }
}

/** The open tabs, as a workspace keeps them. */
export const openStops = () => ({
  tabs: tabs.peek().map(({ path, query }) => ({ path, query })),
  active: Math.max(0, tabs.peek().findIndex(({ id }) => id === activeId.peek())),
});

/** Where a new workspace starts. */
export const homeStop = (): Stop => ({ path: home, query: "" });

/** A name like "Workspace 2" that no workspace has yet. */
export function newWorkspaceName() {
  const names = new Set(savedItems.peek().filter((item) => item.kind === "workspace").map((item) => item.name));
  let n = 1;
  while (names.has(t("workspaceName", n))) n++;
  return t("workspaceName", n);
}

/** The first window starts in a workspace, made of its tabs if there is none yet. */
function keepWorkspace(resumed: string | null, first: boolean) {
  const none = !savedItems.peek().some((item) => item.kind === "workspace");
  currentWorkspace.value = resumed ?? (first && none ? saveItem({ kind: "workspace", name: newWorkspaceName(), ...openStops() }) : null);
  effect(() => {
    const key = currentWorkspace.value;
    const now = { tabs: tabs.value.map(({ path, query }) => ({ path, query })), active: tabs.value.findIndex((x) => x.id === activeId.value) };
    const kept = workspaceOf(key);
    if (!kept || !now.tabs.length || now.active < 0) return;
    if (JSON.stringify({ tabs: kept.tabs, active: kept.active }) !== JSON.stringify(now)) updateItem(kept.key, now);
  });
  const remember = () => {
    const key = currentWorkspace.value;
    try {
      if (key && document.hasFocus()) localStorage.setItem(LAST_WORKSPACE, key);
    } catch {
      // The workspace is just not resumed.
    }
  };
  effect(remember);
  window.addEventListener("focus", remember);
}

export function cycleTab(step: number) {
  const list = tabIds();
  const index = list.indexOf(selectedTabId.peek());
  selectTab(list[(index + step + list.length) % list.length]);
}

/**
 * Shows a folder or a search. `select` picks items once listed; `keepNode`
 * keeps an analysis item. `still` refreshes in place, and gives way to anything
 * the user does. `again` repeats a search instead of using what it found.
 */
async function load(
  id: number, { path, query }: Stop, select: PathKey[] = [], keepNode = false,
  still: { cursor?: PathKey } | null = null, again = false,
) {
  const tab = getTab(id);
  if (!tab) return;
  const current = begin(id, "list");
  const moved = tab.path !== path || tab.query !== query;
  if (moved) {
    begin(id, "address");
    begin(id, "scan");
  }
  // Rows of the old folder must not be usable under the new address.
  if (moved && tab.listing !== null) void api.listClose(tab.listing);
  if (moved && tab.search) void api.searchRelease(tab.search.search);
  if (moved && address.peek()?.tab === id) address.value = null;
  if (moved && renaming.peek()?.tab === id) renaming.value = null;
  // Each folder is shown the way it was last, or as folders above it ask.
  const own = moved && !query && !tab.analysis ? (viewFor(path) ?? defaultView()) : null;
  // Only results can be sorted by their location, and only recent items and files found by meaning in their own order.
  const fits = (by: SortBy) => (by !== "location" || !!query) && (by !== "recent" || hasOwnOrder(query));
  const fresh = moved && (isRecent(query) || hasAboutTerm(query));
  const sort = own?.sort ?? (fresh ? "recent" : fits(tab.sort) ? tab.sort : "name");
  const desc = own?.desc ?? (fresh ? false : tab.desc);
  const group = own ? (own.group ?? null) : tab.group;
  patch(id, {
    path, query, sort, desc, group, ...(own ? shownAs(own) : {}), loading: true,
    ...(moved ? { listing: null, shares: undefined, total: 0, groups: [], error: null, selected: new Set<number>(), cursor: 0, anchor: 0, contains: null, focus: null, locating: true, place: null, search: null, scanStarting: null, git: null } : {}),
    ...(moved && !keepNode ? { node: null } : {}),
  });
  if (onAppFavorites({ path, query })) return patch(id, { place: thisPc, loading: false, locating: false });
  const server = serverOf({ path, query });
  if (server !== null) {
    patch(id, { place: thisPc, locating: false, sort: "name", desc: moved ? false : desc, group: null, error: null });
    try {
      const found = await listShares(server);
      if (!current()) return;
      if ("opened" in found) return void navigate(id, found.opened);
      const ordered = getTab(id)?.desc ? found.list.toReversed() : found.list;
      const selected = new Set<number>();
      ordered.forEach((s, i) => {
        if (select.some((p) => sameNetworkPath(p, s.address))) selected.add(i);
      });
      const cursor = selected.values().next().value ?? 0;
      patch(id, { shares: found.list, total: found.list.length, loading: false, still: false,
        cursor, anchor: cursor, selected });
    } catch (e) {
      if (current()) patch(id, { error: asError(e), shares: [], total: 0, selected: new Set(), loading: false });
    }
    return;
  }
  if (path === THIS_PC) {
    patch(id, { place: thisPc });
    drives.value = await api.drives().catch(() => drives.peek());
    if (!current()) return;
    if (!query) return patch(id, { loading: false, locating: false });
  } else {
    const [place] = await api.places([path]).catch(() => [null]);
    if (!current()) return;
    patch(id, { place });
  }
  void syncFocus(id, moved);

  let opened: { listing: number; total: number; groups: Group[] } | null = null;
  let error: AppError | null = null;
  try {
    let search = moved || again ? null : tab.search;
    if (query && !search) {
      search = await api.searchStart(path === THIS_PC ? drives.peek().map((d) => d.path) : [path], query);
      const old = getTab(id)?.search;
      if (!current()) return void api.searchRelease(search.search);
      patch(id, { search });
      if (old) void api.searchRelease(old.search);
    }
    const scan = query ? null : (getTab(id)?.scan?.scan ?? null);
    // An analysis lists the largest items first, whatever they are.
    const grouping = group && !(tab.analysis && !query) ? { by: group, dates: dateGroupStarts() } : null;
    const compare = comparing.peek();
    const differences = !query && compare?.differencesOnly && !compare.detached && panes.peek()?.includes(id) ? compare.id : null;
    opened = await api.listOpen(path, sort, desc, scan, search?.search ?? null, grouping, differences);
  } catch (e) {
    error = asError(e);
  }
  const locate = async (paths: PathKey[]) =>
    opened && paths.length ? api.listFind(opened.listing, paths).catch(() => []) : [];
  const found = await locate(select);
  const [kept] = still?.cursor === undefined ? [] : await locate([still.cursor]);
  if (!current()) {
    if (opened) void api.listClose(opened.listing);
    return;
  }
  const now = getTab(id)!;
  if (still && (now.selected !== tab.selected || now.cursor !== tab.cursor || handsOn())) {
    if (opened) void api.listClose(opened.listing);
    patch(id, { loading: false });
    outdated.add(id);
    return;
  }
  const old = now.listing;
  const total = opened?.total ?? 0;
  const cursor = still ? (kept ?? Math.max(0, Math.min(tab.cursor, total - 1))) : (found[0] ?? 0);
  patch(id, {
    listing: opened?.listing ?? null, total, groups: opened?.groups ?? [], error, loading: false, contains: null,
    still: still !== null,
    selected: new Set(found), cursor, anchor: cursor,
  });
  if (old !== null) void api.listClose(old);
  void refreshGit(id);
  // Drives are not worth remembering among recent items.
  if (moved && opened && !query && getTab(id)?.place?.parent) void api.recentAdd(path).catch(() => {});
  // A restored or new selection wins over the previously analyzed item.
  const node = getTab(id)?.node;
  if (found.length) await syncNodeFromList(id);
  else if (node) await markInList(id, node);
}

/** Asks Git about the open folder once it is listed, so that the list never waits for it. */
async function refreshGit(id: number) {
  const tab = getTab(id);
  if (!tab) return;
  const current = begin(id, "git");
  const { path } = tab;
  const git = inFolder(tab) && settings.peek()?.gitStatus !== false ? await api.gitStatus(path).catch(() => null) : null;
  if (current() && getTab(id)?.path === path) patch(id, { git });
}

/** Lists only what Git reports as changed in the open folder and below it. */
export function showChanged(id: number) {
  const tab = getTab(id);
  if (tab) return showSearch(id, tab.path, CHANGED_QUERY);
}

/** Places Back can return to. */
const MAX_BACK = 100;

/** Leaves the current place where Back finds it. */
async function go(id: number, to: Stop, select?: PathKey[], keepNode?: boolean) {
  const tab = getTab(id);
  if (!tab) return;
  const { path, query } = tab;
  if (path !== to.path || query !== to.query) patch(id, { back: [...tab.back, { path, query }].slice(-MAX_BACK), forward: [] });
  await load(id, to, select, keepNode);
}

export function navigate(id: number, path: PathKey, options: { select?: PathKey[]; keepNode?: boolean } = {}) {
  return go(id, { path, query: "" }, options.select, options.keepNode);
}

/** Shows a search below `path`, such as `tag:name` on This PC. */
export const showSearch = (id: number, path: PathKey, query: string) => go(id, { path, query });
export const showRecent = (id: number) => showSearch(id, THIS_PC, RECENT);
export const showAppFavorites = (id: number) => go(id, { path: THIS_PC, query: APP_FAVORITES });

/** Searches the open folder. Without a text, goes back to showing it. */
export async function search(id: number, text: string) {
  const tab = getTab(id);
  const query = text.trim();
  if (!tab || query === tab.query) return;
  const { path } = tab;
  if (!tab.query || serverOf(tab) !== null) return go(id, { path, query });
  // Back leaves a search in one step, however often its text was changed.
  const last = tab.back.at(-1);
  if (!query && last?.path === path && !last.query) patch(id, { back: tab.back.slice(0, -1) });
  await load(id, { path, query });
}

export async function goBack(id: number) {
  const tab = getTab(id);
  const to = tab?.back.at(-1);
  if (!tab || to === undefined) return;
  const { path, query } = tab;
  patch(id, { back: tab.back.slice(0, -1), forward: [{ path, query }, ...tab.forward] });
  await load(id, to, path === THIS_PC ? [] : [path]);
}

export async function goForward(id: number) {
  const tab = getTab(id);
  const to = tab?.forward[0];
  if (!tab || to === undefined) return;
  const { path, query } = tab;
  patch(id, { back: [...tab.back, { path, query }].slice(-MAX_BACK), forward: tab.forward.slice(1) });
  await load(id, to);
}

/** Goes this many places back (if negative) or forward, as chosen from the history of Back or Forward. */
export async function travel(id: number, step: number) {
  const tab = getTab(id);
  if (!tab || step === 0) return;
  const line = [...tab.back, { path: tab.path, query: tab.query }, ...tab.forward];
  const at = tab.back.length + step;
  const to = line[at];
  if (!to) return;
  // Like Back, shows where it came from, if that is inside.
  const from = step < 0 ? line[at + 1] : null;
  patch(id, { back: line.slice(0, at), forward: line.slice(at + 1) });
  await load(id, to, from && from.path !== THIS_PC ? [from.path] : []);
}

export async function goUp(id: number) {
  const tab = getTab(id);
  if (!tab?.place || onDrives(tab)) return;
  if (tab.query) return navigate(id, tab.path);
  const smb = smbLocation(tab.path);
  if (smb?.names.length === 1) return go(id, { path: THIS_PC, query: SERVER + smb.host }, [tab.path]);
  await navigate(id, tab.place.parent ?? THIS_PC, { select: [tab.path] });
}

/**
 * Lists the folder again, keeping the selection by path. A search is only
 * repeated with `again`. Otherwise its results are just checked.
 */
export async function reload(id: number, select?: PathKey[], again = false) {
  const tab = getTab(id);
  if (!tab) return;
  const keep = select ?? (tab.shares ? selectedShares(tab) : await selectedPaths(id).catch(() => []));
  const now = getTab(id);
  if (now) await load(id, now, now.path === tab.path && now.query === tab.query ? keep : [], false, null, again);
}

// ---- Changes made by other programs

/** Tabs whose folder has changed. */
const outdated = new Set<number>();
/** When each tab may be refreshed again, so that a slow one holds up no other. */
const nextRefresh = new Map<number, number>();

const handsOn = () => held.peek() || renaming.peek() !== null;

async function watchFolders() {
  await listen<PathKey[]>("changed", ({ payload }) => {
    for (const x of tabs.peek()) {
      if (inFolder(x) && payload.includes(x.path)) outdated.add(x.id);
      else if (x.git && payload.includes(x.git.gitDir)) void refreshGit(x.id);
    }
  });
  let watched = "";
  effect(() => {
    const shown = tabs.value.filter(inFolder);
    const folders = [...new Set([...shown.map((x) => x.path), ...shown.flatMap((x) => (x.git ? [x.git.gitDir] : []))])];
    const key = JSON.stringify(folders);
    if (key === watched) return;
    watched = key;
    void api.watch(folders).catch(fail);
  });
}

/** Refreshes the visible list in place, when that disturbs nothing. */
async function refreshOutdated() {
  const shown = [activeId.peek(), ...(panes.peek() ?? [])];
  const due = (id: number) => outdated.has(id) && getTab(id)?.loading === false && performance.now() >= (nextRefresh.get(id) ?? 0);
  const tab = getTab(shown.find(due) ?? -1);
  if (!tab || handsOn()) return;
  const { id, listing, total } = tab;
  outdated.delete(id);
  const started = performance.now();
  nextRefresh.set(id, Infinity);
  try {
    const keep = await selectedPaths(id);
    const [cursor] = listing === null ? [] : await api.listPaths(listing, [tab.cursor]);
    const now = getTab(id);
    if (now?.listing === listing && now.selected === tab.selected && now.cursor === tab.cursor && !now.loading) {
      await load(id, now, keep, false, { cursor });
    } else {
      outdated.add(id);
    }
  } catch {
    outdated.add(id);
  }
  // A large folder that keeps changing must not be listed all the time.
  if (getTab(id)) nextRefresh.set(id, performance.now() + 4 * (performance.now() - started));
  if (!tab.query && getTab(id)?.total !== total) foldersChanged.value++;
}

export async function goToText(id: number, text: string) {
  const current = begin(id, "address");
  if (text.trim().toLowerCase() === t("thisPc").toLowerCase()) {
    await navigate(id, THIS_PC);
    return true;
  }
  const server = typedServer(text);
  if (server !== null) {
    if (!MAC) {
      await go(id, { path: THIS_PC, query: SERVER + server });
      return true;
    }
    // Finder's own window picks the share, which is mounted.
    let shares;
    try {
      shares = await api.serverShares(server);
    } catch (error) {
      if (!current()) return false;
      throw error;
    }
    if (!current()) return false;
    if ("opened" in shares) await navigate(id, shares.opened);
    return true;
  }
  const path = getTab(id)?.path;
  let target;
  try {
    target = await api.resolve(text, path || null);
  } catch (error) {
    if (!current()) return false;
    throw error;
  }
  if (!current()) return false;
  if (target) await navigate(id, target.folder, { select: target.select ? [target.select] : [] });
  return true;
}

export function editAddress(id: number) {
  const tab = getTab(id);
  if (!tab || address.peek()?.tab === id) return;
  // A path without a text form starts empty instead of showing its key.
  const path = tab.place?.display ?? (tab.path.startsWith("\0") ? "" : tab.path);
  const server = serverOf(tab);
  address.value = { tab: id, text: server !== null ? serverAddress(server) : tab.path === THIS_PC ? t("thisPc") : path };
}

export async function setSort(id: number, sort: SortBy) {
  const tab = getTab(id);
  if (!tab) return;
  // Sizes and dates are most useful largest or newest first.
  await sortBy(id, sort, tab.sort === sort ? !tab.desc : sort === "size" || sort === "modified");
}

/** As the user chose, so the folder keeps it. */
export async function sortBy(id: number, sort: SortBy, desc: boolean) {
  const tab = getTab(id);
  if (tab && serverOf(tab) !== null) {
    if (sort !== "name" || tab.desc === desc) return;
    const flip = (i: number) => Math.max(0, tab.total - 1 - i);
    return patch(id, { desc, cursor: flip(tab.cursor), anchor: flip(tab.anchor), selected: new Set([...tab.selected].map(flip)) });
  }
  if (tab && remembersView(tab)) rememberView(tab.path, { ...viewOf(tab), sort, desc });
  await reorder(id, sort, desc);
}

/** Explorer's "Group by". `null` lists the items without groups. */
export async function setGroup(id: number, group: GroupBy | null) {
  const tab = getTab(id);
  if (!tab || tab.group === group) return;
  // The old groups would get the new headings until the list comes back.
  patch(id, { group, groups: [] });
  if (remembersView(tab)) rememberView(tab.path, { ...viewOf(tab), group });
  await reorder(id, tab.sort, tab.desc);
}

async function reorder(id: number, sort: SortBy, desc: boolean) {
  const tab = getTab(id);
  if (!tab) return;
  const keep = await selectedPaths(id).catch(() => []);
  patch(id, { sort, desc });
  await load(id, tab, keep);
}

// ---- Folder views

const defaultView = (): FolderView => {
  const { view, iconSize, sort, desc, group } = layout.peek();
  return { view, size: iconSize, sort, desc, group };
};

const viewOf = (tab: Tab): FolderView =>
  ({ view: tab.view, size: tab.iconSize, sort: tab.sort, desc: tab.desc, group: tab.group });

/** What a tab takes from a saved view, apart from its order. */
const shownAs = ({ view, size, group }: FolderView) => ({ view, iconSize: iconSizeIn(view, size), group: group ?? null });

const remembersView = (tab: Tab) => inFolder(tab) && !tab.analysis;

/** Without a size, the icons are the view's own size. */
export function setTabView(id: number, view: View, size: number | null = null) {
  const tab = getTab(id);
  if (!tab) return;
  const iconSize = iconSizeIn(view, size);
  patch(id, { view, iconSize });
  if (remembersView(tab)) rememberView(tab.path, { ...viewOf(tab), view, size: iconSize });
}

export const appliesBelow = (tab: Tab) => ownView(tab.path)?.below ?? false;

export function toggleViewBelow(id: number) {
  const tab = getTab(id);
  if (!tab || !remembersView(tab)) return;
  rememberView(tab.path, viewOf(tab), !appliesBelow(tab));
}

/** Makes this the view of every folder, as in Explorer. */
export function applyViewToAll(id: number) {
  const tab = getTab(id);
  if (!tab || !remembersView(tab)) return;
  forgetAllViews();
  setLayout({ view: tab.view, iconSize: tab.iconSize, sort: tab.sort, desc: tab.desc, group: tab.group });
  notify(t("viewAppliedToAll"));
}

export async function resetFolderView(id: number) {
  const tab = getTab(id);
  if (!tab || !remembersView(tab)) return;
  forgetView(tab.path);
  const saved = viewFor(tab.path) ?? defaultView();
  patch(id, shownAs(saved));
  await reorder(id, saved.sort, saved.desc);
}

/** Alt shows the item in the preview pane. Ctrl opens a folder in a new window, as in Explorer. */
export async function openRow(id: number, row: Row, keys?: { altKey: boolean; ctrlKey: boolean }) {
  if (getTab(id)?.shares) return openNetwork(id, row.path, keys?.ctrlKey ? "window" : "here");
  if (keys?.altKey) openPreview();
  else if (keys?.ctrlKey && row.folder) await newWindow(row.path);
  else if (row.folder) await navigate(id, row.path);
  else await api.openFile(row.path).catch(fail);
}

/** Takes the selected items off the recent items. They stay where they are. */
export async function forgetRecent(id: number) {
  const paths = await selectedPaths(id);
  if (!paths.length) return;
  await api.recentRemove(paths);
  await reload(id, [], true);
}

/** Asks first: Windows' list is emptied too. */
export const askClearRecent = () => (dialog.value = { type: "clearRecent" });

export async function clearRecent() {
  await api.recentClear();
  for (const tab of tabs.peek()) if (hasRecentTerm(tab.query)) await reload(tab.id, [], true);
}

/** Shows where a search result is. */
export async function openLocation(id: number, path: PathKey) {
  const { parent } = await placeAt(path);
  if (parent !== null) await navigate(id, parent, { select: [path] });
}

/** Folders directly inside `path`, for the navigation pane. */
export async function subfolders(path: PathKey): Promise<Row[]> {
  const { listing, total } = await api.listOpen(path, "name", false, null);
  try {
    const folders: Row[] = [];
    while (folders.length < total) {
      // Folders always come first, so the first file ends the search.
      const page = await api.listPage(listing, folders.length, 500, null);
      const found = page.filter((row) => row.folder);
      folders.push(...found);
      if (page.length === 0 || found.length < page.length) break;
    }
    return folders;
  } finally {
    void api.listClose(listing);
  }
}

// ---- Selection

/** Share addresses can be copied as text, but cannot be passed to file operations. */
function selectedShares(tab: Tab) {
  const shares = tab.shares ?? [];
  return [...tab.selected].sort((a, b) => a - b).map((i) => shares[tab.desc ? shares.length - 1 - i : i].address);
}

export async function selectedPaths(id: number): Promise<PathKey[]> {
  const tab = getTab(id);
  if (!tab || tab.listing === null || tab.selected.size === 0) return [];
  return api.listPaths(tab.listing, [...tab.selected].sort((a, b) => a - b));
}

export function select(id: number, index: number, how: "one" | "toggle" | "range" | "move") {
  const tab = getTab(id);
  if (!tab || tab.total === 0) return;
  const at = Math.max(0, Math.min(tab.total - 1, index));
  if (how === "move") return patch(id, { cursor: at, still: false });
  let selected = new Set<number>();
  let anchor = at;
  if (how === "toggle") {
    selected = new Set(tab.selected);
    if (!selected.delete(at)) selected.add(at);
  } else if (how === "range") {
    anchor = tab.anchor;
    for (let i = Math.min(anchor, at); i <= Math.max(anchor, at); i++) selected.add(i);
  } else {
    selected.add(at);
  }
  patch(id, { selected, anchor, cursor: at, still: false, contains: null });
  void syncNodeFromList(id);
}

/** Selects everything a selection rectangle touches, on top of `base`. */
export function selectWithin(id: number, hits: number[], base: ReadonlySet<number>, toggle: boolean) {
  const selected = new Set(base);
  for (const i of hits) {
    if (toggle && base.has(i)) selected.delete(i);
    else selected.add(i);
  }
  const at = hits.length ? { cursor: hits[0], anchor: hits[0] } : {};
  patch(id, { selected, ...at, still: true, contains: null });
  void syncNodeFromList(id);
}

export function clearSelection(id: number) {
  const tab = getTab(id);
  if (!tab || (tab.selected.size === 0 && tab.contains === null)) return;
  patch(id, { selected: new Set(), contains: null });
  void syncNodeFromList(id);
}

export function selectAll(id: number) {
  const tab = getTab(id);
  if (!tab) return;
  patch(id, { selected: new Set(Array.from({ length: tab.total }, (_, i) => i)), contains: null, node: null });
}

export function invertSelection(id: number) {
  const tab = getTab(id);
  if (!tab) return;
  const selected = new Set(Array.from({ length: tab.total }, (_, i) => i).filter((i) => !tab.selected.has(i)));
  patch(id, { selected, contains: null });
  void syncNodeFromList(id);
}

async function syncNodeFromList(id: number) {
  const current = begin(id, "node");
  const tab = getTab(id);
  if (!tab?.scan) return;
  if (tab.selected.size !== 1) return patch(id, { node: null });
  try {
    const [path] = await selectedPaths(id);
    const node = path === undefined ? null : await api.scanLocate(tab.scan.scan, path);
    if (current() && getTab(id)?.scan?.scan === tab.scan.scan) patch(id, { node });
  } catch {
    if (current()) patch(id, { node: null });
  }
}

/** Selects the node's own row, or only highlights the row that contains it. */
async function markInList(id: number, node: Located) {
  const tab = getTab(id);
  if (!tab || tab.listing === null) return;
  const [row] = await api.listFind(tab.listing, [node.path]).catch(() => []);
  const now = getTab(id);
  if (now?.listing !== tab.listing || now.node?.id !== node.id || now.node.scan !== node.scan) return;
  if (row !== undefined && node.folder === now.path) {
    patch(id, { selected: new Set([row]), cursor: row, anchor: row, contains: null });
  } else {
    patch(id, { selected: new Set(), contains: row ?? null, ...(row === undefined ? {} : { cursor: row }) });
  }
}

/** Selects a scanned item in the list, tree and chart at once. */
export async function selectNode(id: number, node: number) {
  const scan = getTab(id)?.scan?.scan;
  if (scan === undefined) return;
  const current = begin(id, "node");
  try {
    const located = await api.scanNode(scan, node);
    if (!current() || getTab(id)?.scan?.scan !== scan) return;
    patch(id, { node: located, selected: new Set(), still: false, contains: null });
    await markInList(id, located);
  } catch (e) {
    fail(e);
  }
}

/** Folders open; files are shown selected inside their folder. */
export async function enterNode(id: number, node: number) {
  const scan = getTab(id)?.scan?.scan;
  if (scan === undefined) return;
  const current = begin(id, "node");
  try {
    const located = await api.scanNode(scan, node);
    if (!current() || getTab(id)?.scan?.scan !== scan) return;
    if (located.kind === "dir") {
      patch(id, { node: null });
      await navigate(id, located.path);
    } else if (located.folder) {
      patch(id, { node: located });
      await navigate(id, located.folder, { keepNode: true });
    }
  } catch (e) {
    fail(e);
  }
}

// ---- Analysis

async function syncFocus(id: number, autoScan = false) {
  const tab = getTab(id);
  if (!tab || !inFolder(tab)) return patch(id, { focus: null, locating: false });
  const current = begin(id, "focus");
  const scan = tab.scan?.scan;
  const focus = scan === undefined ? null : await api.scanLocate(scan, tab.path).catch(() => null);
  const now = getTab(id);
  if (!now || now.scan?.scan !== scan || now.path !== tab.path || !inFolder(now)) return;
  if (current()) patch(id, { focus, locating: false });
  if (!autoScan || !analyzing(now) || focus || now.scanStarting !== null || now.scan?.root === now.path) return;
  // A running ancestor scan can still reach this folder.
  if (now.scan?.status === "running" && now.place?.crumbs.some(({ path }) => path === now.scan?.root)) return;
  void startScan(id);
}

export async function startScan(id: number, path?: PathKey) {
  const tab = getTab(id);
  if (!tab) return;
  const root = path ?? tab.path;
  if (root === THIS_PC || tab.scanStarting === root) return;
  const current = begin(id, "scan");
  patch(id, { scanStarting: root });
  try {
    const summary = await api.scanStart(root);
    if (!current()) {
      void api.scanRelease(summary.scan).catch(() => {});
      return;
    }
    // Swap results in one step, so a rescan does not blank the view.
    const at = getTab(id)?.path;
    const focus = at === undefined ? null : await api.scanLocate(summary.scan, at).catch(() => null);
    if (!current()) {
      void api.scanRelease(summary.scan).catch(() => {});
      return;
    }
    const old = getTab(id)?.scan;
    patch(id, { scan: summary, scanStarting: null, focus: getTab(id)?.path === at ? focus : null, node: null, contains: null });
    if (old) void api.scanRelease(old.scan);
    await syncFocus(id);
    // Polling only notices scans that take longer.
    if (summary.status !== "running") await resort(id);
  } catch (e) {
    if (current()) {
      patch(id, { scanStarting: null });
      fail(e);
    }
  }
}

export async function cancelScan(id: number) {
  const scan = getTab(id)?.scan?.scan;
  if (scan === undefined) return;
  try {
    const summary = await api.scanCancel(scan);
    if (getTab(id)?.scan?.scan === scan) patch(id, { scan: summary });
    tick.value++;
    await resort(id);
  } catch (e) {
    fail(e);
  }
}

/** Puts folders in order again after their sizes have changed. */
async function resort(id: number) {
  if (getTab(id)?.sort === "size") await reload(id);
}

/** The list shows the largest items first during the analysis. */
export async function toggleAnalysis(id: number) {
  const tab = getTab(id);
  if (!tab || !inFolder(tab)) return;
  const { sort, desc, order } = tab;
  if (tab.analysis) {
    patch(id, { analysis: false, order: null });
    const own = viewFor(tab.path);
    if (own) {
      patch(id, shownAs(own));
      await reorder(id, own.sort, own.desc);
    // Unless the user has chosen another order since.
    } else if (order && sort === "size" && desc) await reorder(id, order.sort, order.desc);
    return;
  }
  if (id === activeId.peek()) closeOtherPanels("analysis");
  patch(id, { analysis: true, order: { sort, desc } });
  await Promise.all([reorder(id, "size", true), syncFocus(id, true)]);
}

/** Shows the first of the items that a chart combines, in its own folder. */
export async function showOther(id: number, { parent, offset }: Pick<ArcData, "parent" | "offset">) {
  const scan = getTab(id)?.scan?.scan;
  if (scan === undefined) return;
  const current = begin(id, "node");
  try {
    const [folder, page] = await Promise.all([api.scanNode(scan, parent), api.scanChildren(scan, parent, offset, 1)]);
    const first = page.rows[0] && (await api.scanNode(scan, page.rows[0].id));
    if (!current() || getTab(id)?.scan?.scan !== scan) return;
    patch(id, { node: null, sort: "size", desc: true });
    if (getTab(id)?.path === folder.path) await reload(id, []);
    else await navigate(id, folder.path);
    const tab = getTab(id);
    if (!first || tab?.path !== folder.path || tab.listing === null) return;
    const [row] = await api.listFind(tab.listing, [first.path]);
    if (row === undefined || getTab(id)?.listing !== tab.listing) return;
    // Only the cursor moves there: nothing was chosen to work on.
    patch(id, { cursor: row, anchor: row, still: false });
    topRow.value = { tab: id, row };
  } catch (e) {
    fail(e);
  }
}

// ---- Side panels

/**
 * The analysis, the preview or details pane and the assistant take turns: opening
 * one closes the others. The analysis belongs to its tab, so it ends in the active one.
 */
export type SettingsPage = "general" | "view" | "search" | "preview" | "ai" | "rules";
/** The settings, in the place of the other panes. Each request to show them, `n`, starts afresh. */
export const settingsPane = signal<{ page?: SettingsPage; n: number } | null>(null);
let settingsAsked = 0;

export function openSettings(page?: SettingsPage) {
  closeOtherPanels("settings");
  settingsPane.value = { page, n: ++settingsAsked };
}

export function closeSettings() {
  if (!settingsPane.peek()) return;
  settingsPane.value = null;
  document.getElementById("list")?.focus();
}

/** A rule for the rules page to open in its editor. */
export const ruleDraft = signal<Partial<Rule> | null>(null);

/** The rules in the settings, with a new rule, or one to look over, in the editor. */
export function openRules(draft: Partial<Rule> | null = null) {
  ruleDraft.value = draft;
  openSettings("rules");
}

/** Puts back what one run of a folder rule did. */
export async function undoRuleRun(run: number) {
  await finish(activeId.peek(), await api.rulesUndo(run), null);
}

export const toggleSettings = () => (settingsPane.peek() ? closeSettings() : openSettings());

export function closeOtherPanels(keep: "analysis" | "preview" | "details" | "explorer" | "assistant" | "settings") {
  if (keep !== "settings") settingsPane.value = null;
  const change: Partial<Layout> = {};
  if (keep !== "preview" && layout.peek().previewPane) change.previewPane = false;
  if (keep !== "details" && layout.peek().detailsPane) change.detailsPane = false;
  if (keep !== "explorer" && layout.peek().explorerPane) change.explorerPane = false;
  if (keep !== "assistant" && layout.peek().assistant) change.assistant = false;
  if (Object.keys(change).length) setLayout(change);
  const tab = getTab(activeId.peek());
  if (keep !== "analysis" && tab?.analysis) void toggleAnalysis(tab.id);
}

/** The preview and details panes take the same place, as in Explorer. */
export function openPreview() {
  closeOtherPanels("preview");
  setLayout({ previewPane: true });
}

export function openDetails() {
  closeOtherPanels("details");
  setLayout({ detailsPane: true });
}

/** A tab still analyzing when it is shown again closes the panels opened meanwhile. */
function keepOnePanel() {
  let shown = -1;
  effect(() => {
    const id = activeId.value;
    if (id === shown) return;
    shown = id;
    const tab = getTab(id);
    if (tab && analyzing(tab)) closeOtherPanels("analysis");
  });
}

/** Follows running scans in every tab. Replies for replaced scans are dropped. */
async function poll() {
  for (;;) {
    await new Promise((r) => setTimeout(r, 250));
    void refreshOutdated();
    for (const { id, search } of tabs.peek()) {
      if (!search?.running) continue;
      const summary = await api.searchSummary(search.search).catch(() => null);
      if (!summary || getTab(id)?.search?.search !== summary.search) continue;
      patch(id, { search: summary });
      if (summary.found !== search.found) outdated.add(id);
    }
    for (const { id, scan } of tabs.peek()) {
      // Finished results can still change while they are kept up to date.
      if (!scan || (scan.status !== "running" && !scan.live && !scan.refreshing && scan.cached === null)) continue;
      let completed = false;
      try {
        const summary = await api.scanSummary(scan.scan);
        const now = getTab(id)?.scan;
        if (now?.scan !== summary.scan || now.status !== scan.status) continue;
        const changed = summary.version !== now.version;
        if (now.status !== "running" && !changed && summary.refreshing === now.refreshing &&
          summary.live === now.live && summary.cached === now.cached) continue;
        patch(id, { scan: summary });
        completed = now.status === "running" && summary.status === "done";
        if (now.status === "running" && summary.status !== "running") void resort(id).catch(fail);
        else if (changed) outdated.add(id);
      } catch {
        // Released while the request was in flight.
      }
      // The folder may have been found only now, in any tab.
      await syncFocus(id, completed);
      if (id === activeId.peek()) {
        await refreshNode(id);
        tick.value++;
      }
    }
  }
}

async function refreshNode(id: number) {
  const tab = getTab(id);
  if (!tab?.node || !tab.scan) return;
  const { scan, id: node } = tab.node;
  const fresh = await api.scanNode(scan, node).catch(() => null);
  const now = getTab(id)?.node;
  if (fresh && now?.id === node && now.scan === scan) patch(id, { node: fresh });
}

async function refreshSummaries() {
  for (const { id, scan } of tabs.peek()) {
    if (!scan) continue;
    const summary = await api.scanSummary(scan.scan).catch(() => null);
    if (summary && getTab(id)?.scan?.scan === summary.scan) patch(id, { scan: summary });
  }
}

/** Slices outside the current scan and folder must not be drawn. */
export function chartMatches(tab: Tab, chart: ChartData | null): chart is ChartData {
  return chart !== null && chart.scan === tab.scan?.scan && chart.focus.id === tab.focus?.id;
}

// ---- File operations

/** Shows the results, and selects what is new if the tab still shows `dest`. */
/**
 * What the last operations brought in and took away, for the list to show
 * them coming and going as it is drawn again. `trash` if they went there.
 */
export const lastChange = { added: new Set<PathKey>(), removed: new Set<PathKey>(), trash: false, at: 0 };

const noteRemoved = (paths: PathKey[], trash: boolean) =>
  Object.assign(lastChange, { removed: new Set(paths), trash, at: performance.now() });

/**
 * Lists every tab's folder again after an operation, and selects `created` in
 * tab `id`. Waits for the tabs in view alone, and not for long.
 */
async function relist(id: number, created?: PathKey[]) {
  const inView = [id, activeId.peek(), ...(panes.peek() ?? [])];
  const waits: Promise<void>[] = [];
  for (const x of tabs.peek()) {
    const seen = inView.includes(x.id);
    // Still being listed: again once that is done, instead of asking a slow server twice.
    if (x.loading && !seen) {
      outdated.add(x.id);
      continue;
    }
    const work = (async () => {
      await reload(x.id, x.id === id ? created : undefined);
      const now = getTab(x.id);
      if (!x.error && now?.path === x.path && now.query === x.query) await leaveMissing(x.id);
    })();
    if (seen) waits.push(work);
    else void work.catch(fail);
  }
  await briefly(Promise.all(waits));
}

/** Whether the tab lists `path` as it is now, with what was made there selected. */
const settledOn = (id: number, path: PathKey) => {
  const tab = getTab(id);
  return tab?.path === path && !tab.loading;
};

export async function finish(id: number, report: Report, dest: PathKey | null) {
  const created = report.created.length ? report.created : undefined;
  Object.assign(lastChange, { added: new Set(created), at: performance.now() });
  await relist(id, getTab(id)?.path === dest ? created : undefined);
  void emit("operated", thisWindow()).catch(fail);
  await afterOperation();
  if (report.failures.length || report.skipped) dialog.value = { type: "report", report };
  else if (report.cancelled) notify(t("cancelled", report.done));
}

async function afterOperation() {
  foldersChanged.value++;
  await refreshSummaries();
  drives.value = await api.drives().catch(() => drives.peek());
  history.value = await api.historyAvailable().catch(() => history.peek());
}

/** Like Explorer, shows the nearest folder that is left once the open one is gone. */
async function leaveMissing(id: number) {
  for (;;) {
    const tab = getTab(id);
    if (!tab?.place || tab.error?.code !== "notFound") return;
    await load(id, { path: tab.place.parent ?? THIS_PC, query: "" });
  }
}

async function rename(path: PathKey, name: string): Promise<Report> {
  const report = await api.rename(path, name);
  const [to] = report.created;
  if (to !== undefined) await followMove(path, to);
  return report;
}

/** Keeps favorites and tabs on a folder that has moved, and on those inside it. */
async function followMove(path: PathKey, to: PathKey) {
  try {
    const s = settings.peek();
    const saved = s?.favorites ?? [];
    const before = favoritePaths(saved);
    const now = await api.rebase(before, path, to);
    const moved = new Map(before.map((p, i) => [p, now[i]]));
    if (s && now.some((p, i) => p !== before[i])) await saveSettings({ ...s, favorites: mapFolders(saved, (p) => moved.get(p) ?? p) });
    await emit("renamed", { window: thisWindow(), from: path, to });
    await followRename(path, to);
  } catch (e) {
    // The folder has moved all the same.
    fail(e);
  }
}

async function followRename(from: PathKey, to: PathKey) {
  const open = tabs.peek().flatMap((x) => [x.path, ...[...x.back, ...x.forward].map((s) => s.path), ...x.queued.map((q) => q.root)]);
  const before = [...new Set(open)].filter((p) => p !== THIS_PC);
  const after = await api.rebase(before, from, to);
  const moved = new Map(before.map((p, i) => [p, after[i]]));
  const now = ({ path, query }: Stop): Stop => ({ path: moved.get(path) ?? path, query });
  await Promise.all(tabs.peek().map(async (x) => {
    const queued = x.queued.map((q) => ({ ...q, root: moved.get(q.root) ?? q.root }));
    patch(x.id, { back: x.back.map(now), forward: x.forward.map(now), queued });
    if (now(x).path !== x.path) await load(x.id, now(x));
  }));
}

/** Runs an operation, and follows it if it takes longer than a moment. */
export async function track<T>(id: number, kind: Job["kind"], run: () => Promise<T>): Promise<T> {
  let samples: { at: number; copied: number }[] = [];
  let running = true;
  const follow = async () => {
    const status = await api.jobStatus(id).catch(() => null);
    if (!running || !status) return;
    const now = { at: performance.now(), copied: status.copied };
    samples = [...samples.filter((x) => now.at - x.at < 5000), now];
    const [first] = samples;
    const speed = now.at - first.at > 900 ? ((now.copied - first.copied) / (now.at - first.at)) * 1000 : null;
    job.value = { id, kind, status, speed, stopping: job.peek()?.stopping ?? false };
  };
  const timer = window.setInterval(() => void follow(), 300);
  try {
    return await run();
  } finally {
    running = false;
    clearInterval(timer);
    job.value = null;
  }
}

export function stopJob() {
  const now = job.peek();
  if (!now) return;
  job.value = { ...now, stopping: true };
  void api.jobCancel(now.id).catch(fail);
}

/** Only one operation runs at a time. */
export async function working(task: () => Promise<void>) {
  // Most are over in a moment, and keys pressed meanwhile must not get lost.
  for (let i = 0; i < 40 && busy.peek() && !job.peek(); i++) await new Promise((r) => setTimeout(r, 25));
  if (busy.peek() || dialog.peek()) return;
  busy.value = true;
  try {
    await task();
  } catch (e) {
    fail(e);
  } finally {
    busy.value = false;
  }
}

/** Like Explorer, creates the item first and then asks for its name. */
async function createItem(id: number, create: (parent: PathKey) => Promise<Report>) {
  const parent = openFolder(id);
  if (parent === undefined) return;
  let created = false;
  await working(async () => {
    await finish(id, await create(parent), parent);
    created = settledOn(id, parent);
  });
  if (created) await startRename(id);
}

export const createFolder = (id: number) => createItem(id, (parent) => api.createFolder(parent, t("newFolder")));

/** Windows' list is read once; a templates folder may have changed since the menu last opened. */
export function refreshNewTypes(first = false) {
  if (first || !WINDOWS) void api.newTypes().then((found) => (newTypes.value = found), () => {});
}

/** What macOS and Linux make from nothing, which Windows names itself. */
const MADE_HERE: Record<string, "newText" | "newMarkdown"> = { txt: "newText", md: "newMarkdown" };

/** A type's name in the menu: from Windows, or the templates folder, or ours. */
export const newTypeName = (type: NewType) => (WINDOWS || type.template || !MADE_HERE[type.ext] ? type.name : t(MADE_HERE[type.ext]));

/** For types that Windows gives no name for new files: `{0}` stands for the type's name. */
const newName = (ext: string) => (WINDOWS || !MADE_HERE[ext] ? t("newItemName", "{0}") : t("newItemName", t(MADE_HERE[ext])));

/** Windows names it, as in Explorer. Without its "New" entry for text, it is still made. */
export const createTextFile = (id: number) =>
  createItem(id, (parent) =>
    api.createNew(parent, "txt", newName("txt")).catch((e) => {
      if (asError(e).code === "unsupported" || asError(e).code === "notFound") return api.createFile(parent, t("newTextFileName"));
      throw e;
    }),
  );

/** From Explorer's "New" menu. Windows' own wizard makes a shortcut, and names it. A template is copied under its own name. */
export async function createNew(id: number, ext: string, template?: string) {
  if (template !== undefined) return createItem(id, (parent) => api.createNew(parent, ext, "", template));
  if (ext === "txt") return createTextFile(id);
  if (ext !== "lnk") return createItem(id, (parent) => api.createNew(parent, ext, newName(ext)));
  const parent = openFolder(id);
  if (parent !== undefined) await working(async () => finish(id, await api.createNew(parent, ext, t("newItemName", t("shortcut"))), null));
}

/** Like Explorer, names the new archive after the first item and asks for its name. */
export async function compress(id: number) {
  const items = await selectedPaths(id);
  const dest = openFolder(id);
  if (!items.length) return;
  let created = false;
  await working(async () => {
    await finish(id, await api.compress(items), dest ?? null);
    created = dest !== undefined && settledOn(id, dest);
  });
  if (created) await startRename(id);
}

export const extract = (id: number, path: PathKey) =>
  working(async () => {
    const job = await api.agentStart();
    await finish(id, await track(job, "extract", () => api.extract(path, job)), openFolder(id) ?? null);
  });

/** Like Explorer's F1, the guide is on the web, in the app's language. */
export async function openHelp() {
  await api.openHelp(locale.peek() === "ko").catch(fail);
}

/** In the open folder, unless another one is given. */
export async function openTerminal(id: number, dir = openFolder(id)) {
  if (dir !== undefined) await api.openTerminal(dir).catch(fail);
}

/** As `code .` typed in the address bar there. */
export async function openInCode(dir: PathKey) {
  await api.resolve("code .", dir).catch(fail);
}

/** Edits the name of the selected item in the list. Several selected are renamed together, by a rule. */
export async function startRename(id: number) {
  const tab = getTab(id);
  if (!tab || tab.listing === null || tab.selected.size === 0 || busy.peek() || handsOn()) return;
  if (tab.selected.size > 1) return askBatchRename(id);
  const [index] = tab.selected;
  const [row] = await api.listPage(tab.listing, index, 1, null).catch(() => []);
  const now = getTab(id);
  if (!row || now?.listing !== tab.listing || now.selected !== tab.selected || activeId.peek() !== id) return;
  patch(id, { cursor: index, still: false });
  const [text, hidden] = splitName(row);
  renaming.value = { tab: id, row, text, hidden };
}

/** Like Explorer, Tab keeps the name and goes on to the next item. */
export async function renameNext(name: string, step: 1 | -1) {
  const edit = renaming.peek();
  const tab = edit && getTab(edit.tab);
  if (!tab || tab.listing === null) return;
  const index = tab.cursor + step;
  const next = index >= 0 && index < tab.total ? api.listPage(tab.listing, index, 1, null).catch(() => []) : [];
  await endRename(name);
  const [row] = await next;
  if (!row || getTab(tab.id)?.listing === null || activeId.peek() !== tab.id) return;
  await reload(tab.id, [row.path]);
  await startRename(tab.id);
}

/**
 * Enter selects the renamed item, or edits again if the name cannot be used.
 * Otherwise the user has clicked elsewhere, which already changed the selection.
 */
export async function endRename(name: string | null, entered = false) {
  const edit = renaming.peek();
  if (!edit) return;
  renaming.value = null;
  const { tab: id, row, hidden } = edit;
  const folder = getTab(id)?.path;
  if (!name || name + hidden === row.name || folder === undefined) return;
  await working(async () => {
    try {
      await finish(id, await rename(row.path, name + hidden), entered ? folder : null);
    } catch (e) {
      if (entered && getTab(id)?.path === folder && activeId.peek() === id) renaming.value = { ...edit, text: name };
      throw e;
    }
  });
}

/** The selected items, in list order, for the batch rename dialog. */
export async function askBatchRename(id: number) {
  const tab = getTab(id);
  if (!tab || tab.listing === null || tab.selected.size === 0 || busy.peek() || handsOn() || dialog.peek()) return;
  const { listing, selected } = tab;
  const rows = await selectedRows([...selected].sort((a, b) => a - b), (start, count) => api.listPage(listing, start, count, null));
  const now = getTab(id);
  if (now?.listing !== listing || now.selected !== selected || dialog.peek()) return;
  dialog.value = {
    type: "batchRename", tab: id,
    items: withIds(rows.map(({ path, name, folder, modified, created }) => ({ path, name, folder, modified, created }))),
  };
}

export function confirmBatchRename(id: number, items: { path: PathKey; name: string }[]) {
  dialog.value = null;
  const folder = getTab(id)?.path ?? null;
  return working(async () => {
    const report = await api.renameEach(items);
    for (const [from, to] of report.movedFolders ?? []) await followMove(from, to);
    await finish(id, report, folder);
  });
}

/** Drives have no name to change, and Windows relies on its own folders. */
export const isFixed = ({ parent, known }: Pick<Place, "parent" | "known">) => parent === null || known !== null;

export function startRenamePlace(place: Place, section: Section) {
  if (!busy.peek() && !handsOn()) renamingPlace.value = { place, section, text: place.name };
}

/** As in the list, Enter edits again if the name cannot be used. */
export async function endRenamePlace(name: string | null, entered = false) {
  const edit = renamingPlace.peek();
  if (!edit) return;
  renamingPlace.value = null;
  const { place } = edit;
  if (!name || name === place.name) return;
  await working(async () => {
    const report = await rename(place.path, name).catch((e) => {
      if (entered) renamingPlace.value = { ...edit, text: name };
      throw e;
    });
    await finish(activeId.peek(), report, null);
  });
}

const MAX_CLIPS = 10;
/** Files copied or cut lately, here or in other programs, newest first. */
export const clipHistory = signal<Clip[]>([]);
const sameClip = (a: Clip, b: Clip) =>
  a.mode === b.mode && a.paths.length === b.paths.length && a.paths.every((path, i) => path === b.paths[i]);

export function rememberClip(clip: Clip | null) {
  const all = clipHistory.peek();
  if (!clip?.paths.length || (all[0] && sameClip(all[0], clip))) return;
  clipHistory.value = [clip, ...all.filter((x) => !sameClip(x, clip))].slice(0, MAX_CLIPS);
}

/** Cut files are where they were only until they are pasted. */
export function forgetMoved(moved: PathKey[]) {
  if (!moved.length) return;
  const gone = new Set(moved);
  const kept: Clip[] = [];
  for (const clip of clipHistory.peek()) {
    const next = clip.mode === "move" ? { ...clip, paths: clip.paths.filter((path) => !gone.has(path)) } : clip;
    if (next.paths.length && !kept.some((x) => sameClip(x, next))) kept.push(next);
  }
  clipHistory.value = kept;
}

async function readClipboard() {
  clipboard.value = await api.clipboardRead().catch(() => null);
  rememberClip(clipboard.peek());
}

/** An earlier set of copied or cut files, into the open folder unless another one is given. */
export async function pasteClip(id: number, clip: Clip, dest = openFolder(id)) {
  if (dest === undefined || dest === THIS_PC) return;
  await transfer(id, clip.paths, dest, clip.mode, clip.mode === "move" ? clip.paths : null);
}

/** The selected items, unless others are given. */
export async function toClipboard(id: number, mode: Mode, given?: PathKey[]) {
  try {
    const paths = given ?? (await selectedPaths(id));
    if (!paths.length) return;
    await api.clipboardWrite(paths, mode);
    clipboard.value = { mode, paths };
    rememberClip(clipboard.peek());
  } catch (e) {
    fail(e);
  }
}

/** As text, in quotes like Explorer's "Copy as path". */
export async function copyPath({ display }: Pick<Place, "display">) {
  try {
    await navigator.clipboard.writeText(`"${display}"`);
    await readClipboard();
  } catch (e) {
    fail(e);
  }
}

/** The selected items, or else the open folder, one per line as Explorer does. */
export async function copyPaths(id: number) {
  try {
    const tab = getTab(id);
    const server = tab && serverOf(tab);
    if (tab && server) {
      const paths = tab.selected.size ? selectedShares(tab) : [serverAddress(server)];
      await navigator.clipboard.writeText(paths.map((p) => '"' + p + '"').join("\r\n"));
      await readClipboard();
      return;
    }
    const paths = await selectedPaths(id);
    const places = paths.length ? await Promise.all(paths.map(placeAt)) : tab?.place ? [tab.place] : [];
    if (!places.length) return;
    await navigator.clipboard.writeText(places.map(({ display }) => `"${display}"`).join("\r\n"));
    await readClipboard();
  } catch (e) {
    fail(e);
  }
}

export async function toggleFullscreen() {
  const win = getCurrentWindow();
  await win.setFullscreen(!(await win.isFullscreen())).catch(fail);
}

/** Into the open folder, unless another one is given. */
export async function paste(id: number, dest = openFolder(id)) {
  await readClipboard();
  const clip = clipboard.peek();
  if (!clip || dest === undefined || dest === THIS_PC) return;
  await transfer(id, clip.paths, dest, clip.mode, clip.mode === "move" ? clip.paths : null);
}

/** Copies or moves files, and asks first if any of them need a decision. */
export function transfer(id: number, sources: PathKey[], dest: PathKey, mode: Mode, cut: PathKey[] | null = null) {
  return working(async () => {
    if (mode === "move") noteRemoved(sources, false);
    const { token, plan } = await api.planPaste(sources, dest, mode);
    if (plan.recyclesSources || plan.items.some((x) => x.conflict)) {
      dialog.value = { type: "paste", token, plan, cut };
    } else {
      await runPlan(id, token, mode, "skip", dest, cut);
    }
  });
}

export function createShortcuts(id: number, targets: PathKey[], dest: PathKey) {
  return working(async () => finish(id, await api.createShortcuts(targets, dest, t("shortcutName", "{0}")), dest));
}

/** Explorer's "Paste shortcut": shortcuts to what is on the clipboard. */
export async function pasteShortcut(id: number, dest = openFolder(id)) {
  await readClipboard();
  const clip = clipboard.peek();
  if (clip && dest !== undefined && dest !== THIS_PC) await createShortcuts(id, clip.paths, dest);
}

/** Next to the selected items. */
export async function shortcutsHere(id: number) {
  const dest = openFolder(id);
  const targets = await selectedPaths(id).catch(() => []);
  if (dest !== undefined && targets.length) await createShortcuts(id, targets, dest);
}

/** The one selected item, unless another is given. */
async function oneItem(id: number, given?: PathKey): Promise<PathKey | undefined> {
  if (given !== undefined) return given;
  const paths = await selectedPaths(id).catch(() => []);
  return paths.length === 1 ? paths[0] : undefined;
}

/** The user can say no to Windows, which is no failure. */
function unlessCancelled(e: unknown) {
  if (asError(e).code !== "cancelled") fail(e);
}

/** The selected items in Finder or the desktop's file manager, or else the open folder. */
export async function showInFileManager(id: number) {
  const paths = await selectedPaths(id).catch(() => []);
  const folder = openFolder(id);
  const shown = paths.length ? paths : folder !== undefined ? [folder] : [];
  if (shown.length) await api.reveal(shown).catch(fail);
}

export async function openInFileManager(id: number) {
  const folder = openFolder(id);
  if (folder !== undefined) await api.openFile(folder).catch(fail);
}

export async function openWith(id: number, path?: PathKey) {
  const item = await oneItem(id, path);
  if (item !== undefined) await api.openWith(item).catch(unlessCancelled);
}

export async function runAsAdmin(id: number, path?: PathKey) {
  const item = await oneItem(id, path);
  if (item !== undefined) await api.runAsAdmin(item).catch(unlessCancelled);
}

/** Quick Actions or scripts that apply to all of these, or none if they cannot be read. */
export const actionsFor = (paths: PathKey[]) => (WINDOWS || !paths.length ? Promise.resolve([]) : api.actionsFor(paths).catch(() => []));

export const runAction = (action: string, paths: PathKey[]) => api.runAction(action, paths).catch(fail);

export async function shareItems(id: number) {
  const paths = await selectedPaths(id);
  if (paths.length) await api.share(paths).catch(fail);
}

export async function setWallpaper(id: number, path?: PathKey) {
  const item = await oneItem(id, path);
  if (item === undefined) return;
  try {
    await api.setWallpaper(item);
    notify(t("wallpaperSet"));
  } catch (e) {
    fail(e);
  }
}

/** Shows what a shortcut leads to, in its folder. */
export async function openTargetLocation(id: number, path: PathKey) {
  try {
    const { target } = await api.itemInfo(path);
    if (target === null) return notify(t("noTarget"));
    await openLocation(id, target);
  } catch (e) {
    fail(e);
  }
}

async function refreshDrives() {
  drives.value = await api.drives().catch(() => drives.peek());
  foldersChanged.value++;
}

/** Windows takes its time, and tells the user itself when the drive can go. */
export async function ejectDrive(path: PathKey) {
  try {
    await api.shellVerb({ items: [path] }, "eject");
  } catch (e) {
    return fail(e);
  }
  for (const wait of [1000, 3000]) window.setTimeout(() => void refreshDrives(), wait);
}

export async function mapDrive(disconnect = false) {
  await (disconnect ? api.disconnectDrive() : api.mapDrive()).catch(unlessCancelled);
  await refreshDrives();
}

export const askNetworkLocation = () => void (dialog.value = { type: "networkLocation" });

/**
 * Connects a shared folder or WebDAV site and opens it. Without a drive letter
 * it goes under Network in the navigation pane, so it can be found again.
 * Failures are for the dialog to show.
 */
export async function addNetworkLocation(input: string, letter: string | null) {
  const host = typedServer(input);
  if (!MAC && host && !letter) {
    const address = serverAddress(host);
    await addToNetwork(address);
    dialog.value = null;
    await openNetwork(activeId.peek(), address);
    return;
  }
  const { address, path } = await api.addNetworkLocation(input, letter);
  dialog.value = null;
  if (letter === null) {
    networkPaths.value = { ...networkPaths.peek(), [address]: path };
    await addToNetwork(address);
  }
  await refreshDrives();
  await navigate(activeId.peek(), path);
}

/** Where each location under Network is mounted now, by its address. Windows opens them as they are. */
export const networkPaths = signal<Record<string, PathKey>>({});

export async function refreshNetwork() {
  const saved = (settings.peek()?.network ?? []).filter((address) => !typedServer(address));
  const list = WINDOWS ? saved : [...new Set([...saved, ...Object.keys(networkPaths.peek())])];
  const found = list.length ? await api.networkMounts(list).catch(() => list.map(() => null)) : [];
  const next: Record<string, PathKey> = {};
  list.forEach((address, i) => found[i] && (next[address] = found[i]));
  if (JSON.stringify(next) !== JSON.stringify(networkPaths.peek())) networkPaths.value = next;
}

// The sidebar and the file list can ask for the same server at once.
const pendingShares = new Map<string, ReturnType<typeof api.serverShares>>();
export function listShares(host: string) {
  const key = host.toLowerCase();
  const pending = pendingShares.get(key);
  if (pending) return pending;
  const request = api.serverShares(host).finally(() => pendingShares.delete(key));
  pendingShares.set(key, request);
  return request;
}

/** Connecting may prompt for a password. Expand only the requested share. */
export async function connectShare(address: string) {
  const path = await api.openNetworkLocation(address);
  if (networkPaths.peek()[address] !== path) {
    networkPaths.value = { ...networkPaths.peek(), [address]: path };
    if (!WINDOWS) await refreshDrives();
  }
  return path;
}

export async function openNetwork(id: number, address: string, where: "here" | "tab" | "window" = "here") {
  try {
    const host = typedServer(address);
    if (host && !MAC) {
      const stop = { path: THIS_PC, query: SERVER + host };
      if (where === "tab") await addTab(stop);
      else if (where === "window") await api.windowOpen(stop, null, null);
      else await go(id, stop);
      return;
    }
    const path = await connectShare(address);
    await (where === "tab" ? newTab(path) : where === "window" ? newWindow(path) : navigate(id, path));
  } catch (e) {
    unlessCancelled(e);
  }
}

/** Puts a location under Network, as the dialog does without a drive letter. */
export async function addToNetwork(address: string) {
  await changeNetwork((list) => (list.some((p) => sameNetworkPath(p, address)) ? list : [...list, address]));
  if (!layout.peek().showNetwork) setLayout({ showNetwork: true });
}

/**
 * What under Network an address stands for: a server takes its saved shares
 * with it, or it would stay in the tree after being removed.
 */
export function savedNetwork(address: string, list = settings.peek()?.network ?? []) {
  const host = typedServer(address)?.toLowerCase();
  return list.filter((p) => host ? smbLocation(p)?.host.toLowerCase() === host : sameNetworkPath(p, address));
}

/** Takes a location off Network. The system keeps any password it was given. */
export const removeNetworkLocation = (address: string) =>
  changeNetwork((list) => {
    const gone = savedNetwork(address, list);
    return list.filter((p) => !gone.includes(p));
  });

async function changeNetwork(change: (list: string[]) => string[]) {
  const s = settings.peek();
  if (!s) return;
  const list = s.network ?? [];
  const next = change(list);
  if (JSON.stringify(next) !== JSON.stringify(list)) await saveSettings({ ...s, network: next }).catch(fail);
}

/**
 * Keeps the selected items of a sync provider such as OneDrive on this device,
 * or frees their space. Nothing in them changes, so there is nothing to undo.
 */
export const pinCloud = (id: number, keep: boolean) =>
  working(async () => {
    const items = await selectedPaths(id);
    if (!items.length) return;
    const job = await api.agentStart();
    await finish(id, await track(job, keep ? "keepOnDevice" : "freeUpSpace", () => api.cloudPin(job, items, keep)), null);
  });

/** Opens the navigation pane down to the current folder, as Ctrl+Shift+E does in Explorer. */
export function revealInTree() {
  const tab = active();
  if (tab && (serverOf(tab) || smbLocation(tab.path))) setLayout({ sidebar: true, showNetwork: true });
  else setLayout({ sidebar: true, showThisPc: true });
  reveal.value++;
}

/** The selected items, unless others are given. */
/** `permanent` skips the Recycle Bin, and is always confirmed, as it cannot be undone. */
export function askTrash(id: number, given?: PathKey[], permanent = false) {
  return working(async () => {
    const targets = given ?? (await selectedPaths(id));
    if (!targets.length) return;
    noteRemoved(targets, !permanent);
    const { token, plan } = await api.planTrash(targets, permanent);
    if (!permanent && settings.peek()?.confirmTrash === false && !plan.rejected.length) {
      return runPlan(id, token, "trash", "skip", null, null);
    }
    dialog.value = { type: "trash", token, plan, permanent };
  });
}

async function runPlan(
  id: number, token: number, kind: Job["kind"], onConflict: OnConflict, dest: PathKey | null, cut: PathKey[] | null,
  deleteSources = false,
) {
  const report = await track(token, kind, () => api.runPlan(token, onConflict, deleteSources));
  if (cut && report.movedSources?.length) {
    forgetMoved(report.movedSources);
    await api.clipboardClear(cut, report.movedSources).catch(fail);
    await readClipboard();
  }
  await finish(id, report, dest);
}

export function confirmPlan(d: Extract<Dialog, { type: "paste" | "trash" }>, onConflict: OnConflict) {
  dialog.value = null;
  const id = activeId.peek();
  if (d.type === "trash") return working(() => runPlan(id, d.token, d.permanent ? "delete" : "trash", onConflict, null, null));
  // The dialog said so for originals on a drive without a Recycle Bin.
  return working(() => runPlan(id, d.token, d.plan.mode, onConflict, d.plan.dest, d.cut, d.plan.deletesSources));
}

export function discardPlan(token: number) {
  dialog.value = null;
  void api.discardPlan(token);
}

/** Asks first if this takes anything away. */
export function undo(redo: boolean) {
  return working(async () => {
    const preview = await api.historyPreview(redo);
    if (!preview) return;
    if (preview.recycles.length) dialog.value = { type: "undo", preview, redo };
    else await runUndo(preview, redo);
  });
}

async function runUndo({ id }: Preview, redo: boolean) {
  const report = await track(id, redo ? "redo" : "undo", () => api.historyRun(id, redo));
  for (const [from, to] of report.movedFolders ?? []) await followMove(from, to);
  await finish(activeId.peek(), report, null);
}

export function confirmUndo(preview: Preview, redo: boolean) {
  dialog.value = null;
  return working(() => runUndo(preview, redo));
}

// ---- Explorer's own menu

type ListTarget = Exclude<MenuTarget, "computer">;

/** The selected items, or the folder itself if nothing is selected. */
async function menuTarget(id: number): Promise<ListTarget | null> {
  const tab = getTab(id);
  if (!tab || onDrives(tab)) return null;
  const items = await selectedPaths(id);
  if (items.length) return { items };
  return inFolder(tab) ? { background: tab.path } : null;
}

/** Outside Windows, the details pane stands in for the properties dialog. */
export async function showProperties(id: number) {
  if (!WINDOWS) return openDetails();
  try {
    const target = await menuTarget(id);
    if (target) await api.properties(target);
  } catch (e) {
    fail(e);
  }
}

/** A position in the page, in physical pixels. */
export const physical = (x: number, y: number) => ({
  x: Math.round(x * devicePixelRatio), y: Math.round(y * devicePixelRatio),
});

/** The position is in the page. `extended` adds what Explorer shows with Shift. */
export async function shellMenu(id: number, x: number, y: number, extended = false, preview?: string) {
  if (!WINDOWS) return;
  try {
    const target = await menuTarget(id);
    if (!target) return;
    const chosen = await api.shellMenu(target, { ...physical(x, y), extended, preview });
    if (chosen === "preview" && preview && "items" in target) {
      const now = await selectedPaths(id);
      if (now.length !== 1 || now[0] !== target.items[0]) return notify(t("selectionChanged"));
      return openPreview();
    }
    await afterMenu(id, target, chosen);
  } catch (e) {
    fail(e);
  }
}

async function afterMenu(id: number, target: ListTarget, chosen: Chosen) {
  if (typeof chosen === "string") return;
  if ("created" in chosen) {
    await reload(id, [chosen.created]);
    return startRename(id);
  }
  if ("background" in target) return chosen.own === "newFolder" ? createFolder(id) : undefined;
  // The command is for what the menu was opened on, whatever is selected now.
  const folder = openFolder(id) ?? (await placeAt(target.items[0])).parent;
  const now = await selectedPaths(id);
  if (now.length !== target.items.length || now.some((path, i) => path !== target.items[i])) {
    return notify(t("selectionChanged"));
  }
  const commands: Record<MenuCommand, () => unknown> = {
    open: () => openSelected(id),
    cut: () => toClipboard(id, "move"),
    copy: () => toClipboard(id, "copy"),
    paste: () => paste(id, target.items[0]),
    link: () => folder !== null && createShortcuts(id, target.items, folder),
    delete: () => askTrash(id),
    rename: () => startRename(id),
    newFolder: () => createFolder(id),
  };
  await commands[chosen.own]();
}

/** One folder opens here. Several open in new tabs, next to their files. */
async function openSelected(id: number) {
  const tab = getTab(id);
  if (!tab || tab.listing === null) return;
  const { listing } = tab;
  const rows = await selectedRows([...tab.selected], (start, count) => api.listPage(listing, start, count, null));
  if (rows.length === 1) return openRow(id, rows[0]);
  for (const row of rows) await (row.folder ? newTab(row.path) : openRow(id, row));
}

// ---- Folders in the navigation pane, whatever is selected in the list

export async function placeAt(path: PathKey): Promise<Place> {
  return path === THIS_PC ? thisPc : (await api.places([path]))[0];
}

const placeTarget = ({ path }: Place): MenuTarget => (path === THIS_PC ? "computer" : { items: [path] });

export const placeProperties = (place: Place) => (WINDOWS ? api.properties(placeTarget(place)).catch(fail) : openDetails());

/** Opens the folder first, so that the new one can be named in the list. */
export async function createFolderIn(id: number, path: PathKey) {
  await navigate(id, path);
  const tab = getTab(id);
  if (tab?.path === path && !tab.error) await createFolder(id);
}

export async function placeShellMenu(
  id: number, place: Place, section: Section, x: number, y: number, extended = false,
) {
  const { path, parent } = place;
  const chosen = await api.shellMenu(placeTarget(place), { ...physical(x, y), extended }).catch(fail);
  if (!chosen || typeof chosen === "string" || !("own" in chosen)) return;
  const unlessFixed = (run: () => unknown) => () => (isFixed(place) ? notify(t("fixedPlace")) : run());
  const commands: Record<MenuCommand, () => unknown> = {
    open: () => navigate(id, path),
    cut: unlessFixed(() => toClipboard(id, "move", [path])),
    copy: () => toClipboard(id, "copy", [path]),
    paste: () => paste(id, path),
    link: () => parent !== null && createShortcuts(id, [path], parent),
    delete: unlessFixed(() => askTrash(id, [path])),
    rename: unlessFixed(() => startRenamePlace(place, section)),
    newFolder: () => createFolderIn(id, path),
  };
  await commands[chosen.own]();
}

// ---- AI

/** Checks the disk before pointing at an item from an answer. */
export async function showAnswerItem(id: number, scan: number, node: number) {
  if (getTab(id)?.scan?.scan !== scan) return notify(t("aiOutdated"));
  try {
    const presence = await api.scanPresence(scan, node);
    if (getTab(id)?.scan?.scan !== scan) return;
    if (presence === "missing") notify(t("aiMissing"));
    else if (presence === "changed") notify(t("aiChanged"));
  } catch (e) {
    if (getTab(id)?.scan?.scan !== scan) return;
    fail(e);
  }
  await selectNode(id, node);
}

// ---- Assistant

/** Shows the assistant, and starts typing or sends `text` if there is one. */
export function openAssistant(text?: string) {
  const id = activeId.peek();
  closeOtherPanels("assistant");
  setLayout({ assistant: true });
  if (text && settings.peek()?.ai.enabled) void askAgent(id, text);
  else {
    if (text) patch(id, { prompt: text });
    requestAnimationFrame(() => document.getElementById("prompt")?.focus());
  }
}

export function toggleAssistant() {
  if (!layout.peek().assistant) return openAssistant();
  setLayout({ assistant: false });
  document.getElementById("list")?.focus();
}

/** Makes files or folders, from anywhere, what the assistant works on. */
export async function attach(id: number, paths: PathKey[]) {
  const places = await api.places(paths);
  const tab = getTab(id);
  if (!tab) return;
  const added = places.filter((p) => !tab.attached.some((a) => a.path === p.path));
  patch(id, { attached: [...tab.attached, ...added] });
  openAssistant();
}

function patchMessage(id: number, message: number, change: Partial<Message>) {
  const chat = getTab(id)?.chat.map((m) => (m.id === message ? { ...m, ...change } : m));
  if (chat) patch(id, { chat });
}

function patchAgent(id: number, change: Partial<Agent>) {
  const agent = getTab(id)?.agent;
  if (agent) patch(id, { agent: { ...agent, ...change } });
}

/** An exchange as the model is reminded of it: what was made, or else what the user turned down. */
export function remember({ user, reply }: Pick<Message, "user" | "reply">): Turn {
  const batches = reply?.batches ?? [];
  const made = batches.filter((b) => !b.declined);
  const applied = made.some((b) => b.done > 0);
  const steps = applied ? made.flatMap((b) => b.picked.map((i) => b.plan.steps[i])) : batches.flatMap((b) => b.plan.steps);
  const plan = reply?.plan.map((p) => `[${p.done ? "x" : " "}] ${p.step}`).join("; ");
  const text = (reply?.text ?? "") + (plan ? `\nPlan: ${plan}` : "");
  return { user, reply: text, changes: steps.slice(0, 30).map(describeStep), applied };
}

/** Past this many exchanges not yet summed up, the older ones are summed up first. */
export const COMPACT_AT = 8;
/** Exchanges that stay as they are when the rest is summed up. */
export const KEEP_RECENT = 4;
/**
 * Exchanges kept in a tab. Each holds every change it suggested, and those
 * this far back are long summed up, so the model no longer needs them.
 */
export const MAX_CHAT = 30;

/**
 * The exchanges in `root` that the summary does not cover yet, and those of
 * them to sum up now: the older ones once there are too many, or all but
 * the last when asked.
 */
export function toCompact(chat: Message[], summary: ChatSummary | null, root: PathKey, all = false) {
  const upTo = summary?.root === root ? summary.upTo : 0;
  const open = chat.filter((m) => m.reply && m.root === root && m.id > upTo);
  const keep = all ? 1 : KEEP_RECENT;
  return { open, old: all || open.length > COMPACT_AT ? open.slice(0, Math.max(0, open.length - keep)) : [] };
}

/** Sums up `old` with the summary before it. On failure the chat goes on without. */
async function compact(id: number, job: number, root: PathKey, old: Message[]): Promise<ChatSummary | null> {
  const before = getTab(id)?.summary;
  const prior = before?.root === root ? before.text : "";
  patch(id, { compacting: true });
  try {
    const text = await api.agentCompact(job, prior, old.map(remember), locale.peek() === "ko");
    const summary = { root, text, upTo: old.at(-1)!.id };
    patch(id, { summary });
    return summary;
  } catch (e) {
    if (asError(e).code === "cancelled") throw e;
    return before?.root === root ? before : null;
  } finally {
    patch(id, { compacting: false });
  }
}

/** Whether the assistant makes changes without asking. What goes to the Recycle Bin is always asked about. */
export async function setAutoApply(on: boolean) {
  const s = settings.peek();
  if (s && s.ai.autoApply !== on) await saveSettings({ ...s, ai: { ...s.ai, autoApply: on } });
}

/** `/clear` and `/new` start over, `/compact` sums up the chat so far, `/auto` turns asking before changes off or on. */
function chatCommand(id: number, text: string): boolean {
  const word = text.trim().toLowerCase();
  if (word === "/clear" || word === "/new") {
    clearChat(id);
    return true;
  }
  if (word === "/compact") {
    patch(id, { prompt: "" });
    void compactChat(id).catch(fail);
    return true;
  }
  if (word === "/auto") {
    const on = !settings.peek()?.ai.autoApply;
    patch(id, { prompt: "" });
    void setAutoApply(on).then(() => notify(t(on ? "agentAutoOn" : "agentAutoOff")), fail);
    return true;
  }
  return false;
}

/** Sums up the chat in the open folder so far, all but the last exchange. */
export async function compactChat(id: number) {
  const tab = getTab(id);
  if (!tab || tab.agent) return;
  const { old } = toCompact(tab.chat, tab.summary, tab.path, true);
  if (!old.length) return notify(t("agentNothingToCompact"));
  const current = begin(id, "agent");
  patch(id, { agent: idle });
  try {
    const job = await api.agentStart();
    if (!current()) return;
    patch(id, { agent: { ...idle, job } });
    if (!(await compact(id, job, tab.path, old))) notify(t("agentCompactFailed"));
  } finally {
    if (current()) {
      patch(id, { agent: null });
      sendQueued(id, false);
    }
  }
}

/** Shows what the assistant changed, in every tab, and follows folders that went elsewhere. */
async function afterChanges(id: number, moved: [PathKey, PathKey][]) {
  // What was dropped on the chat may be somewhere else by now.
  patch(id, { attached: [] });
  for (const [from, to] of moved) await followMove(from, to);
  await relist(id);
  void emit("operated", thisWindow()).catch(fail);
  await afterOperation();
}

/**
 * Asks about the open folder. The assistant looks, makes the changes the
 * user agrees to, and goes on until it is done. While it works, further
 * requests wait their turn.
 */
export async function askAgent(id: number, text: string) {
  const user = text.trim();
  if (chatCommand(id, user)) return;
  const tab = getTab(id);
  if (!tab || !user || !inFolder(tab) || tab.error) return;
  if (tab.agent) return patch(id, { queued: [...tab.queued, { text: user, root: tab.path }], prompt: "" });
  const current = begin(id, "agent");
  const root = tab.path;
  const { open, old } = toCompact(tab.chat, tab.summary, root);
  const message = (tab.chat.at(-1)?.id ?? 0) + 1;
  const asked: Message = { id: message, root, user, reply: null, error: null };
  patch(id, { chat: [...tab.chat, asked].slice(-MAX_CHAT), prompt: "", agent: idle });
  let timer: ReturnType<typeof setInterval> | undefined;
  let failed = false;
  // Changes already shown in the folder.
  let shown = 0;
  const show = (trail: AgentEvent[]) => {
    const changes = trail.flatMap((e) => (e.type === "changes" ? [e] : []));
    for (const made of changes.slice(shown)) if (made.done) void afterChanges(id, made.moved).catch(fail);
    shown = Math.max(shown, changes.length);
  };
  try {
    let scope = tab.attached.map((p) => p.path);
    if (!scope.length && tab.onlySelected && tab.selected.size) {
      scope = tab.listing === null ? [] : await api.listPaths(tab.listing, [...tab.selected]);
      // With fewer items, or none, more could change than the user has chosen.
      if (scope.length !== tab.selected.size) throw { code: "expired", detail: "" };
    }
    const job = await api.agentStart();
    if (!current()) return;
    patch(id, { agent: { ...idle, job } });
    const summary = old.length ? await compact(id, job, root, old) : getTab(id)?.summary;
    if (!current()) return;
    const known = summary?.root === root ? summary : null;
    const turns = open.filter((m) => m.id > (known?.upTo ?? 0)).map(remember);
    let asking = false;
    // Events only ever get added, so each look asks for the new ones alone.
    let trail: AgentEvent[] = [];
    const follow = async () => {
      if (asking) return;
      asking = true;
      try {
        const status = await api.jobStatus(job, trail.length);
        const now = getTab(id)?.agent;
        if (!status || now?.job !== job || !current()) return;
        if (status.trail?.length) {
          trail = [...trail, ...status.trail];
          show(trail);
        }
        const deciding = !!status.pending && now.decided === decisions(trail);
        let pending = status.pending ? now.pending : null;
        if (status.pending && !pending && !deciding) pending = await api.agentPending(job);
        const agent = getTab(id)?.agent;
        if (agent?.job !== job || !current()) return;
        const plan = status.plan ?? [];
        const change: Partial<Agent> = {
          current: status.current, writing: status.writing ?? "",
          plan: JSON.stringify(plan) === JSON.stringify(agent.plan) ? agent.plan : plan, trail, pending,
          off: pending && pending === now.pending ? agent.off : agent.off.length ? [] : agent.off,
          decided: deciding ? now.decided : null,
        };
        // Most looks find nothing new, and the chat need not be drawn again for them.
        if (Object.entries(change).some(([key, value]) => agent[key as keyof Agent] !== value)) patchAgent(id, change);
      } catch {
        // The job is over, or the next look will tell.
      } finally {
        asking = false;
      }
    };
    timer = setInterval(() => void follow(), 120);
    const reply = await api.agentAsk(job, root, scope, user, locale.peek() === "ko", turns, known?.text ?? null);
    show(reply.trail);
    failed = !!reply.stopped;
    if (current()) patchMessage(id, message, { reply, error: reply.stopped ?? null });
  } catch (e) {
    failed = true;
    if (current()) patchMessage(id, message, { error: asError(e) });
  } finally {
    clearInterval(timer);
    if (current()) {
      patch(id, { agent: null });
      sendQueued(id, failed);
    }
  }
}

const decisions = (trail: AgentEvent[]) => trail.filter((e) => e.type === "changes").length;

/** What is typed to the assistant, after the requests that waited and now go back there. */
const unsent = (tab: Tab) => [...tab.queued.map((q) => q.text), tab.prompt].filter((x) => x.trim()).join("\n");

/**
 * Sends the next waiting request. After a failure they go back to where they were typed, as they would likely fail too,
 * and so they do once another folder is open than the one they were about.
 */
function sendQueued(id: number, failed: boolean) {
  const tab = getTab(id);
  if (!tab?.queued.length) return;
  const [next, ...rest] = tab.queued;
  const elsewhere = !inFolder(tab) || !!tab.error || next.root !== tab.path;
  if (failed || elsewhere) {
    patch(id, { queued: [], prompt: unsent(tab) });
    if (!failed) notify(t("agentQueueReturned"));
    return;
  }
  patch(id, { queued: rest });
  void askAgent(id, next.text);
}

/** Makes exactly the suggested changes that are still ticked, or none of them, which ends the request. */
export function decideAgent(id: number, accept: boolean) {
  const agent = getTab(id)?.agent;
  if (!agent?.pending || agent.job === null) return;
  const off = new Set(agent.off);
  const picked = agent.pending.steps.flatMap((_, i) => (off.has(i) ? [] : [i]));
  if (accept && !picked.length) return;
  patchAgent(id, { pending: null, off: [], decided: decisions(agent.trail) });
  void api.agentDecide(agent.job, accept ? picked : null).catch(fail);
}

/** Ticks or unticks steps of the changes that wait for a decision. */
export function tickAgent(id: number, indices: number[], on: boolean) {
  const agent = getTab(id)?.agent;
  if (!agent?.pending) return;
  const off = new Set(agent.off);
  for (const i of indices) {
    if (on) off.delete(i);
    else off.add(i);
  }
  patchAgent(id, { off: [...off] });
}

/** Changes already made stay. Requests that were waiting go back to where they were typed. */
export function stopAgent(id: number) {
  const tab = getTab(id);
  if (!tab?.agent) return;
  begin(id, "agent");
  if (tab.agent.job !== null) void api.jobCancel(tab.agent.job).catch(fail);
  const waiting = tab.chat.find((m) => !m.reply && !m.error);
  if (waiting) patchMessage(id, waiting.id, { error: { code: "cancelled", detail: "" } });
  patch(id, { agent: null, queued: [], prompt: unsent(tab) });
}

export function clearChat(id: number) {
  if (!getTab(id)) return;
  stopAgent(id);
  patch(id, { chat: [], summary: null, prompt: "", queued: [] });
  document.getElementById("prompt")?.focus();
}

/** Saves a document. What it replaces goes to the Recycle Bin, and undo brings it back. */
export async function saveText(path: PathKey, revision: string, text: string, encoding: TextEncoding) {
  const next = await api.saveTextEditor(path, revision, text, encoding);
  void emit("operated", thisWindow()).catch(fail);
  history.value = await api.historyAvailable().catch(() => history.peek());
  return next;
}

/** Writes a new text file, numbered if the name is taken; undo takes it away. */
export async function createText(path: PathKey, text: string, encoding: TextEncoding) {
  const made = await api.createTextFile(path, text, encoding);
  void emit("operated", thisWindow()).catch(fail);
  history.value = await api.historyAvailable().catch(() => history.peek());
  return made;
}

/** Saves an image edited in the preview pane. False if it was not saved. */
export async function saveEditedImage(id: number, path: PathKey, bytes: Uint8Array, as: Parameters<typeof api.saveImage>[2]) {
  let saved = false;
  await working(async () => {
    await finish(id, await api.saveImage(path, bytes, as), openFolder(id) ?? null);
    notify(t("imageSaved"));
    saved = true;
  });
  return saved;
}

// ---- Updates

export type UpdateState =
  | { state: "idle" | "checking" | "current" }
  /** `notice` shows it outside the settings, after the check at startup. */
  | { state: "available"; update: Update; notice: boolean }
  | { state: "installing"; update: Update; status: Status | null }
  /** With `update` when it was found but could not be downloaded. */
  | { state: "failed"; error: AppError; update?: Update };
export const updateState = signal<UpdateState>({ state: "idle" });
export const portable = signal(false);
export const storeEdition = signal(false);
export const flatpakEdition = signal(false);
export const appVersion = signal("");

/** At startup, `quiet` ignores failures and shows a found release as a notice. */
export async function checkUpdate(quiet = false) {
  const { state } = updateState.peek();
  if (state === "checking" || state === "installing") return;
  updateState.value = { state: "checking" };
  try {
    const update = await api.updateCheck();
    updateState.value = update ? { state: "available", update, notice: quiet } : { state: "current" };
  } catch (e) {
    updateState.value = quiet ? { state: "idle" } : { state: "failed", error: asError(e) };
  }
}

export function dismissUpdate() {
  const now = updateState.peek();
  if (now.state === "available") updateState.value = { ...now, notice: false };
  else if (now.state === "failed" && now.update) updateState.value = { state: "failed", error: now.error };
}

/** For networks the app cannot get through, such as some company proxies. */
export function updateInBrowser() {
  const now = updateState.peek();
  const page = now.state === "available" || now.state === "failed" ? now.update?.page || null : null;
  void api.updatePage(page).catch(fail);
}

export const diagnosingUpdate = signal(false);

/** A report of the proxy and the GitHub hosts, with the failure, for a company's IT. */
export async function copyUpdateDiagnosis() {
  if (diagnosingUpdate.peek()) return;
  diagnosingUpdate.value = true;
  try {
    const now = updateState.peek();
    const error = now.state === "failed" ? `Error: ${now.error.code} ${now.error.detail}`.trim() + "\n" : "";
    const report = await api.updateDiagnose();
    await navigator.clipboard.writeText(`${report}${error}`);
    notify(t("updateDiagnosisCopied"));
  } catch (e) {
    fail(e);
  } finally {
    diagnosingUpdate.value = false;
  }
}

/** The app closes once the installer has started. */
export async function installUpdate() {
  const now = updateState.peek();
  if (now.state !== "available") return;
  const { update } = now;
  updateState.value = { state: "installing", update, status: null };
  let timer = 0;
  try {
    const id = await api.agentStart();
    timer = window.setInterval(async () => {
      const status = await api.jobStatus(id).catch(() => null);
      if (status && updateState.peek().state === "installing") updateState.value = { state: "installing", update, status };
    }, 300);
    await api.updateInstall(id, update);
  } catch (e) {
    updateState.value = { state: "failed", error: asError(e), update };
  } finally {
    clearInterval(timer);
  }
}
