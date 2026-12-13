/** The games on this PC, read once and again when Perli comes back to the front. */

import { createSignal } from "solid-js";
import { gameSize, listGames, type Game, type GameLauncher } from "../../api";

const [games, setGames] = createSignal<Game[]>([]);
/** False until the first reading is back, so the place doesn't say "no games" too soon. */
const [gamesRead, setGamesRead] = createSignal(false);
/** Sizes Perli counted itself, by game id, for launchers that don't write theirs down. */
const [counted, setCounted] = createSignal<Record<string, number>>({});
/** The launcher the Games place shows, or every one. */
const [gamesLauncher, setGamesLauncher] = createSignal<GameLauncher | undefined>();

/** A game another view asked the Games place to pick, such as Space's "Show in Games". */
const [wantedGame, setWantedGame] = createSignal<string>();

export { games, gamesRead, counted, gamesLauncher, setGamesLauncher, wantedGame, setWantedGame };

let reading: Promise<void> | undefined;
const counting = new Set<string>();

/** Reads the list again. Calls made while one is out share it. */
export function readGames(): Promise<void> {
  reading ??= listGames()
    .then((found) => {
      setGames(found);
      void countSizes(found);
    })
    .catch(console.error)
    .finally(() => {
      setGamesRead(true);
      reading = undefined;
    });
  return reading;
}

/** Counts one folder at a time, since they may share a disk. */
async function countSizes(found: Game[]) {
  for (const game of found) {
    if (game.size || game.id in counted() || counting.has(game.id) || game.busy) continue;
    counting.add(game.id);
    try {
      const bytes = await gameSize(game.folder);
      setCounted({ ...counted(), [game.id]: bytes });
    } catch {
      // A folder it can't read keeps no size.
    } finally {
      counting.delete(game.id);
    }
  }
}
