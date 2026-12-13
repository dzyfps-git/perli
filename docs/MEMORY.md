# Memory

Claude's notes for this repo. Keep it short: it replaces every other memory, so a new thread reads
this one file and nothing else at the start. Read `docs/PLAN.md` or `docs/PRINCIPLES.md` only when
the work needs them.

## How you like to work

- No `CLAUDE.md` in the repo. The global one is yours; a project one loads every session and bloats
  it. Notes go here.
- You test everything by hand once, at the end. Don't stop to wait for hand tests; keep building.
- Merge each PR yourself once its CI is green, and keep going phase after phase without waiting
  (2026-12-13). Stop only for what needs you: app registrations, your PC, signing.
- Keep a backup after every phase. A cloud session can't push tags (auto mode blocks making one
  through the API too), so the release tag (`v0.x.0`) you make is the backup; `v0.7.0` is `main`
  before Phase 11.
- Plain words, short answers.

## Where things are

- Plan, next steps, open limits: `docs/PLAN.md`.
- Product and design rules: `docs/PRINCIPLES.md`. Design system: the "House" artifact.
- State (2026-12-13): #71 to #74 merged. #75 (check set `p`, plan) then #77 (Phase 13, stacked)
  wait for you. Phase order you chose: 13 Games extras, 14 new tools and old limits, 15 LaTeX,
  16 accessibility. 0.8.0 waits on your run of set `p`, bench and hand tests.
- Mockup of the Games place: https://claude.ai/artifact/5Znb7pkBtDAj2jYiNfCW4A

## Things learned

- The original plan was lost in a PC reset. `docs/PLAN.md` was rebuilt from PRs #1 to #70.
- Each phase ends with one real-app check set and a release.
- `perli` is public so GitHub CI is free. Releases live in `perli` since 0.4.0 (`perli-releases` has
  0.1 to 0.3). They must stay public: the updater downloads them without signing in.
- The Windows Rust code type-checks here on Linux: `rustup target add x86_64-pc-windows-msvc`,
  then `cargo clippy --target x86_64-pc-windows-msvc --tests` with `CC_`/`AR_x86_64_pc_windows_msvc`
  pointed at stub scripts that only write empty outputs. Tests still need Windows CI.
- Checks never see real games: the harness sets `PERLI_GAMES_ROOT` to the run's own folder.
- LibreOffice 24.2 is installed here: it makes real test files (locked .odt, .ppt) through
  Python `uno`. It can't save Excel 95.
