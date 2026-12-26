import { getCurrentWebview } from "@tauri-apps/api/webview";
import { Effect, getCurrentWindow } from "@tauri-apps/api/window";
import { createEffect, createSignal, For, on, onCleanup, onMount, Show } from "solid-js";
import { archiveCacheSize, clearArchiveCache, createTag, fetchPictureFile, isDefaultApp, listTags, restoreTagged, setDefaultApp, taggedFiles, terminals, openFile, problemLog } from "../../api";
import type { Tag, Terminal } from "../../api";
import { ColorField, Switch } from "../../ui/Controls";
import { formatSize } from "../../ui/format";
import { morph } from "../../ui/morph";
import {
  dateForm,
  folderSizes,
  hoverCards,
  onePerDrive,
  setOnePerDrive,
  setVerifyCopies,
  verifyCopies,
  inlineFolders,
  setInlineFolders,
  openInWindow,
  pictureWall,
  setPictureWall,
  picturesInGallery,
  setPicturesInGallery,
  setViewLocks,
  viewLocks,
  lockView,
  newTabOpens,
  setNewTabOpens,
  newTabFolder,
  newTabPlace,
  setNewTabPlace,
  setSizeBars,
  sizeBars,
  ageDim,
  setAgeDim,
  ROW_HEIGHTS,
  rowDensity,
  selectionBar,
  setDateForm,
  setHoverCards,
  setOpenInWindow,
  setStayReady,
  stayReady,
  setRowDensity,
  setSelectionBar,
  setStatusBar,
  setWindowsIcons,
  setTerminalChoice,
  setUpOnDoubleClick,
  setGitBadges,
  showHidden,
  showSystem,
  statusBar,
  terminalChoice,
  TERMINAL_NAMES,
  upOnDoubleClick,
  gitBadges,
  windowsIcons,
  type DateForm,
  type Density,
} from "../filelist/prefs";
import { counted } from "../dialogs/parts";
import { openSettingsFile, pick, PICTURE_TYPES, saveSettingsFile } from "../dialogs/Picker";
import { keyText } from "../keys/keybinds";
import { TemplateSettings } from "./TemplateSettings";
import { baseName } from "../navigation/path";
import { VIEWER_SETTINGS } from "../preview/viewerPrefs";
import { bookmarksCompact, setBookmarksCompact, setSidebarOpen, sidebarOpen } from "../sidebar/saved";
import { rememberRecent, setRememberRecent } from "../reach/reach";
import { TagSettings } from "../tags/TagSettings";
import { IconSettings } from "./IconSettings";
import { IndexSettings } from "./IndexSettings";
import { CloudSettings } from "../cloud/CloudDialogs";
import {
  accent,
  accentColors,
  ACCENTS,
  addPalette,
  backdrop,
  BACKDROPS,
  changePalette,
  deletePalette,
  drawnTheme,
  ownPalette,
  palettes,
  readClock,
  readWindowsColor,
  SCALES,
  setAccent,
  setBackdrop,
  setPalettes,
  setTheme,
  setUiScale,
  theme,
  THEMES,
  turnedSinceRead,
  uiScale,
  WINDOWS_ACCENT,
  type Accent,
  type Backdrop,
  type Theme,
} from "./appearance";
import { missingTags, packed, remapTags, settingsOf, staleSettings, storageKey, taggedHere, unpacked } from "./backup";
import { paletteFromPixels, paletteFromText, paletteText, untilTurn, type Palette } from "./palettes";
import { fitsSearch } from "./search";
import {
  checkOnStart,
  currentVersion,
  downloadText,
  installNow,
  updateDownload,
  lookForUpdate,
  setCheckOnStart,
  updateFailure,
  updateOffer,
  updateState,
  setUpdateSheet,
} from "./updates";
import "./settings.css";

const DENSITIES: { id: Density; label: string }[] = [
  { id: "compact", label: "Compact" },
  { id: "cozy", label: "Cozy" },
  { id: "roomy", label: "Roomy" },
];
const DATE_FORMS: { id: DateForm; label: string }[] = [
  { id: "short", label: "Short" },
  { id: "ago", label: "How long ago" },
  { id: "iso", label: "ISO" },
];
const COLOR_NAMES = ["First color", "Middle color", "Last color"];
const ACCENT_VARS = ["--accent-start", "--accent", "--accent-end"];
const EFFECTS: Record<Exclude<Backdrop, "solid">, Effect> = {
  mica: Effect.Mica,
  tabbed: Effect.Tabbed,
  acrylic: Effect.Acrylic,
};

/** The page's parts, in the order the side list and the page both show them. */
const SECTIONS = [
  { id: "look", label: "Look", icon: "" },
  { id: "files", label: "Files", icon: "" },
  { id: "sidebar", label: "Sidebar", icon: "" },
  { id: "index", label: "Search index", icon: "\uE721" },
  { id: "cloud", label: "Cloud places", icon: "\uE753" },
  { id: "tags", label: "Tags", icon: "" },
  { id: "viewers", label: "Viewers", icon: "" },
  { id: "icons", label: "Icons", icon: "" },
  { id: "archives", label: "Archives", icon: "" },
  { id: "templates", label: "Templates", icon: "" },
  { id: "default", label: "Default file manager", icon: "" },
  { id: "backup", label: "Backup", icon: "" },
  { id: "updates", label: "Updates", icon: "" },
  { id: "problems", label: "Problems", icon: "\uE7BA" },
] as const;
type SectionId = (typeof SECTIONS)[number]["id"];

