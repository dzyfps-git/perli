// Phase 11 and 12 (PRs #69 to #74): the Games place on a made-up Steam and Epic library, the
// cover menu, palette words, a save backup, Layers on This PC without the index, and libraries.
// Phones, WSL, disk images and servers need real hardware or servers: they stay hand tests.
const place = (label) => `[...document.querySelectorAll('.places .place')].find((p) => p.querySelector('.place-label')?.textContent === ${JSON.stringify(label)})`;
const gamesPage = `document.querySelector('main.games-page')`;
const card = (name) => `[...${gamesPage}.querySelectorAll('.game-card')].find((c) => c.querySelector('.game-name')?.textContent === ${JSON.stringify(name)})`;
const cards = () => js(`[...(${gamesPage}?.querySelectorAll('.game-card .game-name') ?? [])].map((n) => n.textContent)`);
const menuLabels = () => js(`[...document.querySelectorAll('.menu .menu-item .menu-label')].map((l) => l.textContent)`);
const openGames = async () => {
  await js(`document.querySelector('.place[aria-label^="All games"]').click()`);
  return waitFor(async () => (await cards()).length > 0, 6000);
};
const sheet = `document.querySelector('dialog.space[open]')`;
const spaceStatus = () => js(`${sheet}?.querySelector('.space-title .settings-note')?.textContent ?? ''`);

