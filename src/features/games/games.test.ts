import { test } from "node:test";
import assert from "node:assert/strict";
import type { Game } from "../../api";
import { formatSize } from "../../ui/format.ts";
import { busyText, columnsOf, groupedGames, hueOf, idleText, initials, meanColor, movedSelection, movedVertically, playedText, shownGames, summary } from "./games.ts";

const game = (name: string, more: Partial<Game> = {}): Game => ({
  id: `steam:${name}`,
  launcher: "steam",
  name,
  folder: `C:\\Games\\${name}`,
  size: 0,
  played: 0,
  cover: null,
  hero: null,
  logo: null,
  saves: null,
  shots: null,
  captures: null,
  busy: null,
  remove: null,
  playable: true,
  ...more,
});

const at = (text: string) => new Date(text).getTime() / 1000;

test("shownGames keeps one launcher and a search, in the order asked", () => {
  const games = [
    game("Saltwind", { launcher: "epic", size: 30, played: at("2026-12-10T12:00") }),
    game("Lantern Deep", { size: 50, played: at("2026-12-11T09:00") }),
    game("Copper Moth", { launcher: "epic", size: 0, played: 0 }),
  ];
  const names = (list: Game[]) => list.map((one) => one.name);
  assert.deepEqual(names(shownGames(games, { query: "", sort: "name" })), ["Copper Moth", "Lantern Deep", "Saltwind"]);
  assert.deepEqual(names(shownGames(games, { query: "", sort: "played" })), ["Lantern Deep", "Saltwind", "Copper Moth"]);
  assert.deepEqual(names(shownGames(games, { launcher: "epic", query: "", sort: "size" })), ["Saltwind", "Copper Moth"]);
  // A size Perli counted itself sorts like the launcher's own.
  assert.deepEqual(names(shownGames(games, { query: "", sort: "size" }, { "steam:Copper Moth": 90 })), ["Copper Moth", "Lantern Deep", "Saltwind"]);
  assert.deepEqual(names(shownGames(games, { query: "deep LANTERN", sort: "name" })), ["Lantern Deep"]);
  assert.deepEqual(names(shownGames(games, { query: "epic", sort: "name" })), ["Copper Moth", "Saltwind"], "a launcher's name finds its games");
  assert.equal(games[0].name, "Saltwind", "the list it was given is left alone");
});

test("playedText says when, as a person would", () => {
  const now = new Date("2026-12-11T15:00");
  assert.equal(playedText(0, now), "");
  assert.equal(playedText(at("2026-12-11T01:00"), now), "Today");
  assert.equal(playedText(at("2026-12-10T23:00"), now), "Yesterday");
  assert.equal(playedText(at("2026-12-06T10:00"), now), "Sunday");
  assert.equal(playedText(at("2026-12-02T10:00"), now), "Last week");
  assert.equal(playedText(at("2026-11-20T10:00"), now), "3 weeks ago");
  assert.equal(playedText(at("2026-03-02T10:00"), now), "March");
  assert.equal(playedText(at("2025-05-02T10:00"), now), "May 2025");
});

test("idleText marks a game left alone for six months", () => {
  const now = new Date("2026-12-11T15:00");
  assert.equal(idleText(0, now), undefined, "never played says nothing, since only Steam keeps the date");
  assert.equal(idleText(at("2026-08-01T10:00"), now), undefined);
  assert.equal(idleText(at("2026-05-20T10:00"), now), "Not played since May");
  assert.equal(idleText(at("2024-09-20T10:00"), now), "Not played since September 2024");
});

test("busyText says how a download stands", () => {
  assert.equal(busyText({ installing: false, paused: false, done: 62, total: 100 }), "Updating, 62%");
  assert.equal(busyText({ installing: true, paused: false, done: 100, total: 100 }), "Installing, 99%", "it only says done when the launcher does");
  assert.equal(busyText({ installing: true, paused: false, done: 0, total: 0 }), "Installing");
  assert.equal(busyText({ installing: false, paused: true, done: 1, total: 4 }), "Update paused");
});

