/** One thing a key can do. What it does lives in `App.tsx`, under the same id. */
export interface KeyCommand {
  id: string;
  label: string;
  group: "Files" | "Go" | "View" | "Tabs and panes" | "Perli";
  /** The keys it starts with, like `Ctrl+Shift+C`. Any of them will do. */
  keys: string[];
  /** `list`: only with the file list in focus, and once per press. `free`: not while typing. */
  where?: "list" | "free";
  /** Shown in the key sheet, but it lives with the part that uses it and can't be changed. */
  fixed?: true;
  /** Left out of the command palette, where a row of nine would only be noise. */
  quiet?: true;
}

const nine = [1, 2, 3, 4, 5, 6, 7, 8, 9];

export const KEYS: KeyCommand[] = [
  { id: "copy", label: "Copy", group: "Files", keys: ["Ctrl+C"], where: "list" },
  { id: "cut", label: "Cut", group: "Files", keys: ["Ctrl+X"], where: "list" },
  { id: "paste", label: "Paste", group: "Files", keys: ["Ctrl+V"], where: "list" },
  { id: "duplicate", label: "Duplicate", group: "Files", keys: ["Ctrl+D"], where: "list" },
  { id: "copyPath", label: "Copy path", group: "Files", keys: ["Ctrl+Shift+C"], where: "list" },
  { id: "compare", label: "Compare two files", group: "Files", keys: ["Ctrl+Shift+D"], where: "list" },
  { id: "rename", label: "Rename", group: "Files", keys: ["F2"], where: "list" },
  { id: "delete", label: "Delete", group: "Files", keys: ["Delete"], where: "list" },
  { id: "deleteForGood", label: "Delete permanently", group: "Files", keys: ["Shift+Delete"], where: "list" },
  { id: "newFolder", label: "New folder", group: "Files", keys: ["Ctrl+Shift+N"], where: "list" },
  { id: "newFolderWith", label: "New folder with selection", group: "Files", keys: ["Ctrl+Shift+G"], where: "list" },
  { id: "newFile", label: "New file", group: "Files", keys: ["Ctrl+N"], where: "list" },
  { id: "properties", label: "Properties", group: "Files", keys: ["Alt+Enter"], where: "list" },
  { id: "share", label: "Share", group: "Files", keys: [], where: "list" },
  { id: "shelve", label: "Put on the shelf", group: "Files", keys: ["Ctrl+Shift+S"], where: "list" },
  { id: "copyToOther", label: "Copy to other pane", group: "Files", keys: ["F7"], where: "list" },
  { id: "moveToOther", label: "Move to other pane", group: "Files", keys: ["F8"], where: "list" },
  { id: "undo", label: "Undo", group: "Files", keys: ["Ctrl+Z"], where: "list" },
  { id: "redo", label: "Redo", group: "Files", keys: ["Ctrl+Y"], where: "list" },
  { id: "activity", label: "Activity log", group: "Files", keys: ["Ctrl+Shift+H"] },
  ...nine.map(
    (tag): KeyCommand => ({ id: `tag-${tag}`, label: `Tag with tag ${tag}`, group: "Files", keys: [`Alt+${tag}`], where: "list", quiet: true }),
  ),
  { id: "diskMap", label: "Space", group: "View", keys: ["Ctrl+Shift+M"] },
  { id: "timeRiver", label: "Time river", group: "View", keys: ["Ctrl+Shift+Y"] },
  { id: "twins", label: "Twins", group: "View", keys: ["Ctrl+Shift+U"] },
  { id: "colourWall", label: "Colour wall", group: "View", keys: [] },
  { id: "toFileDialog", label: "Send folder to file dialog (experimental)", group: "Go", keys: ["Ctrl+Shift+O"] },
  { id: "open", label: "Open", group: "Files", keys: ["Enter"], fixed: true },
  { id: "preview", label: "Quick preview", group: "Files", keys: ["Space"], fixed: true },
  { id: "selectAll", label: "Select all", group: "Files", keys: ["Ctrl+A"], fixed: true },

  { id: "back", label: "Back", group: "Go", keys: ["Alt+Left"] },
  { id: "forward", label: "Forward", group: "Go", keys: ["Alt+Right"] },
  { id: "up", label: "Up", group: "Go", keys: ["Alt+Up", "Backspace"], where: "free" },
  { id: "home", label: "Go home", group: "Go", keys: ["Alt+Home"] },
  { id: "homePage", label: "Home page", group: "Go", keys: ["Alt+Shift+Home"] },
  { id: "games", label: "Games", group: "Go", keys: [] },
  { id: "path", label: "Go to path", group: "Go", keys: ["Ctrl+L", "Alt+D"] },
  { id: "search", label: "Search", group: "Go", keys: ["Ctrl+F"] },
  { id: "refresh", label: "Refresh", group: "Go", keys: ["F5"] },
  { id: "terminal", label: "Open in terminal", group: "Go", keys: ["Ctrl+`"] },
  ...nine.map(
    (place): KeyCommand => ({ id: `pinned-${place}`, label: `Go to pinned place ${place}`, group: "Go", keys: [`Ctrl+Shift+${place}`], quiet: true }),
  ),

  { id: "list", label: "List view", group: "View", keys: ["Alt+Shift+1"] },
  { id: "grid", label: "Grid view", group: "View", keys: ["Alt+Shift+2"] },
  { id: "gallery", label: "Gallery view", group: "View", keys: ["Alt+Shift+3"] },
  { id: "columns", label: "Column view", group: "View", keys: ["Alt+Shift+4"] },
  // Not while typing: AltGr is Ctrl+Alt, and AltGr+L types a letter on some keyboards.
  { id: "lockView", label: "Lock this folder's view", group: "View", keys: ["Ctrl+Alt+L"], where: "free" },
  { id: "largerTiles", label: "Larger tiles", group: "View", keys: ["Ctrl+=", "Ctrl+Shift+="] },
  { id: "smallerTiles", label: "Smaller tiles", group: "View", keys: ["Ctrl+-"] },
  { id: "hidden", label: "Show hidden files", group: "View", keys: ["Ctrl+H"] },
  { id: "systemFiles", label: "Show protected system files", group: "View", keys: [] },
  { id: "importQuickAccess", label: "Pin File Explorer's Quick access folders", group: "Go", keys: [] },
  { id: "filter", label: "Quick filters", group: "View", keys: ["Ctrl+Shift+F"] },
  { id: "filterMore", label: "Filter by more…", group: "View", keys: [] },
  { id: "selectPattern", label: "Select by pattern", group: "View", keys: ["Ctrl+Shift+A"] },
  { id: "invertSelection", label: "Invert selection", group: "View", keys: [] },
  { id: "details", label: "Details panel", group: "View", keys: ["Alt+Shift+P"] },
  { id: "previewPane", label: "Preview pane", group: "View", keys: ["Alt+P"] },
  { id: "widerPreview", label: "Wider preview pane", group: "View", keys: [] },
  { id: "narrowerPreview", label: "Narrower preview pane", group: "View", keys: [] },
  { id: "sidebar", label: "Keep sidebar open", group: "View", keys: ["Ctrl+B"], where: "free" },
  { id: "fullScreen", label: "Full screen", group: "View", keys: ["F11"] },
  { id: "shelf", label: "Show the shelf", group: "View", keys: ["Ctrl+Shift+E"] },

  { id: "newTab", label: "New tab", group: "Tabs and panes", keys: ["Ctrl+T"] },
  { id: "backgroundTab", label: "Open in background tab", group: "Tabs and panes", keys: ["Ctrl+Enter"], where: "list" },
  { id: "openToSide", label: "Open to side", group: "Tabs and panes", keys: ["Ctrl+Shift+Enter"], where: "list" },
  { id: "close", label: "Close", group: "Tabs and panes", keys: ["Ctrl+W"] },
  { id: "reopen", label: "Reopen closed tab", group: "Tabs and panes", keys: ["Ctrl+Shift+T"] },
  { id: "duplicateTab", label: "Duplicate tab", group: "Tabs and panes", keys: ["Ctrl+Shift+K"] },
  { id: "pinTab", label: "Pin tab", group: "Tabs and panes", keys: [] },
  { id: "tabToWindow", label: "Move to new window", group: "Tabs and panes", keys: [] },
  { id: "gatherWindows", label: "Bring all windows into one", group: "Tabs and panes", keys: [] },
  { id: "reopenWindow", label: "Reopen closed window", group: "Tabs and panes", keys: [] },
  { id: "split", label: "Split view", group: "Tabs and panes", keys: ["Ctrl+\\"] },
  { id: "otherPane", label: "Go to the other pane", group: "Tabs and panes", keys: ["F6"] },
  { id: "stackPanes", label: "Stack or unstack panes", group: "Tabs and panes", keys: [] },
  { id: "linkPanes", label: "Link or unlink panes", group: "Tabs and panes", keys: [] },
  { id: "mirrorPane", label: "Same folder in other pane", group: "Tabs and panes", keys: [] },
  { id: "tabSearch", label: "Search tabs", group: "Tabs and panes", keys: ["Ctrl+Shift+L"] },
  // Ctrl+Alt is AltGr on some keyboards, which types into a text box.
  { id: "workspaces", label: "Switch workspace", group: "Tabs and panes", keys: ["Ctrl+Alt+W"], where: "free" },
  { id: "nextWorkspace", label: "Next workspace", group: "Tabs and panes", keys: ["Ctrl+Alt+PageDown"], where: "free" },
  { id: "previousWorkspace", label: "Previous workspace", group: "Tabs and panes", keys: ["Ctrl+Alt+PageUp"], where: "free" },
  { id: "nextTab", label: "Next tab", group: "Tabs and panes", keys: ["Ctrl+Tab", "Ctrl+PageDown"] },
  { id: "previousTab", label: "Previous tab", group: "Tabs and panes", keys: ["Ctrl+Shift+Tab", "Ctrl+PageUp"] },
  ...nine.map(
    (tab): KeyCommand => ({ id: `tab-${tab}`, label: `Go to tab ${tab}`, group: "Tabs and panes", keys: [`Ctrl+${tab}`], quiet: true }),
  ),

  { id: "palette", label: "Command palette", group: "Perli", keys: ["Ctrl+P"], fixed: true },
  { id: "settings", label: "Settings", group: "Perli", keys: ["Ctrl+,"] },
  { id: "keys", label: "Keyboard shortcuts", group: "Perli", keys: ["F1"] },
  { id: "closeFully", label: "Close without staying ready", group: "Perli", keys: [] },
];