try {
  await start();
  check("window on second monitor", (await js("screenX")) < 0, true);

  await part("games-sidebar", async () => {
    check("the Games section shows", await waitFor(() => js(`!!document.querySelector('.place[aria-label^="All games"]')`), 8000), true);
    check("with every made-up game, and no Steam tool", await js(`document.querySelector('.place[aria-label^="All games"]').getAttribute('aria-label')`), "All games, 4");
    check("a row per launcher", await js(`!!document.querySelector('.place[aria-label="Steam, 3 games"]') && !!document.querySelector('.place[aria-label="Epic, 1 games"]')`), true);
  });

  await part("games-wall", async () => {
    check("the wall opens", await openGames(), true);
    const shown = await cards();
    note("cards", shown);
    check("each game once, last played first", shown.slice(0, 2), ["Lantern Bay", "Signal Forge"]);
    check("the Epic extra is left out", shown.includes("Moss Lighthouse Soundtrack"), false);
    check("a game from the second library shows", shown.includes("Quiet Harbor"), true);
    check("Steam's cover is drawn", await waitFor(() => js(`!!${card("Lantern Bay")}.querySelector('canvas.game-picture')`), 6000), true);
    check("the older file name finds its cover too", await waitFor(() => js(`!!${card("Quiet Harbor")}.querySelector('canvas.game-picture')`), 6000), true);
    check("a game with no cover gets its initials", await js(`${card("Moss Lighthouse")}.querySelector('.game-initials')?.textContent ?? null`), "ML");
    check("a game left for six months is marked", ((await js(`${card("Quiet Harbor")}.querySelector('.game-idle')?.textContent ?? ''`)) ?? "").startsWith("Not played since"), true);
    check("an update shows its meter", await js(`${card("Signal Forge")}.querySelector('.game-meter')?.getAttribute('aria-valuenow') ?? null`), "40");
    check("and says so", (await js(`${card("Signal Forge")}.querySelector('.game-meta').textContent`)).includes("Updating, 40%"), true);
    await shot("p-games-wall.png", 1200);

    await js(`(() => { const s = ${gamesPage}.querySelector('.games-sort'); s.value = 'size'; s.dispatchEvent(new Event('change', { bubbles: true })); })()`);
    await sleep(400);
    check("sort by size", (await cards())[0], "Lantern Bay");
    await js(`(() => { const s = ${gamesPage}.querySelector('.games-sort'); s.value = 'name'; s.dispatchEvent(new Event('change', { bubbles: true })); })()`);
    await sleep(400);
    check("sort by name", await cards(), ["Lantern Bay", "Moss Lighthouse", "Quiet Harbor", "Signal Forge"]);
    await js(`[...${gamesPage}.querySelectorAll('.games-chip')].find((c) => c.textContent === 'Epic').click()`);
    await sleep(400);
    check("the Epic chip shows Epic's game only", await cards(), ["Moss Lighthouse"]);
    await js(`[...${gamesPage}.querySelectorAll('.games-chip')].find((c) => c.textContent === 'All').click()`);
    await sleep(300);
    await js(`(() => { const i = ${gamesPage}.querySelector('.games-search input'); P.type(i, 'harbor'); })()`);
    await sleep(400);
    check("finding by a word", await cards(), ["Quiet Harbor"]);
    await js(`(() => { const i = ${gamesPage}.querySelector('.games-search input'); P.type(i, ''); })()`);
    await sleep(300);

    await js(`${card("Lantern Bay")}.click()`);
    await sleep(500);
    check("the details name the game", await js(`${gamesPage}.querySelector('.games-details h2').textContent`), "Lantern Bay");
    check("and the launcher", (await js(`${gamesPage}.querySelector('.games-details .games-muted').textContent`)).startsWith("Steam"), true);
    const actions = await js(`[...${gamesPage}.querySelectorAll('.games-action')].map((b) => b.textContent.replace(/[\\uE000-\\uF8FF]/g, ''))`);
    note("actions", actions);
    check("saves and screenshots are found", actions, ["Open install folder", "Open save folder", "Open screenshots", "Back up saves…"]);
  });

  await part("games-menu", async () => {
    if (!(await js(`!!${gamesPage}`))) await openGames();
    await js(`P.mouse(${card("Lantern Bay")}, 'contextmenu', { button: 2, buttons: 2 })`);
    check("a right-click opens the cover's menu", await waitFor(async () => (await menuLabels()).length > 0, 2000), true);
    const labels = await menuLabels();
    note("menu", labels);
    check("with what the details offer", labels, ["Play", "Open install folder", "Open save folder", "Open screenshots", "Back up saves…", "Uninstall through Steam"]);
    await shot("p-games-menu.png", 400);
    await js(`P.closeMenus()`);
    await sleep(300);

    await js(`${card("Signal Forge")}.click()`);
    await js(`${card("Signal Forge")}.focus()`);
    await js(`${gamesPage}.querySelector('.games-wall').dispatchEvent(new KeyboardEvent('keydown', { key: 'F10', shiftKey: true, bubbles: true, cancelable: true }))`);
    check("Shift+F10 opens it on the picked cover", await waitFor(async () => (await menuLabels()).includes("Open install folder"), 2000), true);
    check("which has no saves to offer", (await menuLabels()).includes("Open save folder"), false);
    await js(`P.closeMenus()`);
    await sleep(300);
    await js(`${gamesPage}.querySelector('.games-wall').dispatchEvent(new KeyboardEvent('keydown', { key: 'ContextMenu', bubbles: true, cancelable: true }))`);
    check("so does the Menu key", await waitFor(async () => (await menuLabels()).length > 0, 2000), true);
    await js(`P.menuItem('Open install folder').click()`);
    check("Open install folder opens it", await waitFor(async () => (await js(`Q.here()`)) === "Signal Forge", 5000), true);
    check("in a folder view", await js(`!!P.grid()`), true);
    check("with the game's files", (await names()).includes("Signal Forge.exe"), true);
  });

  await part("games-palette", async () => {
    await pick("Open game Quiet Harbor");
    check("\"Open game\" opens its folder", await waitFor(async () => (await js(`Q.here()`)) === "Quiet Harbor", 5000), true);
    check("from the second library", (await js(`Q.crumbs()`)).includes("Library2"), true);
    await js(`document.activeElement?.blur?.()`);
    await js(`P.wkey('p', { ctrlKey: true, code: 'KeyP' })`);
    await sleep(400);
    await js(`P.type(document.querySelector('.palette-input'), 'play sig')`);
    await sleep(600);
    const offered = await js(`[...document.querySelectorAll('.palette-option .palette-name')].map((n) => n.textContent)`);
    note("palette", offered.slice(0, 4));
    check("\"Play\" offers a game by the start of its name", offered.includes("Play Signal Forge"), true);
    // Nothing is played: that would start Steam.
    await js(`document.querySelector('.palette-input').dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))`);
  });

  await part("games-backup", async () => {
    const [folder, paths] = await invoke("game_backup_folder", { id: "epic:MossLighthouse", into: join(home, "backups") });
    note("into", folder);
    check("the backup gets a folder named for the game and the day", /Moss Lighthouse saves \d{4}-\d\d-\d\d$/.test(folder), true);
    check("with each save to copy", paths.map((p) => basename(p)).sort(), ["settings.ini", "slot1.sav"]);
    await invoke("start_job", { task: { kind: "copyPaths", paths, folder }, origin: null });
    check("the saves land there", await waitFor(async () => existsSync(join(folder, "slot1.sav")) && existsSync(join(folder, "settings.ini")), 8000), true);
    check("a second backup the same day gets a folder of its own", (await invoke("game_backup_folder", { id: "epic:MossLighthouse", into: join(home, "backups") }))[0].endsWith("(2)"), true);
    const refused = await invoke("game_backup_folder", { id: "steam:4001003", into: join(home, "backups") }).then(() => "made", (e) => String(e));
    note("no saves", refused);
    check("a game with no known saves is refused", refused !== "made", true);
  });

  await part("layers-pc", async () => {
    await pick("Home page");
    check("the home page", await waitFor(() => js(`!!document.querySelector('.space-mini')`), 5000), true);
    await js(`document.querySelector('.space-mini').click()`);
    check("Space opens on This PC", await waitFor(() => js(`!!${sheet}`), 4000), true);
    await js(`Q.button(${sheet}.querySelector('.space-lenses'), 'Layers').click()`);
    // Without the index, each drive not seen yet is added up, one at a time, and named.
    let said = "";
    await waitFor(async () => /adding up the years on [A-Z]:/.test((said = await spaceStatus())), 15000);
    note("status", said);
    check("Layers adds up a drive it hasn't seen, and names it", /adding up the years on [A-Z]:/.test(said), true);
    await shot("p-layers-pc.png", 800);
    await js(`${sheet}.close()`);
    await sleep(400);
  });

  await part("libraries", async () => {
    // A library's row says "a library of n folders" to screen readers. This only reads the PC's own.
    const first = await js(`[...document.querySelectorAll('.places .place')].find((p) => /, a library of \\d+ folders?$/.test(p.getAttribute('aria-label') ?? ''))?.querySelector('.place-label')?.textContent ?? null`);
    if (!first) {
      note("skipped", "no libraries on this PC");
      return;
    }
    await js(`${place(first)}.click()`);
    check(`the ${first} library opens`, await waitFor(async () => (await js(`Q.here()`)) === first, 5000), true);
    check("as a folder view", await js(`!!P.grid()`), true);
  });
} finally {
  console.log(failed ? `${failed} FAILED` : "all ok");
  await stop().catch(() => undefined);
  await sleep(1500);
  killAll();
  await sleep(1000);
  try {
    rmSync(root, { recursive: true, force: true, maxRetries: 20, retryDelay: 500 });
  } catch (error) {
    console.log("     left", root, error.code);
  }
}
