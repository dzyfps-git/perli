// Phase 13 (Games extras): grouping in the Games place, Game Bar captures, and the Games lens in
// Space, on set p's made-up Steam and Epic library. GOG Galaxy's covers come from the registry
// and Galaxy's own cache, so they stay a hand test.
const gamesPage = `document.querySelector('main.games-page')`;
const card = (name) => `[...${gamesPage}.querySelectorAll('.game-card')].find((c) => c.querySelector('.game-name')?.textContent === ${JSON.stringify(name)})`;
const cards = () => js(`[...(${gamesPage}?.querySelectorAll('.game-card .game-name') ?? [])].map((n) => n.textContent)`);
const groups = () => js(`[...${gamesPage}.querySelectorAll('.games-group')].map((g) => [g.getAttribute('aria-label'), [...g.querySelectorAll('.game-name')].map((n) => n.textContent)])`);
const choose = (label, value) =>
  js(`(() => { const s = ${gamesPage}.querySelector('select[aria-label=${JSON.stringify(label)}]'); s.value = ${JSON.stringify(value)}; s.dispatchEvent(new Event('change', { bubbles: true })); })()`);
const menuLabels = () => js(`[...document.querySelectorAll('.menu .menu-item .menu-label')].map((l) => l.textContent)`);
const openGames = async () => {
  await waitFor(() => js(`!!document.querySelector('.place[aria-label^="All games"]')`), 8000);
  await js(`document.querySelector('.place[aria-label^="All games"]').click()`);
  return waitFor(async () => (await cards()).length > 0, 6000);
};
const sheet = `document.querySelector('dialog.space[open]')`;
const parts = () => js(`[...${sheet}.querySelectorAll('ul.space-unseen button')].map((b) => b.textContent)`);

try {
  await start();
  check("window on second monitor", (await js("screenX")) < 0, true);

  await part("games-group", async () => {
    check("the wall opens", await openGames(), true);
    await choose("Sort by", "name");
    await choose("Group by", "launcher");
    await sleep(500);
    check("grouped by launcher", await groups(), [
      ["Steam", ["Lantern Bay", "Quiet Harbor", "Signal Forge"]],
      ["Epic", ["Moss Lighthouse"]],
    ]);
    await shot("q-games-launcher.png", 900);
    await choose("Group by", "played");
    await sleep(500);
    check("grouped by when played", await groups(), [
      ["Played lately", ["Lantern Bay", "Signal Forge"]],
      ["Not played for 6 months", ["Quiet Harbor"]],
      ["Last played not known", ["Moss Lighthouse"]],
    ]);
    // Down from the first card of a short group lands in the next group.
    await js(`${card("Signal Forge")}.click()`);
    await js(`${card("Signal Forge")}.focus()`);
    await js(`${gamesPage}.querySelector('.games-wall').dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true }))`);
    await sleep(300);
    check("Down crosses into the next group", await js(`document.activeElement?.querySelector('.game-name')?.textContent ?? null`), "Quiet Harbor");
    await choose("Group by", "drive");
    await sleep(500);
    check("one drive, one group", (await groups()).length, 1);
    await choose("Group by", "none");
    await sleep(500);
    check("no groups shows every card as before", (await cards()).length, 4);
    check("and no headings", await js(`${gamesPage}.querySelectorAll('.games-group-name').length`), 0);
  });

  await part("games-captures", async () => {
    if (!(await js(`!!${gamesPage}`))) await openGames();
    await js(`${card("Lantern Bay")}.click()`);
    await sleep(400);
    const actions = await js(`[...${gamesPage}.querySelectorAll('.games-action')].map((b) => b.textContent.replace(/[\\uE000-\\uF8FF]/g, ''))`);
    note("actions", actions);
    check("a game with Game Bar captures offers them", actions.includes("Open Game Bar captures"), true);
    await js(`${card("Quiet Harbor")}.click()`);
    await sleep(400);
    check("a game with none doesn't", (await js(`[...${gamesPage}.querySelectorAll('.games-action')].map((b) => b.textContent)`)).some((t) => t.includes("Game Bar")), false);
    await js(`P.mouse(${card("Lantern Bay")}, 'contextmenu', { button: 2, buttons: 2 })`);
    await waitFor(async () => (await menuLabels()).length > 0, 2000);
    check("the cover menu has it too", (await menuLabels()).includes("Open Game Bar captures"), true);
    await js(`P.menuItem('Open Game Bar captures').click()`);
    check("it opens the captures folder", await waitFor(async () => (await js(`Q.here()`)) === "Captures", 5000), true);
    check("showing only that game's", await waitFor(async () => JSON.stringify((await names()).sort()) === JSON.stringify(["Lantern Bay 2026-03-02 18-22-10.png", "Lantern Bay 3_4_2026 6_22_10 PM.mp4"]), 5000), true);
    note("names", await names());
    await shot("q-captures.png", 600);
  });

  await part("space-games", async () => {
    await pick("Home page");
    await waitFor(() => js(`!!document.querySelector('.space-mini')`), 5000);
    await js(`document.querySelector('.space-mini').click()`);
    check("Space opens", await waitFor(() => js(`!!${sheet}`), 4000), true);
    check("it offers a Games lens", await js(`!!Q.button(${sheet}.querySelector('.space-lenses'), 'Games')`), true);
    await js(`Q.button(${sheet}.querySelector('.space-lenses'), 'Games').click()`);
    await sleep(1200);
    const listed = await parts();
    note("parts", listed);
    check("each game is drawn", ["Lantern Bay", "Quiet Harbor", "Signal Forge", "Moss Lighthouse"].every((name) => listed.some((one) => one.startsWith(name))), true);
    check("the idle one says so", listed.some((one) => /^Quiet Harbor, .*Not played since/.test(one)), true);
    check("the footer tells what grey means", (await js(`${sheet}.querySelector(':scope > .settings-note').textContent`)).includes("not played for six months"), true);
    await shot("q-space-games.png", 600);
    await js(`[...${sheet}.querySelectorAll('ul.space-unseen button')].find((b) => b.textContent.startsWith('Quiet Harbor')).click()`);
    check("a game opens its own menu", await waitFor(async () => (await menuLabels()).includes("Show in Games"), 2000), true);
    check("with Uninstall through its launcher", (await menuLabels()).includes("Uninstall through Steam"), true);
    await js(`P.menuItem('Show in Games').click()`);
    check("Show in Games closes Space", await waitFor(() => js(`!${sheet}`), 3000), true);
    check("and picks it there", await waitFor(() => js(`${gamesPage}?.querySelector('.games-details h2')?.textContent === 'Quiet Harbor'`), 4000), true);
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
