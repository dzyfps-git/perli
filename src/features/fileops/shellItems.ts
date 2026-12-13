import {
  COPY_EDGES,
  fontInstalled,
  installFont,
  PICTURE_FORMATS,
  startJob,
  type PictureEdit,
  appsFor,
  commonTags,
  fileUsers,
  itemFacts,
  pictureWords,
  shareItems,
  openTerminal,
  terminals,
  openWith,
  rowFacts,
  sendTargets,
  sendTo,
  entryPicture,
  runShellItem,
  setTag,
  shellMenuItems,
  showProperties,
  showShellMenu,
  type Row,
  type Selection,
  type ShellEntry,
  type ShellTarget,
} from "../../api";
import type { MenuItem } from "../../ui/Menu";
import { kindOf, type Kind } from "../filelist/fileKinds";
import { setTerminalChoice, terminalChoice, TERMINAL_NAMES } from "../filelist/prefs";
import type { FolderView } from "../navigation/folderView";
import { pictureKeep } from "../preview/viewerPrefs";
import { archiveStem, isArchiveName } from "../navigation/path";
import { refreshTags, tags } from "../tags/tags";
import type { FileActions } from "./actions";
import type { Jobs } from "./jobs";

/** Where the menu opened, in the window's own units. */
interface Point {
  x: number;
  y: number;
}

/** Keys have no pointer, so what they open goes by the window instead. */
const WINDOW_CORNER: Point = { x: 0, y: 0 };
const isArchive = (name: string, isDir: boolean) => !isDir && isArchiveName(name);

/**
 * The parts of a right click that come from Windows. Rows are read when an item runs, so a
 * folder reloading behind an open menu can't leave it pointing at old rows.
 */