const ICON_CLOSE = "";

/** Changes one color, and keeps the other two. */
/** A picture is read this small for its colours, since only its colour counts. */
const PICTURE_EDGE = 64;

/** What a file of settings holds, said in the picker before it is loaded. */
function describeBackup(text: string) {
  try {
    const { prefs, tags, tagged = [] } = unpacked(text);
    const parts = [
      counted(Object.keys(prefs).length, "setting", "settings"),
      tags.length > 0 && counted(tags.length, "tag", "tags"),
      tagged.length > 0 && counted(tagged.length, "tagged file", "tagged files"),
    ];
    return { text: `Settings: ${parts.filter(Boolean).join(", ")}` };
  } catch {
    return { text: "This is not a file of Perli settings." };
  }
}

function withColor(palette: Palette, at: number, color: string): Palette {
  const colors = [...palette.colors] as Palette["colors"];
  colors[at] = color;
  return { ...palette, colors };
}

/** The style that paints an element in an accent: its three colors, when no style rule has them. */
const accentStyle = (id: Accent) =>
  Object.fromEntries((accentColors(id) ?? []).map((color, at) => [ACCENT_VARS[at], color]));

/**
 * The settings, as a page with its own tab. Each change shows at once, and the small window at
 * the top tries a theme or an accent on while the pointer is over it. Every setting here is also
 * where it is used: in the View menu, the command palette or a viewer's cog.
 */
