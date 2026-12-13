//! Games installed through Steam, Epic, GOG, Xbox, the EA app, Ubisoft Connect and Battle.net,
//! read from the files and registry keys each launcher already keeps on this PC. Nothing is
//! fetched. A game is only ever started or removed through its own launcher, or Windows' own
//! uninstall list, never by Perli changing its files.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

use serde::Serialize;
use windows::core::{w, Error, Result, HSTRING, PCWSTR};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
use windows::Win32::System::WindowsProgramming::DRIVE_FIXED;
use windows::Win32::UI::Shell::{FOLDERID_Documents, FOLDERID_SavedGames, FOLDERID_Videos, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::{places, registry};

/// Steam's own tools, listed like games but never played.
const STEAM_TOOLS: [&str; 2] = ["228980", "1070560"];
/// Steam's screenshots are kept by its own app id.
const STEAM_SCREENSHOTS: &str = "760";
/// A name shorter than this, letters and digits only, is too plain to find its saves by.
const SURE_NAME: usize = 4;
/// Values at or below this mean `ShellExecuteW` failed.
const SHELL_EXECUTE_ERROR_MAX: isize = 32;

// Steam's app states, from its own `EAppState`.
const STEAM_INSTALLED: u64 = 4;
const STEAM_UPDATE_REQUIRED: u64 = 2;
const STEAM_UPDATE_RUNNING: u64 = 256;
const STEAM_UPDATE_PAUSED: u64 = 512;
const STEAM_UPDATE_STARTED: u64 = 1024;
const STEAM_DOWNLOADING: u64 = 1_048_576;

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Launcher {
    Steam,
    Epic,
    Gog,
    Xbox,
    Ea,
    Ubisoft,
    Battlenet,
}

/// A download or an update under way, as far as its launcher has written it down.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct Busy {
    /// Not installed yet, so it can't be played until it finishes.
    installing: bool,
    paused: bool,
    done: u64,
    /// 0 when the launcher doesn't say how much is left.
    total: u64,
}

/// How a game starts, or how its launcher removes it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Start {
    /// A link the launcher answers, such as `steam://rungameid/570`.
    Link(String),
    Program { program: String, args: String, folder: String },
}

#[derive(Serialize, Clone, Debug)]
pub struct Game {
    /// The launcher and its own id for the game, such as `steam:570`.
    id: String,
    launcher: Launcher,
    name: String,
    /// Where it is installed.
    folder: String,
    /// Bytes on disk, 0 when the launcher doesn't say.
    size: u64,
    /// When it was last played, in seconds since 1970, 0 when the launcher doesn't say.
    played: u64,
    /// A tall cover picture the launcher keeps.
    cover: Option<String>,
    /// A wide picture for the top of its details.
    hero: Option<String>,
    /// A square logo, for launchers with no tall cover.
    logo: Option<String>,
    /// Where its saves are, only when that is certain.
    saves: Option<String>,
    /// Where its launcher keeps its screenshots.
    shots: Option<String>,
    /// The Xbox Game Bar's captures folder, when it holds pictures or clips of this game.
    captures: Option<String>,
    busy: Option<Busy>,
    /// What the uninstall button says, when its launcher can remove it.
    remove: Option<String>,
    /// It can be started.
    playable: bool,
    #[serde(skip)]
    play: Option<Start>,
    #[serde(skip)]
    removal: Option<Start>,
}

/// Set by the real-app checks to a folder holding a made-up `Steam` folder and Epic `Manifests`,
/// read in place of this PC's launchers, so a check never sees or touches real games.
const CHECK_ROOT: &str = "PERLI_GAMES_ROOT";

/// Every game found, by name.
pub fn list() -> Vec<Game> {
    let spots = SaveSpots::read(&save_bases(), &deep_save_bases());
    let mut games = Vec::new();
    let captures = if let Some(root) = std::env::var_os(CHECK_ROOT).map(PathBuf::from) {
        games.extend(steam_games(&root.join("Steam"), &spots));
        games.extend(epic_games(&root.join("Manifests"), &spots));
        root.join("Captures")
    } else {
        games.extend(this_pcs_games(&spots));
        places::known_folder(&FOLDERID_Videos).map(|videos| Path::new(&videos).join("Captures")).unwrap_or_default()
    };
    let captured = Captured::read(&captures);
    for game in &mut games {
        if captured.holds(&game.name) {
            game.captures = Some(captures.to_string_lossy().into_owned());
        }
    }
    games.sort_by_cached_key(|game| game.name.to_lowercase());
    games
}

// --- Xbox Game Bar captures ---------------------------------------------------------------------

/// The games the Game Bar's captures folder holds pictures or clips of. The Game Bar names each
/// after the game's window and the time: "Lantern Bay 2025-03-02 18-22-10.png", or in older
/// Windows "Lantern Bay 3_2_2025 6_22_10 PM.png".
struct Captured(std::collections::HashSet<String>);

impl Captured {
    fn read(folder: &Path) -> Self {
        let names = fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                let (stem, _) = name.rsplit_once('.')?;
                Some(plain(captured_game(stem)))
            })
            .filter(|name| name.len() >= SURE_NAME)
            .collect();
        Self(names)
    }

    fn holds(&self, game: &str) -> bool {
        self.0.contains(&plain(game))
    }
}

/// A capture's name without the time the Game Bar puts after the game's.
fn captured_game(stem: &str) -> &str {
    let mut words: Vec<&str> = stem.split(' ').collect();
    while words.len() > 1 {
        let last = words[words.len() - 1];
        // A date or a time has separators, so a number that is part of the name stays.
        let stamp = last.chars().all(|c| c.is_ascii_digit() || matches!(c, '-' | '_' | '.')) && last.contains(['-', '_', '.']);
        if !(stamp || last.eq_ignore_ascii_case("AM") || last.eq_ignore_ascii_case("PM") || last.is_empty()) {
            break;
        }
        words.pop();
    }
    let kept: usize = words.iter().map(|word| word.len() + 1).sum::<usize>().saturating_sub(1);
    &stem[..kept.min(stem.len())]
}

fn this_pcs_games(spots: &SaveSpots) -> Vec<Game> {
    let mut games = Vec::new();
    if let Some(root) = steam_root() {
        games.extend(steam_games(&root, spots));
    }
    if let Some(data) = std::env::var_os("ProgramData") {
        games.extend(epic_games(&Path::new(&data).join(r"Epic\EpicGamesLauncher\Data\Manifests"), spots));
    }
    games.extend(gog_games(spots));
    games.extend(xbox_games(spots));
    let programs = installed_programs();
    games.extend(ea_games(&programs, spots));
    games.extend(ubisoft_games(&programs, spots));
    games.extend(battle_net_games(&programs, spots));
    first_of_each_folder(games)
}

/// One game per folder: a game Steam or Epic installed may also look like the EA app's, and the
/// launcher found first, which installed it, keeps it.
fn first_of_each_folder(games: Vec<Game>) -> Vec<Game> {
    let mut seen = std::collections::HashSet::new();
    games.into_iter().filter(|game| seen.insert(game.folder.trim_end_matches('\\').to_lowercase())).collect()
}

/// Starts a game through its launcher. Only what Perli found itself is started, never a path
/// the page sends.
pub fn play(id: &str) -> Result<()> {
    let game = find(id)?;
    if game.busy.as_ref().is_some_and(|busy| busy.installing) {
        return Err(Error::new(E_FAIL, format!("{} is still installing.", game.name)));
    }
    start(game.play.as_ref().ok_or_else(|| Error::new(E_FAIL, format!("Perli can't start {}.", game.name)))?)
}

/// Hands a game to its launcher to uninstall. Perli never deletes a game's folder itself.
pub fn remove(id: &str) -> Result<()> {
    let game = find(id)?;
    start(game.removal.as_ref().ok_or_else(|| Error::new(E_FAIL, format!("Uninstall {} from its launcher.", game.name)))?)
}

fn find(id: &str) -> Result<Game> {
    list()
        .into_iter()
        .find(|game| game.id == id)
        .ok_or_else(|| Error::new(E_FAIL, "That game is no longer installed."))
}

