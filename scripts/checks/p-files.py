"""Fixtures for Phase 11 and 12's real-app check (Places and Games, PRs #69 to #74).

The games are made up: a Steam folder with two libraries and an Epic manifests folder under the
run's own `home\\games`, which the harness points Perli at with PERLI_GAMES_ROOT. Real launchers and
real games are never read or touched.
"""
import json
import os
import pathlib
import struct
import sys
import time
import zlib

home = pathlib.Path(sys.argv[1])
# The harness sets LOCALAPPDATA to the run's own `data`, beside `home`, where saves are looked for.
local = home.parent / "data"
games = home / "games"
steam = games / "Steam"
now = int(time.time())
DAY = 86_400


def made(path, size=0, text=None, data=None):
    path.parent.mkdir(parents=True, exist_ok=True)
    if text is not None:
        path.write_text(text, encoding="utf-8")
    elif data is not None:
        path.write_bytes(data)
    else:
        path.write_bytes(os.urandom(size))
    return path


def png(width, height, top, bottom):
    """A tall picture fading from one colour to another, which Perli draws like any cover."""
    rows = b""
    for y in range(height):
        mix = y / max(1, height - 1)
        pixel = bytes(round(a + (b - a) * mix) for a, b in zip(top, bottom))
        rows += b"\x00" + pixel * width
    chunk = lambda kind, body: struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))
    header = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")


def vdf_path(path):
    return str(path).replace("\\", "\\\\")


def manifest(library, app, name, folder, size, played, flags=4, done=0, total=0):
    made(library / "steamapps" / "common" / folder / f"{folder}.exe", 40_000)
    made(
        library / "steamapps" / f"appmanifest_{app}.acf",
        text=f'''"AppState"
{{
	"appid"		"{app}"
	"name"		"{name}"
	"installdir"		"{folder}"
	"SizeOnDisk"		"{size}"
	"LastPlayed"		"{played}"
	"StateFlags"		"{flags}"
	"BytesToDownload"		"{total}"
	"BytesDownloaded"		"{done}"
}}
''',
    )


# Steam: its own library and a second one, as on a PC with games on two drives.
second = games / "Library2"
made(
    steam / "steamapps" / "libraryfolders.vdf",
    text=f'''"libraryfolders"
{{
	"0" {{ "path" "{vdf_path(steam)}" }}
	"1" {{ "path" "{vdf_path(second)}" }}
}}
''',
)
manifest(steam, 4001001, "Lantern Bay", "Lantern Bay", 3_000_000_000, now - DAY)
manifest(second, 4001002, "Quiet Harbor", "Quiet Harbor", 1_000_000_000, now - 700 * DAY)
# Updating: installed (4) with an update running (256), 40% of the way.
manifest(steam, 4001003, "Signal Forge", "Signal Forge", 500_000_000, now - 3 * DAY, flags=4 | 256, done=400_000_000, total=1_000_000_000)
# Steam's own tools are never listed as games.
manifest(steam, 228980, "Steamworks Common Redistributables", "Steamworks Shared", 0, 0)

cache = steam / "appcache" / "librarycache"
made(cache / "4001001" / "library_600x900.jpg", data=png(60, 90, (30, 60, 120), (220, 140, 60)))
made(cache / "4001002_library_600x900.jpg", data=png(60, 90, (20, 90, 70), (200, 210, 190)))
user = steam / "userdata" / "1234"
made(user / "4001001" / "remote" / "slot1.sav", 2_000)
made(user / "760" / "remote" / "4001001" / "screenshots" / "first light.png", data=png(32, 18, (10, 10, 40), (250, 200, 120)))

# Epic: one game, and an extra that belongs to it, which isn't a game of its own.
epic = games / "Manifests"
moss = games / "Epic Games" / "MossLighthouse"
made(moss / "MossLighthouse.exe", 30_000)
item = {
    "AppName": "MossLighthouse",
    "DisplayName": "Moss Lighthouse",
    "InstallLocation": str(moss),
    "InstallSize": 2_000_000_000,
    "CatalogNamespace": "check",
    "CatalogItemId": "moss",
    "AppCategories": ["public", "games", "applications"],
}
made(epic / "MOSS.item", text=json.dumps(item))
made(epic / "MOSSEXTRA.item", text=json.dumps({**item, "AppName": "MossExtra", "DisplayName": "Moss Lighthouse Soundtrack", "MainGameAppName": "MossLighthouse"}))
# Its saves sit in LOCALAPPDATA under its own name, where Perli looks.
made(local / "Moss Lighthouse" / "slot1.sav", 3_000)
made(local / "Moss Lighthouse" / "settings.ini", text="[video]\nwidth=1920\n")
(home / "backups").mkdir(parents=True, exist_ok=True)

print("p fixtures made")
