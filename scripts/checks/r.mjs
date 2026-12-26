// Phase 17 (everyday use): the last window closed stays hidden and ready, later starts bring it
// back with its tabs, a window opened on one folder goes back to the saved tabs, and the log of
// problems is written.
const visible = () => invoke("plugin:window|is_visible", { label: "main" });
const shown = () => js(`Q.here()`);
const closeWindow = () => js(`document.querySelector('.window-close').click()`);
const alive = () => app.exitCode === null && app.signalCode === null;
/** One more start of Perli, as Win+E or another app makes it. Gives how long till the window shows. */
const again = async (...args) => {
  const begun = performance.now();
  spawn(exe, args, { stdio: "ignore", env });
  while (!(await visible())) {
    if (performance.now() - begun > 8000) return undefined;
    await sleep(5);
  }
  return Math.round(performance.now() - begun);
};
/** The middle of the window's top edge, where it is dragged from, is on one of the screens. */
const onScreen = async () => {
  const at = await invoke("plugin:window|outer_position", { label: "main" });
  const { width } = await invoke("plugin:window|outer_size", { label: "main" });
  const middle = at.x + width / 2;
  return (await invoke("plugin:window|available_monitors")).some(
    ({ position: p, size: s }) => middle >= p.x && middle < p.x + s.width && at.y >= p.y - 10 && at.y < p.y + s.height,
  );
};
const hidden = () => waitFor(async () => !(await visible()), 4000);
/** From nothing to a window on screen, over a fresh connection. */
const cold = async (...args) => {
  const begun = performance.now();
  app = spawn(exe, args, { stdio: "ignore", env });
  exited = new Promise((r) => app.once("exit", r));
  let found;
  while (!found) {
    [found] = await pages();
    if (performance.now() - begun > 20000) throw new Error("no window");
  }
  page = await attach(found);
  while (!(await visible().catch(() => false))) await sleep(5);
  const took = Math.round(performance.now() - begun);
  await sleep(2600);
  await prime();
  return took;
};
const stayReady = (on) =>
  js(`(() => { localStorage.setItem('perli-stay-ready', '${on}'); dispatchEvent(new StorageEvent('storage', { key: 'perli-stay-ready', newValue: '${on}' })); })()`);

try {
  await start();

  await part("rest", async () => {
    await stayReady(true);
    await goTo(join(home, "Kept"));
    check("at the folder", await shown(), "Kept");
    await closeWindow();
    check("the window hides", await hidden(), true);
    await sleep(3000);
    check("and Perli is still there after the close limit", alive(), true);
    const took = await again();
    note("ms to show again", took);
    check("a start with nothing asked brings it back", took !== undefined, true);
    check("with its folder", await shown(), "Kept");
    check("where it can be seen", await waitFor(onScreen, 3000), true);
    const more = [];
    for (let round = 0; round < 3; round++) {
      await closeWindow();
      await hidden();
      await sleep(500);
      more.push(await again());
    }
    note("ms to show again, three more", more);
  });

  await part("folder", async () => {
    await closeWindow();
    await hidden();
    note("ms to show a folder", await again(join(home, "Passing")));
    check("the folder asked for is on show", await waitFor(async () => (await shown()) === "Passing"), true);
    await shot("r-folder.png");
    await wkey("w", { ctrlKey: true, code: "KeyW" });
    await sleep(500);
    check("beside the tab from before", await shown(), "Kept");
  });

  await part("fully", async () => {
    await sleep(1500);
    await pick("Close without staying ready");
    check("Perli ends", await Promise.race([exited.then(() => true), sleep(6000).then(() => false)]), true);
  });

  await part("passing", async () => {
    note("ms from nothing", await cold(join(home, "Passing")));
    check("a start on a folder shows it", await shown(), "Passing");
    await closeWindow();
    check("it hides", await hidden(), true);
    await sleep(800);
    await again();
    check("and comes back to the saved tabs", await waitFor(async () => (await shown()) === "Kept"), true);
  });

  await part("off", async () => {
    await stayReady(false);
    await closeWindow();
    check("turned off, closing ends Perli", await Promise.race([exited.then(() => true), sleep(6000).then(() => false)]), true);
    note("ms from nothing", await cold());
  });

  await part("problems", async () => {
    await js(`void Promise.reject(new Error("made up for the check"))`);
    const log = await waitFor(async () => (await invoke("problem_log")) !== null) && (await invoke("problem_log"));
    check("the log is in Perli's own folder", log?.startsWith(data), true);
    check("and says what went wrong", readFileSync(log, "utf8").includes("made up for the check"), true);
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