fn start(how: &Start) -> Result<()> {
    let (file, args, folder) = match how {
        Start::Link(link) => (link.as_str(), "", None),
        Start::Program { program, args, folder } => (program.as_str(), args.as_str(), Some(folder.as_str())),
    };
    let args = HSTRING::from(args);
    let folder = folder.map(HSTRING::from);
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &HSTRING::from(file),
            PCWSTR(args.as_ptr()),
            folder.as_ref().map_or(PCWSTR::null(), |folder| PCWSTR(folder.as_ptr())),
            SW_SHOWNORMAL,
        )
    };
    if result.0 as isize > SHELL_EXECUTE_ERROR_MAX {
        Ok(())
    } else {
        Err(Error::new(E_FAIL, "The game's launcher didn't answer. Is it installed?"))
    }
}

/// A folder's size on disk, counted file by file. Links are not followed, so a folder is never
/// counted twice. Kept until the folder changes, since a game folder can hold many files.
pub fn folder_size(folder: &Path) -> u64 {
    static KNOWN: Mutex<Option<HashMap<PathBuf, (SystemTime, u64)>>> = Mutex::new(None);
    let changed = fs::metadata(folder).and_then(|meta| meta.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
    let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(&(when, bytes)) = known.as_ref().and_then(|known| known.get(folder)) {
        if when == changed {
            return bytes;
        }
    }
    drop(known);
    let bytes = count_bytes(folder);
    known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    known.get_or_insert_default().insert(folder.to_path_buf(), (changed, bytes));
    bytes
}

fn count_bytes(folder: &Path) -> u64 {
    let mut total = 0;
    let mut left = vec![folder.to_path_buf()];
    while let Some(next) = left.pop() {
        let Ok(entries) = fs::read_dir(&next) else { continue };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                left.push(entry.path());
            } else if let Ok(meta) = entry.metadata() {
                total += meta.len();
            }
        }
    }
    total
}

/// Copies nothing: makes the folder a backup of `id`'s saves goes into, named after the game and
/// the day, and gives it with the items to copy there.
pub fn backup_folder(id: &str, into: &Path) -> Result<(String, Vec<String>)> {
    let game = find(id)?;
    let saves = game.saves.ok_or_else(|| Error::new(E_FAIL, format!("Perli doesn't know where {} keeps its saves.", game.name)))?;
    let items: Vec<String> = fs::read_dir(&saves)
        .map_err(|error| Error::new(E_FAIL, error.to_string()))?
        .flatten()
        .map(|entry| entry.path().to_string_lossy().into_owned())
        .collect();
    if items.is_empty() {
        return Err(Error::new(E_FAIL, format!("{}'s save folder is empty.", game.name)));
    }
    let base = format!("{} saves {}", file_safe(&game.name), today());
    let mut folder = into.join(&base);
    for again in 2.. {
        if !folder.exists() {
            break;
        }
        folder = into.join(format!("{base} ({again})"));
    }
    fs::create_dir(&folder).map_err(|error| Error::new(E_FAIL, error.to_string()))?;
    Ok((folder.to_string_lossy().into_owned(), items))
}

/// Leaves out what Windows doesn't allow in a file name.
fn file_safe(name: &str) -> String {
    let kept: String = name.chars().filter(|c| !r#"<>:"/\|?*"#.contains(*c) && !c.is_control()).collect();
    kept.trim().trim_end_matches('.').to_string()
}

fn today() -> String {
    let seconds = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |since| since.as_secs());
    day_of(seconds)
}

/// The day `seconds` since 1970 falls on, as YYYY-MM-DD in UTC.
fn day_of(seconds: u64) -> String {
    // Howard Hinnant's days-to-civil.
    let days = (seconds / 86_400) as i64 + 719_468;
    let era = days.div_euclid(146_097);
    let of_era = days - era * 146_097;
    let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * of_year + 2) / 153;
    let day = of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 { shifted + 3 } else { shifted - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

// --- Saves -------------------------------------------------------------------------------------

/// Folders games keep their saves in, by their name in letters and digits only. The first place
/// with a name wins.
struct SaveSpots(HashMap<String, PathBuf>);

impl SaveSpots {
    /// `bases` hold game folders directly; `deep` hold a folder per maker with games in each.
    fn read(bases: &[PathBuf], deep: &[PathBuf]) -> Self {
        let mut spots = HashMap::new();
        let mut add = |folder: &Path| {
            for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    spots.entry(plain(&entry.file_name().to_string_lossy())).or_insert_with(|| entry.path());
                }
            }
        };
        for base in bases {
            add(base);
        }
        for base in deep {
            for maker in fs::read_dir(base).into_iter().flatten().flatten() {
                if maker.file_type().is_ok_and(|kind| kind.is_dir()) {
                    add(&maker.path());
                }
            }
        }
        Self(spots)
    }

    /// The save folder named exactly like one of `names`.
    fn of(&self, names: &[&str]) -> Option<PathBuf> {
        names.iter().map(|name| plain(name)).filter(|name| name.len() >= SURE_NAME).find_map(|name| self.0.get(&name).cloned())
    }
}

/// A name in lowercase letters and digits only, so "Hollow Knight: Silksong" finds the folder
/// "Hollow Knight Silksong".
fn plain(name: &str) -> String {
    name.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

fn save_bases() -> Vec<PathBuf> {
    let documents = places::known_folder(&FOLDERID_Documents).map(PathBuf::from);
    let mut bases: Vec<PathBuf> = places::known_folder(&FOLDERID_SavedGames).map(PathBuf::from).into_iter().collect();
    bases.extend(documents.iter().map(|documents| documents.join("My Games")));
    bases.extend(["APPDATA", "LOCALAPPDATA"].iter().filter_map(std::env::var_os).map(PathBuf::from));
    bases.extend(documents);
    bases
}

fn deep_save_bases() -> Vec<PathBuf> {
    std::env::var_os("USERPROFILE").map(|home| Path::new(&home).join(r"AppData\LocalLow")).into_iter().collect()
}

// --- Steam -------------------------------------------------------------------------------------

/// Steam's text format: quoted keys, each with a quoted value or a block in braces.
#[derive(Debug, PartialEq)]
enum Vdf {
    Text(String),
    Block(Vec<(String, Vdf)>),
}

impl Vdf {
    fn get(&self, key: &str) -> Option<&Vdf> {
        self.entries().iter().find(|(name, _)| name.eq_ignore_ascii_case(key)).map(|(_, value)| value)
    }

    fn text(&self, key: &str) -> Option<&str> {
        match self.get(key)? {
            Vdf::Text(text) => Some(text),
            Vdf::Block(_) => None,
        }
    }

    fn number(&self, key: &str) -> u64 {
        self.text(key).and_then(|text| text.trim().parse().ok()).unwrap_or(0)
    }

    fn entries(&self) -> &[(String, Vdf)] {
        match self {
            Vdf::Block(entries) => entries,
            Vdf::Text(_) => &[],
        }
    }
}

enum Token {
    Open,
    Close,
    Word(String),
}

fn vdf_tokens(text: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' => tokens.push(Token::Open),
            '}' => tokens.push(Token::Close),
            '/' if chars.peek() == Some(&'/') => {
                for skipped in chars.by_ref() {
                    if skipped == '\n' {
                        break;
                    }
                }
            }
            '"' => {
                let mut word = String::new();
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => match chars.next() {
                            Some('n') => word.push('\n'),
                            Some('t') => word.push('\t'),
                            Some(other) => word.push(other),
                            None => {}
                        },
                        _ => word.push(c),
                    }
                }
                tokens.push(Token::Word(word));
            }
            c if c.is_whitespace() => {}
            c => {
                // A bare word, which old files use for keys like `#include`.
                let mut word = c.to_string();
                while let Some(&next) = chars.peek() {
                    if next.is_whitespace() || matches!(next, '{' | '}' | '"') {
                        break;
                    }
                    word.push(next);
                    chars.next();
                }
                tokens.push(Token::Word(word));
            }
        }
    }
    tokens
}