const NAMES: Record<string, string> = {
  " ": "Space",
  ArrowLeft: "Left",
  ArrowRight: "Right",
  ArrowUp: "Up",
  ArrowDown: "Down",
  "+": "=",
  Escape: "Esc",
};
const MODIFIERS = ["Control", "Shift", "Alt", "Meta", "AltGraph"];

/**
 * The keys held, as text like `Ctrl+Shift+C`. Empty for a modifier alone. Digits and the key
 * left of 1 are read by where they sit, because Shift and the keyboard's language change what
 * they type.
 */
export function comboOf(event: Pick<KeyboardEvent, "key" | "code" | "ctrlKey" | "altKey" | "shiftKey">) {
  if (MODIFIERS.includes(event.key)) return "";
  const digit = /^Digit(\d)$/.exec(event.code)?.[1];
  const key = digit ?? (event.code === "Backquote" ? "`" : (NAMES[event.key] ?? (event.key.length === 1 ? event.key.toUpperCase() : event.key)));
  return [event.ctrlKey && "Ctrl", event.altKey && "Alt", event.shiftKey && "Shift", key].filter(Boolean).join("+");
}

/** The user's own keys, by command id. A command not in here keeps the keys it started with. */
export type Overrides = Record<string, string[]>;

export const keysOf = (command: KeyCommand, overrides: Overrides) => overrides[command.id] ?? command.keys;