export function createShellItems(
  jobs: Jobs,
  actions: FileActions,
  /** Perli's own sheets, which the app shows. */
  sheets: { properties: (target: ShellTarget, at: Point, versions?: boolean) => void; pickApp: (paths: string[]) => void },
) {
  const report = (failure: unknown) => jobs.report(failure);

  function withRows(view: FolderView, run: (selection: Selection) => Promise<unknown>) {
    const selection = actions.selected(view);
    if (selection) run(selection).catch(report);
  }

  /** Turns and copies for every selected picture at once, as one job with one Undo. */
  function pictureMenu(view: FolderView, count: number): MenuItem {
    const edit = (change: PictureEdit) => withRows(view, (selection) => startJob({ kind: "picture", selection, edit: change, keep: pictureKeep() }, view.id));
    return {
      label: count === 1 ? "Picture" : `${count} pictures`,
      items: [
        { label: "Turn right", action: () => edit({ kind: "turn", quarters: 1, flip: false }) },
        { label: "Turn left", action: () => edit({ kind: "turn", quarters: 3, flip: false }) },
        { label: "Mirror", action: () => edit({ kind: "turn", quarters: 0, flip: true }) },
        {
          label: count === 1 ? "Smaller copy" : "Smaller copies",
          divider: true,
          items: COPY_EDGES.map((edge) => ({ label: `${edge.toLocaleString()} px`, action: () => edit({ kind: "resize", longest: edge }) })),
        },
        { label: "Copy as", items: PICTURE_FORMATS.map(([format, name]) => ({ label: name, action: () => edit({ kind: "convert", format }) })) },
        { label: "Copy to share", action: () => edit({ kind: "share" }) },
        ...(count === 1
          ? [
              { label: "Copy words in it", divider: true, action: () => withRows(view, copyWords) },
              {
                label: "Set as wallpaper",
                action: () =>
                  withRows(view, async (selection) => {
                    const [path] = (await itemFacts({ kind: "rows", selection })).paths;
                    return startJob({ kind: "wallpaper", path }, view.id);
                  }),
              },
            ]
          : []),
      ],
    };
  }

  /** Windows' Share sheet, for Nearby Sharing, Mail or any app that takes files. */
  const share = (target: ShellTarget | undefined) => {
    if (target) shareItems(target).catch(report);
  };

  /** Reads the words in a picture with Windows' own OCR, on this PC, and copies them. */
  async function copyWords(selection: Selection) {
    const [path] = (await itemFacts({ kind: "rows", selection })).paths;
    const words = await pictureWords(path);
    if (!words.trim()) return jobs.notify("No words found", "Windows found no text in this picture.", true);
    await navigator.clipboard.writeText(words);
    const count = words.split(/\s+/).filter(Boolean).length;
    jobs.notify("Words copied", `${count.toLocaleString()} ${count === 1 ? "word" : "words"}, read on this PC.`, true);
  }

  /** Each selected font for this user, one after another. Ones already in are skipped. */
  function installFonts(view: FolderView) {
    withRows(view, async ({ request, rows }) => {
      const failed: string[] = [];
      let done = 0;
      for (const row of rows) {
        if ((await fontInstalled(view.id, request, row).catch(() => "no")) !== "no") continue;
        await installFont(view.id, request, row, false).then(
          () => done++,
          (failure) => failed.push(String(failure)),
        );
      }
      const skipped = rows.length - done - failed.length;
      const note = skipped ? `${skipped} ${skipped === 1 ? "was" : "were"} in already.` : "For you alone. Apps opened from now on can use them.";
      if (done || !failed.length) jobs.notify(done === 1 ? "Font installed" : `${done} fonts installed`, note, true);
      if (failed.length) jobs.notify(failed.length === 1 ? "A font wasn't installed" : `${failed.length} fonts weren't installed`, failed[0]);
    });
  }

  const physical = ({ x, y }: Point) =>
    [Math.round(x * window.devicePixelRatio), Math.round(y * window.devicePixelRatio)] as const;

  const ofFolder = (path: string): ShellTarget => ({ kind: "folder", path });

  function ofRows(view: FolderView): ShellTarget | undefined {
    const selection = actions.selected(view);
    return selection && { kind: "rows", selection };
  }

  /** `versions` opens the sheet on a file's older versions. */
  const propertiesOf = (target: ShellTarget | undefined, at: Point, versions?: boolean) => {
    if (target) sheets.properties(target, at, versions);
  };

  /** The paths behind the rows, which the app picker keeps while the folder reloads. */
  const pickAppFor = (view: FolderView) =>
    withRows(view, async (selection) => sheets.pickApp((await itemFacts({ kind: "rows", selection })).paths));

  /** The chosen terminal, and the others on this PC to the side. Picking one there keeps it. */
  const terminalItems = (path: string, divider = false): MenuItem[] => [
    { label: "Open in terminal", divider, action: () => openTerminal(path, terminalChoice()).catch(report) },
    {
      label: "Open in another terminal",
      items: [],
      load: async () =>
        (await terminals())
          .filter((name) => name !== terminalChoice())
          .map((name) => ({
            label: TERMINAL_NAMES[name],
            action: () => {
              setTerminalChoice(name);
              openTerminal(path, name).catch(report);
            },
          })),
    },
  ];

  /** Windows' whole menu, in place of this one. What Perli does better comes back to it. */
  async function showMore(view: FolderView, target: ShellTarget | undefined, at: Point, run: Record<string, () => void>) {
    if (!target) return;
    const verb = await showShellMenu(target, ...physical(at)).catch(report);
    if (verb) run[verb]?.();
  }

  const fromWindows = (entry: ShellEntry, at: Point): MenuItem => ({
    label: entry.label,
    divider: entry.divider,
    disabled: entry.disabled,
    checked: entry.checked || undefined,
    picture: (entry.icon && entryPicture(entry.icon)) ?? undefined,
    items: entry.items.length > 0 ? entry.items.map((inner) => fromWindows(inner, at)) : undefined,
    action: entry.id === null ? undefined : () => runShellItem(entry.id!, ...physical(at)).catch(report),
  });

  /** What Windows and other apps add, in Perli's own look. Read when it opens, so it is never stale. */
  const moreItem = (target: () => ShellTarget | undefined, at: Point): MenuItem => ({
    label: "More from Windows",
    divider: true,
    async load() {
      const now = target();
      return now ? (await shellMenuItems(now)).map((entry) => fromWindows(entry, at)) : [];
    },
  });

  async function whoIsUsing(selection: Selection) {
    const users = await fileUsers(selection);
    jobs.notify("What's using this?", users.length > 0 ? `Open in ${users.join(", ")}` : "No app is using this.");
  }

  return {
    /** Windows' own Properties window, for what Perli's sheet leaves to it. */
    windowsProperties: (target: ShellTarget, at: Point) => showProperties(target, ...physical(at)).catch(report),

    /** Windows' Share sheet for the selected rows. */
    share: (view: FolderView) => share(ofRows(view)),

    /** Properties for the selected rows, or the folder when none are. */
    properties(view: FolderView) {
      const path = view.folder()?.path;
      if (!view.isBin() && path) propertiesOf(ofRows(view) ?? ofFolder(path), WINDOW_CORNER);
    },

    openWithItem: (view: FolderView): MenuItem => ({
      label: "Open with",
      async load() {
        const selection = actions.selected(view);
        if (!selection) return [];
        const apps = await appsFor(selection);
        const appItems = apps.map(({ id, name }) => ({
          label: name,
          action: () => withRows(view, (rows) => openWith(rows, id)),
        }));
        // Mixed types and folders have no app in common to pick.
        if (selection.rows.length > 1 && apps.length === 0) return appItems;
        const choose = {
          label: "Choose another app…",
          divider: apps.length > 0,
          action: () => pickAppFor(view),
        };
        return [...appItems, choose];
      },
    }),

    /** `changed` runs once the rows' tags differ. `create` asks for a new tag for them. */
    tagsItem: (view: FolderView, changed: () => void, create: () => void): MenuItem => ({
      label: "Tags",
      divider: true,
      async load() {
        const selection = actions.selected(view);
        if (!selection) return [];
        await refreshTags();
        // A drive with no file IDs says so when a tag is chosen.
        const common = await commonTags({ kind: "rows", selection }).catch((): number[] => []);
        const toggle = (id: number) =>
          withRows(view, async (rows) => {
            await setTag({ kind: "rows", selection: rows }, id, !common.includes(id));
            changed();
          });
        return [
          ...tags().map(({ id, name }) => ({ label: name, checked: common.includes(id), action: () => toggle(id) })),
          { label: "New tag…", divider: tags().length > 0, action: create },
        ];
      },
    }),

    /** `row` is the row the menu opened on. Extracting only fits when all the rows are archives. */
    async fileToolItems(view: FolderView, row: Row, at: Point): Promise<MenuItem[]> {
      const selection = actions.selected(view);
      const kind = kindOf(row.name, row.isDir);
      const asked = isArchive(row.name, row.isDir) || kind === "picture" || kind === "font";
      const facts = selection && asked ? await rowFacts(selection).catch(report) : undefined;
      const zips = !!facts?.every(([name, isDir]) => isArchive(name, isDir));
      const every = (wanted: Kind) => !!facts?.every(([name, isDir]) => kindOf(name, isDir) === wanted);
      const stem = archiveStem(row.name);
      return [
        { label: "Compress to ZIP", divider: true, action: () => actions.compress(view) },
        { label: "Compress with options…", action: () => actions.compress(view, at) },
        ...(zips
          ? [
              // A folder only when the archive would scatter many items here.
              { label: "Extract", action: () => actions.extract(view, false, true) },
              { label: "Extract here", action: () => actions.extract(view, false) },
              {
                label: facts?.length === 1 ? `Extract to ${stem}` : "Extract to own folders",
                action: () => actions.extract(view, true),
              },
            ]
          : []),
        ...(selection?.rows.length === 1
          ? [{ label: "Save as template", action: () => actions.saveTemplate(view) }]
          : []),
        ...(facts && every("picture") ? [pictureMenu(view, facts.length)] : []),
        ...(facts && every("font")
          ? [{ label: facts.length === 1 ? "Install for me" : `Install ${facts.length} fonts for me`, action: () => installFonts(view) }]
          : []),
      ];
    },

    /** `folder` is the row's path when it is a folder. */
    rowItems(view: FolderView, at: Point, folder: string | undefined, openRow: () => void): MenuItem[] {
      const verbs = {
        open: openRow,
        explore: openRow,
        cut: () => actions.cut(view),
        copy: () => actions.copy(view),
        paste: () => actions.paste(view, folder),
        delete: () => actions.remove(view, false),
        rename: () => actions.startRename(view),
      };
      return [
        { label: "Share", divider: true, action: () => share(ofRows(view)) },
        {
          label: "Send to",
          load: async () =>
            (await sendTargets()).map(({ name, path, isDrive }) => ({
              label: name,
              action: () =>
                isDrive ? actions.copyTo(view, path) : withRows(view, (rows) => sendTo(rows, path)),
            })),
        },
        ...(folder ? terminalItems(folder) : []),
        { label: "What's using this?", action: () => withRows(view, whoIsUsing) },
        ...(!folder && actions.selected(view)?.rows.length === 1
          ? [{ label: "Older versions", action: () => propertiesOf(ofRows(view), at, true) }]
          : []),
        { label: "Properties", action: () => propertiesOf(ofRows(view), at) },
        moreItem(() => ofRows(view), at),
        { label: "Classic Windows menu", action: () => showMore(view, ofRows(view), at, verbs) },
      ];
    },

    backgroundItems(view: FolderView, at: Point): MenuItem[] {
      const path = view.folder()?.path;
      if (!path) return [];
      return [
        ...terminalItems(path, true),
        { label: "Properties", action: () => propertiesOf(ofFolder(path), at) },
        moreItem(() => ofFolder(path), at),
        {
          label: "Classic Windows menu",
          action: () => showMore(view, ofFolder(path), at, { paste: () => actions.paste(view) }),
        },
      ];
    },

    /** For a folder or drive in the sidebar. */
    placeItems: (path: string, at: Point): MenuItem[] => [
      ...terminalItems(path, true),
      { label: "Properties", action: () => propertiesOf(ofFolder(path), at) },
    ],
  };
}
