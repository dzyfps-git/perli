# Memory

Claude's notes for this repo. Keep it short: it replaces every other memory, so a new thread reads
this one file and nothing else at the start. Read `docs/PLAN.md` or `docs/PRINCIPLES.md` only when
the work needs them.

## How you like to work

- No `CLAUDE.md` in the repo. The global one is yours; a project one loads every session and bloats
  it. Notes go here.
- You test everything by hand once, at the end. Don't stop to wait for hand tests; keep building.
- Merge each PR yourself once its CI is green, and keep going phase after phase without waiting
  (2026-12-13). Stop only for what needs you: app registrations, your PC.
- Keep a backup after every phase. A cloud session can't push tags (auto mode blocks making one
  through the API too), so the release tag (`v0.x.0`) GitHub makes is the backup; `v0.7.0` is `main`
  before Phase 11.
- Plain words, short answers.

## Where things are

- Plan, next steps, open limits: `docs/PLAN.md`.
- Product and design rules: `docs/PRINCIPLES.md`. Design system: the "House" artifact.
- State (2026-12-13): Phases 13 to 16 built as stacked PRs #77 to #85, merged in order as CI
  turns green. Live cloud changes waits on your app registrations. What waits for you: check
  sets `p` and `q`, bench, hand tests (listed in each PR), then a release, which is the backup.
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
- Windows CI's two real-clipboard tests used to share one window station (an unnamed one is
  named for the logon) and failed now and then; each now names its own (#82).
- The signing key was lost in the 2026-12-06 PC reset. A new one (no password) was made on
  2026-12-17 at `~/.tauri/perli.key` for 0.8.0, so 0.7.0 and older can't update to it. Keep a
  private backup of that file. GitHub signs releases with a copy, the repository secret
  `TAURI_SIGNING_PRIVATE_KEY`.
- To release, merge a PR that raises the version (steps in `docs/PLAN.md`, "Releases").
  Nothing runs on your PC.
- LibreOffice 24.2 is installed here: it makes real test files (locked .odt, .ppt) through
  Python `uno`. It can't save Excel 95.
- A check set can run on GitHub's Windows machine. It runs as administrator, where WebView2 ignores
  `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS`, so set the debugging port by policy first:
  `HKLM\SOFTWARE\Policies\Microsoft\Edge\WebView2\AdditionalBrowserArguments`, value `perli.exe`.