export function Settings(props: {
  /** The settings tab exists. */
  open: boolean;
  /** The settings tab is the one in front. */
  shown: boolean;
  onClose: () => void;
  onToggleSizes: () => void;
  onToggleSystem: () => void;
  onTagsChanged: () => void;
  onDeleteTag: (tag: Tag) => void;
  /** Saves what must survive Perli ending for an update. */
  onBeforeUpdate: () => Promise<unknown>;
  /** Opens the sheet of keyboard shortcuts. */
  onKeys: () => void;
  /** Shows the templates folder in the file list. */
  onRevealTemplates: () => void;
  onFailure: (failure: unknown) => void;
}) {
  const [isDefault, setIsDefault] = createSignal(false);
  const [defaultFailure, setDefaultFailure] = createSignal<string>();
  /** The log of what went wrong, once there is one. */
  const [problems, setProblems] = createSignal<string>();
  const [backupNote, setBackupNote] = createSignal<string>();
  /** What became of the last palette taken from a picture or a file. */
  const [paletteNote, setPaletteNote] = createSignal<string>();
  const [hidden, setHidden] = createSignal<SectionId[]>([]);
  const [current, setCurrent] = createSignal<SectionId>("look");
  // Closing drops the page and its empty search box, so a search's hidden parts go with it.
  createEffect(on(() => props.open, (open) => open || setHidden([])));
  /** What the pointer is over, which the small window tries on. */
  const [tryTheme, setTryTheme] = createSignal<Theme>();
  const [tryAccent, setTryAccent] = createSignal<Accent>();
  let searchInput: HTMLInputElement | undefined;
  let body: HTMLDivElement | undefined;

  createEffect(() => {
    const root = document.documentElement;
    root.dataset.theme = drawnTheme();
    root.dataset.accent = accent();
    // These accents have no rule in the style sheet, so their colors go on the page itself.
    const colors = accentColors(accent());
    ACCENT_VARS.forEach((name, at) =>
      colors ? root.style.setProperty(name, colors[at]) : root.style.removeProperty(name),
    );
  });

  // The window frame and Mica follow Windows unless told otherwise.
  createEffect(
    on(drawnTheme, (value, previous) => {
      if (previous === undefined && value === "system") return;
      getCurrentWindow()
        .setTheme(value === "system" ? null : value)
        .catch(console.error);
    }),
  );

  // The window starts as Mica, so only another choice needs a word with Windows.
  createEffect(
    on(backdrop, (value, previous) => {
      document.documentElement.dataset.backdrop = value;
      if (previous === undefined && value === "mica") return;
      const appWindow = getCurrentWindow();
      (value === "solid" ? appWindow.clearEffects() : appWindow.setEffects({ effects: [EFFECTS[value]] })).catch(
        console.error,
      );
    }),
  );

  createEffect(
    on(uiScale, (value, previous) => {
      if (previous === undefined && value === 1) return;
      getCurrentWebview().setZoom(value).catch(console.error);
    }),
  );

  // The accent of Windows can change while Perli is in the background.
  const followWindows = () => accent() === WINDOWS_ACCENT && readWindowsColor();
  createEffect(followWindows);
  onMount(() => window.addEventListener("focus", followWindows));
  onCleanup(() => window.removeEventListener("focus", followWindows));

  /** What files taken out of archives take up, and what became of the last clear. */
  const [cacheSize, setCacheSize] = createSignal<number>();
  const [cacheNote, setCacheNote] = createSignal<string>();
  /** The terminals on this PC, which are the ones on offer. */
  const [found, setFound] = createSignal<Terminal[]>([]);
  createEffect(() => {
    if (!props.open) return;
    isDefaultApp().then(setIsDefault).catch(console.error);
    problemLog().then((path) => setProblems(path ?? undefined)).catch(console.error);
    terminals().then(setFound).catch(console.error);
    archiveCacheSize().then(setCacheSize).catch(console.error);
  });

  async function clearCache() {
    const before = cacheSize() ?? 0;
    const left = await clearArchiveCache().catch(() => before);
    setCacheSize(left);
    setCacheNote(
      left
        ? `Cleared ${formatSize(Math.max(before - left, 0))}. ${formatSize(left)} stays, as an app still has it open.`
        : `Cleared ${formatSize(before)}.`,
    );
  }

  createEffect(() => {
    if (props.shown) queueMicrotask(() => searchInput?.focus({ preventScroll: true }));
  });

  // "By the hour" turns on time, its colours flowing down from the top like the light changing.
  createEffect(() => {
    if (theme() !== "hour") return;
    let timer = 0;
    const turn = () => {
      const root = document.documentElement;
      root.style.setProperty("--reveal-x", "50%");
      root.style.setProperty("--reveal-y", "0px");
      morph(readClock, "theme");
    };
    const wait = () => {
      timer = window.setTimeout(() => (turn(), wait()), untilTurn(new Date()));
    };
    // A PC that slept past a turn finds it on waking, and timers may have drifted.
    const woke = () => {
      if (turnedSinceRead()) turn();
      window.clearTimeout(timer);
      wait();
    };
    readClock();
    wait();
    window.addEventListener("focus", woke);
    onCleanup(() => {
      window.clearTimeout(timer);
      window.removeEventListener("focus", woke);
    });
  });

  function chooseTheme(next: Theme, from: HTMLElement) {
    if (next === theme()) return;
    const { left, top, width, height } = from.getBoundingClientRect();
    const root = document.documentElement;
    root.style.setProperty("--reveal-x", `${left + width / 2}px`);
    root.style.setProperty("--reveal-y", `${top + height / 2}px`);
    morph(() => setTheme(next), "theme");
  }

  /** The colours a picture gives, read small since only its colour counts. */
  async function pictureColors(path: string) {
    const thumb = await fetchPictureFile(path, PICTURE_EDGE);
    return thumb ? paletteFromPixels(thumb.pixels) : undefined;
  }

  /** The palette shown takes its colours from a picture, which the picker shows them for first. */
  async function paletteFromPicture() {
    const palette = ownPalette();
    if (!palette) return;
    try {
      const picked = await pick({
        mode: "open",
        title: "Take colours from a picture",
        purpose: "pictures",
        types: PICTURE_TYPES,
        gallery: true,
        peek: async (path) => {
          const colors = await pictureColors(path);
          return colors && { text: "The colours it gives", colors };
        },
      });
      if (!picked) return;
      const colors = await pictureColors(picked.path);
      if (!colors) return setPaletteNote("That picture couldn't be read.");
      changePalette({ ...palette, colors });
      setPaletteNote(`Colours taken from ${baseName(picked.path)}.`);
    } catch {
      setPaletteNote("That picture couldn't be read.");
    }
  }

  async function exportPalette(palette: Palette) {
    try {
      if (await saveSettingsFile(paletteText(palette), `${palette.name}.json`, "Export palette")) setPaletteNote(`${palette.name} saved.`);
    } catch (failure) {
      setPaletteNote(String(failure));
    }
  }

  async function importPalette() {
    try {
      const text = await openSettingsFile("Import palette", (read) => {
        const found = paletteFromText(read, palettes());
        return found ? { text: `Palette: ${found.name}`, colors: found.colors } : { text: "This file holds no palette." };
      });
      if (text === undefined) return;
      const palette = paletteFromText(text, palettes());
      if (!palette) return setPaletteNote("That file holds no palette.");
      setPalettes([...palettes(), palette]);
      setAccent(palette.id);
      setPaletteNote(`${palette.name} added.`);
    } catch (failure) {
      setPaletteNote(String(failure));
    }
  }

  /** Hides the parts that don't have every word typed, in their text or their extra words. */
  function search(query: string) {
    if (!body) return;
    const gone: SectionId[] = [];
    for (const section of body.querySelectorAll<HTMLElement>(".settings-section")) {
      section.hidden = !fitsSearch(`${section.textContent} ${section.dataset.words ?? ""}`, query);
      if (section.hidden) gone.push(section.dataset.section as SectionId);
    }
    setHidden(gone);
  }

  const sectionOf = (id: SectionId) => body?.querySelector<HTMLElement>(`[data-section="${id}"]`);

  function go(id: SectionId) {
    sectionOf(id)?.scrollIntoView({ behavior: "smooth", block: "start" });
    setCurrent(id);
  }

  /** The part the eye is on: the last one whose heading has reached the top. */
  function spy() {
    if (!body) return;
    const line = body.scrollTop + body.clientHeight / 4;
    const reached = SECTIONS.filter(({ id }) => !hidden().includes(id) && (sectionOf(id)?.offsetTop ?? Infinity) <= line);
    if (reached.length > 0) setCurrent(reached.at(-1)!.id);
  }

  async function saveBackup() {
    try {
      const prefs = settingsOf(Object.entries(localStorage));
      const tags = (await listTags()).map(({ name, color, id }) => ({ name, color, id }));
      const tagged = (await taggedFiles()).map(([path, tags]) => ({ path, tags }));
      if (await saveSettingsFile(packed({ prefs, tags, tagged }), "Perli settings.json", "Save settings")) setBackupNote("Settings saved.");
    } catch (failure) {
      setBackupNote(String(failure));
    }
  }

  /** The window starts over, because every part of Perli read its settings when it began. */
  async function loadBackup() {
    try {
      const text = await openSettingsFile("Load settings", describeBackup);
      if (text === undefined) return;
      const { prefs: saved, tags, tagged = [] } = unpacked(text);
      for (const tag of missingTags(tags, await listTags())) await createTag(tag.name, tag.color);
      const here = await listTags();
      const prefs = remapTags(saved, tags, here);
      // Files at the same paths here get their tags back; the rest are passed over.
      await restoreTagged(taggedHere(tagged, tags, here).map(({ path, tags }): [string, number[]] => [path, tags]));
      // A setting the file lacks was at its start value when saved, so it goes back to that.
      const current = settingsOf(Object.entries(localStorage));
      for (const name of staleSettings(current, prefs)) localStorage.removeItem(storageKey(name));
      for (const [name, value] of Object.entries(prefs)) localStorage.setItem(storageKey(name), value);
      await props.onBeforeUpdate();
      location.reload();
    } catch (failure) {
      setBackupNote(failure instanceof Error ? failure.message : String(failure));
    }
  }

  async function toggleDefault() {
    const on = !isDefault();
    try {
      await setDefaultApp(on);
      setIsDefault(on);
      setDefaultFailure(undefined);
    } catch (failure) {
      setDefaultFailure(String(failure));
    }
  }

  const shownTheme = () => drawnTheme(tryTheme() ?? theme());
  const shownAccent = () => tryAccent() ?? accent();

  const AccentChoice = (choice: { id: Accent; label: string }) => (
    <button
      class="settings-chip settings-accent"
      role="radio"
      aria-checked={accent() === choice.id}
      onClick={() => setAccent(choice.id)}
      onPointerEnter={() => setTryAccent(choice.id)}
      onPointerLeave={() => setTryAccent(undefined)}
    >
      <span class="settings-swatch" data-accent={choice.id} style={accentStyle(choice.id)} />
      {choice.label}
    </button>
  );

  return (
    <Show when={props.open}>
      <section class="settings-page" hidden={!props.shown} aria-label="Settings">
        <nav class="settings-nav" aria-label="Parts of the settings">
          <h2>Settings</h2>
          <input
            ref={searchInput}
            class="settings-search"
            type="search"
            aria-label="Search settings"
            placeholder="Search settings"
            spellcheck={false}
            onInput={(event) => search(event.currentTarget.value)}
          />
          <For each={SECTIONS}>
            {(section) => (
              <button
                class="settings-link"
                aria-current={current() === section.id ? "true" : undefined}
                hidden={hidden().includes(section.id)}
                onClick={() => go(section.id)}
              >
                <span class="settings-link-icon" aria-hidden="true">
                  {section.icon}
                </span>
                {section.label}
              </button>
            )}
          </For>
          <Show when={hidden().length === SECTIONS.length}>
            <p class="settings-note">No setting has those words.</p>
          </Show>
          <button class="settings-link settings-done" aria-keyshortcuts="Escape" onClick={props.onClose}>
            <span class="settings-link-icon" aria-hidden="true">
              {ICON_CLOSE}
            </span>
            Close settings
          </button>
        </nav>

        <div ref={body} class="settings-body" onScroll={spy}>
          <section
            class="settings-section"
            data-section="look"
            data-words="appearance dark light mode system theme color colour palette accent windows backdrop mica acrylic solid transparent glass size zoom scale text font bigger smaller"
          >
            <h3>Look</h3>
            <div
              class="look-preview"
              aria-hidden="true"
              data-accent={shownAccent()}
              style={{
                "color-scheme": shownTheme() === "system" ? undefined : shownTheme(),
                "--look-row": `${ROW_HEIGHTS[rowDensity()]}px`,
                ...accentStyle(shownAccent()),
              }}
            >
              <div class="look-tabs">
                <span class="look-tab look-tab-on">Photos</span>
                <span class="look-tab">Work</span>
              </div>
              <div class="look-rows">
                <span class="look-row">
                  <i class="look-tile" />
                  Holiday
                  <span class="look-date look-date-fresh">Today</span>
                </span>
                <span class="look-row look-row-on">
                  <i class="look-tile" />
                  Notes.txt
                  <span class="look-date">Last week</span>
                </span>
                <span class="look-row">
                  <i class="look-tile" />
                  Budget.xlsx
                  <span class="look-date">March</span>
                </span>
              </div>
            </div>

            <h4 id="settings-theme">Theme</h4>
            <div class="settings-chips" role="radiogroup" aria-labelledby="settings-theme">
              <For each={THEMES}>
                {(choice) => (
                  <button
                    class="settings-chip"
                    role="radio"
                    aria-checked={theme() === choice.id}
                    onClick={(event) => chooseTheme(choice.id, event.currentTarget)}
                    onPointerEnter={() => setTryTheme(choice.id)}
                    onPointerLeave={() => setTryTheme(undefined)}
                  >
                    {choice.label}
                  </button>
                )}
              </For>
            </div>

            <Show when={theme() === "hour"}>
              <p class="settings-note">
                Light from 7:00 until 19:00 and dark through the night. It turns on its own, colours flowing down from
                the top.
              </p>
            </Show>
            <h4 id="settings-accent">Accent</h4>
            <div class="settings-chips" role="radiogroup" aria-labelledby="settings-accent">
              <For each={ACCENTS}>{(choice) => <AccentChoice id={choice.id} label={choice.label} />}</For>
              <AccentChoice id={WINDOWS_ACCENT} label="Windows" />
              <For each={palettes()}>{(palette) => <AccentChoice id={palette.id} label={palette.name} />}</For>
              <button class="settings-chip" onClick={addPalette}>
                New palette
              </button>
              <button class="settings-chip" onClick={() => void importPalette()}>
                Import palette…
              </button>
            </div>
            <Show when={accent() === WINDOWS_ACCENT}>
              <p class="settings-note">Follows the accent color picked in Windows, and changes when it does.</p>
            </Show>
            {/* Kept by the palette's id, so a color changing under the open picker doesn't close it. */}
            <Show when={ownPalette()?.id} keyed>
              {(_id) => {
                let kept = ownPalette()!;
                const palette = () => (kept = ownPalette() ?? kept);
                return (
                  <div class="settings-palette">
                    <input
                      class="settings-palette-name"
                      aria-label="Palette name"
                      spellcheck={false}
                      value={palette().name}
                      onChange={(event) =>
                        changePalette({ ...palette(), name: event.currentTarget.value.trim() || palette().name })
                      }
                    />
                    <For each={COLOR_NAMES}>
                      {(name, at) => (
                        <ColorField
                          label={name}
                          value={palette().colors[at()]}
                          onChange={(color) => changePalette(withColor(palette(), at(), color))}
                        />
                      )}
                    </For>
                    <button class="settings-chip" onClick={() => void paletteFromPicture()}>
                      From a picture…
                    </button>
                    <button class="settings-chip" onClick={() => void exportPalette(palette())}>
                      Export…
                    </button>
                    <button class="settings-chip" onClick={() => deletePalette(palette().id)}>
                      Delete palette
                    </button>
                  </div>
                );
              }}
            </Show>
            <Show when={paletteNote()}>
              <p class="settings-note" role="status">
                {paletteNote()}
              </p>
            </Show>

            <h4 id="settings-backdrop">Window backdrop</h4>
            <div class="settings-chips" role="radiogroup" aria-labelledby="settings-backdrop">
              <For each={BACKDROPS}>
                {(choice) => (
                  <button
                    class="settings-chip"
                    role="radio"
                    aria-checked={backdrop() === choice.id}
                    onClick={() => setBackdrop(choice.id)}
                  >
                    {choice.label}
                  </button>
                )}
              </For>
            </div>
            <p class="settings-note">
              What shows behind the sidebar and the tabs. Mica takes its tint from the desktop picture, Acrylic shows
              the windows behind Perli, blurred, and Solid shows nothing through.
            </p>

            <h4 id="settings-scale">Text and interface size</h4>
            <div class="settings-chips" role="radiogroup" aria-labelledby="settings-scale">
              <For each={SCALES}>
                {(scale) => (
                  <button
                    class="settings-chip"
                    role="radio"
                    aria-checked={uiScale() === scale}
                    onClick={() => setUiScale(scale)}
                  >
                    {Math.round(scale * 100)}%
                  </button>
                )}
              </For>
            </div>
          </section>

          <section
            class="settings-section"
            data-section="files"
            data-words="rows density compact cozy roomy height icons windows list status bar count selected items hover cards preview tooltip picture folder sizes space disk dates ago iso modified selection actions keyboard shortcuts keys copy copying verify check queue drive turn double click up parent terminal powershell command prompt console lock locked unlock view new tab tabs open end next home page gallery photos wall justified"
          >
            <h3>Files</h3>
            <h4 id="settings-rows">Row height</h4>
            <div class="settings-chips" role="radiogroup" aria-labelledby="settings-rows">
              <For each={DENSITIES}>
                {(choice) => (
                  <button
                    class="settings-chip"
                    role="radio"
                    aria-checked={rowDensity() === choice.id}
                    onClick={() => setRowDensity(choice.id)}
                  >
                    {choice.label}
                  </button>
                )}
              </For>
            </div>
            <p class="settings-note">Roomy rows show each file's kind and size under its name.</p>
            <h4 id="settings-dates">Dates</h4>
            <div class="settings-chips" role="radiogroup" aria-labelledby="settings-dates">
              <For each={DATE_FORMS}>
                {(choice) => (
                  <button
                    class="settings-chip"
                    role="radio"
                    aria-checked={dateForm() === choice.id}
                    onClick={() => setDateForm(choice.id)}
                  >
                    {choice.label}
                  </button>
                )}
              </For>
            </div>
            <p class="settings-note">The full date and time show when the pointer rests on a date.</p>
            <Switch
              label="Use Windows icons"
              note="Off, files wear Perli's own icons. Pictures and videos still show themselves, and a folder Windows gave its own icon keeps it."
              checked={windowsIcons()}
              onChange={setWindowsIcons}
            />
            <Switch
              label="Always show the status bar"
              note="Off, a quiet line shows the count and the selection only when they change."
              checked={statusBar()}
              onChange={setStatusBar}
            />
            <Switch
              label="Show a bar of actions over the selection"
              note="Off, the same actions stay in the menu of a row and on their keys."
              checked={selectionBar()}
              onChange={setSelectionBar}
            />
            <Switch
              label="Open folders in place with an arrow"
              note="In the list, a folder's arrow shows what is in it under its row. Right and Left do the same."
              checked={inlineFolders()}
              onChange={setInlineFolders}
            />
            <Switch
              label="Show details when the pointer rests on a file"
              note="Text files show their first lines, and other files their picture."
              checked={hoverCards()}
              onChange={setHoverCards}
            />
            <Switch
              label="Add up folders in the background"
              note="The Size column fills in as Perli walks each folder you open. Links are not followed, and cloud files stay in the cloud."
              checked={folderSizes()}
              onChange={props.onToggleSizes}
            />
            <Switch
              label="Show size bars"
              note="A soft bar behind each size shows how big it is beside the biggest in the folder."
              checked={sizeBars()}
              onChange={setSizeBars}
            />
            <Switch
              label="Dim old files"
              note="Rows fade a little the longer they go unchanged, so what is in use stands out. A file untouched for a year is the faintest."
              checked={ageDim()}
              onChange={setAgeDim}
            />
            <Switch
              label="Show picture folders as a wall"
              note="In the grid, a folder of pictures shows them as even tiles edge to edge, with no names under them."
              checked={pictureWall()}
              onChange={setPictureWall}
            />
            <Switch
              label="Open picture folders in the gallery"
              note="A folder that is mostly pictures shows them in their own shapes, lines filling the width. The next other folder gets the layout back."
              checked={picturesInGallery()}
              onChange={setPicturesInGallery}
            />
            <Switch
              label="Double-click empty space to go up"
              note="A double click below the rows, or between tiles, opens the folder this one is in."
              checked={upOnDoubleClick()}
              onChange={setUpOnDoubleClick}
            />
            <Switch
              label="Show git status"
              note="In a git repository, changed, new and ignored files show it, and the path bar shows the branch. Needs git installed."
              checked={gitBadges()}
              onChange={setGitBadges}
            />
            <Switch
              label="Show protected system files"
              note="Windows keeps these out of sight even when hidden files show, because changing them can stop it from starting. They come with hidden files, faded and with a lock."
              checked={showHidden() && showSystem()}
              onChange={props.onToggleSystem}
            />
            <Show when={Object.keys(viewLocks()).length > 0}>
              <h4 id="settings-locks">Locked views</h4>
              <div class="settings-chips" role="group" aria-labelledby="settings-locks">
                <For each={Object.entries(viewLocks())}>
                  {([key, lock]) => (
                    <button class="settings-chip settings-lock" aria-label={`Unlock ${lock.path ?? key}`} onClick={() => lockView(key, undefined)}>
                      {baseName(lock.path ?? key) || (lock.path ?? key)}
                      {lock.below ? " and inside" : ""}
                      <span class="settings-lock-icon" aria-hidden="true">
                        {""}
                      </span>
                    </button>
                  )}
                </For>
                <button class="settings-chip" onClick={() => setViewLocks({})}>
                  Unlock all
                </button>
              </div>
              <p class="settings-note">Each opens with its own view every time. {keyText("lockView")} locks or unlocks the folder on show.</p>
            </Show>
            <h4 id="settings-new-tab">New tabs</h4>
            <div class="settings-chips" role="radiogroup" aria-labelledby="settings-new-tab">
              <button class="settings-chip" role="radio" aria-checked={newTabOpens() === "same"} onClick={() => setNewTabOpens("same")}>
                The folder on show
              </button>
              <button class="settings-chip" role="radio" aria-checked={newTabOpens() === "home"} onClick={() => setNewTabOpens("home")}>
                The home page
              </button>
              <button
                class="settings-chip"
                role="radio"
                aria-checked={newTabOpens() === "folder"}
                disabled={!newTabFolder()}
                onClick={() => setNewTabOpens("folder")}
              >
                {newTabFolder() ? baseName(newTabFolder()!) || newTabFolder() : "A set folder"}
              </button>
            </div>
            <div class="settings-chips" role="radiogroup" aria-label="Where new tabs go">
              <button class="settings-chip" role="radio" aria-checked={newTabPlace() === "next"} onClick={() => setNewTabPlace("next")}>
                Next to the tab they came from
              </button>
              <button class="settings-chip" role="radio" aria-checked={newTabPlace() === "end"} onClick={() => setNewTabPlace("end")}>
                At the end
              </button>
            </div>
            <p class="settings-note">
              To set a folder, right-click it in the sidebar and choose New tabs open here. Several tabs opened from one line up in the order they were opened.
            </p>
            <h4 id="settings-terminal">Terminal</h4>
            <div class="settings-chips" role="radiogroup" aria-labelledby="settings-terminal">
              <For each={found()}>
                {(choice) => (
                  <button
                    class="settings-chip"
                    role="radio"
                    aria-checked={terminalChoice() === choice}
                    onClick={() => setTerminalChoice(choice)}
                  >
                    {TERMINAL_NAMES[choice]}
                  </button>
                )}
              </For>
            </div>
            <p class="settings-note">What "Open in terminal" and {keyText("terminal")} start. Only the ones on this PC are offered.</p>
            <h4>Copying</h4>
            <Switch
              label="Check each copy against its original"
              note="Every copied file is read back and compared. A copy that doesn't match is reported, to try again. It takes about twice as long."
              checked={verifyCopies()}
              onChange={setVerifyCopies}
            />
            <Switch
              label="One copy at a time per drive"
              note="A copy to or from a drive that is busy waits its turn. Its card says what it waits for, and Start now runs it anyway."
              checked={onePerDrive()}
              onChange={setOnePerDrive}
            />
            <h4>Keyboard</h4>
            <div class="settings-chips">
              <button class="settings-chip" aria-keyshortcuts={keyText("keys").replace("Ctrl", "Control") || undefined} onClick={props.onKeys}>
                Keyboard shortcuts…
              </button>
            </div>
            <p class="settings-note">Every key Perli answers to, and where each one is changed.</p>
          </section>

          <section class="settings-section" data-section="sidebar" data-words="rail places panel narrow wide">
            <h3>Sidebar</h3>
            <Switch
              label="Keep the sidebar open"
              note={`Off, the sidebar is a slim rail of icons. It slides out when the pointer reaches it${keyText("sidebar") ? `, and ${keyText("sidebar")} keeps it open` : ""}.`}
              checked={sidebarOpen()}
              onChange={setSidebarOpen}
            />
            <Switch
              label="Show bookmarks as icons"
              note="The bar holds more when each bookmark is its icon alone. Its name shows when the pointer rests on it, and what doesn't fit waits under »."
              checked={bookmarksCompact()}
              onChange={setBookmarksCompact}
            />
            <Switch
              label="Remember recent places"
              note="Off, the sidebar shows no Recent files and no servers you opened, and Perli forgets the folders it noted for the path bar. Windows keeps its own list."
              checked={rememberRecent()}
              onChange={setRememberRecent}
            />
          </section>

          <section
            class="settings-section"
            data-section="index"
            data-words="search index find every file drive drives pc fast instant battery network leave out skip exclude rebuild"
          >
            <h3>Search index</h3>
            <IndexSettings open={props.open} />
          </section>

          <section
            class="settings-section"
            data-section="cloud"
            data-words="cloud onedrive dropbox google drive s3 bucket amazon r2 backblaze wasabi minio sign in account place pdf docs"
          >
            <h3>Cloud places</h3>
            <CloudSettings onFailure={props.onFailure} />
          </section>

          <section class="settings-section" data-section="tags" data-words="label color">
            <h3>Tags</h3>
            <TagSettings onChanged={props.onTagsChanged} onDelete={props.onDeleteTag} />
          </section>

          <section
            class="settings-section"
            data-section="viewers"
            data-words="preview picture text book comic manga model 3d music song player quick"
          >
            <h3>Viewers</h3>
            <p class="settings-note">The same switches are behind the cog of each viewer, where they are used.</p>
            <For each={Object.entries(VIEWER_SETTINGS)}>
              {([viewer, items]) => (
                <>
                  <h4>{viewer}</h4>
                  <For each={items}>
                    {(item) => <Switch label={item.label} checked={item.checked()} onChange={item.toggle} />}
                  </For>
                </>
              )}
            </For>
          </section>

          <section
            class="settings-section"
            data-section="icons"
            data-words="icon icons kind color colour extension theme style tile line solid drawing accent vivid pastel mono wallpaper desktop picture"
          >
            <h3>Icons</h3>
            <IconSettings />
          </section>

          <section
            class="settings-section"
            data-section="archives"
            data-words="zip 7z rar cache temp space disk taken out clear storage"
          >
            <h3>Archives</h3>
            <p class="settings-note">
              A file opened from inside an archive or a cloud place is taken out to a cache first. It stays a day, in case the app it
              opened in still uses it.
            </p>
            <div class="settings-chips settings-cache">
              {/* A new size is a new line, so it settles in again each time it changes. */}
              <For each={[cacheSize() === undefined ? "Adding up…" : cacheSize() ? `${formatSize(cacheSize()!)} taken out` : "Nothing taken out"]}>
                {(text) => (
                  <span class="settings-cache-size" role="status" data-empty={!cacheSize() || undefined}>
                    {text}
                  </span>
                )}
              </For>
              <button class="settings-chip" disabled={!cacheSize()} onClick={() => void clearCache()}>
                Clear
              </button>
            </div>
            <Show when={cacheNote()}>
              <p class="settings-note" role="status">
                {cacheNote()}
              </p>
            </Show>
          </section>

          <section
            class="settings-section"
            data-section="templates"
            data-words="new template templates make start from date name folder"
          >
            <h3>Templates</h3>
            <TemplateSettings onReveal={props.onRevealTemplates} onFailure={props.onFailure} />
          </section>

          <section
            class="settings-section"
            data-section="default"
            data-words="explorer default app windows tab window show in folder background ready close fast hidden"
          >
            <h3>Default file manager</h3>
            <Switch
              label="Open folders in Perli"
              note="This PC, Control Panel and other places without a path still open in File Explorer, and so do the taskbar, Start and the Open dialogs of other apps."
              checked={isDefault()}
              onChange={toggleDefault}
            />
            <Switch
              label="Give each folder opened from outside a window of its own"
              note="Off, a folder opened from the desktop or another app becomes a tab in the Perli that is running."
              checked={openInWindow()}
              onChange={setOpenInWindow}
            />
            <Switch
              label="Stay ready after closing"
              note="Closing the last window hides Perli, so Win+E and folders show at once. It keeps some memory while hidden, and music and films stop. On by itself while folders open in Perli."
              checked={stayReady() ?? isDefault()}
              onChange={setStayReady}
            />
            <Show when={defaultFailure()}>
              <p class="settings-note" role="alert">
                {defaultFailure()}
              </p>
            </Show>
          </section>

          <section
            class="settings-section"
            data-section="backup"
            data-words="export import save restore file move computer settings json"
          >
            <h3>Backup</h3>
            <p class="settings-note">
              Every setting, your keys, bookmarks, pinned places and folder looks, and the names and colors of your tags,
              as one file. Which files wear each tag stays on this computer.
            </p>
            <div class="settings-chips">
              <button class="settings-chip" onClick={saveBackup}>
                Export settings…
              </button>
              <button class="settings-chip" onClick={loadBackup}>
                Import settings…
              </button>
            </div>
            <Show when={backupNote()}>
              <p class="settings-note" role="status">
                {backupNote()}
              </p>
            </Show>
          </section>

          <section class="settings-section" data-section="updates" data-words="version upgrade new release">
            <h3>Updates</h3>
            <p class="settings-note settings-update" role="status">
              {
                {
                  idle: `Perli ${currentVersion()}`,
                  checking: "Checking for updates…",
                  current: `Perli ${currentVersion()} is up to date.`,
                  ready: `Perli ${updateOffer()?.version} is ready to install.`,
                  installing: "Downloading the update. Perli restarts when it is done.",
                  failed: "Perli could not check for updates.",
                }[updateState()]
              }
            </p>
            <div class="settings-chips">
              <Show when={updateState() === "ready"}>
                <button class="settings-chip" onClick={() => setUpdateSheet(true)}>
                  What's new…
                </button>
              </Show>
              <Show
                when={updateState() === "ready" || updateState() === "installing"}
                fallback={
                  <button class="settings-chip" disabled={updateState() === "checking"} onClick={() => lookForUpdate()}>
                    Check for updates
                  </button>
                }
              >
                <button
                  class="settings-chip"
                  disabled={updateState() === "installing"}
                  onClick={() => installNow(props.onBeforeUpdate)}
                >
                  {updateState() === "installing" ? downloadText(updateDownload()) : "Install and restart"}
                </button>
              </Show>
            </div>
            <Switch label="Check when Perli starts" checked={checkOnStart()} onChange={setCheckOnStart} />
            <Show when={updateFailure()}>
              <p class="settings-note" role="alert">
                {updateFailure()}
              </p>
            </Show>
          </section>

          <section class="settings-section" data-section="problems" data-words="crash error log report bug broken">
            <h3>Problems</h3>
            <p class="settings-note">
              {problems()
                ? "When something goes wrong, Perli writes it down in a file on this PC. It can hold names of your files, and Perli never sends it."
                : "Nothing has gone wrong. If something does, Perli writes it down in a file on this PC and never sends it."}
            </p>
            <Show when={problems()} keyed>
              {(path) => (
                <div class="settings-chips">
                  <button class="settings-chip" onClick={() => openFile(path).catch(props.onFailure)}>
                    Open the log
                  </button>
                </div>
              )}
            </Show>
          </section>
        </div>
      </section>
    </Show>
  );
}
