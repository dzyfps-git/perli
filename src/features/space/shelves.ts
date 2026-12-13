/** The Games lens of Space: a shelf per drive, each game a slice as wide as what it takes. Pure, so it can be tested alone. */

/** A game as the lens needs it: its size and idle word already worked out by the caller. */
export interface ShelfItem {
  id: string;
  name: string;
  folder: string;
  bytes: number;
  /** "Not played since May", for a game left six months or more. */
  idle?: string;
}

/** The drive a folder is on, such as "C:", or "Elsewhere" for a network path. */
const driveOf = (folder: string) => (/^[a-z]:/i.test(folder) ? folder.slice(0, 2).toUpperCase() : "Elsewhere");

/** Slices a shelf shows before the rest share one, so the small ones can still be told apart. */
export const MOST_ON_SHELF = 24;
/** A game whose size isn't known yet still gets a slice this share of its shelf. */
const LEAST_SHARE = 0.01;

export interface ShelfGame {
  /** The game's id, or `more@<drive>` for the rest of a shelf. */
  id: string;
  game?: ShelfItem;
  /** How many games a "more" slice stands for. */
  more?: number;
  drive: string;
  bytes: number;
  idle?: string;
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface Shelf {
  drive: string;
  bytes: number;
  count: number;
  y: number;
  h: number;
}

/** The games under `folder` ("" for This PC), on one shelf per drive, the fullest first. */
export function gameShelves(games: ShelfItem[], folder: string, width: number, height: number): { slices: ShelfGame[]; shelves: Shelf[] } {
  const inside = folder ? folder.replace(/\\+$/, "").toLowerCase() + "\\" : "";
  const kept = games.filter((game) => !inside || (game.folder.toLowerCase() + "\\").startsWith(inside));
  const byDrive = new Map<string, ShelfItem[]>();
  for (const game of kept) {
    const drive = driveOf(game.folder);
    byDrive.set(drive, [...(byDrive.get(drive) ?? []), game]);
  }
  const drives = [...byDrive.keys()].sort((a, b) => (a === "Elsewhere" ? 1 : b === "Elsewhere" ? -1 : a.localeCompare(b)));
  if (drives.length === 0) return { slices: [], shelves: [] };
  const sums = drives.map((drive) => byDrive.get(drive)!.reduce((sum, game) => sum + game.bytes, 0));
  const total = sums.reduce((sum, bytes) => sum + bytes, 0) || 1;
  const gap = 10;
  const least = 22;
  const usable = Math.max(least * drives.length, height * 0.76 - gap * (drives.length - 1));
  const spare = Math.max(0, usable - least * drives.length);
  const heights = sums.map((bytes) => least + (bytes / total) * spare);
  const full = heights.reduce((sum, one) => sum + one, 0) + gap * (drives.length - 1);
  const left = 84;
  const right = width - 96;
  const slices: ShelfGame[] = [];
  const shelves: Shelf[] = [];
  let y = (height - full) / 2;
  drives.forEach((drive, at) => {
    const h = heights[at];
    const on = byDrive.get(drive)!.sort((a, b) => b.bytes - a.bytes || a.name.localeCompare(b.name));
    shelves.push({ drive, bytes: sums[at], count: on.length, y, h });
    const shown = on.slice(0, MOST_ON_SHELF);
    const rest = on.slice(MOST_ON_SHELF);
    const parts: { bytes: number; game?: ShelfItem; more?: number }[] = shown.map((game) => ({ bytes: game.bytes, game }));
    if (rest.length) parts.push({ bytes: rest.reduce((sum, game) => sum + game.bytes, 0), more: rest.length });
    const floor = (sums[at] || 1) * LEAST_SHARE;
    const weights = parts.map((part) => Math.max(part.bytes, floor));
    const weight = weights.reduce((sum, one) => sum + one, 0);
    const room = right - left - 2 * (parts.length - 1);
    let x = left;
    parts.forEach((part, index) => {
      const w = Math.max(2, (weights[index] / weight) * room);
      slices.push({
        id: part.game?.id ?? `more@${drive}`,
        game: part.game,
        more: part.more,
        drive,
        bytes: part.bytes,
        idle: part.game?.idle,
        x,
        y,
        w,
        h,
      });
      x += w + 2;
    });
    y += h + gap;
  });
  return { slices, shelves };
}