fn parse_vdf(text: &str) -> Vdf {
    fn block(tokens: &[Token], at: &mut usize) -> Vec<(String, Vdf)> {
        let mut entries = Vec::new();
        while let Some(token) = tokens.get(*at) {
            *at += 1;
            let key = match token {
                Token::Close => break,
                Token::Open => {
                    // A block with no key is kept out, but its end must still be found.
                    block(tokens, at);
                    continue;
                }
                Token::Word(key) => key.clone(),
            };
            match tokens.get(*at) {
                Some(Token::Open) => {
                    *at += 1;
                    entries.push((key, Vdf::Block(block(tokens, at))));
                }
                Some(Token::Word(value)) => {
                    *at += 1;
                    entries.push((key, Vdf::Text(value.clone())));
                }
                _ => break,
            }
        }
        entries
    }
    let tokens = vdf_tokens(text);
    Vdf::Block(block(&tokens, &mut 0))
}

fn read_vdf(path: &Path) -> Option<Vdf> {
    fs::read(path).ok().map(|bytes| parse_vdf(&String::from_utf8_lossy(&bytes)))
}

fn steam_root() -> Option<PathBuf> {
    registry::read_text(HKEY_CURRENT_USER, r"Software\Valve\Steam", Some("SteamPath"))
        .or_else(|| registry::read_text(HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Valve\Steam", Some("InstallPath")))
        .map(|path| PathBuf::from(path.replace('/', "\\")))
        .filter(|path| path.is_dir())
}

/// Every Steam library folder, Steam's own first.
fn steam_libraries(root: &Path) -> Vec<PathBuf> {
    let mut libraries = vec![root.to_path_buf()];
    if let Some(listed) = read_vdf(&root.join(r"steamapps\libraryfolders.vdf")) {
        let listed = listed.get("libraryfolders").unwrap_or(&listed);
        for (_, library) in listed.entries() {
            if let Some(path) = library.text("path") {
                let path = PathBuf::from(path);
                if !libraries.iter().any(|known| known.to_string_lossy().eq_ignore_ascii_case(&path.to_string_lossy())) {
                    libraries.push(path);
                }
            }
        }
    }
    libraries
}

/// The Steam accounts on this PC, the one used last first.
fn steam_users(root: &Path) -> Vec<PathBuf> {
    let mut users: Vec<(SystemTime, PathBuf)> = fs::read_dir(root.join("userdata"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().chars().all(|c| c.is_ascii_digit()))
        .map(|entry| (entry.metadata().and_then(|meta| meta.modified()).unwrap_or(SystemTime::UNIX_EPOCH), entry.path()))
        .collect();
    users.sort_by_key(|user| std::cmp::Reverse(user.0));
    users.into_iter().map(|(_, path)| path).collect()
}

fn steam_games(root: &Path, spots: &SaveSpots) -> Vec<Game> {
    let users = steam_users(root);
    let mut games = Vec::new();
    for library in steam_libraries(root) {
        let apps = library.join("steamapps");
        for entry in fs::read_dir(&apps).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if !(name.starts_with("appmanifest_") && name.ends_with(".acf")) {
                continue;
            }
            if let Some(game) = read_vdf(&entry.path()).and_then(|manifest| steam_game(root, &apps, &users, &manifest, spots)) {
                games.push(game);
            }
        }
    }
    games
}

fn steam_game(root: &Path, apps: &Path, users: &[PathBuf], manifest: &Vdf, spots: &SaveSpots) -> Option<Game> {
    let state = manifest.get("AppState").unwrap_or(manifest);
    let id = state.text("appid")?.to_string();
    let name = state.text("name")?.to_string();
    let installed_as = state.text("installdir")?;
    if STEAM_TOOLS.contains(&id.as_str()) || name.starts_with("Steamworks") || name.starts_with("Steam Linux Runtime") {
        return None;
    }
    let flags = state.number("StateFlags");
    let busy = (flags & (STEAM_UPDATE_REQUIRED | STEAM_UPDATE_RUNNING | STEAM_UPDATE_PAUSED | STEAM_UPDATE_STARTED | STEAM_DOWNLOADING) != 0)
        .then(|| Busy {
            installing: flags & STEAM_INSTALLED == 0,
            paused: flags & STEAM_UPDATE_PAUSED != 0,
            done: state.number("BytesDownloaded"),
            total: state.number("BytesToDownload"),
        });
    let cache = root.join(r"appcache\librarycache");
    let saves = spots
        .of(&[&name, installed_as])
        .or_else(|| users.iter().map(|user| user.join(&id).join("remote")).find(|remote| remote.is_dir()));
    let shots = users
        .iter()
        .map(|user| user.join(STEAM_SCREENSHOTS).join("remote").join(&id).join("screenshots"))
        .find(|shots| shots.is_dir());
    Some(Game {
        launcher: Launcher::Steam,
        folder: apps.join("common").join(installed_as).to_string_lossy().into_owned(),
        size: state.number("SizeOnDisk"),
        played: state.number("LastPlayed"),
        cover: steam_picture(&cache, &id, &["library_600x900_2x.jpg", "library_600x900.jpg", "library_capsule.jpg"]),
        hero: steam_picture(&cache, &id, &["library_hero.jpg"]),
        logo: None,
        saves: saves.map(|saves| saves.to_string_lossy().into_owned()),
        shots: shots.map(|shots| shots.to_string_lossy().into_owned()),
        captures: None,
        busy,
        remove: Some("Uninstall through Steam".into()),
        playable: true,
        play: Some(Start::Link(format!("steam://rungameid/{id}"))),
        removal: Some(Start::Link(format!("steam://uninstall/{id}"))),
        id: format!("steam:{id}"),
        name,
    })
}

/// A picture Steam keeps of a game. Older Steam names it `<id>_<file>`; newer Steam keeps a
/// folder per game, sometimes with one more folder inside.
fn steam_picture(cache: &Path, id: &str, files: &[&str]) -> Option<String> {
    let own = cache.join(id);
    let inner: Vec<PathBuf> = fs::read_dir(&own)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .collect();
    files
        .iter()
        .flat_map(|file| {
            [cache.join(format!("{id}_{file}")), own.join(file)].into_iter().chain(inner.iter().map(move |folder| folder.join(file)))
        })
        .find(|path| path.is_file())
        .map(|path| path.to_string_lossy().into_owned())
}

// --- Epic --------------------------------------------------------------------------------------

fn epic_games(manifests: &Path, spots: &SaveSpots) -> Vec<Game> {
    fs::read_dir(manifests)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|extension| extension.eq_ignore_ascii_case("item")))
        .filter_map(|entry| serde_json::from_slice(&fs::read(entry.path()).ok()?).ok())
        .filter_map(|item: serde_json::Value| epic_game(&item, spots))
        .collect()
}

fn epic_game(item: &serde_json::Value, spots: &SaveSpots) -> Option<Game> {
    let text = |key: &str| item.get(key).and_then(serde_json::Value::as_str).filter(|text| !text.is_empty());
    let app = text("AppName")?;
    let name = text("DisplayName")?.to_string();
    let folder = text("InstallLocation")?.to_string();
    // Extra content is listed under the game it belongs to.
    if text("MainGameAppName").is_some_and(|main| main != app) {
        return None;
    }
    if let Some(kinds) = item.get("AppCategories").and_then(serde_json::Value::as_array) {
        if !kinds.iter().any(|kind| kind.as_str() == Some("games")) {
            return None;
        }
    }
    let link = format!(
        "com.epicgames.launcher://apps/{}%3A{}%3A{app}?action=launch&silent=true",
        text("CatalogNamespace").unwrap_or_default(),
        text("CatalogItemId").unwrap_or_default(),
    );
    let installing = item.get("bIsIncompleteInstall").and_then(serde_json::Value::as_bool) == Some(true);
    let folder_name = Path::new(&folder).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    Some(Game {
        id: format!("epic:{app}"),
        launcher: Launcher::Epic,
        size: item.get("InstallSize").and_then(serde_json::Value::as_u64).unwrap_or(0),
        played: 0,
        cover: None,
        hero: None,
        logo: None,
        saves: spots.of(&[&name, &folder_name]).map(|saves| saves.to_string_lossy().into_owned()),
        shots: None,
        captures: None,
        busy: installing.then_some(Busy { installing: true, paused: false, done: 0, total: 0 }),
        remove: Some("Uninstall in the Epic launcher".into()),
        playable: true,
        play: Some(Start::Link(link)),
        removal: Some(Start::Link("com.epicgames.launcher://store/library".into())),
        folder,
        name,
    })
}

