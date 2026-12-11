# Memory

Claude's notes for this repo. Keep it short: it replaces every other memory, so a new thread reads
this one file and nothing else at the start. Read `docs/PLAN.md` or `docs/PRINCIPLES.md` only when
the work needs them.

## How you like to work

- No `CLAUDE.md` in the repo. The global one is yours; a project one loads every session and bloats
  it. Notes go here.
- You test everything by hand once, at the end. Don't stop to wait for hand tests; keep building.
- You're fine with Claude merging PRs once CI passes.
- Keep a backup after every phase. A cloud session can't push tags, so the release tag (`v0.x.0`)
  is the backup; `v0.7.0` is `main` before Phase 11.
- Plain words, short answers.

## Where things are

- Plan, next steps, open limits: `docs/PLAN.md`.
- Product and design rules: `docs/PRINCIPLES.md`. Design system: the "House" artifact.
- State (2026-12-11): #69 and #70 merged into `main`. Building Phase 11 part C (games).
- Mockup of the Games place: https://claude.ai/artifact/5Znb7pkBtDAj2jYiNfCW4A

## Things learned

- The original plan was lost in a PC reset. `docs/PLAN.md` was rebuilt from PRs #1 to #70.
- Each phase ends with one real-app check set and a release.
- `perli` is public so GitHub CI is free. Releases live in `perli` since 0.4.0 (`perli-releases` has
  0.1 to 0.3). They must stay public: the updater downloads them without signing in.
