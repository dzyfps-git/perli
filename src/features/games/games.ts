/** What the Games place shows: which games, in what order, and the words beside each. */

import type { Game, GameLauncher } from "../../api";

export const LAUNCHERS: Record<GameLauncher, string> = {
  steam: "Steam",
  epic: "Epic",
  gog: "GOG",
  xbox: "Xbox",
  ea: "EA",
  ubisoft: "Ubisoft",
  battlenet: "Battle.net",
};
export const LAUNCHER_ORDER: GameLauncher[] = ["steam", "epic", "gog", "xbox", "ea", "ubisoft", "battlenet"];

export type GameSort = "played" | "size" | "name";
export type GameGroup = "none" | "launcher" | "drive" | "played";
export const GROUPS: Record<GameGroup, string> = { none: "No groups", launcher: "Launcher", drive: "Drive", played: "Last played" };
export const SORTS: Record<GameSort, string> = { played: "Last played", size: "Size", name: "Name" };

/** A game not played for this long is marked, so Space can show what could go. */
export const IDLE_MONTHS = 6;
const DAY = 86_400;
const MONTHS = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const WEEKDAYS = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

/** A game's size: the launcher's own number, or the one Perli counted. */
export const sizeOf = (game: Game, counted: Record<string, number>) => game.size || counted[game.id] || 0;

/** The games one launcher, a search and an order leave. */
export function shownGames(
  games: Game[],
  how: { launcher?: GameLauncher; query: string; sort: GameSort },
  counted: Record<string, number> = {},
): Game[] {
  const words = how.query.toLowerCase().split(/\s+/).filter(Boolean);
  const kept = games.filter(
    (game) =>
      (!how.launcher || game.launcher === how.launcher) &&
      words.every((word) => game.name.toLowerCase().includes(word) || LAUNCHERS[game.launcher].toLowerCase() === word),
  );
  const byName = (a: Game, b: Game) => a.name.localeCompare(b.name, undefined, { sensitivity: "base", numeric: true });
  const order: Record<GameSort, (a: Game, b: Game) => number> = {
    name: byName,
    played: (a, b) => b.played - a.played || byName(a, b),
    size: (a, b) => sizeOf(b, counted) - sizeOf(a, counted) || byName(a, b),
  };
  return kept.sort(order[how.sort]);
}

/** When a game was last played, in words: "Today", "Yesterday", "Sunday", "March", "May 2024". */
export function playedText(played: number, now: Date): string {
  if (!played) return "";
  const then = new Date(played * 1000);
  const days = Math.round((startOfDay(now) - startOfDay(then)) / (DAY * 1000));
  if (days <= 0) return "Today";
  if (days === 1) return "Yesterday";
  if (days < 7) return WEEKDAYS[then.getDay()];
  if (days < 14) return "Last week";
  if (days < 31) return `${Math.floor(days / 7)} weeks ago`;
  if (then.getFullYear() === now.getFullYear()) return MONTHS[then.getMonth()];
  return `${MONTHS[then.getMonth()]} ${then.getFullYear()}`;
}

const startOfDay = (date: Date) => new Date(date.getFullYear(), date.getMonth(), date.getDate()).getTime();

/** "Not played since May" for a game left alone for six months or more. */
export function idleText(played: number, now: Date): string | undefined {
  if (!played) return undefined;
  const then = new Date(played * 1000);
  const limit = new Date(now.getFullYear(), now.getMonth() - IDLE_MONTHS, now.getDate());
  if (then > limit) return undefined;
  const year = then.getFullYear() === now.getFullYear() ? "" : ` ${then.getFullYear()}`;
  return `Not played since ${MONTHS[then.getMonth()]}${year}`;
}

/** How a download or update stands: "Updating, 62%", "Installing", "Update paused". */
export function busyText(busy: NonNullable<Game["busy"]>): string {
  const what = busy.installing ? "Installing" : "Updating";
  if (busy.paused) return busy.installing ? "Install paused" : "Update paused";
  if (!busy.total) return what;
  return `${what}, ${Math.min(99, Math.floor((busy.done / busy.total) * 100))}%`;
}

/** The share of a download done, from 0 to 1, when the launcher says. */
export const busyShare = (busy: Game["busy"]) => (busy?.total ? Math.min(1, busy.done / busy.total) : undefined);

/** The drive a game is on, such as "C:". */
export const driveOf = (folder: string) => (/^[a-z]:/i.test(folder) ? folder.slice(0, 2).toUpperCase() : "");

