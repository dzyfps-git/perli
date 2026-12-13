import { createEffect, createMemo, createSignal, For, Index, on, onCleanup, onMount, Show } from "solid-js";
import { fetchPictureFile, playGame, removeGame, type Game, type Thumb } from "../../api";
import { formatSize } from "../../ui/format";
import { Menu, type MenuItem } from "../../ui/Menu";
import { draw } from "../preview/QuickPreview";
import {
  busyShare,
  busyText,
  columnsOf,
  driveOf,
  groupedGames,
  GROUPS,
  hueOf,
  idleText,
  initials,
  LAUNCHER_ORDER,
  LAUNCHERS,
  meanColor,
  movedSelection,
  movedVertically,
  playedText,
  shownGames,
  sizeOf,
  SORTS,
  summary,
  type GameGroup,
  type GameSort,
} from "./games";
import { counted, games, gamesLauncher, gamesRead, readGames, setGamesLauncher, setWantedGame, wantedGame } from "./gamesState";
import { saved, stored } from "../filelist/prefs";
import "./games.css";

const ICON_PLAY = "\uE768";
const ICON_FOLDER = "\uE838";
const ICON_SAVES = "\uE74E";
const ICON_SHOTS = "\uE722";
const ICON_BACKUP = "\uE8C8";
const ICON_CAPTURES = "\uE714";
const ICON_SEARCH = "\uE721";
const ICON_GAMES = "\uE7FC";

/** How wide a cover is drawn, before the screen's own scale. */
const COVER_EDGE = 300;
/** How often a download's bar is read again while one runs. */
const BUSY_EVERY_MS = 3000;
/** Cards past this one rise together, so a long wall doesn't keep arriving. */
const MOST_STAGGER = 8;
const RISE_MS = 900;

const [sort, setSort] = stored<GameSort>("games-sort", (["played", "size", "name"] as const).find((one) => one === saved("games-sort")) ?? "played");
const [groupBy, setGroupBy] = stored<GameGroup>("games-group", (Object.keys(GROUPS) as GameGroup[]).find((one) => one === saved("games-group")) ?? "none");

/** Each picture once per run, by its path. Null while it loads or when it can't. */
const pictures = new Map<string, ReturnType<typeof createSignal<Thumb | null>>>();
function pictureOf(path: string) {
  let picture = pictures.get(path);
  if (!picture) {
    picture = createSignal<Thumb | null>(null);
    pictures.set(path, picture);
    const [, set] = picture;
    fetchPictureFile(path, COVER_EDGE * Math.ceil(devicePixelRatio))
      .then(set)
      .catch(() => undefined);
  }
  return picture[0];
}

/** A game's cover: its launcher's picture, or its logo on its own color, or its initials. */
function Cover(props: { game: Game; wide?: boolean }) {
  const path = () => (props.wide ? (props.game.hero ?? props.game.cover) : props.game.cover);
  const picture = () => (path() ? pictureOf(path()!)() : null);
  const logo = () => (props.game.logo ? pictureOf(props.game.logo)() : null);
  return (
    <div class="game-cover" classList={{ "game-cover-wide": props.wide }} style={{ "--hue": hueOf(props.game.name) }} aria-hidden="true">
      <Show
        when={picture()}
        keyed
        fallback={
          <Show when={logo()} keyed fallback={<span class="game-initials">{initials(props.game.name)}</span>}>
            {(shown) => <canvas class="game-logo" ref={(canvas) => draw(canvas, shown)} />}
          </Show>
        }
      >
        {(shown) => <canvas class="game-picture" ref={(canvas) => draw(canvas, shown)} />}
      </Show>
      <Show when={!picture() && !props.wide}>
        <span class="game-cover-name">{props.game.name}</span>
      </Show>
    </div>
  );
}

/**
 * The Games place: every game a launcher installed, as a wall of covers, with
 * the chosen one's details beside it. Play and uninstall go through the game's own launcher.
 */
