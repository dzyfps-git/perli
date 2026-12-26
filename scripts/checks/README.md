# Real-app checks

These start the release build of Perli and drive it the way a person would, then print `ok` or `FAIL` for each step. They talk to the app over CDP and page events only, so they never move your real mouse or press your real keys. Each run gets its own LOCALAPPDATA, TEMP and user name, so your own Perli settings are left alone. The window opens on the second monitor (x -1700).

## Run

1. Build first: `npx tauri build --no-bundle`. The checks find `perli.exe` through `cargo metadata`; set `PERLI_EXE` to use another one.
2. Run a set: `node scripts/checks/run.mjs c`. To run some parts only, set `ONLY`, for example `ONLY=s3,note`.

Screenshots go to `shots-<set>/` here. Nothing else stays behind.

## Sets

| Set | PR | Parts |
| --- | --- | --- |
| `a1-check.mjs` | A1 (#59) | Its own older harness: run it with `node scripts/checks/a1-check.mjs`. Parts: nested archives, method column, archive cache, mail, tags, templates, midi, picture switches |
| `a2` | A2 (#60) | mail, compare, git, gallery, columns, keep plain, pdf, diff, windows |
| `b` | B (#61) | mermaid, mail, midi, reload, git, compare, copies, index. The index part walks every drive, which takes several minutes. |
| `c` | C (#62) | cloud-sheet, sync, s3, note, pdf-scripts |
| `s` | 9A-9C (#63-#65) | open, hover, lenses, into, find, picture, pulse, tags, home, river, twins, alike, colour, fingerprint, age, stream, threads, bridge. The picture goes to the run's own folder, not your Pictures. |
| `t` | 10A, 10B (#66, #67) | tags-many, river-hidden, twins-places, home-tide, fingerprint-theme, diagram-theme, threads-stacked, stream-deep, sync-change (about 5 minutes), s3-batch (SeaweedFS), index-space (walks every drive, several minutes). |
| `o` | Office (0.7.0) | word-office, cover, escape, fast, internet, locked, sheet, slides, broken, compare. Needs Office's templates in `C:\Program Files\Microsoft Office\root\Templates\1033`; the fixtures run one ignored Rust test to lock a document. Escape only notes whether a posted Esc closes the preview (a real key press is a hand test). |
| `p` | 11A-11C, 12A-12C (#69-#74) | games-sidebar, games-wall, games-menu, games-palette, games-backup, layers-pc (with the index off), libraries (reads the PC's own, skipped when there are none). The games are a made-up Steam library (two folders) and Epic manifests under the run's own folder: every run points Perli at it with `PERLI_GAMES_ROOT`, so no set ever sees your real games. Nothing is played or uninstalled. Phones, WSL, disk images and servers stay hand tests. |
| `q` | 13 (Games extras) | games-group, games-captures, space-games. Set p's made-up games, with Game Bar captures in the run's own folder. GOG Galaxy's covers stay a hand test. |
| `r` | 17 (Everyday use) | rest, folder, fully, passing, off, problems. Also notes how long the window takes to show, from its rest and from nothing. |

Each set's fixtures come from `<set>-files.py`. `helpers.js` is loaded into the page for clicks, typing and reading rows.

## S3 parts

The `s3` and `note` parts need a local SeaweedFS server, and they are skipped when it isn't running.

1. Download `windows_amd64.zip` from the SeaweedFS releases on GitHub (seaweedfs/seaweedfs) and put `weed.exe` in `scripts/checks/seaweed/bin/`, or set `WEED` to where it is.
2. Start it with `python scripts/checks/seaweed.py` and leave it running. The first start makes a test key in `seaweed-run/`.

Each run starts on an empty `perli-test` bucket, and it removes the places it added, so no keys stay in Credential Manager.

## Tips

- Close a quick preview with Space. Escape is the native dialog cancel, which a key sent by a script doesn't trigger.
- Undo is a list-only key: focus the list (`P.grid().focus()`) before Ctrl+Z.
- Don't reload the page in a check. Old view ids then say "This folder is no longer open".
- Don't name a variable `key`: that hides the `key()` helper.