/** "8 games · 397 GB on 2 drives". Takes the app's size format, so this file loads in tests alone. */
export function summary(games: Game[], counted: Record<string, number>, formatSize: (bytes: number) => string): string {
  if (games.length === 0) return "";
  const count = `${games.length} ${games.length === 1 ? "game" : "games"}`;
  const bytes = games.reduce((total, game) => total + sizeOf(game, counted), 0);
  const drives = new Set(games.map((game) => driveOf(game.folder)).filter(Boolean)).size;
  const where = drives > 1 ? ` on ${drives} drives` : "";
  return bytes ? `${count} · ${formatSize(bytes)}${where}` : count;
}

/** Up to two letters for a game with no cover: "Hollow Signal" gives "HS". */
export function initials(name: string): string {
  const words = name.replace(/[^\p{L}\p{N}\s]/gu, " ").split(/\s+/).filter(Boolean);
  return words
    .slice(0, 2)
    .map((word) => [...word][0].toUpperCase())
    .join("");
}

/** A calm hue for a game with no cover, the same every time for the same name. */
export function hueOf(name: string): number {
  let hash = 0;
  for (const char of name) hash = (hash * 31 + char.codePointAt(0)!) >>> 0;
  return hash % 360;
}

/** The mean color of a cover's pixels, for the tint behind its details. Transparent pixels don't count. */
export function meanColor(pixels: Uint8ClampedArray): [number, number, number] | undefined {
  let [red, green, blue, count] = [0, 0, 0, 0];
  // Every fourth pixel is plenty for a mean.
  for (let at = 0; at + 3 < pixels.length; at += 16) {
    if (pixels[at + 3] < 128) continue;
    red += pixels[at];
    green += pixels[at + 1];
    blue += pixels[at + 2];
    count++;
  }
  return count ? [Math.round(red / count), Math.round(green / count), Math.round(blue / count)] : undefined;
}

/** How many cards a row of the wall holds, read from where they sit. */
export function columnsOf(tops: number[]): number {
  if (tops.length === 0) return 1;
  const first = tops.findIndex((top) => top !== tops[0]);
  return first === -1 ? tops.length : first;
}

/** Where a key moves the selection in a wall of `count` cards, `columns` to a row. */
export function movedSelection(key: string, at: number, count: number, columns: number): number | undefined {
  const step: Record<string, number> = { ArrowLeft: -1, ArrowRight: 1, ArrowUp: -columns, ArrowDown: columns };
  if (key === "Home") return 0;
  if (key === "End") return count - 1;
  if (!(key in step) || count === 0) return undefined;
  const next = at + step[key];
  return next < 0 || next >= count ? at : next;
}

/** One group of the wall, with its games in the wall's order. */
export interface GameGroupOf {
  key: string;
  label: string;
  games: Game[];
}

/**
 * The wall split `by` launcher, drive or when last played, each group keeping the order it was
 * given. Launchers go in their usual order, drives by letter, and played from lately to not known.
 */
export function groupedGames(games: Game[], by: GameGroup, now: Date): GameGroupOf[] {
  if (by === "none") return games.length ? [{ key: "all", label: "", games }] : [];
  const keyOf = (game: Game): [string, string] => {
    if (by === "launcher") return [game.launcher, LAUNCHERS[game.launcher]];
    if (by === "drive") {
      const drive = driveOf(game.folder);
      return drive ? [drive, drive] : ["elsewhere", "Elsewhere"];
    }
    if (!game.played) return ["3", "Last played not known"];
    return idleText(game.played, now) ? ["2", `Not played for ${IDLE_MONTHS} months`] : ["1", "Played lately"];
  };
  const groups = new Map<string, GameGroupOf>();
  for (const game of games) {
    const [key, label] = keyOf(game);
    const group = groups.get(key) ?? { key, label, games: [] };
    group.games.push(game);
    groups.set(key, group);
  }
  const rank = (key: string) => (by === "launcher" ? LAUNCHER_ORDER.indexOf(key as GameLauncher) : key === "elsewhere" ? 1 : 0);
  return [...groups.values()].sort((a, b) => rank(a.key) - rank(b.key) || a.key.localeCompare(b.key));
}

/**
 * Where Up or Down moves the selection, from where the cards sit: to the nearest card in the row
 * above or below, which may be in another group. Stays put at the top or the bottom.
 */
export function movedVertically(key: "ArrowUp" | "ArrowDown", at: number, boxes: { top: number; left: number }[]): number {
  const from = boxes[at];
  if (!from) return at;
  const down = key === "ArrowDown";
  const rows = boxes.map((box) => box.top).filter((top) => (down ? top > from.top : top < from.top));
  if (rows.length === 0) return at;
  const row = down ? Math.min(...rows) : Math.max(...rows);
  let best = at;
  let distance = Infinity;
  boxes.forEach((box, index) => {
    if (box.top !== row) return;
    const away = Math.abs(box.left - from.left);
    if (away < distance) [best, distance] = [index, away];
  });
  return best;
}
