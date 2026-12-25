"""Fixtures for Phase 17's real-app check (everyday use): two folders to open from outside."""
import pathlib
import sys

home = pathlib.Path(sys.argv[1])
for name in ["Kept", "Passing"]:
    (home / name).mkdir(parents=True, exist_ok=True)
    (home / name / f"in {name}.txt").write_text(name)
print("r fixtures made")