// --- GOG ---------------------------------------------------------------------------------------

const GOG_GAMES: &str = r"SOFTWARE\WOW6432Node\GOG.com\Games";
const GOG_GALAXY: &str = r"SOFTWARE\WOW6432Node\GOG.com\GalaxyClient\paths";

fn gog_games(spots: &SaveSpots) -> Vec<Game> {
    let webcache = std::env::var_os("ProgramData").map(|data| Path::new(&data).join(r"GOG.com\Galaxy\webcache")).filter(|cache| cache.is_dir());
    let galaxy = registry::read_text(HKEY_LOCAL_MACHINE, GOG_GALAXY, Some("client"))
        .map(|folder| (PathBuf::from(&folder).join("GalaxyClient.exe"), folder))
        .filter(|(program, _)| program.is_file());
    registry::subkeys(HKEY_LOCAL_MACHINE, GOG_GAMES)
        .into_iter()
        .filter_map(|key| {
            let key = format!(r"{GOG_GAMES}\{key}");
            let read = |name: &str| registry::read_text(HKEY_LOCAL_MACHINE, &key, Some(name)).filter(|text| !text.is_empty());
            let values = GogKey {
                id: read("gameID")?,
                name: read("gameName")?,
                folder: read("path")?,
                exe: read("exe"),
                args: read("launchParam"),
                working: read("workingDir"),
                depends_on: read("dependsOn"),
            };
            gog_game(values, galaxy.as_ref().map(|(program, folder)| (program.as_path(), folder.as_str())), spots)
        })
        .map(|mut game| {
            if let Some(cache) = &webcache {
                let (cover, hero) = gog_pictures(cache, game.id.trim_start_matches("gog:"));
                game.cover = cover;
                game.hero = hero;
            }
            game
        })
        .collect()
}

/// GOG Galaxy's own copies of each game's pictures: a folder per account, and in it a folder per
/// game, sometimes under `gog`. Which file is which isn't written down where Perli can read it
/// without Galaxy's database, so a tall picture is taken as the cover and a wide one as the hero.
fn gog_pictures(webcache: &Path, id: &str) -> (Option<String>, Option<String>) {
    let folders = fs::read_dir(webcache)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|account| account.file_name().to_string_lossy().chars().all(|c| c.is_ascii_digit()))
        .flat_map(|account| [account.path().join("gog").join(id), account.path().join(id)]);
    let mut cover: Option<(u64, PathBuf)> = None;
    let mut hero: Option<(u64, PathBuf)> = None;
    for file in folders.flat_map(|folder| fs::read_dir(folder).into_iter().flatten().flatten()) {
        let path = file.path();
        let Some((width, height)) = picture_size(&path) else { continue };
        let area = u64::from(width) * u64::from(height);
        // A cover is about 2:3 and a hero about 16:9 or wider.
        if height * 5 >= width * 6 && cover.as_ref().is_none_or(|(best, _)| area > *best) {
            cover = Some((area, path));
        } else if width * 2 >= height * 3 && hero.as_ref().is_none_or(|(best, _)| area > *best) {
            hero = Some((area, path));
        }
    }
    let text = |found: Option<(u64, PathBuf)>| found.map(|(_, path)| path.to_string_lossy().into_owned());
    (text(cover), text(hero))
}

/// A PNG, JPEG or WebP picture's width and height, read from its first bytes.
fn picture_size(path: &Path) -> Option<(u32, u32)> {
    use std::io::Read;
    let mut head = Vec::with_capacity(64 * 1024);
    fs::File::open(path).ok()?.take(64 * 1024).read_to_end(&mut head).ok()?;
    picture_size_of(&head)
}

fn picture_size_of(bytes: &[u8]) -> Option<(u32, u32)> {
    let be32 = |at: usize| bytes.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    let be16 = |at: usize| bytes.get(at..at + 2).map(|b| u32::from(u16::from_be_bytes([b[0], b[1]])));
    let le16 = |at: usize| bytes.get(at..at + 2).map(|b| u32::from(u16::from_le_bytes([b[0], b[1]])));
    let le24 = |at: usize| bytes.get(at..at + 3).map(|b| u32::from_le_bytes([b[0], b[1], b[2], 0]));
    let size = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        (be32(16)?, be32(20)?)
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        // Markers follow one another until a start of frame, which holds the size.
        let mut at = 2;
        loop {
            while bytes.get(at) == Some(&0xFF) && bytes.get(at + 1) == Some(&0xFF) {
                at += 1;
            }
            if bytes.get(at) != Some(&0xFF) {
                return None;
            }
            let marker = *bytes.get(at + 1)?;
            if matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) {
                break (be16(at + 7)?, be16(at + 5)?);
            }
            at += 2 + usize::try_from(be16(at + 2)?).ok()?;
        }
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        match bytes.get(12..16)? {
            b"VP8 " => (le16(26)? & 0x3FFF, le16(28)? & 0x3FFF),
            b"VP8L" => {
                let bits = u32::from_le_bytes(bytes.get(21..25)?.try_into().ok()?);
                ((bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1)
            }
            b"VP8X" => (le24(24)? + 1, le24(27)? + 1),
            _ => return None,
        }
    } else {
        return None;
    };
    (size.0 > 0 && size.1 > 0).then_some(size)
}

struct GogKey {
    id: String,
    name: String,
    folder: String,
    exe: Option<String>,
    args: Option<String>,
    working: Option<String>,
    depends_on: Option<String>,
}

