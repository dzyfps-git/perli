import { test } from "node:test";
import assert from "node:assert/strict";
import { gameShelves, MOST_ON_SHELF, type ShelfItem } from "./shelves.ts";

const item = (name: string, folder: string, bytes: number, idle?: string): ShelfItem => ({ id: `steam:${name}`, name, folder, bytes, idle });

test("each drive gets a shelf, the biggest game first, as wide as what it takes", () => {
  const games = [
    item("Small", "C:\\Games\\Small", 100),
    item("Big", "C:\\Games\\Big", 300),
    item("Far", "D:\\Games\\Far", 400, "Not played since May"),
    item("Shared", "\\\\nas\\games\\Shared", 50),
  ];
  const { slices, shelves } = gameShelves(games, "", 1000, 600);
  assert.deepEqual(shelves.map((shelf) => [shelf.drive, shelf.bytes, shelf.count]), [["C:", 400, 2], ["D:", 400, 1], ["Elsewhere", 50, 1]]);
  const c = slices.filter((slice) => slice.drive === "C:");
  assert.deepEqual(c.map((slice) => slice.game?.name), ["Big", "Small"]);
  assert.ok(Math.abs(c[0].w / c[1].w - 3) < 0.05, "widths follow the bytes");
  assert.equal(slices.find((slice) => slice.game?.name === "Far")?.idle, "Not played since May");
  // Shelves stack down the stage without overlapping, and the fuller ones are thicker.
  assert.ok(shelves[0].y + shelves[0].h < shelves[1].y);
  assert.ok(shelves[0].h > shelves[2].h);
});

test("inside a folder only its games show, and a game of unknown size still gets a slice", () => {
  const games = [item("Here", "D:\\SteamLibrary\\common\\Here", 0), item("There", "D:\\Other\\There", 10), item("Also", "D:\\SteamLibrary\\common\\Also", 500)];
  const { slices } = gameShelves(games, "D:\\SteamLibrary\\", 1000, 600);
  assert.deepEqual(slices.map((slice) => slice.game?.name), ["Also", "Here"]);
  assert.ok(slices[1].w >= 2);
  assert.deepEqual(gameShelves(games, "D:\\SteamLib", 1000, 600).slices, [], "a folder's name is matched whole");
  assert.deepEqual(gameShelves([], "", 1000, 600), { slices: [], shelves: [] });
});

test("past the most a shelf shows, the rest share one slice that says how many", () => {
  const games = Array.from({ length: MOST_ON_SHELF + 3 }, (_, at) => item(`G${at}`, `C:\\G${at}`, 1000 - at));
  const { slices } = gameShelves(games, "", 1200, 600);
  assert.equal(slices.length, MOST_ON_SHELF + 1);
  const more = slices.at(-1)!;
  assert.deepEqual([more.id, more.more, more.game], ["more@C:", 3, undefined]);
});