/** The list moves its cursor on these first, so a command on one would act on the next row. */
const MOVES = ["Up", "Down", "Left", "Right", "Home", "End", "PageUp", "PageDown"];
const MOVING: KeyCommand = { id: "move", label: "moving through the list", group: "Files", keys: [], fixed: true, quiet: true };

function movesInList(combo: string) {
  const parts = combo.split("+");
  const key = parts.pop()!;
  // Ctrl+PageUp and Ctrl+PageDown change tabs, which the list leaves alone.
  const tabbing = parts.includes("Ctrl") && key.startsWith("Page");
  return MOVES.includes(key) && parts.every((part) => part === "Ctrl" || part === "Shift") && !tabbing;
}

/** Keys Perli keeps for itself, so no command can take them. */
export const taken = (table: KeyCommand[], combo: string) =>
  table.find((command) => command.fixed && command.keys.includes(combo)) ?? (movesInList(combo) ? MOVING : undefined);

/** Which command each combo starts. A fixed command's keys are not in here, nor kept ones saved before. */
export function bound(table: KeyCommand[], overrides: Overrides) {
  const found = new Map<string, KeyCommand>();
  for (const command of table) {
    if (command.fixed) continue;
    for (const combo of keysOf(command, overrides)) if (!found.has(combo) && !movesInList(combo)) found.set(combo, command);
  }
  return found;
}