fn gog_game(key: GogKey, galaxy: Option<(&Path, &str)>, spots: &SaveSpots) -> Option<Game> {
    // Extra content depends on its game.
    if key.depends_on.is_some() {
        return None;
    }
    let (play, removal, remove) = if let Some((program, galaxy_folder)) = galaxy {
        (
            Some(Start::Program {
                program: program.to_string_lossy().into_owned(),
                args: format!(r#"/command=runGame /gameId={} /path="{}""#, key.id, key.folder),
                folder: galaxy_folder.to_string(),
            }),
            Some(Start::Link(format!("goggalaxy://openGameView/{}", key.id))),
            Some("Uninstall in GOG Galaxy".to_string()),
        )
    } else {
        let uninstaller = Path::new(&key.folder).join("unins000.exe");
        (
            key.exe.as_ref().map(|exe| Start::Program {
                program: exe.clone(),
                args: key.args.clone().unwrap_or_default(),
                folder: key.working.clone().unwrap_or_else(|| key.folder.clone()),
            }),
            uninstaller.is_file().then(|| Start::Program {
                program: uninstaller.to_string_lossy().into_owned(),
                args: String::new(),
                folder: key.folder.clone(),
            }),
            uninstaller.is_file().then(|| "Uninstall with its own uninstaller".to_string()),
        )
    };
    let folder_name = Path::new(&key.folder).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let logo = Path::new(&key.folder).join(format!("goggame-{}.ico", key.id));
    Some(Game {
        id: format!("gog:{}", key.id),
        launcher: Launcher::Gog,
        size: 0,
        played: 0,
        cover: None,
        hero: None,
        logo: logo.is_file().then(|| logo.to_string_lossy().into_owned()),
        saves: spots.of(&[&key.name, &folder_name]).map(|saves| saves.to_string_lossy().into_owned()),
        shots: None,
        captures: None,
        busy: None,
        remove,
        playable: play.is_some(),
        play,
        removal,
        folder: key.folder,
        name: key.name,
    })
}

// --- Xbox --------------------------------------------------------------------------------------

/// Each fixed drive's Xbox games folder, as its `.GamingRoot` file names it.
fn xbox_roots() -> Vec<PathBuf> {
    let drives = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|bit| drives & (1 << bit) != 0)
        .map(|bit| format!(r"{}:\", char::from(b'A' + bit)))
        .filter(|drive| unsafe { GetDriveTypeW(&HSTRING::from(drive.as_str())) } == DRIVE_FIXED)
        .flat_map(|drive| {
            let folders = fs::read(Path::new(&drive).join(".GamingRoot")).map(|bytes| gaming_root(&bytes)).unwrap_or_default();
            folders.into_iter().map(move |folder| Path::new(&drive).join(folder))
        })
        .collect()
}

/// The folders a `.GamingRoot` file names: "RGBX", a count, then UTF-16 names each ended by a
/// null.
fn gaming_root(bytes: &[u8]) -> Vec<String> {
    if bytes.len() < 8 || &bytes[..4] != b"RGBX" {
        return Vec::new();
    }
    let units: Vec<u16> = bytes[8..].chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect();
    String::from_utf16_lossy(&units).split('\0').map(str::trim).filter(|name| !name.is_empty()).map(String::from).collect()
}

fn xbox_games(spots: &SaveSpots) -> Vec<Game> {
    xbox_roots()
        .iter()
        .flat_map(|root| fs::read_dir(root).into_iter().flatten().flatten())
        .filter_map(|entry| {
            let content = entry.path().join("Content");
            let config = fs::read_to_string(content.join("MicrosoftGame.config")).ok()?;
            xbox_game(&entry.file_name().to_string_lossy(), &content, &config, spots)
        })
        .collect()
}

#[derive(Default, Debug, PartialEq)]
struct XboxConfig {
    name: Option<String>,
    store: Option<String>,
    logo: Option<String>,
}

fn xbox_config(xml: &str) -> XboxConfig {
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut config = XboxConfig::default();
    let mut in_store = false;
    loop {
        match reader.read_event() {
            Ok(quick_xml::events::Event::Start(element) | quick_xml::events::Event::Empty(element)) => match element.local_name().as_ref() {
                "StoreId" => in_store = true,
                "ShellVisuals" => {
                    let attribute = |name: &str| {
                        element
                            .attributes()
                            .flatten()
                            .find(|attribute| attribute.key.local_name().as_ref() == name)
                            .and_then(|attribute| attribute.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok().map(|value| value.trim().to_string()))
                            .filter(|value| !value.is_empty())
                    };
                    config.name = attribute("DefaultDisplayName").filter(|name| !name.starts_with("ms-resource:"));
                    config.logo = attribute("Square480x480Logo")
                        .or_else(|| attribute("Square150x150Logo"))
                        .or_else(|| attribute("StoreLogo"));
                }
                _ => {}
            },
            Ok(quick_xml::events::Event::Text(text)) if in_store => {
                let id = text.xml10_content().trim().to_string();
                if !id.is_empty() {
                    config.store = Some(id);
                }
            }
            Ok(quick_xml::events::Event::End(_)) => in_store = false,
            Ok(quick_xml::events::Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    config
}

fn xbox_game(folder_name: &str, content: &Path, xml: &str, spots: &SaveSpots) -> Option<Game> {
    let config = xbox_config(xml);
    let name = config.name.unwrap_or_else(|| folder_name.to_string());
    let logo = config.logo.map(|logo| content.join(logo)).filter(|logo| logo.is_file());
    let folder = content.parent()?.to_string_lossy().into_owned();
    Some(Game {
        id: format!("xbox:{folder_name}"),
        launcher: Launcher::Xbox,
        size: 0,
        played: 0,
        cover: None,
        hero: None,
        logo: logo.map(|logo| logo.to_string_lossy().into_owned()),
        saves: spots.of(&[&name, folder_name]).map(|saves| saves.to_string_lossy().into_owned()),
        shots: None,
        captures: None,
        busy: None,
        remove: Some("Uninstall in Windows Settings".into()),
        playable: config.store.is_some(),
        play: config.store.map(|store| Start::Link(format!("msxbox://game/?productId={store}"))),
        removal: Some(Start::Link("ms-settings:appsfeatures".into())),
        folder,
        name,
    })
}

// --- EA app, Ubisoft Connect and Battle.net ------------------------------------------------------

/// What Windows' list of installed programs says about one, from its uninstall key.
#[derive(Default, Debug, Clone)]
struct Installed {
    name: String,
    folder: String,
    uninstall: String,
}

const UNINSTALL: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
const UNINSTALL_32: &str = r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall";

/// Every program Windows lists as installed, for this PC and this account, by its key's name.
fn installed_programs() -> Vec<(String, Installed)> {
    let mut found = Vec::new();
    for (root, key) in [(HKEY_LOCAL_MACHINE, UNINSTALL), (HKEY_LOCAL_MACHINE, UNINSTALL_32), (HKEY_CURRENT_USER, UNINSTALL)] {
        for name in registry::subkeys(root, key) {
            let path = format!(r"{key}\{name}");
            let read = |value: &str| registry::read_text(root, &path, Some(value)).unwrap_or_default();
            let program = Installed { name: read("DisplayName"), folder: read("InstallLocation"), uninstall: read("UninstallString") };
            if !program.name.is_empty() {
                found.push((name, program));
            }
        }
    }
    found
}

/// Games the EA app installed: each keeps `__Installer\installerdata.xml`, whose content ids
/// start it through the EA app. A game Steam or Epic installed has one too, and is left to them.
fn ea_games(programs: &[(String, Installed)], spots: &SaveSpots) -> Vec<Game> {
    programs
        .iter()
        .filter(|(_, program)| !program.folder.is_empty())
        .filter_map(|(_, program)| {
            let xml = fs::read_to_string(Path::new(&program.folder).join(r"__Installer\installerdata.xml")).ok()?;
            ea_game(program, &xml, spots)
        })
        .collect()
}

fn ea_game(program: &Installed, xml: &str, spots: &SaveSpots) -> Option<Game> {
    let ids = ea_content_ids(xml);
    if ids.is_empty() {
        return None;
    }
    let folder = program.folder.trim_end_matches('\\').to_string();
    let folder_name = Path::new(&folder).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    Some(Game {
        id: format!("ea:{}", ids[0]),
        launcher: Launcher::Ea,
        size: 0,
        played: 0,
        cover: None,
        hero: None,
        logo: None,
        saves: spots.of(&[&program.name, &folder_name]).map(|saves| saves.to_string_lossy().into_owned()),
        shots: None,
        captures: None,
        busy: None,
        remove: Some("Uninstall in Windows Settings".into()),
        playable: true,
        play: Some(Start::Link(format!("origin2://game/launch?offerIds={}", ids.join(",")))),
        removal: Some(Start::Link("ms-settings:appsfeatures".into())),
        folder,
        name: program.name.clone(),
    })
}

/// The content ids an EA game's `installerdata.xml` lists, in order, each once.
fn ea_content_ids(xml: &str) -> Vec<String> {
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut ids: Vec<String> = Vec::new();
    let mut inside = false;
    loop {
        match reader.read_event() {
            Ok(quick_xml::events::Event::Start(element)) => inside = element.local_name().as_ref().eq_ignore_ascii_case("contentID"),
            Ok(quick_xml::events::Event::Text(text)) if inside => {
                let id = text.xml10_content().trim().to_string();
                if !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ':')) && !ids.contains(&id) {
                    ids.push(id);
                }
            }
            Ok(quick_xml::events::Event::End(_)) => inside = false,
            Ok(quick_xml::events::Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    ids
}

const UBISOFT_INSTALLS: &str = r"SOFTWARE\WOW6432Node\Ubisoft\Launcher\Installs";

/// Games Ubisoft Connect installed, from its own list of installs. The name comes from the
/// uninstall key it writes, "Uplay Install <id>", or else the game's folder.
fn ubisoft_games(programs: &[(String, Installed)], spots: &SaveSpots) -> Vec<Game> {
    registry::subkeys(HKEY_LOCAL_MACHINE, UBISOFT_INSTALLS)
        .into_iter()
        .filter_map(|id| {
            let folder = registry::read_text(HKEY_LOCAL_MACHINE, &format!(r"{UBISOFT_INSTALLS}\{id}"), Some("InstallDir"))?;
            let folder = folder.replace('/', "\\");
            if !Path::new(&folder).is_dir() {
                return None;
            }
            let listed = programs.iter().find(|(key, _)| key.eq_ignore_ascii_case(&format!("Uplay Install {id}"))).map(|(_, program)| program.name.clone());
            ubisoft_game(&id, &folder, listed, spots)
        })
        .collect()
}

fn ubisoft_game(id: &str, folder: &str, listed: Option<String>, spots: &SaveSpots) -> Option<Game> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let folder = folder.trim_end_matches('\\').to_string();
    let folder_name = Path::new(&folder).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let name = listed.filter(|name| !name.is_empty()).unwrap_or_else(|| folder_name.clone());
    Some(Game {
        id: format!("ubisoft:{id}"),
        launcher: Launcher::Ubisoft,
        size: 0,
        played: 0,
        cover: None,
        hero: None,
        logo: None,
        saves: spots.of(&[&name, &folder_name]).map(|saves| saves.to_string_lossy().into_owned()),
        shots: None,
        captures: None,
        busy: None,
        remove: Some("Uninstall in Windows Settings".into()),
        playable: true,
        play: Some(Start::Link(format!("uplay://launch/{id}/0"))),
        removal: Some(Start::Link("ms-settings:appsfeatures".into())),
        folder,
        name,
    })
}

/// Battle.net's games: the id in each uninstall line Battle.net writes (`--uid=fenris`), and the
/// product code its client starts the game by. Ids it adds later aren't known until listed here.
const BATTLE_NET: [(&str, &str); 32] = [
    ("wow", "WoW"),
    ("diablo3", "D3"),
    ("s2", "S2"),
    ("s1", "S1"),
    ("hs_beta", "WTCG"),
    ("heroes", "Hero"),
    ("prometheus", "Pro"),
    ("viper", "VIPR"),
    ("odin", "ODIN"),
    ("w3", "W3"),
    ("lazarus", "LAZR"),
    ("zeus", "ZEUS"),
    ("wlby", "WLBY"),
    ("osi", "OSI"),
    ("rtro", "RTRO"),
    ("fore", "FORE"),
    ("anbs", "ANBS"),
    ("auks", "AUKS"),
    ("fenris", "Fen"),
    ("d1", "D1"),
    ("w1r", "W1R"),
    ("w2r", "W2R"),
    ("w1", "W1"),
    ("w2", "W2"),
    ("gryphon", "GRY"),
    ("aris", "ARIS"),
    ("scorpio", "SCOR"),
    ("arkansas", "ARK"),
    ("libra", "LBRA"),
    ("pinta", "PNTA"),
    ("aqua", "AQUA"),
    ("fen", "Fen"),
];

fn battle_net_games(programs: &[(String, Installed)], spots: &SaveSpots) -> Vec<Game> {
    let client = programs
        .iter()
        .find(|(key, program)| key.eq_ignore_ascii_case("Battle.net") || program.name == "Battle.net")
        .map(|(_, program)| Path::new(&program.folder).join("Battle.net.exe"))
        .filter(|client| client.is_file());
    programs.iter().filter_map(|(_, program)| battle_net_game(program, client.as_deref(), spots)).collect()
}

fn battle_net_game(program: &Installed, client: Option<&Path>, spots: &SaveSpots) -> Option<Game> {
    let lowered = program.uninstall.to_lowercase();
    if !lowered.contains("battle.net") || program.folder.is_empty() {
        return None;
    }
    let uid = lowered.split("--uid=").nth(1)?.split(|c: char| c.is_whitespace() || c == '"').next()?.to_string();
    if uid.is_empty() || uid == "battle.net" {
        return None;
    }
    // Battle.net adds endings to an id, such as `wow_enus`, so the longest known start wins.
    let code = BATTLE_NET.iter().filter(|(known, _)| uid.starts_with(known)).max_by_key(|(known, _)| known.len()).map(|(_, code)| *code);
    let folder = program.folder.trim_end_matches('\\').to_string();
    let folder_name = Path::new(&folder).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let play = client.zip(code).map(|(client, code)| Start::Program {
        program: client.to_string_lossy().into_owned(),
        args: format!(r#"--exec="launch {code}""#),
        folder: client.parent().map(|folder| folder.to_string_lossy().into_owned()).unwrap_or_default(),
    });
    Some(Game {
        id: format!("battlenet:{uid}"),
        launcher: Launcher::Battlenet,
        size: 0,
        played: 0,
        cover: None,
        hero: None,
        logo: None,
        saves: spots.of(&[&program.name, &folder_name]).map(|saves| saves.to_string_lossy().into_owned()),
        shots: None,
        captures: None,
        busy: None,
        remove: Some("Uninstall in Windows Settings".into()),
        playable: play.is_some(),
        play,
        removal: Some(Start::Link("ms-settings:appsfeatures".into())),
        folder,
        name: program.name.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("perli games {name}"));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn steam_text_reads_into_blocks() {
        let text = r#"
            "libraryfolders"
            {
                // a comment
                "0" { "path" "C:\\Program Files (x86)\\Steam" "apps" { "570" "123" } }
                "1"
                {
                    "path"		"D:\\Games\\Steam \"Fast\""
                }
            }"#;
        let parsed = parse_vdf(text);
        let folders = parsed.get("LibraryFolders").unwrap();
        assert_eq!(folders.entries().len(), 2);
        assert_eq!(folders.get("0").unwrap().text("path"), Some(r"C:\Program Files (x86)\Steam"));
        assert_eq!(folders.get("1").unwrap().text("path"), Some(r#"D:\Games\Steam "Fast""#));
        assert_eq!(folders.get("0").unwrap().get("apps").unwrap().number("570"), 123);
        // A broken file keeps what came before the break.
        assert_eq!(parse_vdf(r#""a" "1" "b""#), Vdf::Block(vec![("a".into(), Vdf::Text("1".into()))]));
    }

    #[test]
    fn a_steam_manifest_becomes_a_game_with_its_pictures_saves_and_progress() {
        let root = scratch("steam");
        let apps = root.join("steamapps");
        let user = root.join(r"userdata\1234");
        fs::create_dir_all(user.join(r"620\remote")).unwrap();
        fs::create_dir_all(user.join(r"760\remote\620\screenshots")).unwrap();
        fs::create_dir_all(root.join(r"appcache\librarycache\620\abc")).unwrap();
        fs::write(root.join(r"appcache\librarycache\620\abc\library_600x900.jpg"), b"").unwrap();
        fs::write(root.join(r"appcache\librarycache\620_library_hero.jpg"), b"").unwrap();
        let manifest = parse_vdf(
            r#""AppState" { "appid" "620" "name" "Portal 2" "installdir" "Portal 2" "SizeOnDisk" "13000"
               "LastPlayed" "1700000000" "StateFlags" "1030" "BytesToDownload" "200" "BytesDownloaded" "50" }"#,
        );
        let spots = SaveSpots::read(&[], &[]);
        let game = steam_game(&root, &apps, &steam_users(&root), &manifest, &spots).unwrap();
        assert_eq!(game.id, "steam:620");
        assert_eq!(game.name, "Portal 2");
        assert!(game.folder.ends_with(r"steamapps\common\Portal 2"));
        assert_eq!((game.size, game.played), (13000, 1_700_000_000));
        assert!(game.cover.unwrap().ends_with(r"620\abc\library_600x900.jpg"), "newer Steam keeps a folder per game");
        assert!(game.hero.unwrap().ends_with("620_library_hero.jpg"), "older Steam names files by the game");
        assert!(game.saves.unwrap().ends_with(r"1234\620\remote"));
        assert!(game.shots.unwrap().ends_with(r"760\remote\620\screenshots"));
        assert_eq!(game.busy, Some(Busy { installing: false, paused: false, done: 50, total: 200 }));
        assert_eq!(game.play, Some(Start::Link("steam://rungameid/620".into())));

        let done = parse_vdf(r#""AppState" { "appid" "620" "name" "Portal 2" "installdir" "Portal 2" "StateFlags" "4" }"#);
        assert_eq!(steam_game(&root, &apps, &[], &done, &spots).unwrap().busy, None);
        let tool = parse_vdf(r#""AppState" { "appid" "228980" "name" "Steamworks Common Redistributables" "installdir" "x" }"#);
        assert!(steam_game(&root, &apps, &[], &tool, &spots).is_none(), "Steam's own tools aren't games");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn steam_lists_every_library_once() {
        let root = scratch("steam libraries");
        fs::create_dir_all(root.join("steamapps")).unwrap();
        let other = root.join("Other");
        let text = format!(
            "\"libraryfolders\" {{ \"0\" {{ \"path\" \"{}\" }} \"1\" {{ \"path\" \"{}\" }} }}",
            root.to_string_lossy().to_uppercase().replace('\\', "\\\\"),
            other.to_string_lossy().replace('\\', "\\\\"),
        );
        fs::write(root.join(r"steamapps\libraryfolders.vdf"), text).unwrap();
        assert_eq!(steam_libraries(&root), [root.clone(), other]);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn saves_are_found_only_by_the_games_own_name() {
        let base = scratch("saves");
        let deep = scratch("saves deep");
        fs::create_dir_all(base.join("Hollow Knight Silksong")).unwrap();
        fs::create_dir_all(base.join("Go")).unwrap();
        fs::create_dir_all(deep.join(r"Team Cherry\Hollow Knight")).unwrap();
        let spots = SaveSpots::read(std::slice::from_ref(&base), std::slice::from_ref(&deep));
        assert_eq!(spots.of(&["Hollow Knight: Silksong"]), Some(base.join("Hollow Knight Silksong")));
        assert_eq!(spots.of(&["HOLLOW KNIGHT"]), Some(deep.join(r"Team Cherry\Hollow Knight")), "a maker's folder holds its games");
        assert_eq!(spots.of(&["Go"]), None, "a short name could be anything");
        assert_eq!(spots.of(&["Lantern Deep", "LanternDeep"]), None);
        let _ = fs::remove_dir_all(base);
        let _ = fs::remove_dir_all(deep);
    }

    #[test]
    fn an_epic_manifest_becomes_a_game_and_its_extras_are_left_out() {
        let spots = SaveSpots::read(&[], &[]);
        let item = serde_json::json!({
            "AppName": "Sugar", "DisplayName": "Ninefold", "InstallLocation": r"D:\Epic\Ninefold",
            "CatalogNamespace": "ns", "CatalogItemId": "item", "InstallSize": 4096,
            "AppCategories": ["public", "games", "applications"], "MainGameAppName": "Sugar",
            "bIsIncompleteInstall": true
        });
        let game = epic_game(&item, &spots).unwrap();
        assert_eq!((game.id.as_str(), game.name.as_str(), game.size), ("epic:Sugar", "Ninefold", 4096));
        assert_eq!(game.play, Some(Start::Link("com.epicgames.launcher://apps/ns%3Aitem%3ASugar?action=launch&silent=true".into())));
        assert!(game.busy.unwrap().installing);
        let extra = serde_json::json!({ "AppName": "Extra", "DisplayName": "Ninefold Soundtrack", "InstallLocation": "D:\\x", "MainGameAppName": "Sugar" });
        assert!(epic_game(&extra, &spots).is_none());
        let engine = serde_json::json!({ "AppName": "UE_5", "DisplayName": "Unreal Engine", "InstallLocation": "D:\\x", "AppCategories": ["engines"] });
        assert!(epic_game(&engine, &spots).is_none());
    }

    #[test]
    fn a_gog_game_starts_through_galaxy_or_its_own_program() {
        let spots = SaveSpots::read(&[], &[]);
        let key = || GogKey {
            id: "1207".into(),
            name: "Hollow Signal".into(),
            folder: r"C:\GOG Games\Hollow Signal".into(),
            exe: Some(r"C:\GOG Games\Hollow Signal\signal.exe".into()),
            args: Some("-windowed".into()),
            working: None,
            depends_on: None,
        };
        let through = gog_game(key(), Some((Path::new(r"C:\Galaxy\GalaxyClient.exe"), r"C:\Galaxy")), &spots).unwrap();
        assert_eq!(
            through.play,
            Some(Start::Program {
                program: r"C:\Galaxy\GalaxyClient.exe".into(),
                args: r#"/command=runGame /gameId=1207 /path="C:\GOG Games\Hollow Signal""#.into(),
                folder: r"C:\Galaxy".into(),
            })
        );
        assert_eq!(through.removal, Some(Start::Link("goggalaxy://openGameView/1207".into())));
        let alone = gog_game(key(), None, &spots).unwrap();
        assert_eq!(
            alone.play,
            Some(Start::Program { program: r"C:\GOG Games\Hollow Signal\signal.exe".into(), args: "-windowed".into(), folder: r"C:\GOG Games\Hollow Signal".into() })
        );
        assert_eq!(alone.removal, None, "with no uninstaller there, it says to use its launcher");
        assert!(gog_game(GogKey { depends_on: Some("1207".into()), ..key() }, None, &spots).is_none());
    }

    #[test]
    fn xbox_games_are_found_from_the_gaming_root() {
        let mut bytes = b"RGBX".to_vec();
        bytes.extend(1u32.to_le_bytes());
        bytes.extend("XboxGames\0".encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(gaming_root(&bytes), ["XboxGames"]);
        assert!(gaming_root(b"nope").is_empty());

        let config = r#"<?xml version="1.0"?><Game configVersion="1"><Identity Name="Maker.Drift"/>
            <StoreId>9NBLGGH4R315</StoreId>
            <ShellVisuals DefaultDisplayName="Drift &amp; Dust" Square150x150Logo="Logo150.png" StoreLogo="Store.png"/></Game>"#;
        assert_eq!(
            xbox_config(config),
            XboxConfig { name: Some("Drift & Dust".into()), store: Some("9NBLGGH4R315".into()), logo: Some("Logo150.png".into()) }
        );
        let worded = r#"<Game><ShellVisuals DefaultDisplayName="ms-resource:Name"/></Game>"#;
        let game = xbox_game("Drift", Path::new(r"E:\XboxGames\Drift\Content"), worded, &SaveSpots::read(&[], &[])).unwrap();
        assert_eq!((game.name.as_str(), game.folder.as_str(), game.playable), ("Drift", r"E:\XboxGames\Drift", false));
    }

    /// A PNG of `width` by `height` with nothing drawn: only its header is read.
    fn png_head(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        bytes.extend(width.to_be_bytes());
        bytes.extend(height.to_be_bytes());
        bytes.extend([8, 2, 0, 0, 0]);
        bytes
    }

    #[test]
    fn a_pictures_size_is_read_from_its_first_bytes() {
        assert_eq!(picture_size_of(&png_head(600, 900)), Some((600, 900)));
        // A JPEG with an APP0 block before its start of frame.
        let jpeg = [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x4A, 0x46, 0xFF, 0xC0, 0x00, 0x11, 0x08, 0x03, 0x84, 0x02, 0x58];
        assert_eq!(picture_size_of(&jpeg), Some((600, 900)));
        let mut lossy = b"RIFF\0\0\0\0WEBPVP8 \0\0\0\0".to_vec();
        lossy.extend([0, 0, 0, 0x9D, 0x01, 0x2A]);
        lossy.extend(1920u16.to_le_bytes());
        lossy.extend(620u16.to_le_bytes());
        assert_eq!(picture_size_of(&lossy), Some((1920, 620)));
        let mut lossless = b"RIFF\0\0\0\0WEBPVP8L\0\0\0\0\x2F".to_vec();
        lossless.extend((599u32 | (899 << 14)).to_le_bytes());
        assert_eq!(picture_size_of(&lossless), Some((600, 900)));
        let mut extended = b"RIFF\0\0\0\0WEBPVP8X\0\0\0\0\0\0\0\0".to_vec();
        extended.extend(&599u32.to_le_bytes()[..3]);
        extended.extend(&899u32.to_le_bytes()[..3]);
        assert_eq!(picture_size_of(&extended), Some((600, 900)));
        assert_eq!(picture_size_of(b"GIF89a"), None);
        assert_eq!(picture_size_of(&[0xFF, 0xD8, 0xFF]), None, "a cut-off JPEG has no size");
    }

    #[test]
    fn galaxys_tall_picture_is_the_cover_and_its_wide_one_the_hero() {
        let cache = scratch("galaxy webcache");
        let game = cache.join(r"48211\gog\1207");
        fs::create_dir_all(&game).unwrap();
        fs::write(game.join("a.png"), png_head(342, 482)).unwrap();
        fs::write(game.join("b.png"), png_head(1600, 900)).unwrap();
        fs::write(game.join("c.png"), png_head(512, 512)).unwrap();
        fs::write(game.join("d.png"), png_head(171, 241)).unwrap();
        fs::write(game.join("notes.txt"), "not a picture").unwrap();
        let (cover, hero) = gog_pictures(&cache, "1207");
        assert!(cover.unwrap().ends_with("a.png"), "the larger of two tall pictures");
        assert!(hero.unwrap().ends_with("b.png"));
        assert_eq!(gog_pictures(&cache, "999"), (None, None));
        fs::create_dir_all(cache.join(r"48211\2001")).unwrap();
        fs::write(cache.join(r"48211\2001\x.png"), png_head(300, 450)).unwrap();
        assert!(gog_pictures(&cache, "2001").0.is_some(), "a game's folder may sit right in the account's");
        let _ = fs::remove_dir_all(cache);
    }

    #[test]
    fn game_bar_captures_are_matched_by_the_games_name() {
        assert_eq!(captured_game("Lantern Bay 2025-03-02 18-22-10"), "Lantern Bay");
        assert_eq!(captured_game("Lantern Bay 3_2_2025 6_22_10 PM"), "Lantern Bay");
        assert_eq!(captured_game("Halo 3 2025-03-02 18-22-10"), "Halo 3", "a number in the name stays when a time follows");
        assert_eq!(captured_game("2048"), "2048");
        let folder = scratch("captures");
        fs::write(folder.join("ELDEN RING\u{2122} 2025-03-02 18-22-10.png"), b"").unwrap();
        fs::write(folder.join("Lantern Bay 3_2_2025 6_22_10 PM.mp4"), b"").unwrap();
        fs::write(folder.join("Desktop 2025-03-02 18-22-10.png"), b"").unwrap();
        fs::create_dir_all(folder.join("Quiet Harbor 2025-03-02 18-22-10.png")).unwrap();
        let captured = Captured::read(&folder);
        assert!(captured.holds("Elden Ring"));
        assert!(captured.holds("Lantern Bay"));
        assert!(!captured.holds("Quiet Harbor"), "folders aren't captures");
        assert!(!Captured::read(&folder.join("missing")).holds("Lantern Bay"));
        let _ = fs::remove_dir_all(folder);
    }

    #[test]
    fn an_ea_game_starts_by_its_content_ids() {
        let xml = r#"<?xml version="1.0"?><DiPManifest><contentIDs><contentID>1035052</contentID><contentID>1035052</contentID>
            <contentID>Origin.OFR.50.0002148</contentID></contentIDs><runtime><launcher><filePath>[HKEY_LOCAL_MACHINE\SOFTWARE\x]a.exe</filePath></launcher></runtime></DiPManifest>"#;
        assert_eq!(ea_content_ids(xml), ["1035052", "Origin.OFR.50.0002148"]);
        assert!(ea_content_ids("<DiPManifest/>").is_empty());
        let program = Installed { name: "Apex Legends".into(), folder: r"D:\EA Games\Apex\".into(), uninstall: String::new() };
        let spots = SaveSpots::read(&[], &[]);
        let game = ea_game(&program, xml, &spots).unwrap();
        assert_eq!((game.id.as_str(), game.folder.as_str(), game.launcher), ("ea:1035052", r"D:\EA Games\Apex", Launcher::Ea));
        assert_eq!(game.play, Some(Start::Link("origin2://game/launch?offerIds=1035052,Origin.OFR.50.0002148".into())));
        assert!(ea_game(&program, "<DiPManifest/>", &spots).is_none(), "no content id, no game");
    }

    #[test]
    fn a_ubisoft_game_is_named_from_its_uninstall_key() {
        let spots = SaveSpots::read(&[], &[]);
        let game = ubisoft_game("4311", r"C:\Ubisoft Games\Anno 1800\", Some("Anno 1800".into()), &spots).unwrap();
        assert_eq!((game.id.as_str(), game.name.as_str()), ("ubisoft:4311", "Anno 1800"));
        assert_eq!(game.play, Some(Start::Link("uplay://launch/4311/0".into())));
        assert_eq!(ubisoft_game("4311", r"C:\Ubisoft Games\Far Cry 6", None, &spots).unwrap().name, "Far Cry 6");
        assert!(ubisoft_game("43 11", r"C:\x", None, &spots).is_none(), "only plain number ids go in a link");
    }

    #[test]
    fn a_battle_net_game_starts_through_its_client_by_product_code() {
        let spots = SaveSpots::read(&[], &[]);
        let client = Path::new(r"C:\Program Files (x86)\Battle.net\Battle.net.exe");
        let program = |uid: &str| Installed {
            name: "Diablo IV".into(),
            folder: r"C:\Program Files (x86)\Diablo IV".into(),
            uninstall: format!(r#""C:\ProgramData\Battle.net\Agent\Blizzard Uninstaller.exe" --lang=enUS --uid={uid} --displayname="Diablo IV""#),
        };
        let game = battle_net_game(&program("fenris"), Some(client), &spots).unwrap();
        assert_eq!(game.id, "battlenet:fenris");
        assert_eq!(
            game.play,
            Some(Start::Program { program: client.to_string_lossy().into_owned(), args: r#"--exec="launch Fen""#.into(), folder: r"C:\Program Files (x86)\Battle.net".into() })
        );
        assert!(battle_net_game(&program("wow_enus"), Some(client), &spots).unwrap().play.is_some(), "an id with an ending still finds its code");
        let unknown = battle_net_game(&program("newgame"), Some(client), &spots).unwrap();
        assert!(!unknown.playable, "a code not known yet can't be started, but the game still shows");
        assert!(!battle_net_game(&program("fenris"), None, &spots).unwrap().playable, "nor without the client");
        let other = Installed { uninstall: r"C:\Games\x\unins000.exe".into(), ..program("fenris") };
        assert!(battle_net_game(&other, Some(client), &spots).is_none());
    }

    #[test]
    fn a_folder_two_launchers_claim_keeps_the_first() {
        let spots = SaveSpots::read(&[], &[]);
        let steam = ubisoft_game("1", r"C:\Games\Same", Some("From Steam".into()), &spots).unwrap();
        let ea = ubisoft_game("2", r"c:\games\same\", Some("From EA".into()), &spots).unwrap();
        let other = ubisoft_game("3", r"C:\Games\Other", None, &spots).unwrap();
        let kept: Vec<String> = first_of_each_folder(vec![steam, ea, other]).into_iter().map(|game| game.name).collect();
        assert_eq!(kept, ["From Steam", "Other"]);
    }

    #[test]
    fn a_backup_is_named_after_the_game_and_the_day() {
        assert_eq!(day_of(0), "1970-01-01");
        assert_eq!(day_of(1_765_411_200), "2025-12-11");
        assert_eq!(day_of(951_782_400), "2000-02-29");
        assert_eq!(file_safe("Hollow Knight: Silksong?."), "Hollow Knight Silksong");
    }

    #[test]
    fn a_folders_size_counts_every_file_below_it() {
        let folder = scratch("size");
        fs::create_dir_all(folder.join(r"a\b")).unwrap();
        fs::write(folder.join("one"), [0u8; 10]).unwrap();
        fs::write(folder.join(r"a\b\two"), [0u8; 32]).unwrap();
        assert_eq!(folder_size(&folder), 42);
        let _ = fs::remove_dir_all(folder);
    }

    #[test]
    #[ignore]
    fn prints_this_pcs_games() {
        println!("{:#?}", list());
    }
}