test("summary counts games, bytes and drives", () => {
  assert.equal(summary([], {}, formatSize), "");
  assert.equal(summary([game("A")], {}, formatSize), "1 game");
  const games = [game("A", { size: 2 * 1024 ** 3 }), game("B", { folder: "d:\\B" })];
  assert.equal(summary(games, { "steam:B": 1024 ** 3 }, formatSize), "2 games · 3.0 GB on 2 drives");
});

test("a game with no cover gets its initials and a steady hue", () => {
  assert.equal(initials("Hollow Signal"), "HS");
  assert.equal(initials("ninefold"), "N");
  assert.equal(initials("Drift: & Dust II"), "DD");
  assert.equal(initials("Ōkami HD"), "ŌH");
  assert.equal(hueOf("Ninefold"), hueOf("Ninefold"));
  assert.ok(hueOf("Ninefold") >= 0 && hueOf("Ninefold") < 360);
});

test("meanColor averages the solid pixels", () => {
  const pixels = new Uint8ClampedArray([10, 20, 30, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 90, 100, 110, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
  assert.deepEqual(meanColor(pixels), [50, 60, 70]);
  assert.equal(meanColor(new Uint8ClampedArray(16)), undefined);
});

test("arrow keys move through the wall a row at a time", () => {
  assert.equal(columnsOf([0, 0, 0, 200, 200]), 3);
  assert.equal(columnsOf([0, 0]), 2);
  assert.equal(movedSelection("ArrowDown", 1, 8, 5), 6);
  assert.equal(movedSelection("ArrowDown", 4, 8, 5), 4, "past the end it stays");
  assert.equal(movedSelection("ArrowLeft", 0, 8, 5), 0);
  assert.equal(movedSelection("End", 0, 8, 5), 7);
  assert.equal(movedSelection("a", 0, 8, 5), undefined);
});

test("groupedGames splits by launcher, drive or when played, keeping the order given", () => {
  const now = new Date("2026-12-12T12:00");
  const games = [
    game("Lantern Deep", { played: at("2026-12-11T09:00") }),
    game("Saltwind", { launcher: "epic", folder: "D:\\Epic\\Saltwind" }),
    game("Old Mill", { launcher: "gog", played: at("2025-01-03T10:00"), folder: "\\\\nas\\games\\Old Mill" }),
    game("Drift", { launcher: "xbox", folder: "E:\\XboxGames\\Drift", played: at("2026-11-01T10:00") }),
  ];
  const shape = (by: Parameters<typeof groupedGames>[1]) => groupedGames(games, by, now).map((group) => [group.label, group.games.map((one) => one.name)]);
  assert.deepEqual(shape("none"), [["", ["Lantern Deep", "Saltwind", "Old Mill", "Drift"]]]);
  assert.deepEqual(shape("launcher"), [["Steam", ["Lantern Deep"]], ["Epic", ["Saltwind"]], ["GOG", ["Old Mill"]], ["Xbox", ["Drift"]]]);
  assert.deepEqual(shape("drive"), [["C:", ["Lantern Deep"]], ["D:", ["Saltwind"]], ["E:", ["Drift"]], ["Elsewhere", ["Old Mill"]]]);
  assert.deepEqual(shape("played"), [
    ["Played lately", ["Lantern Deep", "Drift"]],
    ["Not played for 6 months", ["Old Mill"]],
    ["Last played not known", ["Saltwind"]],
  ]);
  assert.deepEqual(groupedGames([], "launcher", now), []);
});

test("movedVertically goes to the nearest card in the row above or below, across groups", () => {
  // Two groups: three cards in a row, then a heading, then two cards.
  const boxes = [
    { top: 0, left: 0 },
    { top: 0, left: 100 },
    { top: 0, left: 200 },
    { top: 260, left: 0 },
    { top: 260, left: 100 },
  ];
  assert.equal(movedVertically("ArrowDown", 2, boxes), 4, "the last of a long row lands on the last of a short one");
  assert.equal(movedVertically("ArrowDown", 0, boxes), 3);
  assert.equal(movedVertically("ArrowUp", 4, boxes), 1);
  assert.equal(movedVertically("ArrowUp", 1, boxes), 1, "the top row stays");
  assert.equal(movedVertically("ArrowDown", 3, boxes), 3, "and so does the bottom");
  assert.equal(movedVertically("ArrowDown", 9, boxes), 9);
});
