// Builds a signed installer and publishes it on Perli's own GitHub page, where installed
// copies of Perli look for updates. GitHub runs it when a new version reaches `main` (see
// .github/workflows/release.yml); it also runs on a PC from a clean `main`: `npm run release`.
// The notes come from docs/RELEASE_NOTES.md. `--dry-run` builds and writes latest.json without
// publishing anything.
import { execFileSync, execSync } from "node:child_process";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

export const RELEASES_REPO = "dzyfps-git/perli";

/** The file the updater reads. Its URL must match the asset `gh release create` uploads. */
export function manifest({ version, notes, signature, date = new Date() }) {
  return {
    version,
    notes,
    pub_date: date.toISOString(),
    platforms: {
      "windows-x86_64": {
        signature,
        url: `https://github.com/${RELEASES_REPO}/releases/download/v${version}/${installerName(version)}`,
      },
    },
  };
}

export const installerName = (version) => `Perli_${version}_x64-setup.exe`;

/** Which key made a public key or a signature: both hold its 8-byte id after a 2-byte algorithm. */
export function keyId(encoded) {
  const [, line] = Buffer.from(encoded, "base64").toString("utf8").split("\n");
  return Buffer.from(line, "base64").subarray(2, 10).toString("hex");
}

/** The key from the environment on GitHub, or from its file on a PC. */
function signingKey() {
  const fromEnv = process.env.TAURI_SIGNING_PRIVATE_KEY?.trim();
  if (fromEnv) return fromEnv;
  const keyPath = join(homedir(), ".tauri", "perli.key");
  if (!existsSync(keyPath)) throw new Error(`The signing key is missing: ${keyPath}`);
  return readFileSync(keyPath, "utf8").trim();
}

function run(command, args, options = {}) {
  return execFileSync(command, args, { encoding: "utf8", ...options }).trim();
}

function main() {
  const dryRun = process.argv.includes("--dry-run");
  const notes = readFileSync("docs/RELEASE_NOTES.md", "utf8").trim();

  if (!dryRun) {
    if (run("git", ["status", "--porcelain"])) throw new Error("Commit or stash your changes first.");
    if (run("git", ["branch", "--show-current"]) !== "main") throw new Error("Releases come from main.");
  }

  const { version, plugins } = JSON.parse(readFileSync("src-tauri/tauri.conf.json", "utf8"));
  const key = signingKey();
  const tag = `v${version}`;
  if (!dryRun && run("gh", ["release", "list", "--repo", RELEASES_REPO, "--json", "tagName", "--jq", ".[].tagName"])
    .split("\n")
    .includes(tag)) {
    throw new Error(`${tag} is already published. Raise the version in src-tauri/tauri.conf.json.`);
  }

  // npm is a .cmd file, which only a shell can start.
  execSync("npm run tauri build -- --config src-tauri/tauri.release.json", {
    stdio: "inherit",
    env: {
      ...process.env,
      TAURI_SIGNING_PRIVATE_KEY: key,
      TAURI_SIGNING_PRIVATE_KEY_PASSWORD: "",
    },
  });

  const metadata = JSON.parse(
    run("cargo", ["metadata", "--format-version", "1", "--no-deps", "--manifest-path", "src-tauri/Cargo.toml"], {
      maxBuffer: 64 * 1024 * 1024,
    }),
  );
  const bundle = join(metadata.target_directory, "release", "bundle", "nsis");
  const installer = join(bundle, installerName(version));
  const signature = readFileSync(`${installer}.sig`, "utf8").trim();
  if (keyId(signature) !== keyId(plugins.updater.pubkey)) {
    throw new Error("The signing key does not match the public key in tauri.conf.json, so no copy of Perli would accept this update.");
  }
  const latest = join(bundle, "latest.json");
  writeFileSync(latest, JSON.stringify(manifest({ version, notes, signature }), null, 2));
  console.log(`Built ${installer}\nWrote ${latest}`);
  if (dryRun) return;

  execFileSync(
    "gh",
    ["release", "create", tag, "--repo", RELEASES_REPO, "--target", run("git", ["rev-parse", "HEAD"]), "--title", `Perli ${version}`, "--notes", notes,
      installer, `${installer}.sig`, latest],
    { stdio: "inherit" },
  );
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) main();