/** `keys` become `id`'s own, and are taken from whatever else had them. */
function given(table: KeyCommand[], overrides: Overrides, id: string, keys: string[]): Overrides {
  const next: Overrides = { ...overrides };
  for (const command of table) {
    const had = keysOf(command, overrides);
    if (command.id !== id && !command.fixed && had.some((key) => keys.includes(key))) {
      next[command.id] = had.filter((key) => !keys.includes(key));
    }
  }
  return next;
}

/** `combo` becomes the only key of `id`, and is taken from whatever had it. */
export function rebound(table: KeyCommand[], overrides: Overrides, id: string, combo: string): Overrides {
  return { ...given(table, overrides, id, [combo]), [id]: [combo] };
}

/** `keys` become `id`'s own, and are taken from whatever else had them. */
export function withKeys(table: KeyCommand[], overrides: Overrides, id: string, keys: string[]): Overrides {
  return { ...given(table, overrides, id, keys), [id]: keys };
}

/**
 * A scope's keys laid over the keys beneath it. A key the scope gives a command is taken from
 * whatever had it beneath, so the nearer scope always wins.
 */
export function layered(table: KeyCommand[], below: Overrides, top: Overrides): Overrides {
  const claimed = new Set(Object.values(top).flat());
  const next: Overrides = { ...below, ...top };
  for (const command of table) {
    if (command.id in top || command.fixed) continue;
    const had = keysOf(command, below);
    if (had.some((key) => claimed.has(key))) next[command.id] = had.filter((key) => !claimed.has(key));
  }
  return next;
}

/** `id` gets the keys it started with back, taking them from whatever had them since. */
export function reset(table: KeyCommand[], overrides: Overrides, id: string): Overrides {
  const { [id]: _gone, ...rest } = overrides;
  const start = table.find((command) => command.id === id)?.keys ?? [];
  return given(table, rest, id, start);
}

/** Only the overrides of commands in `table`, each a list of keys, from what was saved or read in. */
export function cleanOverrides(table: KeyCommand[], value: unknown): Overrides {
  if (!value || typeof value !== "object" || Array.isArray(value)) return {};
  const entries = Object.entries(value).filter(
    ([id, keys]) => table.some((command) => command.id === id) && Array.isArray(keys) && keys.every((key) => typeof key === "string"),
  );
  return Object.fromEntries(entries);
}

const sameKeys = (a: string[], b: string[]) => a.length === b.length && a.every((key, index) => key === b[index]);

/**
 * What `next` changes from `below`: a scope's own overrides, laid over the keys beneath it. A key
 * moved from another command counts too, so that command loses it in the scope alone.
 */
export function changedFrom(table: KeyCommand[], below: Overrides, next: Overrides): Overrides {
  return Object.fromEntries(
    table.flatMap((command) => {
      const now = keysOf(command, next);
      return sameKeys(keysOf(command, below), now) ? [] : [[command.id, now] as const];
    }),
  );
}

/** A folder's own keys, which hold in the folders inside it too. `path` is as it was shown. */
export interface FolderKeys {
  keys: Overrides;
  below: true;
  path: string;
}

/** Each usable entry of a saved map of scopes. */
function cleanMap<T>(value: unknown, clean: (one: unknown) => T | undefined): Record<string, T> {
  if (!value || typeof value !== "object" || Array.isArray(value)) return {};
  return Object.fromEntries(
    Object.entries(value).flatMap(([key, one]) => {
      const kept = clean(one);
      return kept === undefined ? [] : [[key, kept] as const];
    }),
  );
}

export const cleanFolderKeys = (table: KeyCommand[], value: unknown) =>
  cleanMap(value, (one): FolderKeys | undefined => {
    const entry = one as Partial<FolderKeys> | null;
    return typeof entry?.path === "string" ? { keys: cleanOverrides(table, entry.keys), below: true, path: entry.path } : undefined;
  });
export const cleanWorkspaceKeys = (table: KeyCommand[], value: unknown) => cleanMap(value, (one) => cleanOverrides(table, one));

/** Keys written to a file: the ones set everywhere, each workspace's and each folder's. */
export interface KeysFile {
  perli: "keys";
  keys: Overrides;
  workspaces: Record<string, Overrides>;
  folders: Record<string, FolderKeys>;
}

/** A keys file as far as usable, or nothing when it is no keys file. */
export function parseKeysFile(table: KeyCommand[], text: string): KeysFile | undefined {
  try {
    const value = JSON.parse(text);
    if (value?.perli !== "keys") return undefined;
    return {
      perli: "keys",
      keys: cleanOverrides(table, value.keys),
      workspaces: cleanWorkspaceKeys(table, value.workspaces),
      folders: cleanFolderKeys(table, value.folders),
    };
  } catch {
    return undefined;
  }
}
