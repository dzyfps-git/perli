# Perli plan

The original plan was lost when the PC was reset. This file was rebuilt on 2026-12-11 from the
pull requests (#1 to #70) and their "Known limits" and "Deferred" sections. It lives in the repo
now, so it can't be lost the same way again.

The principles every feature follows are in `docs/PRINCIPLES.md`.

## Where things stand

- **Releasing:** 0.9.0 (Phase 17), published by GitHub when its version reaches `main`. Before it,
  0.8.0 on 2026-12-25 (Phases 11 to 16, signed with a new key).
- **Merged into `main` (2026-12-13):** Phase 11 "Places" (#69, #70, #71) and Phase 12 (#72, #73,
  #74). Part of 0.8.0.
- **Wrap-up of Phases 11 and 12:** check set `p` is written (`scripts/checks/p.mjs`). It still has
  to be run on your PC.

## Next, in order

Hand testing happens once, at the very end, so nothing waits on it.

1. **Wrap up Phases 11 and 12, on your PC:**
   - Build with `npx tauri build --no-bundle`, then run `node scripts/checks/run.mjs p`.
   - **Speed:** `npm run bench` against `budgets.json`.
   - **Hand tests.** The lists are in #69 to #74: phones, WSL, disk images, libraries, servers,
     live changes, games, Office files, USB sync.
2. **Phase 13: Games extras.** Built, in review. Check set `q`, then release. See "Phase 13" below.
3. **Phase 14: new tools and old limits** (chosen 2026-12-13):
   - More launchers: EA app, Ubisoft Connect, Battle.net. Built as part A (see below).
   - Cloud limits: S3 copies between buckets stay on the server, Dropbox folders over 2,000 files
     list in full, an "every file" cloud search goes further. Built as part B (see below).
   - Office leftovers: old RC4 passwords (97 to 2003), sheets past 5,000 rows that load as you
     scroll. Built as part C (see below).
   - Live cloud changes from each service's change feed. Waits on the app registrations.
   - Previous versions: an older copy of a file from restore points or File History. Built as
     part D (see below).
   - Words in pictures: find screenshots and scans by their text, read on the PC by Windows' own
     OCR. Nothing goes online. Built as part E (see below).
   - Share: send a file with Windows' own Share sheet (Nearby Sharing and apps). Built as part F
     (see below).
4. **Phase 15: LaTeX preview.** Built, in review. See "Phase 15" below.
5. **Phase 16: Accessibility pass ("PR G").** Built, in review. See "Phase 16" below.
6. **Phases 17 to 20: Perli in place of File Explorer** (order chosen 2026-12-25). What Perli has
   and lacks beside [RustyFiles](https://github.com/gelenmedya/rustyfiles) is in the
   [comparison](https://claude.ai/artifact/BL597V5jMMqnrapWTJQVeJ).
   - **17, everyday use:** built. See "Phase 17" below.
   - **18, the look:** one calm glass surface, a sidebar with names, a fixed bar of actions, quiet
     columns, a details panel with a large picture.
   - **19, new tools:** converting video, sound, documents and tables; changing ZIP and 7z from
     inside; search from anywhere; folder rules; sending to another PC.
   - **20, Open and Save windows** of other apps, off by default and easy to undo.
   - Left out on purpose: a taskbar, a desktop, an emoji panel and a downloader.

Each phase ends the same way: its check set, speed, hand tests, a release.

## Phase 17: everyday use

Built on 2026-12-25:

- **Staying ready (#88):** the last window closed hides, and the next start brings it back
  with its tabs. On while Perli is the default file manager, or as the switch in Settings says.
- **Problems (#88):** `problems.log` in Perli's own folder holds panics, page errors and
  crashes, with the file each crash happened in. Nothing is sent.
- **Speed**, on GitHub's Windows machine: 60 to 91 ms to show again, 667 to 674 ms from nothing.
- **Two older bugs fixed:** closing one of several windows now keeps its tabs with the closed
  windows, and a window left off screen by an unplugged display comes back to the middle.
- **Tried and dropped (#87):** copying small files side by side. It measured no faster: each copy is
  renamed from its temp name, and renames in one folder wait for each other. Writing straight to the
  real name is faster and breaks "Nothing is ever half-written", so copying stays as it was.
- Check set `r`, passed on GitHub's Windows machine.
- Left: the first start after Windows starts is a full one; a hidden Perli keeps its memory; with
  each outside folder in a window of its own, each window is a full start.

## Phase 13: Games extras

From what Phase 11 C left for later. Built on 2026-12-13:

- **Games in Space:** a Games lens, offered when this PC has games. A shelf per drive, each game a
  slice as wide as what it takes; games not played for six months are grey and say so. A click
  opens Show in Games, Open install folder and Uninstall through the launcher. Inside a folder it
  shows only the games there.
- **GOG Galaxy covers** from Galaxy's own cache (`%ProgramData%\GOG.com\Galaxy\webcache`): a tall
  picture in the game's folder is its cover and a wide one its hero. The cache's layout was
  researched, not seen on a real PC, so this is the hand test most likely to need a change.
- **Xbox Game Bar captures** (`Videos\Captures`) found by the game's name in their file names.
  "Open Game Bar captures" opens the folder with a name filter for that game.
- **Grouping** in the Games place: by launcher, drive, or played lately, not for six months, or not
  known. Up and Down cross from one group to the next.
- Still not done: last played for Epic, GOG and Xbox, which none of them writes where Perli can read
  it.

## Phase 14 part A: more launchers

Built on 2026-12-13:

- **EA app:** a program in Windows' uninstall list whose folder holds `__Installer\installerdata.xml`.
  Its content ids start it with `origin2://game/launch?offerIds=…`.
- **Ubisoft Connect:** `HKLM\SOFTWARE\WOW6432Node\Ubisoft\Launcher\Installs\<id>`, named from the
  "Uplay Install <id>" uninstall key. Started with `uplay://launch/<id>/0`.
- **Battle.net:** uninstall lines with `--uid=<id>`. A table of known ids gives the product code
  `Battle.net.exe --exec="launch <code>"` starts. A game whose code isn't known still shows, but
  Play is off.
- Uninstall goes to Windows Settings for all three. A folder two launchers claim stays with the
  first (Steam or Epic before EA), so a game is listed once.
- Left: covers for these three (none keeps one Perli can read without signing in).

## Phase 14 part B: cloud limits

Built on 2026-12-13:

- **S3 between buckets:** a copy or move between two buckets on the same service, with the same
  key, is made by the service (`x-amz-copy-source` from the other bucket), in parts past 5 GB.
  Only into a free name; a name already there takes the old way, through this PC, which asks.
- **"Every file" in the cloud:** S3 and Dropbox list everything below a folder in one listing of
  pages (up to 100,000 keys on S3), so the search no longer stops at 400 folders or 20 s there.
  OneDrive, Google Drive, WebDAV, FTP and SFTP still walk.
- Left: Undo of a deleted Dropbox folder still stops at 2,000 files. Dropbox has no way to bring
  back a folder in one go, and it can't be tried until Dropbox is registered.

## Phase 14 part C: Office leftovers

Built on 2026-12-13:

- **Old passwords:** a .doc or .xls under an RC4 password (Office 97, and the CryptoAPI kind of
  Office XP and 2003) opens with its password, in memory only. Checked on files LibreOffice locked;
  the CryptoAPI kind is checked on made-up files only.
- **Big sheets:** up to 100,000 rows (and a million cells) are read. The table draws 500 rows at a
  time and more as you scroll; Go to a cell far down draws down to it first. Sort and filters
  still work over the whole sheet.
- Left: a .ppt under a password, and a .doc under Word's old XOR "obfuscation", are still
  refused.

## Phase 14 part D: previous versions

Built on 2026-12-13:

- **Older versions** in a file's menu, and as a part of Properties: each older copy Windows kept,
  newest first, from restore points (the volume's shadow copies) and File History. A copy that is
  the same as the file now, or as a newer copy, shows once.
- **Open** opens a read-only copy in its app. **Save a copy** puts it beside the file, named for
  when it was saved: "Plan (2026-12-01 09.05).docx". Nothing replaces the file itself.
- Left: files only, not folders. The time shown is when the copy was saved, not when the
  restore point was made. No check set: neither a restore point nor File History can be made up
  for one, so it is a hand test.

## Phase 14 part E: words in pictures

Built on 2026-12-13:

- **Search:** with "Inside files" on, a picture (PNG, JPEG, BMP, GIF, TIFF, WebP, HEIC, up to
  30 MB) fits when its words hold the text. Windows' own OCR reads them on this PC, in the user's
  languages; nothing goes online. Each picture is read once: its words are kept in `words.db`
  with its size and time, and read again only when it changes.
- **Copy words in it** in a picture's menu (Picture) copies what it says.
- Left: the first search over a folder of many pictures is slow, as each is read; later ones
  are quick. Pictures are read only when a search passes them, not ahead of time.

## Phase 14 part F: share

Built on 2026-12-13:

- **Share** in a file's or folder's menu, and as a command for the palette and keys: Windows'
  own Share sheet over Perli's window, with Nearby Sharing, Phone Link, Mail and any app that
  takes files.
- Left: Live cloud changes, the last idea of Phase 14, waits on the app registrations.

## Phase 15: LaTeX preview

Built on 2026-12-13:

- A `.tex` file shows as a page to read, like Markdown: the title block from `\maketitle`,
  headings, paragraphs, bold and italic, lists, tables (with `\multicolumn`), figures with
  captions and pictures beside the file, quotes, theorems, the abstract, footnotes, references
  and code. U shows the source; E edits it.
- **Math** (`$...$`, `\[...\]`, `equation`, `align`, `gather` and the rest) is drawn as MathML
  by the window itself, in Cambria Math, through `pulldown-latex`. The writer's own commands
  with no arguments (`\newcommand{\R}{\mathbb{R}}`, `\def`, `\DeclareMathOperator`) are
  written out first. Math it can't read shows as written.
- Links open only to the web; pictures come only from beside the file, found with or without
  their extension.
- Left: it is a reading of the source, not a TeX run, so there is no numbering of sections or
  equations, `\ref` shows its label, and commands with arguments of the writer's own, `\input`
  and BibTeX files are not followed. PDF output stays with a TeX install.

## Phase 16: accessibility pass

Built on 2026-12-13. A sweep of every view's markup and styles against "Everyone can use it" in
PRINCIPLES:

- **Focus:** every focus now shows the 2px accent line by default; menu items, column headers,
  new-file tiles and the settings search had taken theirs away and have it back.
- **Contrast themes:** a new `contrast.css` gives Windows contrast themes what tints, gradients
  and shadows showed: selected, pressed and checked things in Highlight, the current place
  underlined, switches and checkboxes drawn in system colours, a line round what floats. Tag and
  accent swatches and drawn views keep their own colours.
- **Screen readers:** the file list is named for its folder; small pictures beside names are
  hidden from screen readers, as their names are said already; each line of a song's lyrics is a
  button.
- Checked and fine: icon-only buttons all have names, inputs have labels, dialogs are named and
  modal, counts and results are announced, colours pass contrast (muted text 5.6:1 and 6.9:1,
  every accent at least 3:1 as a focus line).
- Left: Narrator and a contrast theme need a hand test on your PC; drawn views (Space, Twins,
  charts) keep their colours in a contrast theme.

## Phase 11 part C: games

The PRs only said "Parts B (servers) and C (games) follow". On 2026-12-11 you confirmed it was
roughly this, and that it should feel modern. It follows `docs/PRINCIPLES.md`: nothing is fetched
from the internet, and Perli never changes a game's files behind its launcher's back.

### Finding games

Read from files the launchers already keep on this PC:

- **Steam:** `libraryfolders.vdf`, each library's `appmanifest_*.acf` (name, folder, size, last
  played, update state) and covers from `appcache\librarycache`.
- **Epic:** `%ProgramData%\Epic\EpicGamesLauncher\Data\Manifests\*.item`.
- **GOG:** `HKLM\SOFTWARE\WOW6432Node\GOG.com\Games`, and GOG Galaxy's local images when it's
  there.
- **Xbox and Microsoft Store:** each drive's `.GamingRoot` and `XboxGames` folder, with the logo from
  the game's own package.
- **Maybe later:** EA app, Ubisoft Connect, Battle.net.

The "Games" section appears in the sidebar only when at least one launcher is found.

### The Games place

- **A cover wall.** Games open as a gallery of tall covers, from the launcher's own cache. A game
  with no cover gets its exe's icon on an accent-tinted tile. The wall rises in once, when it opens
  (stagger capped at 8), and then stays still.
- **One hero.** Hovering a cover lifts it slightly. The details panel shows the picked game with its
  cover large, and the panel's glass takes a faint tint from the cover's colours.
- **Each game shows:** its launcher, its size (from the index or Space), its drive and when it was
  last played. Sort and group by any of them, like any folder.
- **Open shows the install folder**, as a normal folder with every Perli tool.

### What you can do with a game

- **Play** through its launcher: `steam://rungameid/<id>`,
  `com.epicgames.launcher://apps/<name>?action=launch`, `goggalaxy://openGameView/<id>`, or the
  Xbox app's own entry.
- **Open its save folder.** Found from Steam Cloud's `userdata` paths and the usual places (Saved
  Games, Documents\My Games, AppData\LocalLow) that match the game's name. Not shown when it can't
  be found for sure.
- **Open its screenshots:** Steam's `760\remote\<id>\screenshots`, and Xbox Game Bar captures.
- **Back up its saves** to a folder of your choice, as a normal Perli copy job with Undo.
- **Uninstall** through its launcher (`steam://uninstall/<id>` and the like). Perli never deletes a
  game's folder itself.

### Modern touches

- **Live install and update bars.** A game the launcher is downloading shows a meter that rises from
  where it was, read from the launcher's own files as they change.
- **Games in Space.** A "Games" lens, or a games group on This PC: what each game takes per drive,
  with the ones not played for six months marked. "Uninstall" is offered there, through the launcher.
- **Palette words:** typing a game's name in the command palette finds it, with Play and Open folder.

### Built, and left for later (2026-12-11)

Built as above, with these differences:

- A game with no cover shows its GOG or Xbox logo, or its initials on a calm tile of its own
  color, not its exe's icon.
- Sort by last played, size or name. No grouping yet.
- Sizes Steam and Epic don't write down are counted by Perli, one folder at a time.
- The palette has "Play <game>" and "Open game <game>" (its install folder).
- A right-click on a cover, the Menu key or Shift+F10 opens the same actions as the details panel.

Left for later (Phase 12 or after):

- **Games in Space:** the lens or group with idle games marked. The Games place already marks
  games not played for six months and sorts by size.
- GOG Galaxy's own cover images, Xbox Game Bar captures and grouping.
- Last played for Epic, GOG and Xbox, which don't write it where Perli can read it.

### Tests and checks

- Rust tests over sample `libraryfolders.vdf`, `appmanifest`, Epic `.item` and `.GamingRoot` files.
- Check set `p` builds a fake Steam and Epic library under the run's own folder, so it never touches
  real games.
- Hand tests on a PC with real Steam, Epic, GOG and Xbox games.

## Phase 12: open known limits (merged)

Phase 10 was the fixes for Phases 8 and 9's known limits. Following the same pattern, these are the
limits still open after Phase 10, Office and Phase 11.

### Places and servers (#69, #70): part A, built

- Done: a phone stays open between calls (20 s), and ids of what was renamed or deleted on the
  phone are forgotten when its folder is listed again.
- Done: SFTP search runs the server's own GNU `find`, and walks folder by folder only where the
  server runs no commands. FTP and phones still walk, up to 20,000 rows.
- Done: an SFTP or FTP upload cut off goes on from where it stopped. WebDAV still starts over:
  chunked uploads differ on each server.
- Done: a copy within one SFTP server is made by its own `cp`. One within an FTP server, or within
  a phone that can't copy or move on itself, goes through this PC by itself instead of being
  refused.
- Live changes come from listing again every 10 to 30 s, not from each service's change feed (Graph
  delta, Dropbox longpoll, Drive changes). Those need the app registrations (below).
- Deferred extra: a ripple on rows that changed while the folder was open. The backend first has to
  say which rows are new.

### Office (#68): part B, built

- Done: Word tables join cells across columns and down rows, text boxes sit beside their
  paragraph, and EMF and WMF pictures show, drawn by Windows.
- Done: LibreOffice text documents keep bold, italic, underline, strike, centring, numbered and
  bulleted lists, links, and joined table cells.
- Done: LibreOffice passwords open: AES-CBC with PBKDF2 (3.4 to 24.2, checked on real files),
  AES-GCM with Argon2id (newer LibreOffice, whole package or part by part; checked on made-up
  files only) and OpenOffice's Blowfish.
- Done: .ppt shows text boxes outside the outline, and every word of a .ppt LibreOffice saved,
  which keeps nothing in its outline.
- .xls from Excel 95 or older is refused: no tool here saves one to test against.
- Done in Phase 14 C: old RC4 Office passwords open for .doc and .xls.
- Done in Phase 14 C: sheets show up to 100,000 rows and 200 columns, drawn as you scroll.
- Office's previewer servers keep running after the last preview, as they do for Explorer.

### Index, sync, Space and games: part C, built

- The admin helper works only for administrator accounts and NTFS fixed drives.
- Done: sync on change lets go of a USB source when Windows asks to eject it, and watches it again
  when it comes back. A watch that starts again runs once, for changes made while it wasn't
  watching. Changes made while no Perli ran at all still wait for the next change.
- An S3 bucket without versioning can't undo an overwrite.
- A Dropbox folder of more than 2,000 files comes back only on dropbox.com.
- A copy between two S3 buckets passes through this PC.
- An "every file" cloud search stops at 400 folders or 20 s.

- Done: without the index, Layers on This PC adds up each drive it hasn't seen yet, one at a time,
  and says which one it's on.
- The Tags lens draws up to 5,000 files. Compare threads show for at most 60 rows in sight.
- Brain shows 12 parts with up to 8 each. This one is a design choice, not a limit to fix.
- Done: game covers have a right-click menu, and "Open game" is a palette word. Games in Space,
  GOG covers, Game Bar captures and grouping wait.

## Waiting on you

- **App registrations** for OneDrive, Dropbox and Google Drive. Until their client IDs are filled
  in, sign-in says "Perli isn't registered with … yet". The change feeds above also wait on these.
- **Code signing** for the installer, so SmartScreen stops warning (see the README).
- **Hand tests** for everything, at the end. They need real hardware: phones, WSL, servers, games.

## What's done

| Phase | What | PRs |
|---|---|---|
| 1 | Scaffold, file list, speed budgets, navigation, tabs, sidebar, split panes, sorting, Settings | #1 to #13 |
| 2 | File engine, jobs, clipboard, Recycle Bin, undo and redo | #14 to #16 |
| 3 | Windows menus, drag and drop, search, grid pictures | #17 to #19 |
| 4 | Network and cloud folders, palette, default app, file tools, tags, sidebar sections, updater | #20 to #24 |
| 5 | Quick preview, details, ZIP, comics, books, 3D models, MIDI, audio | #25 to #28 |
| Improvement list, part 1 | Fixes, default app, look, Windows parts, reach, "Later" | #29 to #35 |
| Improvement list, part 2 | Viewers, file work, finding, arranging, getting around, places and look | #36 to #43 |
| Fixes A to D | File safety, viewers, list and places, housekeeping | #44 to #47 |
| Set-aside features and more | Compare, ZIP as a folder, more archives, PDF, fonts, SQLite, Parquet, picture tools, releases page (0.4.0 and 0.5.0) | #48 to #54 |
| 7 | Views and home, find and compare, workspaces and keys, popups | #55 to #58 |
| 8 | File, archive, view and viewer leftovers, Mermaid, whole-PC index, cloud places, sync | #59 to #62 |
| 9 | Space, Time river, Twins, Colour wall, moments | #63 to #65 |
| 10 | Limits of Phases 8 and 9, admin index helper (0.6.0) | #66, #67 |
| Office | Office previewers and Perli's own Office readers (0.7.0) | #68 |
| 11 | Places A and B, games | #69, #70, #71 |
| 12 | Limits of Phases 10, 11 and Office | #72, #73, #74 |

## How the work is done

- **One branch per piece of work**, named for the topic (`places-a`, `limits-9`). A phase too big to
  review in one go is split into parts, each stacked on the one before.
- **Every PR description has the same headings:** Summary, Extras, Evidence, Merge Danger, Hand
  tests, Known limits. Known limits become the next fix list.
- **Evidence before review:** `npx tsc --noEmit -p .`, `cargo clippy --all-targets` and `npm test`,
  all clean, with the counts written in the PR.
- **Real-app checks:** each phase gets a check set in `scripts/checks/`, run once on a release build
  at the end of the phase. See `scripts/checks/README.md`.
- **Budgets:** `budgets.json` sets the gates for installer size, start time, RAM and scroll.
  `npm run bench` measures them.
- **Releases** are built, signed and published by GitHub (`.github/workflows/release.yml`), usually
  one per phase. In one PR, raise the version in `package.json`, `package-lock.json`,
  `src-tauri/Cargo.toml`, `src-tauri/Cargo.lock` and `src-tauri/tauri.conf.json`, and rewrite
  `docs/RELEASE_NOTES.md`. Merging it publishes the release.
