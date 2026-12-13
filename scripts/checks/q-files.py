"""Fixtures for Phase 13's real-app check (Games extras): set p's made-up games, and Game Bar
captures of one of them in the run's own `games\\Captures`."""
import pathlib
import runpy
import sys

here = pathlib.Path(__file__).parent
runpy.run_path(str(here / "p-files.py"), run_name="__main__")

captures = pathlib.Path(sys.argv[1]) / "games" / "Captures"
captures.mkdir(parents=True, exist_ok=True)
for name in ["Lantern Bay 2026-03-02 18-22-10.png", "Lantern Bay 3_4_2026 6_22_10 PM.mp4", "Desktop 2026-03-02 18-30-00.png"]:
    (captures / name).write_bytes(b"\0" * 1000)
print("q fixtures made")