export function GamesPage(props: {
  /** Opens a folder in the panes. */
  onOpen: (path: string) => void;
  onBackup: (game: Game) => void;
  /** Opens the Game Bar's captures folder with only this game's pictures and clips shown. */
  onCaptures: (game: Game) => void;
  report: (failure: unknown) => void;
}) {
  const [query, setQuery] = createSignal("");
  const [chosenId, setChosenId] = createSignal<string>();
  const [rising, setRising] = createSignal(true);
  let wall!: HTMLDivElement;
  let search!: HTMLInputElement;

  const now = new Date();
  /** The wall's groups, and every game in them in the order they show. */
  const groups = createMemo(() => groupedGames(shownGames(games(), { launcher: gamesLauncher(), query: query(), sort: sort() }, counted()), groupBy(), now));
  const shown = createMemo(() => groups().flatMap((group) => group.games));
  const launchers = () => LAUNCHER_ORDER.filter((launcher) => games().some((game) => game.launcher === launcher));
  const chosen = () => shown().find((game) => game.id === chosenId()) ?? shown()[0];

  /** The mean color of the chosen cover, which tints its details. */
  const tint = () => {
    const game = chosen();
    const path = game?.cover ?? game?.hero ?? game?.logo;
    const picture = path ? pictureOf(path)() : null;
    const mean = picture ? meanColor(picture.pixels) : undefined;
    return mean ? `rgb(${mean.join(" ")})` : game ? `hsl(${hueOf(game.name)} 45% 40%)` : undefined;
  };

  onMount(() => {
    void readGames();
    const timer = window.setTimeout(() => setRising(false), RISE_MS);
    onCleanup(() => window.clearTimeout(timer));
  });

  // A game asked for from elsewhere, such as Space, is picked once the wall shows it.
  createEffect(() => {
    const id = wantedGame();
    if (!id || !shown().some((game) => game.id === id)) return;
    setWantedGame(undefined);
    queueMicrotask(() => focusCard(shown().findIndex((game) => game.id === id)));
  });

  // A download or an update shows its progress as it goes.
  createEffect(
    on(
      () => games().some((game) => game.busy),
      (busy) => {
        if (!busy) return;
        const timer = window.setInterval(() => void readGames(), BUSY_EVERY_MS);
        onCleanup(() => window.clearInterval(timer));
      },
    ),
  );

  const play = (game: Game) => playGame(game.id).catch(props.report);

  /** A cover's own menu: what the details panel offers, at the pointer. */
  const [menu, setMenu] = createSignal<{ x: number; y: number; game: Game }>();
  function menuItems(game: Game): MenuItem[] {
    return [
      { label: game.busy?.installing ? "Installing…" : "Play", icon: ICON_PLAY, disabled: !game.playable || !!game.busy?.installing, action: () => void play(game) },
      { label: "Open install folder", icon: ICON_FOLDER, divider: true, action: () => props.onOpen(game.folder) },
      ...(game.saves ? [{ label: "Open save folder", icon: ICON_SAVES, action: () => props.onOpen(game.saves!) }] : []),
      ...(game.shots ? [{ label: "Open screenshots", icon: ICON_SHOTS, action: () => props.onOpen(game.shots!) }] : []),
      ...(game.captures ? [{ label: "Open Game Bar captures", icon: ICON_CAPTURES, action: () => props.onCaptures(game) }] : []),
      ...(game.saves ? [{ label: "Back up saves…", icon: ICON_BACKUP, action: () => props.onBackup(game) }] : []),
      ...(game.remove ? [{ label: game.remove, divider: true, action: () => void removeGame(game.id).catch(props.report) }] : []),
    ];
  }
  function openMenu(game: Game, x: number, y: number) {
    setChosenId(game.id);
    setMenu({ x, y, game });
  }

  function focusCard(index: number) {
    const game = shown()[index];
    if (!game) return;
    setChosenId(game.id);
    const card = wall.querySelector<HTMLElement>(`[data-game="${CSS.escape(game.id)}"]`);
    card?.focus();
    card?.scrollIntoView({ block: "nearest" });
  }

  function onWallKey(event: KeyboardEvent) {
    const cards = [...wall.querySelectorAll<HTMLElement>("[data-game]")];
    const at = shown().findIndex((game) => game.id === chosen()?.id);
    if (event.key === "Enter" && chosen()?.playable) {
      event.preventDefault();
      void play(chosen()!);
      return;
    }
    if ((event.key === "ContextMenu" || (event.key === "F10" && event.shiftKey)) && chosen()) {
      event.preventDefault();
      const card = wall.querySelector<HTMLElement>(`[data-game="${CSS.escape(chosen()!.id)}"]`)?.getBoundingClientRect();
      openMenu(chosen()!, card ? card.left + card.width / 2 : 0, card ? card.top + card.height / 2 : 0);
      return;
    }
    const next =
      event.key === "ArrowUp" || event.key === "ArrowDown"
        ? movedVertically(event.key, Math.max(0, at), cards.map((card) => card.getBoundingClientRect()))
        : movedSelection(event.key, Math.max(0, at), cards.length, columnsOf(cards.map((card) => card.offsetTop)));
    if (next === undefined) return;
    event.preventDefault();
    focusCard(next);
  }

  /** Typing anywhere on the page starts a search, as on the home page. */
  function onPageKey(event: KeyboardEvent) {
    const target = event.target as HTMLElement;
    if (target.closest("input, select") || event.ctrlKey || event.altKey || event.metaKey) return;
    if (event.key.length === 1 && event.key !== " ") search.focus();
    if (event.key === "Escape" && query()) setQuery("");
  }

  return (
    <main class="games-page" aria-label="Games" onKeyDown={onPageKey}>
      <section class="games-main">
        <header class="games-top">
          <h1 class="games-title">Games</h1>
          <label class="games-search">
            <span class="games-search-icon" aria-hidden="true">
              {ICON_SEARCH}
            </span>
            <input
              ref={search}
              type="search"
              placeholder="Find a game"
              aria-label="Find a game"
              value={query()}
              onInput={(event) => setQuery(event.currentTarget.value)}
              onKeyDown={(event) => {
                if (event.key === "ArrowDown" || event.key === "Enter") {
                  event.preventDefault();
                  focusCard(0);
                }
              }}
            />
          </label>
          <select class="games-sort" aria-label="Sort by" value={sort()} onChange={(event) => setSort(event.currentTarget.value as GameSort)}>
            <For each={Object.entries(SORTS)}>{([value, label]) => <option value={value}>{label}</option>}</For>
          </select>
          <select class="games-sort" aria-label="Group by" value={groupBy()} onChange={(event) => setGroupBy(event.currentTarget.value as GameGroup)}>
            <For each={Object.entries(GROUPS)}>{([value, label]) => <option value={value}>{label}</option>}</For>
          </select>
        </header>
        <Show when={launchers().length > 1}>
          <div class="games-chips" role="radiogroup" aria-label="Launcher">
            <button class="games-chip" role="radio" aria-checked={!gamesLauncher()} onClick={() => setGamesLauncher(undefined)}>
              All
            </button>
            <For each={launchers()}>
              {(launcher) => (
                <button class="games-chip" role="radio" aria-checked={gamesLauncher() === launcher} onClick={() => setGamesLauncher(launcher)}>
                  {LAUNCHERS[launcher]}
                </button>
              )}
            </For>
            <span class="games-summary">{summary(shown(), counted(), formatSize)}</span>
          </div>
        </Show>
        <Show
          when={shown().length}
          fallback={
            <Show when={gamesRead()}>
              <div class="games-empty">
                <span class="games-empty-icon" aria-hidden="true">
                  {ICON_GAMES}
                </span>
                <Show
                  when={games().length}
                  fallback={
                    <>
                      <strong>No games found</strong>
                      <span>Perli looks for games installed by Steam, Epic, GOG Galaxy, the Xbox app, the EA app, Ubisoft Connect and Battle.net.</span>
                    </>
                  }
                >
                  <strong>No games match</strong>
                  <button class="games-link" onClick={() => (setQuery(""), setGamesLauncher(undefined))}>
                    Show every game
                  </button>
                </Show>
              </div>
            </Show>
          }
        >
          <div ref={wall} class="games-wall" classList={{ "games-rising": rising(), "games-grouped": groupBy() !== "none" }} role="listbox" aria-label="Games" onKeyDown={onWallKey}>
            <For each={groups()}>
              {(group) => (
                <div class="games-group" role="group" aria-label={group.label || undefined}>
                  <Show when={group.label}>
                    <h2 class="games-group-name" aria-hidden="true">
                      {group.label}
                      <span class="games-group-count">{group.games.length}</span>
                    </h2>
                  </Show>
                  <Index each={group.games}>
                    {(game) => (
                      <button
                        class="game-card"
                        role="option"
                        data-game={game().id}
                        aria-selected={chosen()?.id === game().id}
                        tabindex={chosen()?.id === game().id ? 0 : -1}
                        style={{ "--at": Math.min(shown().indexOf(game()), MOST_STAGGER) }}
                        onClick={() => setChosenId(game().id)}
                        onDblClick={() => game().playable && !game().busy?.installing && void play(game())}
                        onContextMenu={(event) => {
                          event.preventDefault();
                          openMenu(game(), event.clientX, event.clientY);
                        }}
                      >
                        <Cover game={game()} />
                        <span class="game-name">{game().name}</span>
                        <span class="game-meta">
                          {[
                            LAUNCHERS[game().launcher],
                            game().busy ? busyText(game().busy!) : sizeOf(game(), counted()) ? formatSize(sizeOf(game(), counted())) : "",
                            game().busy || idleText(game().played, now) ? "" : playedText(game().played, now),
                          ]
                            .filter(Boolean)
                            .join(" · ")}
                        </span>
                        <Show when={busyShare(game().busy)} keyed>
                          {(share) => (
                            <span class="game-meter" role="progressbar" aria-valuenow={Math.round(share * 100)} aria-label={busyText(game().busy!)}>
                              <span style={{ transform: `scaleX(${share})` }} />
                            </span>
                          )}
                        </Show>
                        <Show when={idleText(game().played, now)}>{(idle) => <span class="game-idle">{idle()}</span>}</Show>
                      </button>
                    )}
                  </Index>
                </div>
              )}
            </For>
          </div>
        </Show>
      </section>
      <Show when={chosen()}>
        {(game) => (
          <aside class="games-details" aria-label={game().name} style={{ "--tint": tint() }}>
            <Cover game={game()} wide />
            <div class="games-details-body">
              <div class="games-details-head">
                <h2>{game().name}</h2>
                <span class="games-muted">
                  {LAUNCHERS[game().launcher]}
                  {driveOf(game().folder) ? ` · installed on ${driveOf(game().folder)}` : ""}
                </span>
              </div>
              <button
                class="games-play"
                disabled={!game().playable || !!game().busy?.installing}
                onClick={() => void play(game())}
                aria-description={game().playable ? `Starts it through ${LAUNCHERS[game().launcher]}` : "Perli can't start this game(). Start it from its launcher."}
              >
                <span aria-hidden="true">{ICON_PLAY}</span>
                {game().busy?.installing ? "Installing…" : "Play"}
              </button>
              <Show when={game().busy}>
                {(busy) => (
                  <div class="games-busy">
                    <span>{busyText(busy())}</span>
                    <Show when={busyShare(busy())} keyed>
                      {(share) => (
                        <span class="game-meter">
                          <span style={{ transform: `scaleX(${share})` }} />
                        </span>
                      )}
                    </Show>
                  </div>
                )}
              </Show>
              <dl class="games-facts">
                <Show when={sizeOf(game(), counted())}>
                  <dt>Size</dt>
                  <dd>{formatSize(sizeOf(game(), counted()))}</dd>
                </Show>
                <Show when={game().played}>
                  <dt>Last played</dt>
                  <dd classList={{ "games-fresh": playedText(game().played, now) === "Today" }}>
                    {new Date(game().played * 1000).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" })}
                  </dd>
                </Show>
                <Show when={game().saves}>
                  {(saves) => (
                    <>
                      <dt>Saves</dt>
                      <dd title={saves()}>{saves().split("\\").slice(-2).join("\\")}</dd>
                    </>
                  )}
                </Show>
              </dl>
              <div class="games-actions">
                <button class="games-action" onClick={() => props.onOpen(game().folder)}>
                  <span aria-hidden="true">{ICON_FOLDER}</span>Open install folder
                </button>
                <Show when={game().saves}>
                  {(saves) => (
                    <button class="games-action" onClick={() => props.onOpen(saves())}>
                      <span aria-hidden="true">{ICON_SAVES}</span>Open save folder
                    </button>
                  )}
                </Show>
                <Show when={game().shots}>
                  {(shots) => (
                    <button class="games-action" onClick={() => props.onOpen(shots())}>
                      <span aria-hidden="true">{ICON_SHOTS}</span>Open screenshots
                    </button>
                  )}
                </Show>
                <Show when={game().captures}>
                  <button class="games-action" onClick={() => props.onCaptures(game())}>
                    <span aria-hidden="true">{ICON_CAPTURES}</span>Open Game Bar captures
                  </button>
                </Show>
                <Show when={game().saves}>
                  <button class="games-action" onClick={() => props.onBackup(game())}>
                    <span aria-hidden="true">{ICON_BACKUP}</span>Back up saves…
                  </button>
                </Show>
              </div>
              <Show when={game().remove}>
                {(label) => (
                  <button class="games-remove" onClick={() => removeGame(game().id).catch(props.report)}>
                    {label()}
                  </button>
                )}
              </Show>
            </div>
          </aside>
        )}
      </Show>
      <Show when={menu()} keyed>
        {(open) => <Menu x={open.x} y={open.y} items={menuItems(open.game)} onClose={() => setMenu(undefined)} />}
      </Show>
    </main>
  );
}
