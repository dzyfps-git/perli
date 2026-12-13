# Perli principles

Rebuilt on 2026-12-11 from the pull requests and from House, the design system that was taken from
Perli ([House artifact](https://claude.ai/artifact/8CV6PqhGZiFWx2gL1Rc6Tx)). Every new feature,
games included, follows these.

## What Perli is

A calm, fast file explorer for Windows. The things you reach for every day are one key away, and
everything else stays out of sight until you need it.

## Files come first

- Every change can be undone: copies, moves, renames, deletes, tags and saves. Undo outlives the
  session.
- Nothing is ever half-written. A file is written to a `~perli-<pid>-<n>.part` temp next to its
  target, and only then takes its real name. A send that is cut off leaves the old file as it was.
- Undo never deletes for good. A permanent delete always asks, and it says that it can't be undone.
- Recursive work never follows junctions or symlinks.
- A drop from another app runs as Perli's own job. The source app is told "nothing done", so it never
  deletes anything itself.
- When another program owns the files (a cloud service, a phone, a game launcher), Perli works
  through that program and never behind its back.

## Fast, and never stuck

- `budgets.json` sets the gates: installer size, start time, idle RAM, RAM after use and scroll.
  `npm run bench` measures them, and every phase reports them.
- The UI never waits on Windows or the network. Shell extensions, thumbnail handlers and previewers
  run on threads of their own, and one that hangs is dropped.
- The result is there at once. Motion plays over it; nothing waits for an animation.
- Long lists stream in, and new rows land after the ones on screen, so nothing moves under the
  cursor.

## Private and offline by default

- Perli fetches nothing it wasn't asked to. Web pictures in a document never load, scripts in
  Markdown never run, and only web and mail links open.
- Perli never downloads a cloud file just to draw it.
- Optional features that need more (the whole-PC index, the admin helper) are off until turned on.
- A quiet check, such as the update check, says nothing when it fails, because being offline is
  normal.

## At home on Windows

- It uses what Windows already ships: WebView2 instead of a bundled Chromium, Segoe UI Variable,
  Segoe Fluent Icons, and Windows' own previewers and thumbnails.
- It needs no administrator. It installs for one account and updates itself. Admin is asked for once,
  only for an opt-in feature.
- Menus, sheets, popups and dialogs are Perli's own, so no leftover browser or native parts show.

## The look (from House)

- **Ground:** near-black or near-white, with a trace of the accent in every surface (3, 6 and 18%).
  Hairline borders. Glass only for what floats.
- **One hero per screen.** A signature moment marks a real event: the app opened, a number grew, the
  theme changed. Rows, menus, forms and settings stay quiet.
- **Motion must say something:** where a thing came from, where it went, what changed. Things travel
  instead of blinking. In is longer than out. A stagger stops counting at 8 items. Number and bar
  changes travel from the old value and never restart from zero.
- **Perli's moments:** the accent drifting through the name, the comet on the active tab, the tide
  in a drive bar, the theme spreading from its button. Loops pause while the window isn't in use,
  with at most two on a screen.
- **The gradient** is for thin things (a 2 to 6px line, a tick, a switch) and the app's name. Never
  a background or a big button.
- **No emoji, no coloured cards,** and no shadow on anything that doesn't float.
- **Type:** one family at 13px. Weight 600 and the muted colour make the order, not size. Changing
  numbers use tabular figures.
- **Space:** `space-1` to `space-4` and nothing between. Every colour, size and timing comes from
  `src/styles/tokens.css`.
- **Reduced motion** always wins: the same end state, at once.

## Everyone can use it

- Everything works from the keyboard, and the key shows in the menu and the hover text.
- Focus is a solid 2px accent outline. It is never removed.
- Icon-only buttons have an accessible name. Every state has a word or an icon too, not only a
  colour.
- Drawn views (Space, Twins, compare) give screen readers a list of what is drawn.

## Words

Short, plain, sentence case, said to the person. Name the thing and what happened. Buttons are verbs:
"Delete", "Keep both". A destructive question names what goes and whether it can come back. No
exclamation marks, no "Oops", no "successfully". PR descriptions are written the same way.

## Honest work

- Every PR shows its evidence (type check, clippy, tests, with counts) and has Merge Danger, Hand
  tests and Known limits sections.
- What wasn't proven is said plainly, for example "a real drag can't run in a check".
- Checks never touch the person's real mouse, keyboard, clipboard or settings. Each run gets its own
  LOCALAPPDATA, TEMP and user name.
- Known limits become the next fix list.
