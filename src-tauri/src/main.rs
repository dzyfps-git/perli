#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod clipboard;
mod compare;
mod copies;
mod crash;
mod default_app;
mod eject;
mod explorer;
mod filedialog;
mod drag;
mod folder;
mod fonts;
mod games;
mod git;
mod index;
mod journal;
mod jobs;
mod latex;
mod launch;
mod looks;
mod mail;
mod menus;
mod network;
mod office;
mod ops;
mod packs;
mod parts;
mod picked;
mod picture;
mod places;
mod previewers;
mod inside;
mod midi;
mod mini;
mod preview;
mod props;
mod recent;
mod registry;
mod remote;
mod rest;
mod search;
mod session;
mod share;
mod shell;
mod sizes;
mod snap;
mod sound;
mod tables;
mod tags;
mod tearoff;
mod templates;
mod sync;
mod thumbs;
mod unlock;
mod versions;
mod watch;
mod words;
mod zipped;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, PoisonError, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{
    async_runtime, ipc::Response, AppHandle, Emitter, Manager, State, WebviewWindow, WindowEvent,
};

use drag::{DropAction, Drags};
use jobs::{Jobs, Plan};
use ops::{Job, Reply};
use search::Searches;
use sizes::Scans;
use watch::{Watch, Watches};

/// How long the UI gets to answer a close request before the window goes anyway, so a frozen
/// UI can't keep it open. Windows closed together take most of a second to see that they were.
const CLOSE_LIMIT: Duration = Duration::from_secs(2);
/// How long cancelled jobs get to clean up their partial files before Perli closes anyway.
const CANCEL_LIMIT: Duration = Duration::from_secs(5);
const CANCEL_CHECK: Duration = Duration::from_millis(50);

/// The update found by the last check, waiting for the user to install it.
#[derive(Default)]
struct PendingUpdate(Mutex<Option<tauri_plugin_updater::Update>>);

/// Folders later starts handed over before the UI listened for them. `None` once it listens.
struct Inbox(Mutex<Option<Vec<launch::Ask>>>);

impl Default for Inbox {
    fn default() -> Self {
        Self(Mutex::new(Some(Vec::new())))
    }
}

/// What a newer release offers.
#[derive(Serialize)]
struct UpdateOffer {
    version: String,
    notes: Option<String>,
}

/// Close requests so far, and the newest one the UI held back.
#[derive(Default)]
struct Closing {
    asked: AtomicU64,
    held: AtomicU64,
}

impl Closing {
    fn ask(&self) -> u64 {
        self.asked.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// An answer names its request, so a late one can't speak for a newer request.
    fn hold(&self, request: u64) {
        self.held.fetch_max(request, Ordering::SeqCst);
    }

    fn holds(&self, request: u64) -> bool {
        self.held.load(Ordering::SeqCst) >= request
    }
}

/// A folder's rows, named by the request that made them.
struct Snapshot {
    request: u64,
    listing: folder::Listing,
    /// The folders it shows, which the watch follows while these rows are on screen.
    watch: Option<Watch>,
}

#[derive(Default)]
struct View {
    /// The newest open request. A slower, older read must not replace its result.
    latest: u64,
    /// The snapshot the UI shows, plus any newer one it has not accepted yet, oldest first.
    /// The UI can discard a result or fail a later open, so it picks when the shown one goes.
    snapshots: Vec<Snapshot>,
}

impl View {
    /// Returns what the shown rows watch, for the watch to stay on while this read runs.
    fn begin(&mut self, request: u64, shown: u64) -> Option<Watch> {
        self.latest = self.latest.max(request);
        self.snapshots.retain(|snapshot| snapshot.request == shown);
        self.snapshots.first().and_then(|snapshot| snapshot.watch.clone())
    }

    /// Says whether `listing` is the newest read, which moves the view on to it.
    fn finish(&mut self, request: u64, listing: folder::Listing, watch: Option<Watch>) -> bool {
        let newest = request == self.latest;
        if newest {
            self.snapshots.push(Snapshot { request, listing, watch });
        }
        newest
    }

    fn listing(&self, request: u64) -> Option<&folder::Listing> {
        self.snapshots
            .iter()
            .find(|snapshot| snapshot.request == request)
            .map(|snapshot| &snapshot.listing)
    }

    /// The UI only asks for rows of a snapshot it accepted, so older ones are finished with.
    fn replaced_by(&self, request: u64) -> bool {
        self.snapshots
            .first()
            .is_some_and(|snapshot| snapshot.request < request)
    }

    fn drop_older_than(&mut self, request: u64) {
        self.snapshots
            .retain(|snapshot| snapshot.request >= request);
    }
}

/// Every open folder view, by the id the UI gave it.
#[derive(Default)]
struct Views(RwLock<HashMap<u32, View>>);

impl Views {
    /// Reads what the selected rows stand for. Rust does this, so file paths never cross to the
    /// UI and back, and odd names survive.
    fn read<T>(
        &self,
        selection: &Selection,
        read: impl FnOnce(&folder::Listing, &[u32]) -> T,
    ) -> Result<T, String> {
        let views = self.0.read().unwrap_or_else(|error| error.into_inner());
        let listing = views
            .get(&selection.view)
            .and_then(|view| view.listing(selection.request))
            .ok_or("This folder is no longer open")?;
        if selection.ranges.is_empty() {
            return Ok(read(listing, &selection.rows));
        }
        let ranged = selection.ranges.iter().flat_map(|&[first, last]| first..=last);
        let rows: Vec<u32> = selection.rows.iter().copied().chain(ranged).collect();
        Ok(read(listing, &rows))
    }
}

/// Runs blocking work off the main thread.
async fn off_main<T: Send + 'static>(
    work: impl FnOnce() -> windows::core::Result<T> + Send + 'static,
) -> Result<T, String> {
    async_runtime::spawn_blocking(work)
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.message())
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    async_runtime::spawn_blocking(work).await.map_err(|error| error.to_string())?
}

/// Rows of one snapshot.
#[derive(Deserialize)]
struct Selection {
    view: u32,
    request: u64,
    rows: Vec<u32>,
    /// Runs of rows, first and last both in, for selections too big to send row by row.
    #[serde(default)]
    ranges: Vec<[u32; 2]>,
}

/// What the UI can ask of the file engine.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase", tag = "kind")]
enum Task {
    Copy { selection: Selection, folder: String },
    Move { selection: Selection, folder: String },
    Rename { selection: Selection, name: String },
    /// `names` line up with the selected rows.
    RenameAll { selection: Selection, names: Vec<String> },
    New { folder: String, directory: bool },
    /// A new folder named after the first selected row. With `move_in` the rows go into it.
    NewFolderFrom { selection: Selection, folder: String, move_in: bool },
    /// Files that wait on the shelf, by path, since their folder may not be on show.
    CopyPaths { paths: Vec<PathBuf>, folder: String },
    /// Every attachment of a mail file, or with `only` the one at that place, into `folder`.
    SaveAttachments { path: PathBuf, folder: String, only: Option<usize> },
    MovePaths { paths: Vec<PathBuf>, folder: String },
    Template { folder: String, extension: String },
    /// `date` is today as the user writes it, for a `{date}` in the template's names. `called` is
    /// what the user named it, for a `{name}`.
    OwnTemplate {
        folder: String,
        name: String,
        date: Option<String>,
        #[serde(default)]
        called: Option<String>,
    },
    RenameTemplate { name: String, to: String },
    RemoveTemplate { name: String },
    /// A new file from the text or picture on the clipboard, never its files.
    FromClipboard { folder: String },
    SaveTemplate { selection: Selection },
    Zip {
        selection: Selection,
        #[serde(default)]
        level: ops::ZipLevel,
        #[serde(default)]
        password: Option<String>,
        #[serde(default)]
        format: ops::ArchiveFormat,
        #[serde(default)]
        aes: bool,
    },
    /// `only` names the entries to take out, rather than all of them.
    Unzip {
        selection: Selection,
        own_folder: bool,
        #[serde(default)]
        smart: bool,
        #[serde(default)]
        only: Vec<String>,
        #[serde(default)]
        password: Option<String>,
    },
    /// Takes all of the ZIP that `path` is in out beside it, as Extract does.
    ExtractZip { path: String },
    Paste { folder: String },
    /// Shortcuts to the files on the clipboard, which stay where they are, cut or not.
    PasteShortcut { folder: String },
    /// The last files dropped on the window landed on `folder`.
    Drop { folder: String, action: Option<DropAction>, id: u64 },
    /// A tag put on or taken off the rows, a folder, or files by path. Undo takes it back.
    Tag { target: ShellTarget, tag: u32, on: bool },
    DeleteTag { id: u32 },
    Recycle { selection: Selection },
    /// Files by path to the Recycle Bin, as Twins cleans them.
    RecyclePaths { paths: Vec<PathBuf> },
    Delete { selection: Selection },
    Restore { selection: Selection },
    /// Puts deleted items back somewhere other than where they came from.
    RestoreTo { selection: Selection, folder: String },
    Purge { selection: Selection },
    Empty,
    /// A quick edit's text saved over `path`. `seen` is how the file stood when it was read.
    Save { path: PathBuf, text: String, seen: Option<String> },
    /// A filled-in PDF, staged under `staged`, saved over `path`.
    SavePdf { path: PathBuf, staged: u64, seen: Option<String> },
    /// Pictures by path, from a preview, or the selected rows.
    Picture {
        #[serde(default)]
        paths: Vec<PathBuf>,
        selection: Option<Selection>,
        edit: picture::Edit,
        /// What copies keep of the facts a photo carries.
        #[serde(default)]
        keep: picture::Keep,
    },
    Wallpaper { path: PathBuf },
    /// `scheduled` runs only if it is due.
    Sync {
        id: String,
        #[serde(default)]
        scheduled: bool,
    },
}

impl Task {
    /// The job to run, if there is anything to do.
    fn plan(self, views: &Views, drags: &Drags) -> Result<Option<Plan>, String> {
        // Nothing lands in a ZIP opened as a folder. Copies, moves and new items land in the
        // cloud too, with `landing`; the rest only on this PC.
        let landing = |folder: String| -> Result<PathBuf, String> {
            let folder: PathBuf = folder::resolve(&folder).map_err(|error| error.message())?.into();
            if zipped::split(&folder).is_some() {
                return Err(zipped::READ_ONLY.into());
            }
            Ok(folder)
        };
        let target = |folder: String| -> Result<PathBuf, String> {
            let folder = landing(folder)?;
            refuse_zipped(std::slice::from_ref(&folder))?;
            Ok(folder)
        };
        // Rows a job changes, which can't be in a ZIP or, but for `movable` ones, in the cloud.
        // A copy reads them with `sources`.
        let paths = |selection: &Selection| -> Result<Vec<PathBuf>, String> {
            let paths = views.read(selection, folder::Listing::paths)?;
            refuse_zipped(&paths)?;
            Ok(paths)
        };
        let movable = |selection: &Selection| -> Result<Vec<PathBuf>, String> {
            let paths = views.read(selection, folder::Listing::paths)?;
            refuse_in_zip(&paths)?;
            Ok(paths)
        };
        let sources = |selection: &Selection| views.read(selection, folder::Listing::paths);
        let items = |selection: &Selection| views.read(selection, folder::Listing::bin_items);
        let job = match self {
            Self::Copy { selection, folder } => copy_job(sources(&selection)?, landing(folder)?),
            Self::Move { selection, folder } => Job::Move {
                sources: movable(&selection)?,
                folder: landing(folder)?,
            },
            Self::Rename { selection, name } => {
                let path = movable(&selection)?.pop().ok_or("Nothing to rename")?;
                ops::check_rename(&path, &name)?;
                Job::Rename { path, name }
            }
            Self::RenameAll { selection, names } => {
                let renames: Vec<_> = paths(&selection)?.into_iter().zip(names).collect();
                if let Some(problem) = ops::check_renames(&renames).into_iter().flatten().next() {
                    return Err(problem.to_string());
                }
                Job::RenameAll { renames }
            }
            Self::New { folder, directory } => Job::New {
                folder: landing(folder)?,
                directory,
            },
            Self::NewFolderFrom { selection, folder, move_in } => {
                let sources = paths(&selection)?;
                let first = sources.first().ok_or("Nothing is selected")?;
                // A folder's dots are part of its name. A file's last one starts its type.
                let name = if first.is_dir() { first.file_name() } else { first.file_stem() };
                Job::Gather {
                    name: name.map(|name| name.to_string_lossy().into_owned()),
                    sources: if move_in { sources } else { Vec::new() },
                    folder: target(folder)?,
                }
            }
            Self::CopyPaths { paths, folder } => copy_job(paths, landing(folder)?),
            // A mail in a ZIP is read from the copy its preview took out.
            Self::SaveAttachments { path, folder, only } => Job::Attachments { mail: zipped::real(&path)?, folder: target(folder)?, only },
            Self::MovePaths { paths, folder } => {
                refuse_in_zip(&paths)?;
                Job::Move { sources: paths, folder: landing(folder)? }
            }
            Self::Template { folder, extension } => Job::Template {
                folder: target(folder)?,
                template: templates::template(&extension)?,
                named: false,
            },
            Self::OwnTemplate { folder, name, date, called } => Job::Template {
                folder: target(folder)?,
                template: templates::own_template(&name, date.as_deref(), called.as_deref())?,
                named: called.is_some(),
            },
            Self::RenameTemplate { name, to } => {
                let path = templates::own_item(&name)?;
                ops::check_rename(&path, &to)?;
                Job::Rename { path, name: to }
            }
            Self::RemoveTemplate { name } => Job::Recycle { paths: vec![templates::own_item(&name)?] },
            Self::FromClipboard { folder } => {
                let content = clipboard::content().map_err(|error| error.message())?;
                let template = content.ok_or("The clipboard holds no text or picture")?;
                Job::Template { folder: target(folder)?, template, named: false }
            }
            Self::SaveTemplate { selection } => copy_job(sources(&selection)?, templates::own_folder()?),
            Self::Zip { selection, level, password, format, aes } => Job::Zip {
                sources: paths(&selection)?,
                level,
                password,
                format,
                aes,
            },
            Self::Unzip { selection, own_folder, smart, only, password } => {
                let archives = paths(&selection)?;
                // One unlocked while it was open as a folder needs no asking again.
                let password = password.or_else(|| archives.first().and_then(|archive| zipped::password(archive)));
                Job::Unzip { archives, own_folder, smart, only, password, into: None }
            }
            Self::ExtractZip { path } => {
                let zip = zipped::opened(Path::new(&path)).ok_or("This isn't an archive")?;
                if let Some(reason) = zip.failed {
                    return Err(reason);
                }
                let password = zipped::password(&zip.archive);
                // One inside another comes out beside the outermost, not in the cache.
                let into = (zip.levels.len() > 1).then(|| ops::sys::parent(&zip.levels[0]));
                Job::Unzip { archives: vec![zip.archive], own_folder: false, smart: true, only: Vec::new(), password, into }
            }
            Self::Paste { folder } => return paste(landing(folder)?),
            Self::PasteShortcut { folder } => {
                let files = clipboard::read().map_err(|error| error.message())?;
                let files = files.ok_or("The clipboard holds no files")?;
                Job::Shortcut { sources: files.paths, folder: target(folder)? }
            }
            Self::Drop { folder, action, id } => {
                return Ok(drags.job(id, Path::new(&landing(folder)?), action).map(Plan::from));
            }
            Self::Tag { target, tag, on } => {
                let paths = match target {
                    ShellTarget::Rows { selection } => sources(&selection)?,
                    ShellTarget::Folder { path } => vec![PathBuf::from(path)],
                    ShellTarget::Paths { paths } => paths,
                };
                if paths.iter().any(|path| remote::is_remote(path)) {
                    return Err(remote::ON_THIS_PC.into());
                }
                Job::Tag { paths, tag, on }
            }
            Self::DeleteTag { id } => Job::DeleteTag { id },
            Self::Recycle { selection } => Job::Recycle {
                paths: movable(&selection)?,
            },
            Self::RecyclePaths { paths } => Job::Recycle { paths },
            Self::Delete { selection } => Job::Delete {
                paths: movable(&selection)?,
            },
            Self::Restore { selection } => Job::Restore {
                items: items(&selection)?,
            },
            Self::RestoreTo { selection, folder } => {
                let folder = target(folder)?;
                let mut items = items(&selection)?;
                for item in &mut items {
                    item.original = folder.join(item.original.file_name().unwrap_or_default());
                }
                Job::Restore { items }
            }
            Self::Purge { selection } => Job::Purge {
                items: items(&selection)?,
            },
            Self::Empty => Job::Empty,
            Self::Save { path, text, seen } => {
                refuse_zipped(std::slice::from_ref(&path))?;
                let bytes = preview::encoded(&path, &text)?;
                Job::Save { path, bytes, read: seen.as_deref().and_then(preview::parse_seen) }
            }
            Self::SavePdf { path, staged, seen } => {
                refuse_zipped(std::slice::from_ref(&path))?;
                Job::Save { path, bytes: preview::take_staged_pdf(staged)?, read: seen.as_deref().and_then(preview::parse_seen) }
            }
            Self::Picture { mut paths, selection, edit, keep } => {
                if let Some(selection) = &selection {
                    paths.extend(views.read(selection, folder::Listing::paths)?);
                }
                refuse_zipped(&paths)?;
                if let Some(problem) = paths.iter().find_map(|path| picture::refusal(path, edit)) {
                    return Err(problem);
                }
                Job::Picture { paths, edit, keep }
            }
            Self::Wallpaper { path } => {
                refuse_zipped(std::slice::from_ref(&path))?;
                Job::Wallpaper { picture: path }
            }
            Self::Sync { id, scheduled } => match sync::take_run(&id, scheduled)? {
                Some(pair) => Job::Sync { pair },
                None => return Ok(None),
            },
        };
        Ok(Some(job.into()))
    }
}

/// Refuses rows in a ZIP or in the cloud, for jobs that change files in place.
fn refuse_zipped(paths: &[PathBuf]) -> Result<(), String> {
    refuse_in_zip(paths)?;
    match paths.iter().any(|path| remote::is_remote(path)) {
        true => Err(remote::ON_THIS_PC.into()),
        false => Ok(()),
    }
}

fn refuse_in_zip(paths: &[PathBuf]) -> Result<(), String> {
    match paths.iter().any(|path| zipped::is_inside(path)) {
        true => Err(zipped::READ_ONLY.into()),
        false => Ok(()),
    }
}

/// A copy of `sources` into `folder`. Rows of one ZIP opened as a folder come out of it the
/// way Extract takes them, with its progress, questions and undo.
fn copy_job(sources: Vec<PathBuf>, folder: PathBuf) -> Job {
    // Into the cloud, rows of a ZIP go up from the copy opening them takes out.
    if remote::is_remote(&folder) {
        return Job::Copy { sources, folder };
    }
    let mut plain = Vec::new();
    let mut archives: Vec<(PathBuf, Vec<String>)> = Vec::new();
    for path in sources {
        match zipped::split(&path).filter(|(_, inner)| !inner.is_empty()) {
            Some((archive, inner)) => match archives.iter_mut().find(|(known, _)| *known == archive) {
                Some((_, only)) => only.push(inner),
                None => archives.push((archive, vec![inner])),
            },
            None => plain.push(path),
        }
    }
    // Each archive is an extract of its own rows, with its own password, so all of it shows progress.
    let mut jobs: Vec<Job> = archives
        .into_iter()
        .map(|(archive, only)| Job::Unzip {
            password: zipped::password(&archive),
            archives: vec![archive],
            own_folder: false,
            smart: false,
            only,
            into: Some(folder.clone()),
        })
        .collect();
    if !plain.is_empty() || jobs.is_empty() {
        jobs.push(Job::Copy { sources: plain, folder });
    }
    if jobs.len() == 1 {
        jobs.remove(0)
    } else {
        Job::Several { jobs }
    }
}

/// Pastes the files on the clipboard. A cut moves them, a copy copies them. An image or text
/// becomes a new file, which opens for naming like any other.
fn paste(folder: PathBuf) -> Result<Option<Plan>, String> {
    let sequence = clipboard::sequence();
    let Some(files) = clipboard::read().map_err(|error| error.message())? else {
        if remote::is_remote(&folder) {
            return Err(remote::ON_THIS_PC.into());
        }
        let content = clipboard::content().map_err(|error| error.message())?;
        return Ok(content.map(|template| Job::Template { folder, template, named: false }.into()));
    };
    let sources = files.paths;
    let job = if files.cut {
        Job::Move { sources, folder }
    } else {
        Job::Copy { sources, folder }
    };
    Ok(Some(Plan {
        cut: files.cut.then_some(sequence),
        ..job.into()
    }))
}

/// The start folder, read while WebView2 loads so that opening it costs no extra wait.
struct Preload(Mutex<Option<(String, JoinHandle<ReadResult>)>>);

type ReadResult = windows::core::Result<folder::Listing>;

/// How many pictures a folder tile stacks.
const FOLDER_STACK: usize = 3;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Opened {
    /// Names this folder's rows in later `rows` calls.
    request: u64,
    path: String,
    #[serde(flatten)]
    shape: folder::Shape,
    load_ms: f64,
    /// The archive this folder is in, when it is one opened as a folder: the innermost as shown.
    archive: Option<String>,
    /// The shown path of each archive on the way, the outermost first.
    archives: Vec<String>,
    /// Something in that ZIP needs a password Perli doesn't have yet.
    locked: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Arranged {
    #[serde(flatten)]
    shape: folder::Shape,
    /// The rows the UI had selected, at their new positions.
    selected: Vec<u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Reloaded {
    #[serde(flatten)]
    shape: folder::Shape,
    /// The rows to select in the new read.
    selected: Vec<u32>,
}

#[derive(Serialize)]
struct Measured {
    items: u64,
    bytes: u64,
}

#[derive(Serialize)]
struct Clipped {
    /// The names on the clipboard, which the UI fades while they wait to move.
    names: Vec<String>,
    /// The full paths, which a search's rows need since they come from many folders.
    paths: Vec<String>,
    sequence: u32,
}

/// More rows of a view's search are ready.
#[derive(Clone, Serialize)]
struct SearchGrew {
    view: u32,
    walk: search::Walk,
}

/// What the app starts with. A folder from the command line replaces the saved session.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Start {
    folder: Option<String>,
    /// Names to select in `folder`.
    select: Vec<String>,
    session: Option<String>,
    home: Option<String>,
    /// One more window, which opens where Windows puts it and doesn't keep its place.
    new_window: bool,
    /// A tab moved here from another window, with where the window goes, as the UI wrote it.
    moved: Option<String>,
    /// The file this window keeps its tabs in. None for a start on one folder, a detour whose
    /// tabs must not replace the saved ones, until it rests (see `rest`).
    #[serde(skip)]
    own: Arc<Mutex<Option<PathBuf>>>,
    /// The window keeps its tabs for the next start.
    keep: bool,
}

/// Windows quotes a drive as `"C:\"`, and the backslash then escapes the closing quote.
fn folder_argument(text: String) -> String {
    let text = text.strip_suffix('"').unwrap_or(&text);
    if text.ends_with(':') {
        format!(r"{text}\")
    } else {
        text.to_string()
    }
}

impl Start {
    fn read(ask: launch::Ask) -> Self {
        // The file is the old window's word to this one only, so it goes once read.
        let moved = ask.moved.as_deref().and_then(|file| {
            let text = std::fs::read_to_string(file).ok();
            let _ = std::fs::remove_file(file);
            text
        });
        // One more window keeps a file of its own: the one it comes back from, or a new one.
        let own = if ask.new_window {
            ask.window.as_ref().map(PathBuf::from).or_else(session::window_file)
        } else if ask.folder.is_none() {
            session::first_file()
        } else {
            None
        };
        let session = if ask.new_window {
            ask.window.as_ref().and_then(|file| std::fs::read_to_string(file).ok())
        } else {
            own.as_ref().and_then(|_| session::read())
        };
        if let Some(file) = own.as_ref().filter(|_| ask.new_window) {
            session::hold(file);
        }
        let home = std::env::var("USERPROFILE").ok();
        Self {
            folder: ask.folder,
            select: ask.select,
            session,
            home,
            new_window: ask.new_window,
            moved,
            keep: own.is_some(),
            own: Arc::new(Mutex::new(own)),
        }
    }

    /// The folder most likely to be opened first, and its order.
    fn first_folder(&self) -> Option<(String, folder::Order)> {
        let plain = |path: &String| (path.clone(), folder::Order::default());
        self.folder
            .as_ref()
            .map(plain)
            .or_else(|| self.moved.as_deref().and_then(moved_folder).map(|path| plain(&path)))
            .or_else(|| self.session.as_deref().and_then(session::start))
            .or_else(|| self.home.as_ref().map(plain))
    }
}

/// The folder on show in a moved tab: its pane in use.
fn moved_folder(text: &str) -> Option<String> {
    let moved: serde_json::Value = serde_json::from_str(text).ok()?;
    let tab = &moved["tab"];
    let active = tab["active"].as_u64().unwrap_or(0) as usize;
    tab["panes"].get(active)?["path"].as_str().map(str::to_string)
}

#[tauri::command]
fn start_state(start: State<'_, Start>) -> Start {
    start.inner().clone()
}

/// Called once the UI listens for "open-asked": hands over what came before, and from then on
/// each ask goes out as an event.
#[tauri::command]
fn asks_waiting(inbox: State<'_, Inbox>) -> Vec<launch::Ask> {
    inbox.0.lock().unwrap().take().unwrap_or_default()
}

#[tauri::command]
async fn save_session(text: String, start: State<'_, Start>) -> Result<(), String> {
    let Some(file) = start.own.lock().unwrap().clone() else { return Ok(()) };
    blocking(move || session::write(&file, &text).map_err(|error| error.to_string())).await
}

/// This window closes while others stay open, so it won't come back at the next start. It can
/// be reopened, unless its tabs went to another window.
#[tauri::command]
async fn forget_session(reopenable: bool, start: State<'_, Start>) -> Result<(), String> {
    let Some(file) = start.own.lock().unwrap().clone() else { return Ok(()) };
    blocking(move || session::forget(&file, reopenable).map_err(|error| error.to_string())).await
}

/// The windows open when Perli last stopped come back, once the first window shows its own tabs.
/// With `woken`, it is a window that rested, and brings back the ones closed along with it.
#[tauri::command]
async fn restore_windows(woken: bool, start: State<'_, Start>) -> Result<(), String> {
    if !woken && (start.new_window || !start.keep) {
        return Ok(());
    }
    blocking(|| {
        for file in session::left_windows() {
            window_command()?.arg("--window").arg(&file).spawn().map_err(|error| error.to_string())?;
        }
        Ok(())
    })
    .await
}

/// The window closed last opens again. False when none is left to reopen.
#[tauri::command]
async fn reopen_window() -> Result<bool, String> {
    blocking(|| {
        let Some(file) = session::reopen() else { return Ok(false) };
        window_command()?.arg("--window").arg(&file).spawn().map_err(|error| error.to_string())?;
        Ok(true)
    })
    .await
}

#[tauri::command]
async fn list_places() -> Result<places::Places, String> {
    async_runtime::spawn_blocking(places::read)
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.message())
}

// Tauri hands each argument and state over by name, so one struct would change what the UI sends.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
async fn open_folder(
    view: u32,
    request: u64,
    shown: u64,
    path: String,
    order: folder::Order,
    views: State<'_, Views>,
    preload: State<'_, Preload>,
    watches: State<'_, Watches>,
    searches: State<'_, Searches>,
    app: AppHandle,
) -> Result<Opened, String> {
    let started = Instant::now();
    let shown_watch = views
        .0
        .write()
        .unwrap_or_else(|error| error.into_inner())
        .entry(view)
        .or_default()
        .begin(request, shown);
    watches.follow(view, shown_watch);

    let waiting = preload
        .0
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .take_if(|(preloaded, _)| *preloaded == path);
    let resolved = folder::resolve(&path).map_err(|error| error.message())?;
    let full = resolved.clone();
    let (listing, watch) = async_runtime::spawn_blocking(move || {
        network::must_answer(&full)?;
        let watch = watch_of(&path, &order.expanded);
        let read = || folder::Listing::read(&path, order.clone());
        let first = match waiting {
            Some((_, reader)) => match reader.join().unwrap_or_else(|_| read()) {
                // Rows of folders opened in place come only with a read.
                Ok(listing) if listing.expanded() != order.expanded => read(),
                first => first.map(|listing| listing.arranged(order.clone())),
            },
            None => read(),
        };
        first
            .or_else(|failure| {
                if network::reconnect(&full, &failure, jobs::owner(&app)) {
                    read()
                } else {
                    Err(failure)
                }
            })
            .map(|listing| (listing, watch))
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.message())?;

    let opened = Opened {
        request,
        path: resolved,
        shape: listing.shape(),
        load_ms: started.elapsed().as_secs_f64() * 1000.0,
        archive: listing.zipped().and_then(|zip| zip.levels.last()).map(|level| level.to_string_lossy().into_owned()),
        archives: listing.zipped().map_or_else(Vec::new, |zip| zip.levels.iter().map(|level| level.to_string_lossy().into_owned()).collect()),
        locked: listing.zipped().is_some_and(|zip| zip.locked && zipped::password(&zip.archive).is_none()),
    };
    let mut views = views.0.write().unwrap_or_else(|error| error.into_inner());
    if let Some(current) = views.get_mut(&view) {
        if current.finish(request, listing, watch.clone()) {
            searches.stop(view);
            watches.set(view, watch);
        }
    }
    Ok(opened)
}

/// What a view watches once `path` and the folders opened in it have read fine. Make it before
/// the read, off the async threads as it lists them, and hand it over only after, because a failed open leaves the old folder or search
/// on screen, and that one must go on as it was. Each read's rows keep theirs, so a read the UI
/// drops can't keep the watch either: the next read starts by going back to the rows shown.
fn watch_of(path: &str, expanded: &[String]) -> Option<Watch> {
    let resolved = PathBuf::from(folder::resolve(path).ok().filter(|_| path != folder::BIN_PATH)?);
    // A cloud folder is watched through the count of Perli's own jobs there, and read again on F5.
    if remote::is_remote(&resolved) {
        return Some(Watch::new(std::iter::once(resolved).chain(expanded.iter().map(PathBuf::from))));
    }
    // A ZIP changes as one file, in the folder it sits in.
    let watched = zipped::outer(&resolved).map_or(resolved, |archive| ops::sys::parent(&archive));
    // A commit, a stage or a switch of branch changes git's marks with no row changing.
    let git = git::watched(&watched);
    Some(Watch::new(std::iter::once(watched).chain(expanded.iter().map(PathBuf::from)).chain(git)))
}

/// Puts the shown folder in a new order as a new snapshot, the same way an open would.
#[tauri::command]
async fn arrange_view(
    view: u32,
    request: u64,
    shown: u64,
    order: folder::Order,
    selected: Vec<u32>,
    views: State<'_, Views>,
    searches: State<'_, Searches>,
) -> Result<Arranged, String> {
    searches.arranged(view, &order);
    let before = {
        let mut views = views.0.write().unwrap_or_else(|error| error.into_inner());
        let current = views.entry(view).or_default();
        let watch = current.begin(request, shown);
        current.listing(shown).cloned().map(|listing| (listing, watch))
    }
    .ok_or("This folder is no longer open")?;
    let (before, watch) = before;

    let (listing, arranged) = async_runtime::spawn_blocking(move || {
        let listing = before.clone().arranged(order);
        let arranged = Arranged {
            shape: listing.shape(),
            selected: listing.carried_rows(&before, &selected),
        };
        (listing, arranged)
    })
    .await
    .map_err(|error| error.to_string())?;

    let mut views = views.0.write().unwrap_or_else(|error| error.into_inner());
    if let Some(current) = views.get_mut(&view) {
        current.finish(request, listing, watch);
    }
    Ok(arranged)
}

fn find(app: &AppHandle, view: u32, asked: search::Asked, path: &str, order: folder::Order) -> ReadResult {
    let events = app.clone();
    app.state::<Searches>().rows(view, asked, path, order, move |walk| {
        let _ = events.emit("search-grew", SearchGrew { view, walk });
    })
}

/// Reads the shown folder again as a new snapshot, the same way an open would. Rows named in
/// `select` become the selection, and without any the `selected` rows follow their files. With
/// `search`, the rows are the results of a search of the folder, which live refresh leaves alone.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
async fn reload_view(
    view: u32,
    request: u64,
    shown: u64,
    path: String,
    order: folder::Order,
    selected: Vec<u32>,
    select: Vec<String>,
    search: Option<search::Asked>,
    views: State<'_, Views>,
    watches: State<'_, Watches>,
    searches: State<'_, Searches>,
    app: AppHandle,
) -> Result<Reloaded, String> {
    if search.is_none() {
        searches.stop(view);
    }
    let keys = {
        let mut views = views.0.write().unwrap_or_else(|error| error.into_inner());
        let current = views.entry(view).or_default();
        watches.follow(view, current.begin(request, shown));
        match current.listing(shown) {
            Some(listing) if select.is_empty() => listing.keys(&selected),
            _ => select.iter().map(|name| name.encode_utf16().collect()).collect(),
        }
    };

    let (listing, reloaded, watch) = async_runtime::spawn_blocking(move || {
        let watch = if search.is_some() { None } else { watch_of(&path, &order.expanded) };
        let listing = match search {
            Some(asked) => find(&app, view, asked, &path, order),
            None => folder::Listing::read(&path, order),
        };
        listing.map(|listing| {
            let reloaded = Reloaded {
                shape: listing.shape(),
                selected: listing.rows_keyed(&keys),
            };
            (listing, reloaded, watch)
        })
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.message())?;

    let mut views = views.0.write().unwrap_or_else(|error| error.into_inner());
    if let Some(current) = views.get_mut(&view) {
        if current.finish(request, listing, watch.clone()) {
            watches.set(view, watch);
        }
    }
    Ok(reloaded)
}

#[tauri::command]
async fn start_job(
    task: Task,
    origin: Option<u32>,
    app: AppHandle,
    views: State<'_, Views>,
    drags: State<'_, Arc<Drags>>,
) -> Result<Option<u64>, String> {
    match task.plan(&views, &drags)? {
        Some(plan) => jobs::start(&app, Plan { origin, ..plan }).map(Some),
        None => Ok(None),
    }
}

#[tauri::command]
async fn undo_job(origin: Option<u32>, step: Option<u64>, back: Option<bool>, app: AppHandle) -> Result<Option<u64>, String> {
    jobs::undo(&app, origin, step, back.unwrap_or(false))
}

#[tauri::command]
async fn redo_job(origin: Option<u32>, app: AppHandle) -> Result<(), String> {
    jobs::redo(&app, origin)
}

/// What can still be undone, newest first, for the activity log.
#[tauri::command]
async fn activity(app: AppHandle) -> Result<Vec<jobs::Activity>, String> {
    async_runtime::spawn_blocking(move || app.state::<Jobs>().activity())
        .await
        .map_err(|error| error.to_string())
}

/// Waits for the saved undo log, which can be slow to read, so it stays off the main thread.
#[tauri::command]
async fn undo_state(app: AppHandle) -> Result<jobs::Undoable, String> {
    async_runtime::spawn_blocking(move || app.state::<Jobs>().undoable())
        .await
        .map_err(|error| error.to_string())
}

/// With jobs running, this keeps the window open so the user can choose. True if it did.
#[tauri::command]
fn hold_close(request: u64, closing: State<'_, Closing>, jobs: State<'_, Jobs>) -> bool {
    let running = jobs.running();
    if running {
        closing.hold(request);
    }
    running
}

/// Whether a job still runs, so this window must stay.
#[tauri::command]
fn jobs_running(jobs: State<'_, Jobs>) -> bool {
    jobs.running()
}

#[tauri::command]
async fn cancel_jobs_and_close(window: WebviewWindow) -> Result<(), String> {
    let app = window.app_handle().clone();
    async_runtime::spawn_blocking(move || {
        let jobs = app.state::<Jobs>();
        jobs.cancel_all();
        let end = Instant::now() + CANCEL_LIMIT;
        while jobs.running() && Instant::now() < end {
            thread::sleep(CANCEL_CHECK);
        }
    })
    .await
    .map_err(|error| error.to_string())?;
    window.destroy().map_err(|error| error.to_string())
}

#[tauri::command]
fn pause_job(id: u64, jobs: State<'_, Jobs>) {
    jobs.pause(id);
}

#[tauri::command]
fn resume_job(id: u64, jobs: State<'_, Jobs>) {
    jobs.resume(id);
}

#[tauri::command]
fn set_job_options(verify: bool, one_per_drive: bool, jobs: State<'_, Jobs>) {
    jobs.set_options(verify, one_per_drive);
}

/// The whole-PC index as the user set it, which every window hands over.
#[tauri::command]
fn set_index_options(options: index::Options) {
    index::set_options(options);
}

#[tauri::command]
async fn index_status() -> Result<index::Status, String> {
    blocking(|| Ok(index::status())).await
}

#[tauri::command]
async fn rebuild_index() -> Result<(), String> {
    blocking(index::rebuild).await
}

#[tauri::command]
fn start_job_now(id: u64, jobs: State<'_, Jobs>) {
    jobs.start_now(id);
}

/// What the start found of jobs a crash cut short, told once.
#[tauri::command]
async fn take_sweep_report() -> Result<parts::Swept, String> {
    blocking(|| Ok(parts::take_report())).await
}

#[tauri::command]
fn cancel_job(id: u64, jobs: State<'_, Jobs>) {
    jobs.cancel(id);
}

#[tauri::command]
fn answer_job(id: u64, reply: Reply, jobs: State<'_, Jobs>) {
    jobs.answer(id, reply);
}

/// Counts everything under the selected rows, for the delete confirmation.
#[tauri::command]
async fn measure_selection(
    selection: Selection,
    views: State<'_, Views>,
) -> Result<Measured, String> {
    measure(views.read(&selection, folder::Listing::paths)?).await
}

async fn measure(paths: Vec<PathBuf>) -> Result<Measured, String> {
    let worker = thread::Builder::new()
        .stack_size(jobs::STACK_BYTES)
        .spawn(move || ops::measure(&paths))
        .map_err(|error| error.to_string())?;
    let (items, bytes) = async_runtime::spawn_blocking(move || worker.join())
        .await
        .map_err(|error| error.to_string())?
        .map_err(|_| "Could not measure these items")?;
    Ok(Measured { items, bytes })
}

/// The sizes of the selected rows added up, as the list shows them, for the status line.
#[tauri::command]
fn selection_size(selection: Selection, views: State<'_, Views>) -> Result<(usize, u64), String> {
    views.read(&selection, folder::Listing::rows_size)
}

/// The accent color the user picked in Windows, as `#rrggbb`.
#[tauri::command]
fn windows_accent() -> Option<String> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    let bytes = registry::read_value(HKEY_CURRENT_USER, r"Software\Microsoft\Windows\DWM", Some("AccentColor"), RRF_RT_REG_DWORD)?;
    // Stored as alpha, blue, green, red from the top byte down, so red comes first in memory.
    let [red, green, blue, ..] = bytes[..] else {
        return None;
    };
    Some(format!("#{red:02x}{green:02x}{blue:02x}"))
}

/// Why each selected row can't take the name lined up with it, if it can't.
#[tauri::command]
async fn check_renames(
    selection: Selection,
    names: Vec<String>,
    views: State<'_, Views>,
) -> Result<Vec<Option<&'static str>>, String> {
    let renames: Vec<_> = views.read(&selection, folder::Listing::paths)?.into_iter().zip(names).collect();
    async_runtime::spawn_blocking(move || ops::check_renames(&renames))
        .await
        .map_err(|error| error.to_string())
}

/// What the name tokens of a batch rename read from each selected row. `deep` reads the files'
/// own properties too: date taken, artist and title.
#[tauri::command]
async fn rename_facts(selection: Selection, deep: bool, views: State<'_, Views>) -> Result<Vec<preview::NameFacts>, String> {
    let paths = views.read(&selection, folder::Listing::paths)?;
    blocking(move || Ok(paths.iter().map(|path| preview::name_facts(path, deep)).collect())).await
}

/// The selected rows' names, and whether each is a folder.
#[tauri::command]
fn row_facts(selection: Selection, views: State<'_, Views>) -> Result<Vec<(String, bool)>, String> {
    views.read(&selection, folder::Listing::facts)
}

#[tauri::command]
async fn bin_summary() -> Result<Measured, String> {
    let items = async_runtime::spawn_blocking(ops::read_bin)
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.message())?;
    Ok(Measured {
        items: items.len() as u64,
        bytes: items.iter().map(|item| item.size).sum(),
    })
}

#[tauri::command]
async fn set_clipboard(
    selection: Selection,
    cut: bool,
    views: State<'_, Views>,
    app: AppHandle,
) -> Result<Clipped, String> {
    let (paths, names) = views.read(&selection, |listing, rows| {
        (listing.paths(rows), listing.names(rows))
    })?;
    if cut {
        refuse_zipped(&paths)?;
    }
    let paths = on_disk(paths).await?;
    clipboard::write(&paths, cut, jobs::owner(&app)).map_err(|error| error.message())?;
    Ok(Clipped {
        names,
        paths: paths.iter().map(|path| path.to_string_lossy().into_owned()).collect(),
        sequence: clipboard::sequence(),
    })
}

/// Takes a cut back, unless something else was copied since.
#[tauri::command]
fn cancel_cut(sequence: u32) -> Result<(), String> {
    clipboard::clear_if_unchanged(sequence).map_err(|error| error.message())
}

#[tauri::command]
fn clipboard_sequence() -> u32 {
    clipboard::sequence()
}

#[tauri::command]
fn clipboard_can_paste() -> bool {
    clipboard::can_paste()
}

/// How full the Recycle Bin is, for the ring on its place. `limit` is missing where Windows
/// keeps none.
#[derive(Serialize)]
struct BinUsage {
    size: u64,
    limit: Option<u64>,
}

#[tauri::command]
async fn bin_usage() -> Result<BinUsage, String> {
    off_main(|| {
        let size = ops::read_bin()?.iter().map(|item| item.size).sum();
        Ok(BinUsage { size, limit: ops::bin_limit() })
    })
    .await
}

/// Files, rather than text or a picture, which only a shortcut can point at.
#[tauri::command]
fn clipboard_has_files() -> bool {
    clipboard::has_files()
}

/// The clipboard holds text or a picture, which can become a new file.
#[tauri::command]
fn clipboard_has_content() -> bool {
    clipboard::has_content()
}

#[tauri::command]
async fn rows(
    view: u32,
    request: u64,
    start: usize,
    count: usize,
    views: State<'_, Views>,
    searches: State<'_, Searches>,
) -> Result<Response, String> {
    searches.reached(view, start + count);
    let readable = views.0.read().unwrap_or_else(|error| error.into_inner());
    let current = readable.get(&view);
    let bytes = current
        .and_then(|current| current.listing(request))
        .map_or_else(
            || folder::Listing::default().encode_rows(0, 0),
            |listing| listing.encode_rows(start, count),
        );
    let replaced = current.is_some_and(|current| current.replaced_by(request));
    drop(readable);

    if replaced {
        let mut views = views.0.write().unwrap_or_else(|error| error.into_inner());
        if let Some(current) = views.get_mut(&view) {
            current.drop_older_than(request);
        }
    }
    Ok(Response::new(bytes))
}

/// The first row at or after `start` whose name starts with `prefix`, for type to jump.
#[tauri::command]
async fn find_row(
    view: u32,
    request: u64,
    prefix: String,
    start: usize,
    views: State<'_, Views>,
) -> Result<Option<usize>, String> {
    let readable = views.0.read().unwrap_or_else(|error| error.into_inner());
    Ok(readable
        .get(&view)
        .and_then(|current| current.listing(request))
        .and_then(|listing| listing.find(&prefix, start)))
}

#[tauri::command]
async fn close_view(
    view: u32,
    views: State<'_, Views>,
    watches: State<'_, Watches>,
    searches: State<'_, Searches>,
    scans: State<'_, Scans>,
) -> Result<(), String> {
    watches.stop(view);
    searches.stop(view);
    scans.stop(view);
    views
        .0
        .write()
        .unwrap_or_else(|error| error.into_inner())
        .remove(&view);
    Ok(())
}

/// Runs off the main thread because a network drive can take a long time to answer.
#[tauri::command]
async fn drive_space(path: String) -> Result<places::DriveSpace, String> {
    async_runtime::spawn_blocking(move || places::drive_space(&path))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.message())
}

/// The words in a picture, read on this PC by Windows' OCR. Empty when it shows none.
#[tauri::command]
async fn picture_words(path: PathBuf) -> Result<String, String> {
    blocking(move || words::of_file(&path).ok_or_else(|| "Windows couldn't read words in it. Its OCR needs a language pack with text recognition".to_string())).await
}

/// Older copies of a file in restore points and File History, newest first.
#[tauri::command]
async fn previous_versions(path: PathBuf) -> Result<Vec<versions::Version>, String> {
    blocking(move || Ok(versions::list(&path))).await
}

/// Opens an older copy in its app, as a read-only copy of its own.
#[tauri::command]
async fn open_version(copy: PathBuf, name: String) -> Result<(), String> {
    blocking(move || {
        let opened = versions::open_copy(&copy, &name)?;
        shell::open(&opened.to_string_lossy()).map_err(|error| error.message())
    })
    .await
}

/// Saves an older copy beside the file as `name`, or the first free name like it.
#[tauri::command]
async fn save_version(copy: PathBuf, folder: PathBuf, name: String) -> Result<PathBuf, String> {
    blocking(move || versions::save(&copy, &folder, &name)).await
}

/// The games Steam, Epic, GOG and Xbox installed on this PC.
#[tauri::command]
async fn list_games() -> Result<Vec<games::Game>, String> {
    blocking(|| Ok(games::list())).await
}

/// Starts a game through its own launcher.
#[tauri::command]
async fn play_game(id: String) -> Result<(), String> {
    off_main(move || games::play(&id)).await
}

/// Hands a game to its launcher to uninstall.
#[tauri::command]
async fn remove_game(id: String) -> Result<(), String> {
    off_main(move || games::remove(&id)).await
}

/// A game folder's size, for launchers that don't write it down.
#[tauri::command]
async fn game_size(folder: PathBuf) -> Result<u64, String> {
    blocking(move || Ok(games::folder_size(&folder))).await
}

/// Makes the folder a backup of a game's saves goes into. The copy itself is a job, with undo.
#[tauri::command]
async fn game_backup_folder(id: String, into: PathBuf) -> Result<(String, Vec<String>), String> {
    off_main(move || games::backup_folder(&id, &into)).await
}

#[tauri::command]
async fn type_names(extensions: Vec<String>) -> Result<HashMap<String, String>, String> {
    async_runtime::spawn_blocking(move || shell::type_names(extensions))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.message())
}

#[tauri::command]
fn expand_path(text: String) -> String {
    shell::expand_path(&text)
}

#[tauri::command]
async fn is_file(path: String) -> Result<bool, String> {
    async_runtime::spawn_blocking(move || {
        std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file())
    })
    .await
    .map_err(|error| error.to_string())
}

/// Not async, so it runs on the main thread, which must own the area's window.
#[tauri::command]
fn place_snap_area(
    window: WebviewWindow,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> Result<(), String> {
    snap::place(&window, x, y, width, height).map_err(|error| error.message())
}

#[tauri::command]
async fn open_file(path: String) -> Result<(), String> {
    let path = blocking(move || zipped::real(Path::new(&path))).await?;
    off_main(move || shell::open(&path.to_string_lossy())).await
}

/// Mounts a disk image as a drive, and answers with the drive it got once Windows shows it, or
/// none if it doesn't within a minute (a VHD waits on its admin prompt).
#[tauri::command]
async fn mount_image(path: PathBuf, app: AppHandle) -> Result<Option<String>, String> {
    if !places::is_disk_image(&path) {
        return Err("Only an ISO, IMG, VHD or VHDX file mounts".to_string());
    }
    let main = jobs::owner(&app);
    let before: Vec<String> = places::drive_paths().collect();
    off_main(move || menus::mount(path, main)).await?;
    for _ in 0..240 {
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        if let Some(drive) = places::drive_paths().find(|drive| !before.contains(drive)) {
            return Ok(Some(drive));
        }
    }
    Ok(None)
}

/// Ejects a card, a disc or a USB disk. Only the top of a drive can be asked for.
#[tauri::command]
async fn eject_drive(path: PathBuf, app: AppHandle) -> Result<eject::Ejected, String> {
    if path.parent().is_some() {
        return Err("Only a drive can be ejected".to_string());
    }
    let main = jobs::owner(&app);
    let ejected = async_runtime::spawn_blocking({
        let path = path.clone();
        move || eject::eject(&path)
    })
    .await
    .map_err(|error| error.to_string())?;
    match ejected {
        Some(ejected) => ejected,
        None => off_main(move || menus::eject(path, main)).await.map(|()| eject::Ejected::Done),
    }
}

/// The folders pinned to File Explorer's Quick access, for Perli's pins to take in.
#[tauri::command]
async fn quick_access_pins() -> Result<Vec<String>, String> {
    off_main(places::quick_access_pins).await
}

/// Asks for the key of a drive BitLocker keeps locked, in Windows' own prompt.
#[tauri::command]
fn unlock_drive(path: String) -> Result<(), String> {
    places::unlock_drive(&path)
}

#[tauri::command]
async fn open_link(url: String) -> Result<(), String> {
    off_main(move || shell::open_link(&url)).await
}

#[tauri::command]
async fn apps_for(
    selection: Selection,
    views: State<'_, Views>,
) -> Result<Vec<menus::App>, String> {
    let paths = views.read(&selection, folder::Listing::paths)?;
    off_main(move || menus::apps_for(paths, false)).await
}

/// Every app that can open `paths`, for Perli's own app picker.
#[tauri::command]
async fn apps_for_paths(paths: Vec<PathBuf>) -> Result<Vec<menus::App>, String> {
    off_main(move || menus::apps_for(paths, true)).await
}

#[tauri::command]
async fn open_paths_with(paths: Vec<PathBuf>, app: String) -> Result<(), String> {
    let paths = on_disk(paths).await?;
    off_main(move || menus::open_with(paths, app)).await
}

#[tauri::command]
async fn open_paths_with_exe(paths: Vec<PathBuf>, exe: PathBuf) -> Result<(), String> {
    let paths = on_disk(paths).await?;
    off_main(move || menus::open_with_exe(paths, exe)).await
}

/// Saves settings, a palette, an icon theme or keys as the .json file picked in Perli's picker.
#[tauri::command]
async fn write_settings_file(path: PathBuf, text: String, replace: bool) -> Result<(), String> {
    blocking(move || picked::write(&path, &text, replace)).await
}

/// The text of a .json file of settings picked in Perli's picker.
#[tauri::command]
async fn read_settings_file(path: PathBuf) -> Result<String, String> {
    blocking(move || picked::read(&path)).await
}

/// Windows' own window for picking an app, which is the only thing allowed to set a default.
#[tauri::command]
async fn choose_app_for(path: PathBuf) -> Result<(), String> {
    let path = blocking(move || zipped::real(&path)).await?;
    off_main(move || menus::choose_app(path)).await
}

#[tauri::command]
async fn open_with(selection: Selection, app: String, views: State<'_, Views>) -> Result<(), String> {
    let paths = on_disk(views.read(&selection, folder::Listing::paths)?).await?;
    off_main(move || menus::open_with(paths, app)).await
}

#[tauri::command]
async fn choose_app(selection: Selection, views: State<'_, Views>) -> Result<(), String> {
    let path = views
        .read(&selection, folder::Listing::paths)?
        .pop()
        .ok_or("Nothing is selected")?;
    let path = blocking(move || zipped::real(&path)).await?;
    off_main(move || menus::choose_app(path)).await
}

#[tauri::command]
async fn send_targets() -> Result<Vec<menus::SendTarget>, String> {
    off_main(menus::send_targets).await
}

#[tauri::command]
async fn send_to(selection: Selection, target: PathBuf, views: State<'_, Views>) -> Result<(), String> {
    let paths = on_disk(views.read(&selection, folder::Listing::paths)?).await?;
    off_main(move || menus::send_to(paths, target)).await
}

/// Rows, or with none the folder itself, for what Windows offers on either. `Paths` outlives a
/// reload of the folder, which rows don't.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
enum ShellTarget {
    Rows { selection: Selection },
    Folder { path: String },
    Paths { paths: Vec<PathBuf> },
}

impl ShellTarget {
    /// What is in a ZIP is taken out first. A folder of one stands for the ZIP itself.
    async fn read(self, views: &Views) -> Result<menus::Target, String> {
        Ok(match self {
            Self::Rows { selection } => {
                menus::Target::Items(on_disk(views.read(&selection, folder::Listing::paths)?).await?)
            }
            // One inside another stands for the innermost, taken out first.
            Self::Folder { path } => {
                let shown = PathBuf::from(&path);
                match blocking(move || zipped::innermost(&shown).transpose()).await? {
                    Some(archive) => menus::Target::Items(vec![archive]),
                    None => menus::Target::Folder(path.into()),
                }
            }
            Self::Paths { paths } => menus::Target::Items(on_disk(paths).await?),
        })
    }

    /// The items themselves, the folder being one.
    async fn paths(self, views: &Views) -> Result<Vec<PathBuf>, String> {
        Ok(match self.read(views).await? {
            menus::Target::Items(paths) => paths,
            menus::Target::Folder(folder) => vec![folder],
        })
    }
}

/// `x` and `y` are physical pixels inside the window, here and in `show_properties`.
#[tauri::command]
async fn show_shell_menu(
    target: ShellTarget,
    x: i32,
    y: i32,
    views: State<'_, Views>,
    app: AppHandle,
) -> Result<Option<String>, String> {
    let target = target.read(&views).await?;
    let main = jobs::owner(&app);
    off_main(move || menus::show_menu(target, main, x, y)).await
}

/// Windows' and other apps' items for `target`, for Perli's own menu to show.
#[tauri::command]
async fn shell_menu_items(target: ShellTarget, views: State<'_, Views>) -> Result<Vec<menus::Entry>, String> {
    let target = target.read(&views).await?;
    off_main(move || menus::list_menu(target)).await
}

/// Runs an item `shell_menu_items` listed last.
#[tauri::command]
async fn run_shell_item(id: u32, x: i32, y: i32, app: AppHandle) -> Result<(), String> {
    let main = jobs::owner(&app);
    off_main(move || menus::run_listed(id, main, x, y)).await
}

#[tauri::command]
async fn show_properties(
    target: ShellTarget,
    x: i32,
    y: i32,
    views: State<'_, Views>,
    app: AppHandle,
) -> Result<(), String> {
    let target = target.read(&views).await?;
    let main = jobs::owner(&app);
    off_main(move || menus::show_properties(target, main, x, y)).await
}

/// What Perli's own Properties sheet starts from. Its paths carry the later questions, so a
/// folder reloading behind the sheet can't point them at other rows.
#[tauri::command]
async fn item_facts(target: ShellTarget, views: State<'_, Views>) -> Result<props::Facts, String> {
    let paths = target.paths(&views).await?;
    off_main(move || props::facts(paths)).await
}

#[tauri::command]
async fn set_attributes(paths: Vec<PathBuf>, read_only: Option<bool>, hidden: Option<bool>) -> Result<(), String> {
    off_main(move || props::set_attributes(&paths, read_only, hidden)).await
}

/// How much is in `paths`, folders walked to the bottom.
#[tauri::command]
async fn measure_paths(paths: Vec<PathBuf>) -> Result<Measured, String> {
    measure(paths).await
}

#[tauri::command]
async fn path_properties(path: PathBuf) -> Result<Vec<(&'static str, String, String)>, String> {
    let path = blocking(move || zipped::real(&path)).await?;
    off_main(move || preview::properties(&path)).await
}

/// A checksum by `algorithm`, or nothing if a newer checksum took its place.
#[tauri::command]
async fn path_checksum(path: PathBuf, algorithm: String) -> Result<Option<String>, String> {
    async_runtime::spawn_blocking(move || preview::hash(&path, &algorithm, preview::PROPERTIES_LANE))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

/// The apps holding `paths`.
#[tauri::command]
async fn path_users(paths: Vec<PathBuf>) -> Result<Vec<String>, String> {
    off_main(move || Ok(ops::sys::users_of(&paths))).await
}

#[tauri::command]
async fn open_terminal(path: String, shell: Option<String>) -> Result<(), String> {
    async_runtime::spawn_blocking(move || shell::open_terminal(&path, shell.as_deref()))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

/// The terminals on this PC, by the names `open_terminal` takes.
#[tauri::command]
async fn terminals() -> Result<Vec<&'static str>, String> {
    off_main(|| Ok(shell::terminals())).await
}

#[tauri::command]
async fn new_types() -> Result<Vec<templates::NewType>, String> {
    off_main(|| Ok(templates::new_types())).await
}

/// The apps holding the selected files.
#[tauri::command]
async fn file_users(selection: Selection, views: State<'_, Views>) -> Result<Vec<String>, String> {
    let paths = views.read(&selection, folder::Listing::paths)?;
    off_main(move || Ok(ops::sys::users_of(&paths))).await
}

fn row_path(views: &Views, view: u32, request: u64, row: u32) -> Result<PathBuf, String> {
    let selection = Selection { view, request, rows: vec![row], ranges: Vec::new() };
    let path = views.read(&selection, folder::Listing::paths)?.pop();
    path.ok_or_else(|| "That row is gone".into())
}

/// A row's file on disk. One inside a ZIP is taken out first, but a folder there is not, since
/// a look at it needs none of what it holds.
async fn row_file(views: &Views, view: u32, request: u64, row: u32) -> Result<PathBuf, String> {
    let selection = Selection { view, request, rows: vec![row], ranges: Vec::new() };
    let (path, facts) = views.read(&selection, |listing, rows| (listing.paths(rows).pop(), listing.facts(rows).pop()))?;
    let path = path.ok_or("That row is gone")?;
    if facts.is_some_and(|(_, folder)| folder) {
        return Ok(path);
    }
    blocking(move || zipped::real(&path)).await
}

/// `paths` on disk: what is inside a ZIP is taken out first.
async fn on_disk(paths: Vec<PathBuf>) -> Result<Vec<PathBuf>, String> {
    blocking(move || zipped::real_all(&paths)).await
}

/// A row's picture, `edge` pixels on its longest side. One in a ZIP is drawn from the archive,
/// so pictures never taken out leave nothing behind in Windows' thumbnail cache.
async fn row_picture(views: &Views, view: u32, request: u64, row: u32, edge: u32) -> Result<Response, String> {
    let path = row_path(views, view, request, row)?;
    if remote::is_remote(&path) {
        return Ok(Response::new(blocking(move || Ok(remote::picture(&path, edge))).await?));
    }
    let bytes = match zipped::split(&path).filter(|(_, inner)| !inner.is_empty()) {
        Some((archive, inner)) => blocking(move || Ok(zipped::picture(&archive, &inner, edge))).await?,
        None => thumbs::read(path, edge).await,
    };
    Ok(Response::new(bytes))
}

/// The picture of one row, in the format `thumbs::read` describes.
#[tauri::command]
async fn thumbnail(view: u32, request: u64, row: u32, views: State<'_, Views>) -> Result<Response, String> {
    row_picture(&views, view, request, row, thumbs::EDGE).await
}

/// A bigger picture of one row, for the quick preview. `edge` is in device pixels.
#[tauri::command]
async fn big_picture(view: u32, request: u64, row: u32, edge: u32, views: State<'_, Views>) -> Result<Response, String> {
    row_picture(&views, view, request, row, edge).await
}

/// Checks the password of the ZIP `path` is in and keeps it for the session, so its locked
/// files open, preview and come out.
#[tauri::command]
async fn unlock_zip(path: PathBuf, password: String) -> Result<(), String> {
    blocking(move || {
        let zip = zipped::opened(&path).ok_or("This isn't an archive")?;
        zipped::unlock(&zip.archive, &password)
    })
    .await
}

/// What files taken out of archives take up in the cache, in bytes.
#[tauri::command]
async fn archive_cache_size() -> Result<u64, String> {
    blocking(|| Ok(zipped::cache_size())).await
}

/// Empties the cache of files taken out of archives, and says what is left: files still open.
#[tauri::command]
async fn clear_archive_cache() -> Result<u64, String> {
    blocking(|| Ok(zipped::clear_cache())).await
}

/// A picture's own width and height in pixels, if Windows' imaging can read them.
#[tauri::command]
async fn picture_size(view: u32, request: u64, row: u32, views: State<'_, Views>) -> Result<Option<(u32, u32)>, String> {
    let path = row_file(&views, view, request, row).await?;
    blocking(move || Ok(inside::pixel_size(&path))).await
}

/// The most rows one ask reads the shape of. The gallery asks for pages around its view.
const MOST_ASPECTS: u32 = 2000;

/// How wide each row's picture shows for its height, for `count` rows from `from` on, for the
/// gallery to lay out. Folders and files that are no picture get 0.
#[tauri::command]
async fn picture_aspects(view: u32, request: u64, from: u32, count: u32, views: State<'_, Views>) -> Result<Vec<f32>, String> {
    let selection = Selection { view, request, rows: Vec::new(), ranges: Vec::new() };
    let paths = views.read(&selection, |listing, _| {
        let end = from.saturating_add(count.min(MOST_ASPECTS)).min(listing.len() as u32);
        let rows: Vec<u32> = (from.min(end)..end).collect();
        listing.row_paths(&rows)
    })?;
    blocking(move || Ok(inside::shown_aspects(&paths))).await
}

/// The cloud places, in the order the sidebar shows them.
#[tauri::command]
fn cloud_places() -> Vec<remote::Place> {
    remote::places()
}

#[tauri::command]
async fn add_s3(setup: remote::s3::Setup, secret: String, name: String) -> Result<remote::Place, String> {
    blocking(move || remote::add_s3(setup, &secret, &name)).await
}

#[tauri::command]
/// Gives the SSH host key the server showed, `""` for other servers.
async fn test_server(kind: remote::Kind, server: remote::Server, secret: String) -> Result<String, String> {
    blocking(move || remote::test_server(kind, &server, &secret)).await
}

#[tauri::command]
async fn add_server(kind: remote::Kind, server: remote::Server, secret: String, name: String) -> Result<remote::Place, String> {
    blocking(move || remote::add_server(kind, server, &secret, &name)).await
}

/// Opens a service's sign-in in the browser and waits for it to come back.
#[tauri::command]
async fn sign_in_cloud(kind: remote::Kind) -> Result<remote::Place, String> {
    blocking(move || remote::sign_in(kind)).await
}

#[tauri::command]
fn cancel_sign_in() {
    remote::http::cancel_sign_in();
}

#[tauri::command]
fn rename_place(id: String, name: String) -> Result<remote::Place, String> {
    remote::rename_place(&id, &name)
}

#[tauri::command]
fn remove_place(id: String) -> Result<(), String> {
    remote::remove_place(&id)
}

#[tauri::command]
fn reorder_places(ids: Vec<String>) -> Result<(), String> {
    remote::reorder_places(&ids)
}

#[tauri::command]
fn set_cloud_pdf(id: String, pdf: bool) -> Result<(), String> {
    remote::set_pdf(&id, pdf)
}

/// A phone's new photos and videos, a batch for each day, each day's folder made in `into`.
#[tauri::command]
async fn phone_import_plan(path: PathBuf, into: PathBuf) -> Result<Vec<remote::Batch>, String> {
    blocking(move || remote::import_plan(&path, &into)).await
}

#[tauri::command]
async fn phone_mark_imported(paths: Vec<PathBuf>) -> Result<(), String> {
    blocking(move || remote::mark_imported(&paths)).await
}

#[tauri::command]
async fn cloud_about(path: PathBuf) -> Result<remote::About, String> {
    blocking(move || remote::about(&path)).await
}

#[tauri::command]
async fn share_link(path: PathBuf) -> Result<String, String> {
    blocking(move || remote::share(&path)).await
}

#[tauri::command]
async fn cloud_versions(path: PathBuf) -> Result<Vec<remote::Version>, String> {
    blocking(move || remote::versions(&path)).await
}

/// Whether the helper that catches the index up at once can be set up here, and whether it is.
#[tauri::command]
async fn journal_status() -> Result<journal::Status, String> {
    blocking(|| Ok(journal::status())).await
}

/// Sets the helper up, or takes it away, with Windows asking for admin.
#[tauri::command]
async fn set_journal(on: bool) -> Result<(), String> {
    blocking(move || journal::change(on)).await
}

#[tauri::command]
async fn bring_back(path: PathBuf, version: String) -> Result<(), String> {
    blocking(move || remote::bring_back(&path, &version)).await
}

/// Asks S3 to restore the selected files from Glacier, readable again in a few hours.
#[tauri::command]
async fn restore_cold(selection: Selection, views: State<'_, Views>) -> Result<(), String> {
    let paths = views.read(&selection, folder::Listing::paths)?;
    blocking(move || remote::warm(&paths)).await
}

#[tauri::command]
fn sync_pairs() -> Vec<sync::Pair> {
    sync::pairs()
}

#[tauri::command]
fn save_sync_pair(pair: sync::Pair) -> Result<sync::Pair, String> {
    sync::save_pair(pair)
}

#[tauri::command]
fn remove_sync_pair(id: String) -> Result<(), String> {
    sync::remove_pair(&id)
}

/// What a run of the pair would do now, for the look before its first run.
#[tauri::command]
async fn sync_preview(pair: sync::Pair) -> Result<sync::Preview, String> {
    blocking(move || sync::preview(&pair)).await
}

/// A picture a Markdown file points to, beside it on this PC.
#[tauri::command]
async fn picture_file(path: PathBuf, edge: u32) -> Response {
    let path = blocking(move || zipped::real(&path)).await.unwrap_or_default();
    Response::new(thumbs::read(path, edge).await)
}

/// What the quick preview shows for one row, from `offset` for the later pieces of a text.
#[tauri::command]
async fn preview_row(view: u32, request: u64, row: u32, offset: u64, views: State<'_, Views>) -> Result<preview::Preview, String> {
    let path = row_file(&views, view, request, row).await?;
    async_runtime::spawn_blocking(move || preview::read(&path, offset))
        .await
        .map_err(|error| error.to_string())
}

/// Perli's own reading of a Word, Excel or PowerPoint row. A locked one takes its password once;
/// it then stays open in memory until `office_forget`.
#[tauri::command]
async fn office_read(view: u32, request: u64, row: u32, password: Option<String>, session: u64, views: State<'_, Views>) -> Result<office::Reading, String> {
    let path = row_file(&views, view, request, row).await?;
    blocking(move || office::read_for(&path, password.as_deref(), Some(session))).await
}

/// A picture inside a document, `edge` device pixels on its longest side at most.
#[tauri::command]
async fn office_picture(view: u32, request: u64, row: u32, entry: String, edge: u32, session: u64, views: State<'_, Views>) -> Result<Response, String> {
    let path = row_file(&views, view, request, row).await?;
    let bytes = blocking(move || office::picture(&path, &entry, edge, Some(session))).await?;
    Ok(Response::new(bytes))
}

/// Locks an unlocked document again, as its preview closes.
#[tauri::command]
async fn office_forget(session: u64) -> Result<(), String> {
    office::forget(session);
    Ok(())
}

/// Shows a row through Windows' own previewer, over `place` in physical pixels of the window.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn previewer_open(
    view: u32,
    request: u64,
    row: u32,
    place: previewers::Place,
    back: u32,
    fore: u32,
    ticket: u64,
    window: tauri::WebviewWindow,
    views: State<'_, Views>,
) -> Result<(), String> {
    let path = row_file(&views, view, request, row).await?;
    blocking(move || previewers::open(&window, path, place, back, fore, ticket)).await
}

/// Moves the previewer with the page, or hides it while something covers it.
#[tauri::command]
async fn previewer_place(place: previewers::Place, shown: bool, app: AppHandle) -> Result<(), String> {
    blocking(move || previewers::place(&app, place, shown)).await
}

/// What the previewer shows now, as a picture, to stand in while it is covered.
#[tauri::command]
async fn previewer_snapshot() -> Result<Response, String> {
    blocking(previewers::snapshot).await.map(Response::new)
}

#[tauri::command]
async fn previewer_close(ticket: u64, app: AppHandle) -> Result<(), String> {
    blocking(move || {
        previewers::close(&app, ticket);
        Ok(())
    })
    .await
}

/// A picture inside a comic or a book, `edge` device pixels on its longest side at most.
#[tauri::command]
async fn archive_picture(
    view: u32,
    request: u64,
    row: u32,
    entry: String,
    edge: u32,
    password: Option<String>,
    views: State<'_, Views>,
) -> Result<Response, String> {
    let path = row_file(&views, view, request, row).await?;
    let bytes = blocking(move || inside::picture(&path, &entry, edge, password.as_deref())).await?;
    Ok(Response::new(bytes))
}

/// Reads every file of a ZIP back, to learn whether the archive is whole.
#[tauri::command]
async fn archive_test(view: u32, request: u64, row: u32, password: Option<String>, views: State<'_, Views>) -> Result<inside::Tested, String> {
    let path = row_file(&views, view, request, row).await?;
    blocking(move || inside::test(&path, password.as_deref())).await
}

const DRAG_FOLDER: &str = "perli-drag";
/// How long what a drag took out of a ZIP stays, as the app it went to may still be reading it.
const DRAG_KEEP: Duration = Duration::from_secs(60 * 60);
const DRAG_SWEEP_GAP: Duration = Duration::from_secs(10 * 60);

fn since_1970() -> Duration {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default()
}

/// Removes each drag's folder in `root` older than `keep`. Its name is when it was made.
fn sweep_drags(root: &Path, keep: Duration) {
    let now = since_1970().as_nanos();
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let made = entry.file_name().to_str().and_then(|name| name.parse::<u128>().ok());
        if made.is_none_or(|made| now.saturating_sub(made) > keep.as_nanos()) {
            // One still open in another app goes on a later sweep.
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Drags one file out of a ZIP: it is taken out to a temporary folder first, as Windows drags files.
#[tauri::command]
async fn drag_entry(view: u32, request: u64, row: u32, entry: String, password: Option<String>, views: State<'_, Views>, app: AppHandle) -> Result<(), String> {
    let path = row_file(&views, view, request, row).await?;
    let taken = blocking(move || {
        // A sweep takes it away after DRAG_KEEP, since the app it was dropped on may still be
        // copying it or have it open after the drop.
        let stamp = since_1970().as_nanos();
        let folder = std::env::temp_dir().join(DRAG_FOLDER).join(stamp.to_string());
        std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
        inside::take_out(&path, &entry, password.as_deref(), &folder)
    })
    .await?;
    drag_out(vec![taken], app).await
}

/// One attachment of a mail, taken out to open, to show in the preview or to drag. It lands in a
/// drag's folder, which a sweep empties after DRAG_KEEP.
#[tauri::command]
async fn mail_attachment(path: PathBuf, index: usize) -> Result<PathBuf, String> {
    blocking(move || {
        let path = zipped::real(&path)?;
        let folder = std::env::temp_dir().join(DRAG_FOLDER).join(since_1970().as_nanos().to_string());
        std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
        mail::take_out(&path, index, &folder)
    })
    .await
}

/// A mail taken out of another, shown in the preview in its place.
#[tauri::command]
async fn read_mail(path: PathBuf) -> Result<mail::Mail, String> {
    blocking(move || mail::read(&zipped::real(&path)?)).await
}

/// The loudest point of each slice of a sound, for its waveform, read a little at a time.
#[tauri::command]
async fn audio_peaks(view: u32, request: u64, row: u32, bars: usize, views: State<'_, Views>) -> Result<Vec<f32>, String> {
    let path = row_file(&views, view, request, row).await?;
    blocking(move || sound::peaks(&path, bars)).await
}

/// The words beside a file under its own name: a song's lyrics (`lrc`) or a film's subtitles.
/// With `path`, the file there rather than a row's, for the film's small window.
#[tauri::command]
async fn beside_text(
    view: u32,
    request: u64,
    row: u32,
    extension: String,
    path: Option<PathBuf>,
    views: State<'_, Views>,
) -> Result<Option<String>, String> {
    let path = media_path(&views, view, request, row, path).await?;
    blocking(move || Ok(preview::beside_text(&path, &extension))).await
}

/// Saves a frame of a film beside it. The body is the row it belongs to (view and row as u32,
/// then the snapshot and the moment in seconds as f64, all little-endian) and then the PNG.
#[tauri::command]
fn save_frame(request: tauri::ipc::Request<'_>, views: State<'_, Views>) -> Result<String, String> {
    const HEAD: usize = 24;
    let tauri::ipc::InvokeBody::Raw(body) = request.body() else {
        return Err("The frame came without its picture".into());
    };
    if body.len() < HEAD {
        return Err("The frame came without its picture".into());
    }
    let word = |at: usize| u32::from_le_bytes(body[at..at + 4].try_into().unwrap());
    let float = |at: usize| f64::from_le_bytes(body[at..at + 8].try_into().unwrap());
    let path = row_path(&views, word(0), float(8) as u64, word(4))?;
    // Nothing lands beside a film in a ZIP.
    refuse_zipped(std::slice::from_ref(&path))?;
    preview::save_frame(&path, float(16).max(0.0) as u64, &body[HEAD..])
}

const NO_PDF: &str = "The filled-in PDF didn't come through";

/// A filled-in PDF saved as a copy beside its file. The body is the length of the file's path as
/// a little-endian u32, the path in UTF-8, then the PDF.
#[tauri::command]
async fn save_pdf_copy(request: tauri::ipc::Request<'_>) -> Result<String, String> {
    let tauri::ipc::InvokeBody::Raw(body) = request.body() else {
        return Err(NO_PDF.into());
    };
    let length = body.get(..4).map_or(usize::MAX, |head| u32::from_le_bytes(head.try_into().unwrap()) as usize);
    let path = body.get(4..4usize.saturating_add(length)).and_then(|path| std::str::from_utf8(path).ok()).map(PathBuf::from).ok_or(NO_PDF)?;
    refuse_zipped(std::slice::from_ref(&path))?;
    let pdf = body[4 + length..].to_vec();
    blocking(move || preview::save_pdf_copy(&path, &pdf)).await
}

/// A filled-in PDF, the body, kept for the job that saves it over its file. Answers its ticket.
#[tauri::command]
async fn stage_pdf(request: tauri::ipc::Request<'_>) -> Result<u64, String> {
    let tauri::ipc::InvokeBody::Raw(body) = request.body() else {
        return Err(NO_PDF.into());
    };
    preview::stage_pdf(body.to_vec())
}

/// The file a player asks for: a row of the list, or a path, for a song that plays on after its
/// list has gone. One inside a ZIP is taken out first, as a player needs a real file.
async fn media_path(views: &Views, view: u32, request: u64, row: u32, path: Option<PathBuf>) -> Result<PathBuf, String> {
    match path {
        Some(path) => blocking(move || zipped::real(&path)).await,
        None => row_file(views, view, request, row).await,
    }
}

/// The start of a text file inside a ZIP, or nothing if it is not text.
#[tauri::command]
async fn archive_text(view: u32, request: u64, row: u32, entry: String, password: Option<String>, views: State<'_, Views>) -> Result<Option<String>, String> {
    let path = row_file(&views, view, request, row).await?;
    blocking(move || inside::text(&path, &entry, password.as_deref())).await
}

/// Whether `password` opens the locked `entry`, read all the way through.
#[tauri::command]
async fn archive_password(view: u32, request: u64, row: u32, entry: String, password: String, views: State<'_, Views>) -> Result<(), String> {
    let path = row_file(&views, view, request, row).await?;
    blocking(move || inside::check_password(&path, &entry, &password)).await
}

/// One chapter of a book, made safe to show.
#[tauri::command]
async fn book_chapter(view: u32, request: u64, row: u32, entry: String, views: State<'_, Views>) -> Result<String, String> {
    let path = row_file(&views, view, request, row).await?;
    blocking(move || inside::chapter(&path, &entry)).await
}

/// A 3D model's bytes or, with `part`, those of a file beside it that the model points to.
#[tauri::command]
async fn model_file(view: u32, request: u64, row: u32, part: Option<String>, views: State<'_, Views>) -> Result<Response, String> {
    let path = row_file(&views, view, request, row).await?;
    let bytes = blocking(move || preview::model_file(&path, part.as_deref())).await?;
    Ok(Response::new(bytes))
}

/// One face of a row's font, as the window loads it: a face of a collection comes on its own.
#[tauri::command]
async fn font_face(view: u32, request: u64, row: u32, index: u32, views: State<'_, Views>) -> Result<Response, String> {
    let path = row_file(&views, view, request, row).await?;
    let bytes = blocking(move || fonts::face_file(&path, index)).await?;
    Ok(Response::new(bytes))
}

/// The desktop picture now, if it is a file, so Settings can take icon colors from it.
#[tauri::command]
async fn wallpaper_now() -> Result<Option<PathBuf>, String> {
    blocking(|| {
        let _com = ops::Com::enter();
        Ok(ops::wallpaper_shown())
    })
    .await
}

/// How a file stands now, as a quick edit's read says it, so a save right after another still checks.
#[tauri::command]
async fn file_seen(path: PathBuf) -> Result<Option<String>, String> {
    blocking(move || Ok(preview::seen_text(&path))).await
}

/// Whether a row's font is installed, and for whom.
#[tauri::command]
async fn font_installed(view: u32, request: u64, row: u32, views: State<'_, Views>) -> Result<fonts::Installed, String> {
    let path = row_file(&views, view, request, row).await?;
    blocking(move || Ok(fonts::installed(&path))).await
}

/// Installs a row's font for this user, or takes it out again, with no administrator asked.
#[tauri::command]
async fn install_font(view: u32, request: u64, row: u32, remove: bool, views: State<'_, Views>) -> Result<(), String> {
    let path = row_file(&views, view, request, row).await?;
    blocking(move || if remove { fonts::uninstall(&path) } else { fonts::install(&path) }).await
}

/// A row's file, opened to the window's asset protocol so a viewer reads only the parts it needs.
#[tauri::command]
async fn open_streamed(view: u32, request: u64, row: u32, app: AppHandle, views: State<'_, Views>) -> Result<String, String> {
    let path = row_file(&views, view, request, row).await?;
    app.asset_protocol_scope().allow_file(&path).map_err(|error| error.to_string())?;
    Ok(path.to_string_lossy().into_owned())
}

/// How many rows a database's table or view holds.
#[tauri::command]
async fn db_count(view: u32, request: u64, row: u32, table: String, views: State<'_, Views>) -> Result<u64, String> {
    let path = row_file(&views, view, request, row).await?;
    blocking(move || tables::count(&path, &table)).await
}

/// A database table's first rows, sorted and filtered by the database itself.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn db_rows(
    view: u32,
    request: u64,
    row: u32,
    table: String,
    order: Option<tables::Order>,
    filters: Vec<String>,
    views: State<'_, Views>,
) -> Result<tables::Rows, String> {
    let path = row_file(&views, view, request, row).await?;
    blocking(move || tables::rows(&path, &table, order, &filters)).await
}

/// What the user's own statement finds in a database, which stays read-only.
#[tauri::command]
async fn db_query(view: u32, request: u64, row: u32, sql: String, views: State<'_, Views>) -> Result<tables::Rows, String> {
    let path = row_file(&views, view, request, row).await?;
    blocking(move || tables::query(&path, &sql)).await
}

/// A MIDI file as one WAV, by the number the window streams it under from `song://`, played
/// through the bundled SoundFont or, with `font`, through a `.sf2` file of the user's own.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn song_audio(
    view: u32,
    request: u64,
    row: u32,
    path: Option<PathBuf>,
    playing: Option<midi::Playing>,
    font: Option<PathBuf>,
    app: AppHandle,
    views: State<'_, Views>,
    streams: State<'_, midi::Streams>,
) -> Result<u64, String> {
    let path = media_path(&views, view, request, row, path).await?;
    let own = font.filter(|font| font.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("sf2")));
    let font = match own {
        Some(font) => font,
        None => app
            .path()
            .resolve(midi::SOUND_FONT, tauri::path::BaseDirectory::Resource)
            .map_err(|error| error.to_string())?,
    };
    let playing = playing.unwrap_or_default();
    // A broken file can trip the synthesizer's own checks.
    let start = move || std::panic::catch_unwind(|| midi::stream(&font, &path, playing));
    let stream = blocking(move || start().unwrap_or_else(|_| Err("This MIDI file can't be read".into()))).await?;
    Ok(streams.add(stream))
}

/// Lets go of a song the window no longer plays, which stops making it.
#[tauri::command]
fn forget_song(number: u64, streams: State<'_, midi::Streams>) {
    streams.forget(number);
}

/// A MIDI file's name, instruments and notes, for the piano roll.
#[tauri::command]
async fn song_info(
    view: u32,
    request: u64,
    row: u32,
    views: State<'_, Views>,
    songs: State<'_, midi::Songs>,
) -> Result<serde_json::Value, String> {
    let path = row_file(&views, view, request, row).await?;
    let songs = songs.inner().clone();
    blocking(move || serde_json::to_value(&*songs.song(&path)?).map_err(|error| error.to_string())).await
}

/// The notes of a MIDI file that may sound from `from` to `to` seconds, packed, for the piano
/// roll. See `SongInfo::notes_between`.
#[tauri::command]
async fn song_notes(
    view: u32,
    request: u64,
    row: u32,
    from: f32,
    to: f32,
    views: State<'_, Views>,
    songs: State<'_, midi::Songs>,
) -> Result<Response, String> {
    let path = row_file(&views, view, request, row).await?;
    let songs = songs.inner().clone();
    blocking(move || songs.song(&path).map(|song| Response::new(song.notes_between(from, to)))).await
}

/// Where a MIDI file's notes sound across it, for the player's strip. See `SongInfo::overview`.
#[tauri::command]
async fn song_overview(
    view: u32,
    request: u64,
    row: u32,
    columns: usize,
    views: State<'_, Views>,
    songs: State<'_, midi::Songs>,
) -> Result<Response, String> {
    let path = row_file(&views, view, request, row).await?;
    let songs = songs.inner().clone();
    blocking(move || songs.song(&path).map(|song| Response::new(song.overview(columns)))).await
}

/// A sound file's tags, and its path for the window to stream it. Only this file opens to the
/// window, and only once the user previews it.
#[tauri::command]
async fn open_audio(
    view: u32,
    request: u64,
    row: u32,
    path: Option<PathBuf>,
    app: AppHandle,
    views: State<'_, Views>,
) -> Result<(String, preview::Tags), String> {
    let path = media_path(&views, view, request, row, path).await?;
    // ponytail: files stay open to the window for the session, as a scope can't take one back
    // and allow it again later. Fine while only the window's own code asks for them.
    app.asset_protocol_scope().allow_file(&path).map_err(|error| error.to_string())?;
    let shown = path.to_string_lossy().into_owned();
    let tags = blocking(move || Ok(preview::tags(&path))).await?;
    Ok((shown, tags))
}

/// An AIFF file as a WAV, which the window can play.
#[tauri::command]
async fn aiff_audio(view: u32, request: u64, row: u32, path: Option<PathBuf>, views: State<'_, Views>) -> Result<Response, String> {
    let path = media_path(&views, view, request, row, path).await?;
    let wav = blocking(move || sound::aiff_to_wav(&sound::read_aiff(&path)?)).await?;
    Ok(Response::new(wav))
}

/// A song's album cover, or nothing if it has none of its own.
#[tauri::command]
async fn cover(view: u32, request: u64, row: u32, edge: u32, views: State<'_, Views>) -> Result<Response, String> {
    let path = row_file(&views, view, request, row).await?;
    // Windows shows no picture for a FLAC, so its own is read from the file.
    if path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("flac")) && !thumbs::is_online_only(&path) {
        let from = path.clone();
        let own = blocking(move || Ok(sound::flac_cover(&from).and_then(|bytes| inside::decode(&bytes, edge.clamp(1, 2048)).ok()))).await?;
        if let Some(picture) = own {
            return Ok(Response::new(picture));
        }
    }
    Ok(Response::new(thumbs::cover(path, edge).await))
}

/// Every property Windows shows for one row, as label and value.
#[tauri::command]
async fn row_properties(view: u32, request: u64, row: u32, views: State<'_, Views>) -> Result<Vec<(&'static str, String, String)>, String> {
    let path = row_file(&views, view, request, row).await?;
    off_main(move || preview::properties(&path)).await
}

/// One row's checksum by `algorithm`, or nothing if a newer checksum took its place.
#[tauri::command]
async fn checksum(
    view: u32,
    request: u64,
    row: u32,
    algorithm: String,
    views: State<'_, Views>,
) -> Result<Option<String>, String> {
    let path = row_file(&views, view, request, row).await?;
    async_runtime::spawn_blocking(move || preview::hash(&path, &algorithm, view))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

/// The first lines of a text file, for its hover card.
#[tauri::command]
async fn peek_text(view: u32, request: u64, row: u32, views: State<'_, Views>) -> Result<Option<String>, String> {
    let path = row_file(&views, view, request, row).await?;
    async_runtime::spawn_blocking(move || thumbs::text_start(&path))
        .await
        .map_err(|error| error.to_string())
}

/// A whole text file, for a compare. Nothing when it is not text.
#[tauri::command]
async fn whole_text(view: u32, request: u64, row: u32, views: State<'_, Views>) -> Result<Option<String>, String> {
    // One in a ZIP is read from what was taken out.
    let path = row_file(&views, view, request, row).await?;
    blocking(move || preview::whole_text(&path)).await
}

/// What is in a folder, for its hover card.
#[tauri::command]
async fn peek_folder(view: u32, request: u64, row: u32, views: State<'_, Views>) -> Result<Option<thumbs::FolderStart>, String> {
    let path = row_file(&views, view, request, row).await?;
    blocking(move || Ok(thumbs::folder_start(&path))).await
}

#[tauri::command]
async fn recent_files(limit: usize) -> Result<Vec<recent::Recent>, String> {
    async_runtime::spawn_blocking(move || recent::read(limit))
        .await
        .map_err(|error| error.to_string())
}

/// Takes `path` off Windows' recent list. Only the shortcuts go, never the item.
#[tauri::command]
async fn forget_recent(path: String) -> Result<usize, String> {
    async_runtime::spawn_blocking(move || recent::forget(&path))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

/// False when a server or network drive doesn't answer within a few seconds.
#[tauri::command]
async fn reachable(path: String) -> bool {
    async_runtime::spawn_blocking(move || network::answers(&path)).await.unwrap_or(false)
}

/// Asks the releases repo for a newer version. `PERLI_UPDATE_URL` points the check somewhere
/// else, which is safe because every download must still carry this build's signature.
#[tauri::command]
async fn check_update(app: AppHandle, pending: State<'_, PendingUpdate>) -> Result<Option<UpdateOffer>, String> {
    use tauri_plugin_updater::UpdaterExt;
    let text = |error: tauri_plugin_updater::Error| error.to_string();
    let mut builder = app.updater_builder();
    if let Ok(url) = std::env::var("PERLI_UPDATE_URL") {
        builder = builder.endpoints(vec![url.parse().map_err(|_| "PERLI_UPDATE_URL is not a URL")?]).map_err(text)?;
    }
    let update = builder.build().map_err(text)?.check().await.map_err(text)?;
    let offer = update.as_ref().map(|update| UpdateOffer {
        version: update.version.clone(),
        notes: update.body.clone(),
    });
    *pending.0.lock().unwrap_or_else(PoisonError::into_inner) = update;
    Ok(offer)
}

/// Downloads the update, checks its signature, and starts its installer, which ends Perli and
/// opens the new version. Running jobs would be cut off, so they must finish first, and none
/// may start until the install fails or Perli ends.
#[tauri::command]
async fn install_update(app: AppHandle, pending: State<'_, PendingUpdate>, jobs: State<'_, Jobs>) -> Result<(), String> {
    if !jobs.close() {
        return Err("Jobs are still running. Let them finish, then install the update.".into());
    }
    // A copy stays, so a failed download can be tried again.
    let update = pending.0.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let installed = match update {
        Some(update) => {
            // The installer runs with no window of its own, so Perli's sheet shows the download.
            let (mut done, mut said) = (0u64, u64::MAX);
            let on_chunk = |chunk: usize, total: Option<u64>| {
                done += chunk as u64;
                // Once a percent, or once a megabyte when the size is unknown.
                let step = total.map_or(done >> 20, |total| done * 100 / total.max(1));
                if step != said {
                    said = step;
                    let _ = app.emit("update-progress", (done, total));
                }
            };
            let finished = || {
                let _ = app.emit("update-downloaded", ());
            };
            update.download_and_install(on_chunk, finished).await.map_err(|error| error.to_string())
        }
        None => Err("No update is waiting. Check for updates first.".into()),
    };
    if installed.is_err() {
        jobs.reopen();
    }
    installed
}

/// Tags go through a database, which must not hold up the window.
async fn with_tags<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    async_runtime::spawn_blocking(work).await.map_err(|error| error.to_string())?
}

#[tauri::command]
async fn list_tags() -> Result<Vec<tags::Tag>, String> {
    with_tags(tags::all).await
}

#[tauri::command]
async fn create_tag(name: String, color: u8) -> Result<tags::Tag, String> {
    with_tags(move || tags::create(&name, color)).await
}

#[tauri::command]
async fn edit_tag(id: u32, name: String, color: u8) -> Result<(), String> {
    with_tags(move || tags::edit(id, &name, color)).await
}

/// Every tagged file here by path, with its tags, for a backup.
#[tauri::command]
async fn tagged_files() -> Result<Vec<(String, Box<[u32]>)>, String> {
    let files = with_tags(|| Ok(tags::every_file())).await?;
    Ok(files.into_iter().map(|(path, tags)| (path.to_string_lossy().into_owned(), tags)).collect())
}

/// Puts a backup's tags back on the files here, by path. Says how many files got them.
#[tauri::command]
async fn restore_tagged(files: Vec<(PathBuf, Vec<u32>)>) -> Result<usize, String> {
    with_tags(move || tags::restore(&files)).await
}

/// Asks the sync app to keep the selected rows on this device, or to free their space.
#[tauri::command]
async fn keep_on_device(selection: Selection, keep: bool, app: AppHandle, views: State<'_, Views>) -> Result<(), String> {
    let paths = views.read(&selection, folder::Listing::paths)?;
    // Perli's own cloud places keep a copy here, as a job with its card; a sync app's folders ask Windows.
    if paths.iter().any(|path| remote::is_remote(path)) {
        return jobs::start(&app, Job::KeepOffline { paths, keep }.into()).map(|_| ());
    }
    off_main(move || props::keep_on_device(&paths, keep)).await
}

/// The tags all the selected rows have.
#[tauri::command]
async fn common_tags(target: ShellTarget, views: State<'_, Views>) -> Result<Vec<u32>, String> {
    let paths = target.paths(&views).await?;
    with_tags(move || tags::common(&paths)).await
}

/// The rows whose names fit `pattern`.
#[tauri::command]
fn rows_matching(view: u32, request: u64, pattern: String, views: State<'_, Views>) -> Result<Vec<u32>, String> {
    let selection = Selection { view, request, rows: Vec::new(), ranges: Vec::new() };
    views.read(&selection, |listing, _| listing.matching(&pattern))
}

/// The rows that fit `filter`, for picking all of one kind, tag or day.
#[tauri::command]
fn rows_where(view: u32, request: u64, filter: folder::Filter, views: State<'_, Views>) -> Result<Vec<u32>, String> {
    let selection = Selection { view, request, rows: Vec::new(), ranges: Vec::new() };
    views.read(&selection, |listing, _| listing.fitting(&filter))
}

/// What git says of `folder`'s rows and its branch, or nothing outside a repository.
#[tauri::command]
/// `fresh` asks git past what it said for the same index and rows.
async fn git_status(folder: String, fresh: bool) -> Result<Option<git::Status>, String> {
    blocking(move || Ok(git::status(Path::new(&folder), fresh))).await
}

/// Git asked again for `folder`, for what changed deep inside it, or nothing while it isn't time.
#[tauri::command]
async fn git_recheck(folder: String) -> Result<Option<git::Status>, String> {
    blocking(move || Ok(git::recheck(Path::new(&folder)))).await
}

/// The two listings of compared panes, as `work` needs them.
fn compared_pair<T>(views: &Views, one: (u32, u64), two: (u32, u64), work: impl FnOnce(&folder::Listing, &folder::Listing) -> T) -> Result<T, String> {
    let views = views.0.read().unwrap_or_else(|error| error.into_inner());
    let listing = |(id, request): (u32, u64)| views.get(&id).and_then(|view| view.listing(request)).ok_or("This folder is no longer open");
    Ok(work(listing(one)?, listing(two)?))
}

/// How each row of one pane stands against the other pane's rows, one `folder::Mark` a row. With
/// `content`, files alike in size stand by their bytes.
#[tauri::command]
fn compared(view: u32, request: u64, other: u32, other_request: u64, content: bool, views: State<'_, Views>) -> Result<Response, String> {
    compared_pair(&views, (view, request), (other, other_request), |mine, theirs| Response::new(mine.compared(theirs, content)))
}

/// What the bar of compared panes says of one: its counts, the names of rows with a mark in
/// `hide` for it to leave out, and what sets its folders apart.
#[tauri::command]
fn compare_summary(
    view: u32,
    request: u64,
    other: u32,
    other_request: u64,
    content: bool,
    hide: Vec<u8>,
    views: State<'_, Views>,
) -> Result<folder::Summary, String> {
    compared_pair(&views, (view, request), (other, other_request), |mine, theirs| mine.compare_summary(theirs, content, &hide))
}

/// Learns, for a while, what the marks of two compared panes wait on: what folders on both sides
/// hold and, with `content`, what files hold. How many pairs it settled, for the marks to be asked
/// for again; none once a newer round took over.
#[tauri::command]
async fn compare_settle(view: u32, request: u64, other: u32, other_request: u64, content: bool, views: State<'_, Views>) -> Result<usize, String> {
    let (pairs, sight) = compared_pair(&views, (view, request), (other, other_request), |mine, theirs| {
        let mut pairs = mine.unsettled(theirs, content);
        // Folders on both sides are the same pairs; files or folders shown only over there aren't.
        let known: std::collections::HashSet<String> = pairs.iter().map(|pair| pair.theirs.path.to_string_lossy().to_lowercase()).collect();
        let theirs_too = theirs.unsettled(mine, content).into_iter().filter(|pair| !known.contains(&pair.mine.path.to_string_lossy().to_lowercase()));
        pairs.extend(theirs_too.map(|pair| compare::Pair { mine: pair.theirs, theirs: pair.mine, folder: pair.folder }));
        (pairs, mine.sight().either(theirs.sight()))
    })?;
    let round = compare::round(view, other);
    blocking(move || Ok(compare::settle(pairs, content, sight, (view, other), round))).await
}

/// Walks compared folders already known again, for a while, for what changed deeper down. How many
/// pairs it found changed, for the marks to be asked for again.
#[tauri::command]
async fn compare_freshen(view: u32, request: u64, other: u32, other_request: u64, content: bool, views: State<'_, Views>) -> Result<usize, String> {
    let (pairs, sight) = compared_pair(&views, (view, request), (other, other_request), |mine, theirs| (mine.folder_twins(theirs), mine.sight().either(theirs.sight())))?;
    let round = compare::round(view, other);
    blocking(move || Ok(compare::freshen(pairs, content, sight, (view, other), round))).await
}

/// The first of `names` among a view's rows, in any case: which of them, and its row. Compared
/// panes scroll together by it.
#[tauri::command]
fn row_named(view: u32, request: u64, names: Vec<String>, views: State<'_, Views>) -> Result<Option<(usize, u32)>, String> {
    let selection = Selection { view, request, rows: Vec::new(), ranges: Vec::new() };
    views.read(&selection, |listing, _| listing.row_named(&names))
}

/// Stops learning for the marks of two panes, as their compare ended.
#[tauri::command]
fn compare_stop(view: u32, other: u32) {
    compare::round(view, other);
    compare::forget_folders();
}

/// How many rows fit `filter`, to tell a folder of songs or pictures by.
#[tauri::command]
fn count_where(view: u32, request: u64, filter: folder::Filter, views: State<'_, Views>) -> Result<usize, String> {
    let selection = Selection { view, request, rows: Vec::new(), ranges: Vec::new() };
    views.read(&selection, |listing, _| listing.fitting(&filter).len())
}

/// The column of a ZIP's rows that shows how small each is packed.
const PACKED: &str = "zip:packed";

/// What the extra columns show for `rows`, such as a song's artist or when a picture was taken.
#[tauri::command]
async fn row_props(view: u32, request: u64, rows: Vec<u32>, names: Vec<String>, views: State<'_, Views>) -> Result<Vec<Vec<Option<String>>>, String> {
    let (paths, packed) = views.read(&Selection { view, request, rows, ranges: Vec::new() }, |listing, rows| {
        (listing.row_paths(rows), listing.packed(rows))
    })?;
    blocking(move || {
        let mut values = preview::props_of(&paths, &names);
        // A ZIP's rows know their packed size, which no Windows property holds.
        for at in (0..names.len()).filter(|&at| names[at] == PACKED) {
            for (row, value) in values.iter_mut().enumerate() {
                value[at] = packed[row].map(|bytes| bytes.to_string());
            }
        }
        Ok(values)
    })
    .await
}

/// The most pictures the cover picker offers. A folder with more is better served by Browse.
const MOST_COVER_CHOICES: usize = 200;

/// How many entries of a folder its tile's fingerprint looks at.
const FOLDER_KINDS_LOOKED_AT: usize = 400;

/// A few pictures right inside `path`, for a folder tile to show a stack of, or up to `most`
/// for the cover picker.
#[tauri::command]
async fn folder_pictures(path: PathBuf, most: Option<usize>) -> Result<Vec<PathBuf>, String> {
    let most = most.unwrap_or(FOLDER_STACK).min(MOST_COVER_CHOICES);
    blocking(move || Ok(folder::pictures_in(&path, most))).await
}

/// How many of each kind of thing are right inside `path`, most first, for a folder tile.
#[tauri::command]
async fn folder_kinds(path: PathBuf) -> Result<Vec<(String, u32)>, String> {
    blocking(move || Ok(folder::kinds_in(&path, FOLDER_KINDS_LOOKED_AT))).await
}

/// After how many days Storage Sense empties the Recycle Bin, when it is on and set to.
#[tauri::command]
fn bin_clean_days() -> Option<u32> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    const POLICY: &str = r"Software\Microsoft\Windows\CurrentVersion\StorageSense\Parameters\StoragePolicy";
    let number = |name: &str| {
        let bytes = registry::read_value(HKEY_CURRENT_USER, POLICY, Some(name), RRF_RT_REG_DWORD)?;
        Some(u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?))
    };
    // "01" turns Storage Sense on, "08" lets it empty the bin, "256" is after how many days.
    let on = number("01") == Some(1) && number("08") != Some(0);
    number("256").filter(|&days| on && days > 0)
}

/// Adds up the folders in `path`, and says so as totals come in.
#[tauri::command]
fn scan_sizes(view: u32, path: PathBuf, scans: State<'_, Scans>, app: AppHandle) {
    scans.start(view, path, move || {
        let _ = app.emit("sizes-grew", view);
    });
}

/// Experimental: makes another app's Open or Save dialog go to `folder`. Answers with its title.
#[tauri::command]
async fn send_to_file_dialog(folder: PathBuf) -> Result<String, String> {
    blocking(move || filedialog::go_to(&folder)).await
}

/// What the disk map hears as a folder is weighed.
#[derive(Clone, Serialize)]
struct MapGrew {
    ticket: u32,
    cells: Vec<sizes::Cell>,
    done: bool,
}

/// Weighs everything right inside `path` for the disk map. `ticket` comes back with each answer,
/// so the map can tell them from those of a folder it has left.
#[tauri::command]
fn map_folder(path: PathBuf, ticket: u32, app: AppHandle) {
    sizes::map(path, move |cells, done| {
        let _ = app.emit("map-grew", MapGrew { ticket, cells, done });
    });
}

#[tauri::command]
fn stop_map() {
    sizes::stop_map();
}

/// What `path` holds with all the bytes under each, from the search index at once. None when the
/// index is off or doesn't list its drive yet.
#[tauri::command]
async fn listed_parts(path: PathBuf) -> Result<Option<Vec<sizes::Cell>>, String> {
    blocking(move || Ok(sizes::listed_parts(&path))).await
}

/// What the Time river hears as a folder is counted.
#[derive(Clone, Serialize)]
struct RiverGrew {
    ticket: u32,
    quarters: sizes::Quarters,
    done: bool,
}

/// Counts every file under `path` by the quarter hour it last changed, for the Time river.
#[tauri::command]
fn river(path: PathBuf, ticket: u32, show_hidden: bool, show_system: bool, app: AppHandle) {
    sizes::river(path, folder::Sight { hidden: show_hidden, system: show_system }, move |quarters, done| {
        let _ = app.emit("river-grew", RiverGrew { ticket, quarters, done });
    });
}

#[tauri::command]
fn stop_river() {
    sizes::stop_river();
}

/// The files right inside `path` that last changed from `from` up to `to`, in milliseconds since
/// 1970, newest first and at most 40, for the Time river's day journal. Hidden ones stay out.
#[tauri::command]
fn changed_between(path: PathBuf, from: i64, to: i64) -> Vec<String> {
    let mut found: Vec<(i64, String)> = Vec::new();
    let _ = ops::sys::each_entry(&ops::sys::extended(&path.join("*")), |data| {
        let Some(entry) = folder::Entry::from_find_data(data) else { return };
        let at = (entry.modified() / 10_000) as i64 - 11_644_473_600_000;
        let shown = folder::Sight { hidden: false, system: false }.shows(&entry);
        if shown && !ops::sys::Stat::from_find_data(data).is_folder() && (from..to).contains(&at) {
            found.push((at, entry.file_name().to_string_lossy().into_owned()));
        }
    });
    found.sort_unstable_by(|a, b| b.cmp(a));
    found.into_iter().take(40).map(|(_, name)| name).collect()
}

/// A file of a set of twins: copies with the same content, or pictures that look alike.
#[derive(Serialize)]
struct Twin {
    path: PathBuf,
    bytes: u64,
    /// Milliseconds since 1970.
    modified: i64,
    /// How sharp a picture is, higher sharper. Only pictures that look alike say.
    sharp: Option<f32>,
}

/// A file as Twins saw it.
#[derive(Deserialize)]
struct SeenTwin {
    path: PathBuf,
    bytes: u64,
    /// Milliseconds since 1970.
    modified: i64,
}

/// For each of `files`, nothing if it is gone, else whether it is still the file Twins saw: a
/// plain file of the same size and time. Twins cleans only by files that are, and counts the gone
/// ones as freed.
#[tauri::command]
async fn twins_now(files: Vec<SeenTwin>) -> Result<Vec<Option<bool>>, String> {
    blocking(move || Ok(files.iter().map(twin_now).collect())).await
}

fn twin_now(file: &SeenTwin) -> Option<bool> {
    let meta = match std::fs::symlink_metadata(&file.path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(_) => return Some(false),
    };
    let ms = meta.modified().ok().and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok()).map(|since| since.as_millis() as i64);
    Some(meta.is_file() && meta.len() == file.bytes && ms == Some(file.modified))
}

/// The look for twins under way, which a new look or `stop_twins` stops.
static TWINS: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);
/// The checksum lane of a look for twins, apart from every view's.
const TWINS_LANE: u32 = 0x4000_0000;

/// Files under `paths` with the same content as another, or with `photos` the pictures that look
/// alike, in sets, across all of them. Hidden and system files stay out.
#[tauri::command]
async fn find_twins(paths: Vec<PathBuf>, photos: bool) -> Result<Vec<Vec<Twin>>, String> {
    let stop = Arc::new(AtomicBool::new(false));
    if let Some(old) = TWINS.lock().unwrap_or_else(PoisonError::into_inner).replace(stop.clone()) {
        old.store(true, Ordering::SeqCst);
    }
    let ms = |ticks: u64| (ticks / 10_000) as i64 - 11_644_473_600_000;
    blocking(move || {
        let stopped = || stop.load(Ordering::SeqCst);
        let sets = if photos {
            looks::alike(&paths, &stopped)
                .into_iter()
                .map(|set| set.into_iter().map(|seen| Twin { path: seen.path, bytes: seen.bytes, modified: ms(seen.modified), sharp: Some(seen.look.sharp) }).collect())
                .collect()
        } else {
            let sight = folder::Sight { hidden: false, system: false };
            copies::find(&paths, true, sight, TWINS_LANE, &stopped, &|| ())
                .copy_sets()
                .into_iter()
                .map(|set| set.into_iter().map(|(path, bytes, modified)| Twin { path, bytes, modified: ms(modified), sharp: None }).collect())
                .collect()
        };
        if stopped() {
            return Err("Stopped".into());
        }
        Ok(sets)
    })
    .await
}

#[tauri::command]
fn stop_twins() {
    if let Some(stop) = TWINS.lock().unwrap_or_else(PoisonError::into_inner).take() {
        stop.store(true, Ordering::SeqCst);
    }
}

/// A tagged file under a folder, with its tags, for the Tags lens of Space.
#[derive(Serialize)]
struct TaggedFile {
    path: String,
    tags: Box<[u32]>,
}

/// Every tagged file under `root`, or everywhere when it is empty.
#[tauri::command]
async fn tagged_under(root: String) -> Result<Vec<TaggedFile>, String> {
    with_tags(move || {
        let low = root.to_lowercase();
        let low = if low.is_empty() || low.ends_with('\\') { low } else { format!("{low}\\") };
        Ok(tags::every_file()
            .into_iter()
            .map(|(path, tags)| TaggedFile { path: path.to_string_lossy().into_owned(), tags })
            .filter(|file| file.path.to_lowercase().starts_with(&low))
            .collect())
    })
    .await
}

/// When a folder last gained or lost an item, in FILETIME ticks, so Space can tell a download landed.
#[tauri::command]
async fn folder_stamp(path: PathBuf) -> Result<u64, String> {
    blocking(move || ops::sys::stamp(&path).map(|(_, modified, _)| modified).map_err(|error| error.message())).await
}

const NO_MAP_PICTURE: &str = "The picture of the map didn't come through";

/// A picture of Space saved as a PNG in a folder, under the lowest free name. The body is the
/// folder's length as a little-endian u32, the folder in UTF-8, the name's length and the name
/// the same way, then the PNG. Answers the new file's path.
#[tauri::command]
async fn save_space_picture(request: tauri::ipc::Request<'_>) -> Result<String, String> {
    let tauri::ipc::InvokeBody::Raw(body) = request.body() else {
        return Err(NO_MAP_PICTURE.into());
    };
    /// The text at `at` and where the next part starts.
    fn text_at(body: &[u8], at: usize) -> Option<(String, usize)> {
        let length = u32::from_le_bytes(body.get(at..at + 4)?.try_into().ok()?) as usize;
        let end = at.checked_add(4)?.checked_add(length)?;
        Some((std::str::from_utf8(body.get(at + 4..end)?).ok()?.to_string(), end))
    }
    let (folder, at) = text_at(body, 0).ok_or(NO_MAP_PICTURE)?;
    let (name, at) = text_at(body, at).ok_or(NO_MAP_PICTURE)?;
    // A name is one file in the folder, never a way out of it.
    if name.is_empty() || name.contains(['\\', '/', ':']) || name.contains("..") {
        return Err(NO_MAP_PICTURE.into());
    }
    let png = body[at..].to_vec();
    if !png.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err("Only a PNG picture can be saved".into());
    }
    blocking(move || {
        let folder = PathBuf::from(folder);
        let path = ops::free_name(&folder, &name, ".png");
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&path).map_err(|error| error.to_string())?;
        std::io::Write::write_all(&mut file, &png).map_err(|error| {
            drop(file);
            let _ = std::fs::remove_file(&path);
            error.to_string()
        })?;
        Ok(path.to_string_lossy().into_owned())
    })
    .await
}

#[tauri::command]
fn stop_sizes(scans: State<'_, Scans>) {
    scans.stop_all();
    sizes::forget();
}

#[tauri::command]
fn drop_choices(folder: PathBuf, drags: State<'_, Arc<Drags>>) -> Vec<DropAction> {
    drags.choices(&folder)
}

#[tauri::command]
async fn own_templates() -> Vec<templates::Own> {
    templates::own_names()
}

/// The folders inside one, for a path crumb's menu, and with `files` its files after them.
#[tauri::command]
async fn subfolders(path: PathBuf, show_hidden: bool, show_system: bool, files: Option<bool>) -> Result<Vec<(String, bool)>, String> {
    let sight = folder::Sight { hidden: show_hidden, system: show_system };
    blocking(move || folder::subfolders(&path, sight, files.unwrap_or(false)).map_err(|error| error.to_string())).await
}

#[tauri::command]
fn templates_folder() -> Result<PathBuf, String> {
    templates::own_folder()
}

/// How many items, and how big, the drop waiting for an answer holds, for the ask before a delete.
#[tauri::command]
async fn measure_drop(id: u64, drags: State<'_, Arc<Drags>>) -> Result<Measured, String> {
    measure(drags.waiting(id)).await
}

/// Lets go of a drop the user said no to: a Shift-drop's delete or the right drop's menu.
#[tauri::command]
fn forget_drop(id: u64, drags: State<'_, Arc<Drags>>) {
    drags.forget(id);
}

/// Whether Space is held, for a drag resting on a folder to open it at once. A drag holds the
/// mouse and keys while it runs, so the page hears no key of its own.
#[tauri::command]
fn space_down() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_SPACE};
    let state = unsafe { GetAsyncKeyState(i32::from(VK_SPACE.0)) };
    state < 0
}

#[tauri::command]
async fn set_drop_target(folder: Option<PathBuf>, drags: State<'_, Arc<Drags>>) -> Result<(), String> {
    drags.aim(folder);
    Ok(())
}

/// The files of the last drop, for the shelf to keep. Nothing moves.
#[tauri::command]
fn shelve_drop(drags: State<'_, Arc<Drags>>) -> Vec<String> {
    drags.shelve().iter().map(|path| path.to_string_lossy().into_owned()).collect()
}

/// Which of `paths` are still there, so the shelf can drop what has gone.
#[tauri::command]
async fn paths_exist(paths: Vec<PathBuf>) -> Vec<bool> {
    paths.iter().map(|path| path.exists()).collect()
}

/// The paths behind the selected rows, for the shelf and for copying as text.
#[tauri::command]
async fn selection_paths(selection: Selection, views: State<'_, Views>) -> Result<Vec<String>, String> {
    let paths = views.read(&selection, folder::Listing::paths)?;
    Ok(paths.iter().map(|path| path.to_string_lossy().into_owned()).collect())
}

/// Windows' drag loop must run on the main thread, and not inside this call from the web view.
#[tauri::command]
async fn start_drag(selection: Selection, views: State<'_, Views>, app: AppHandle) -> Result<(), String> {
    let paths = on_disk(views.read(&selection, folder::Listing::paths)?).await?;
    drag_out(paths, app).await
}

/// Windows' Share sheet for the selected items, over the window that asked.
#[tauri::command]
async fn share_items(target: ShellTarget, views: State<'_, Views>, window: tauri::WebviewWindow) -> Result<(), String> {
    let paths = target.paths(&views).await?;
    let owner = window.hwnd().map_err(|error| error.to_string())?.0 as isize;
    let items = off_main(move || share::items(&paths)).await?;
    let (finished, result) = mpsc::channel();
    window
        .run_on_main_thread(move || {
            let _ = finished.send(share::show(items, owner));
        })
        .map_err(|error| error.to_string())?;
    off_main(move || result.recv().unwrap_or(Ok(()))).await
}

/// A drag of files off the shelf, which Windows runs like any other.
#[tauri::command]
async fn start_drag_paths(paths: Vec<PathBuf>, app: AppHandle) -> Result<(), String> {
    drag_out(on_disk(paths).await?, app).await
}

async fn drag_out(paths: Vec<PathBuf>, app: AppHandle) -> Result<(), String> {
    let main = jobs::owner(&app);
    let (finished, result) = mpsc::channel();
    app.run_on_main_thread(move || {
        let _ = finished.send(drag::start(&paths, main));
    })
    .map_err(|error| error.to_string())?;
    off_main(move || result.recv().unwrap_or(Ok(()))).await
}

#[tauri::command]
async fn clipboard_text() -> Result<String, String> {
    async_runtime::spawn_blocking(shell::clipboard_text)
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.message())
}

/// Windows' dialog, which runs until the user closes it.
#[tauri::command]
async fn map_drive(app: AppHandle) -> Result<(), String> {
    let owner = jobs::owner(&app);
    off_main(move || network::map_drive(owner)).await
}

/// Windows' dialog, which runs until the user closes it.
#[tauri::command]
async fn disconnect_drive(app: AppHandle) -> Result<(), String> {
    let owner = jobs::owner(&app);
    off_main(move || network::disconnect_drive(owner)).await
}

/// Free drive letters and the network drives mapped now.
#[tauri::command]
async fn drive_letters() -> Result<network::Letters, String> {
    off_main(|| Ok(network::drive_letters())).await
}

/// Runs until the server answers, or until the user closes Windows' sign-in window.
#[tauri::command]
async fn map_network_drive(letter: String, remote: String, remember: bool, app: AppHandle) -> Result<(), String> {
    let owner = jobs::owner(&app);
    off_main(move || network::map(&letter, &remote, remember, owner)).await
}

#[tauri::command]
async fn unmap_drive(letter: String) -> Result<(), String> {
    off_main(move || network::unmap(&letter)).await
}

/// The `names` that fit `query`, best first, by the matcher a folder search uses.
#[tauri::command]
fn rank_names(query: String, names: Vec<String>) -> Vec<u32> {
    search::rank(&query, &names)
}

#[tauri::command]
fn is_default_app() -> bool {
    default_app::is_on()
}

#[tauri::command]
async fn set_default_app(on: bool) -> Result<(), String> {
    off_main(move || default_app::set(on)).await
}

/// Brings the window to the front for a folder another start handed over.
#[tauri::command]
fn come_forward(window: tauri::WebviewWindow, resting: State<'_, rest::Resting>) {
    rest::wake(&resting);
    let _ = window.show();
    let _ = window.unminimize();
    let _ = window.set_focus();
}

/// One more Perli, with a window of its own.
fn window_command() -> Result<Command, String> {
    let mut start = Command::new(std::env::current_exe().map_err(|error| error.to_string())?);
    start.arg("--new-window");
    Ok(start)
}

/// Starts one more Perli with a window of its own, for those who want each folder in one. With
/// `moved`, the window takes a whole tab from this one instead, written to a file it reads once.
/// Gives the new Perli's process number, which reaches its window once it is up.
#[tauri::command]
fn open_window(folder: String, select: Vec<String>, moved: Option<String>) -> Result<u32, String> {
    let mut start = window_command()?;
    if let Some(moved) = moved {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|since| since.as_nanos()).unwrap_or_default();
        let file = session::data_file(&format!("moved-{stamp}.json")).ok_or("No folder for app data")?;
        session::write(&file, &moved).map_err(|error| error.to_string())?;
        start.arg("--tab").arg(&file);
    } else if select.is_empty() {
        start.arg("--directory").arg(&folder);
    }
    for name in &select {
        start.arg("--select").arg(Path::new(&folder).join(name));
    }
    start.spawn().map(|child| child.id()).map_err(|error| error.to_string())
}

/// What a later start, or another window, asks to open goes to the UI, or waits till it listens.
fn deliver(app: &AppHandle, ask: launch::Ask) {
    // Held while sending, so an ask can't slip between the UI's take and its event.
    let inbox = app.state::<Inbox>();
    let mut inbox = inbox.0.lock().unwrap();
    match inbox.as_mut() {
        Some(waiting) => waiting.push(ask),
        None => drop(app.emit("open-asked", ask)),
    }
}

/// How long Perli answers for the Explorer window another app expects after it asks Windows to
/// show a file in its folder. The ask comes well within this.
const POSING_TIME: Duration = Duration::from_secs(10);
/// How long after the start the tags of deleted files are dropped.
const TAG_SWEEP_AFTER: Duration = Duration::from_secs(60);

/// Passes on what another app wants selected in `folder`, to the Perli that holds the door. That
/// can be this one, whose door opens a moment after it starts.
fn pose_for(folder: String) {
    explorer::pose(&folder, POSING_TIME, |paths| {
        let names = paths.iter().filter_map(|path| Path::new(path).file_name());
        let select = names.map(|name| name.to_string_lossy().into_owned()).collect();
        let ask = launch::Ask { folder: Some(folder.clone()), select, ..Default::default() };
        for _ in 0..50 {
            if launch::hand_off(&ask) {
                return;
            }
            thread::sleep(Duration::from_millis(100));
        }
    });
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // The journal helper, in its admin-only copy or as Windows asked admin for, does its part
    // before anything else of Perli starts.
    if let Some(asked) = args.first().filter(|asked| [journal::RUN, journal::SET_UP, journal::TAKE_AWAY].contains(&asked.as_str())) {
        std::process::exit(journal::helper(asked));
    }
    if args.first().map(String::as_str) == Some(journal::OFF) {
        std::process::exit(i32::from(journal::off().is_err()));
    }
    if args.first().map(String::as_str) == Some(default_app::RESTORE_ARGUMENT) {
        let _ = default_app::set(false);
        return;
    }
    crash::install();
    // Everything down to the door runs before any window or web view loads, so a start that
    // only passes a folder on is over in a moment.
    let ask = match launch::Ask::parse(&args).settle() {
        Ok(ask) => ask,
        Err(place) => return explorer::open(&place),
    };
    // Only a Perli that opens folders for Windows is ever asked to select a file this way.
    let posed = ask.plain_folder().filter(|_| !ask.new_window && default_app::is_on()).map(str::to_string);
    let door = if ask.new_window { None } else { launch::Door::claim() };
    if door.is_none() && !ask.new_window && launch::hand_off(&ask) {
        if let Some(posed) = posed {
            pose_for(posed);
        }
        return;
    }
    if let Some(folder) = posed {
        thread::spawn(move || pose_for(folder));
    }
    thread::spawn(default_app::heal);
    parts::start_sweep();
    // Once the start is long over, so it never competes with it.
    thread::spawn(|| {
        thread::sleep(TAG_SWEEP_AFTER);
        tags::sweep();
    });
    let start = Start::read(ask);
    let preload = start.first_folder().map(|(path, order)| {
        let reader = path.clone();
        (
            path,
            thread::spawn(move || folder::Listing::read(&reader, order)),
        )
    });

    tauri::Builder::default()
        // The UI saves the session and then closes the window, unless it holds the close back
        // because jobs are running. A frozen UI does neither, so the window goes anyway.
        .on_window_event(|window, event| {
            // The film's small window closes at once, and goes with the main one.
            if window.label() != "main" {
                return;
            }
            if let WindowEvent::Destroyed = event {
                if let Some(mini) = window.app_handle().get_webview_window(mini::LABEL) {
                    let _ = mini.destroy();
                }
            }
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let request = window.state::<Closing>().ask();
                let _ = window.emit("close-asked", request);
                let window = window.clone();
                thread::spawn(move || {
                    thread::sleep(CLOSE_LIMIT);
                    if !window.state::<Closing>().holds(request) {
                        let _ = window.destroy();
                    }
                });
            }
        })
        .manage(start)
        .manage(Views::default())
        .manage(Jobs::loading_history())
        .manage(Closing::default())
        .manage(rest::Resting::default())
        .manage(Inbox::default())
        .manage(PendingUpdate::default())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(Watches::default())
        .manage(Arc::new(Drags::default()))
        .manage(Searches::default())
        .manage(Scans::default())
        .manage(midi::Streams::default())
        .manage(midi::Songs::default())
        .manage(mini::Handed::default())
        // A MIDI song as it is made, which the window streams by number from `song://`.
        .register_asynchronous_uri_scheme_protocol("song", |context, request, responder| {
            let number = request.uri().path().trim_start_matches('/').parse().ok();
            let stream = number.and_then(|number| context.app_handle().state::<midi::Streams>().get(number));
            let range = request.headers().get("range").and_then(|range| range.to_str().ok()).map(str::to_string);
            // Waits for the part asked for to be made, so off the window's thread.
            std::thread::spawn(move || match stream {
                Some(stream) => responder.respond(stream.answer(range.as_deref())),
                None => responder.respond(tauri::http::Response::builder().status(404).body(Vec::new()).unwrap()),
            });
        })
        .manage(Preload(Mutex::new(preload)))
        .setup(move |app| {
            // What earlier drags out of a ZIP left behind, then what this run's drags leave.
            let _ = std::fs::remove_dir_all(std::env::temp_dir().join(DRAG_FOLDER));
            std::thread::spawn(|| loop {
                std::thread::sleep(DRAG_SWEEP_GAP);
                sweep_drags(&std::env::temp_dir().join(DRAG_FOLDER), DRAG_KEEP);
            });
            if let Some(door) = door {
                rest::answer(app.handle(), door);
            }
            watch::start(app.handle().clone());
            if let Some(main) = app.get_webview_window("main") {
                if let Err(error) = tearoff::mark(&main) {
                    eprintln!("Tabs can't come to this window from others: {error}");
                }
            }
            let (events, drags) = (app.handle().clone(), app.state::<Arc<Drags>>().inner().clone());
            drag::attach(jobs::owner(app.handle()), drags, move |event| {
                let _ = events.emit("file-drag", event);
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            start_state,
            cloud_places,
            add_s3,
            test_server,
            add_server,
            sign_in_cloud,
            cancel_sign_in,
            rename_place,
            remove_place,
            reorder_places,
            set_cloud_pdf,
            cloud_about,
            phone_import_plan,
            phone_mark_imported,
            share_link,
            cloud_versions,
            bring_back,
            restore_cold,
            journal_status,
            set_journal,
            sync_pairs,
            save_sync_pair,
            remove_sync_pair,
            sync_preview,
            asks_waiting,
            save_session,
            forget_session,
            restore_windows,
            reopen_window,
            list_places,
            list_games,
            picture_words,
            share_items,
            previous_versions,
            open_version,
            save_version,
            play_game,
            remove_game,
            game_size,
            game_backup_folder,
            drive_space,
            type_names,
            expand_path,
            is_file,
            open_folder,
            arrange_view,
            reload_view,
            start_job,
            undo_job,
            redo_job,
            undo_state,
            activity,
            shelve_drop,
            selection_paths,
            paths_exist,
            start_drag_paths,
            hold_close,
            rest::rest,
            crash::note_problem,
            crash::problem_log,
            cancel_jobs_and_close,
            pause_job,
            resume_job,
            cancel_job,
            answer_job,
            measure_selection,
            check_renames,
            row_facts,
            rename_facts,
            bin_summary,
            set_clipboard,
            cancel_cut,
            clipboard_sequence,
            clipboard_can_paste,
            clipboard_has_content,
            clipboard_has_files,
            bin_usage,
            set_job_options,
            set_index_options,
            index_status,
            rebuild_index,
            start_job_now,
            take_sweep_report,
            rows,
            find_row,
            close_view,
            place_snap_area,
            open_file,
            apps_for,
            apps_for_paths,
            open_paths_with,
            open_paths_with_exe,
            eject_drive,
            mount_image,
            quick_access_pins,
            unlock_drive,
            write_settings_file,
            read_settings_file,
            choose_app_for,
            open_with,
            choose_app,
            item_facts,
            set_attributes,
            measure_paths,
            path_properties,
            path_checksum,
            path_users,
            send_targets,
            send_to,
            show_shell_menu,
            show_properties,
            open_terminal,
            terminals,
            new_types,
            file_users,
            thumbnail,
            big_picture,
            unlock_zip,
            archive_cache_size,
            clear_archive_cache,
            picture_size,
            picture_aspects,
            archive_text,
            archive_password,
            archive_test,
            drag_entry,
            compare_summary,
            compare_settle,
            compare_stop,
            row_named,
            mail_attachment,
            read_mail,
            audio_peaks,
            beside_text,
            mini::mini_open,
            tearoff::perli_window_at,
            tearoff::send_tab,
            tearoff::other_windows,
            tearoff::ask_for_tabs,
            tearoff::set_workspace,
            tearoff::workspace_windows,
            tearoff::show_window,
            tearoff::bring_workspace,
            tearoff::send_workspace,
            tearoff::select_in_window,
            tearoff::ghost_show,
            tearoff::ghost_move,
            tearoff::ghost_hide,
            jobs_running,
            mini::mini_take,
            mini::mini_fit,
            save_frame,
            save_pdf_copy,
            stage_pdf,
            picture_file,
            preview_row,
            archive_picture,
            office_read,
            office_picture,
            office_forget,
            previewer_open,
            previewer_place,
            previewer_snapshot,
            previewer_close,
            book_chapter,
            model_file,
            open_streamed,
            font_face,
            font_installed,
            file_seen,
            wallpaper_now,
            install_font,
            db_count,
            db_rows,
            db_query,
            song_audio,
            song_info,
            song_notes,
            song_overview,
            forget_song,
            open_audio,
            aiff_audio,
            cover,
            open_link,
            row_properties,
            checksum,
            peek_text,
            whole_text,
            peek_folder,
            recent_files,
            forget_recent,
            reachable,
            check_update,
            install_update,
            set_drop_target,
            space_down,
            list_tags,
            create_tag,
            edit_tag,
            tagged_files,
            restore_tagged,
            keep_on_device,
            common_tags,
            rows_matching,
            rows_where,
            compared,
            git_status,
            count_where,
            row_props,
            folder_pictures,
            folder_kinds,
            bin_clean_days,
            selection_size,
            windows_accent,
            scan_sizes,
            stop_sizes,
            map_folder,
            listed_parts,
            send_to_file_dialog,
            stop_map,
            river,
            stop_river,
            changed_between,
            find_twins,
            stop_twins,
            twins_now,
            tagged_under,
            folder_stamp,
            save_space_picture,
            drop_choices,
            measure_drop,
            git_recheck,
            compare_freshen,
            forget_drop,
            own_templates,
            templates_folder,
            subfolders,
            start_drag,
            clipboard_text,
            map_drive,
            disconnect_drive,
            drive_letters,
            map_network_drive,
            unmap_drive,
            rank_names,
            is_default_app,
            set_default_app,
            come_forward,
            shell_menu_items,
            run_shell_item,
            open_window
        ])
        .run(tauri::generate_context!())
        .expect("failed to start Perli");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_twin_is_still_the_same_file_only_with_its_size_and_time() {
        let path = std::env::temp_dir().join(format!("perli-twin-now-{}.txt", std::process::id()));
        std::fs::write(&path, b"twelve bytes").unwrap();
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
        let seen = |bytes, modified| SeenTwin { path: path.clone(), bytes, modified };
        assert_eq!(twin_now(&seen(12, modified)), Some(true));
        assert_eq!(twin_now(&seen(13, modified)), Some(false));
        assert_eq!(twin_now(&seen(12, modified - 5000)), Some(false));
        std::fs::remove_file(&path).unwrap();
        assert_eq!(twin_now(&seen(12, modified)), None);
    }

    #[test]
    fn a_copy_out_of_a_zip_is_an_extract_and_nothing_lands_in_one() {
        use std::io::Write;
        let folder = std::env::temp_dir().join(format!("perli-copy-job-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let archive = folder.join("pack.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
        zip.start_file("docs/a.txt", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(b"alpha").unwrap();
        zip.finish().unwrap();
        let row = archive.join("docs").join("a.txt");

        let job = copy_job(vec![row.clone()], folder.clone());
        assert!(matches!(&job, Job::Unzip { archives, only, into: Some(into), .. }
            if archives == std::slice::from_ref(&archive) && only == &["docs/a.txt"] && into == &folder));
        assert!(matches!(copy_job(vec![archive.clone()], folder.clone()), Job::Copy { .. }));
        let other = folder.join("other.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&other).unwrap());
        zip.start_file("b.txt", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(b"beta").unwrap();
        zip.finish().unwrap();
        let several = copy_job(vec![row.clone(), other.join("b.txt"), archive.clone(), archive.join("docs")], folder.clone());
        let Job::Several { jobs } = &several else { panic!("one job per archive, then the copy") };
        assert!(matches!(&jobs[..], [
            Job::Unzip { archives: a, only: first, .. },
            Job::Unzip { archives: b, only: second, .. },
            Job::Copy { sources, .. },
        ] if a == std::slice::from_ref(&archive) && first == &["docs/a.txt", "docs"] && b == std::slice::from_ref(&other)
            && second == &["b.txt"] && sources == std::slice::from_ref(&archive)));
        assert_eq!(refuse_zipped(&[row]), Err(zipped::READ_ONLY.to_string()));
        assert_eq!(refuse_zipped(&[archive]), Ok(()));
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn attachments_of_a_mail_in_a_zip_come_from_a_real_copy() {
        use std::io::Write;
        let folder = std::env::temp_dir().join(format!("perli-zipped-mail-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let archive = folder.join("mails.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
        zip.start_file("note.eml", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(b"Subject: Hi\r\n\r\nHello\r\n").unwrap();
        zip.finish().unwrap();

        let task = Task::SaveAttachments { path: archive.join("note.eml"), folder: folder.to_string_lossy().into_owned(), only: None };
        let plan = task.plan(&Views::default(), &Drags::default()).unwrap().unwrap();
        let Job::Attachments { mail, .. } = plan.job else { panic!("expected an attachments job") };
        assert!(mail.is_file(), "{mail:?}");
        assert_eq!(mail.file_name(), Some(std::ffi::OsStr::new("note.eml")));
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_player_gets_a_real_file_for_a_song_in_a_zip() {
        use std::io::Write;
        let folder = std::env::temp_dir().join(format!("perli-media-path-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let archive = folder.join("pack.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
        zip.start_file("music/song.mp3", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(b"not really a song").unwrap();
        zip.finish().unwrap();

        // A queued song comes as its path, with no row behind it.
        let queued = archive.join("music").join("song.mp3");
        let path = async_runtime::block_on(media_path(&Views::default(), 0, 0, 0, Some(queued.clone()))).unwrap();
        assert_ne!(path, queued);
        assert_eq!(std::fs::read(&path).unwrap(), b"not really a song");
        // One outside a ZIP stays as it is.
        let plain = folder.join("plain.mp3");
        assert_eq!(async_runtime::block_on(media_path(&Views::default(), 0, 0, 0, Some(plain.clone()))).unwrap(), plain);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_folder_argument_survives_the_way_windows_quotes_a_drive() {
        assert_eq!(folder_argument("C:\"".into()), r"C:\");
        assert_eq!(folder_argument(r"C:\".into()), r"C:\");
        assert_eq!(folder_argument(r"D:\Some Folder".into()), r"D:\Some Folder");
    }

    #[test]
    fn an_answer_holds_only_its_own_request_and_older_ones() {
        let closing = Closing::default();
        let (older, newer) = (closing.ask(), closing.ask());

        closing.hold(older);
        assert!(closing.holds(older));
        assert!(!closing.holds(newer));

        closing.hold(newer);
        closing.hold(older);
        assert!(closing.holds(newer));
    }

    fn held(view: &View) -> Vec<u64> {
        view.snapshots
            .iter()
            .map(|snapshot| snapshot.request)
            .collect()
    }

    #[test]
    fn shown_snapshot_survives_a_dropped_result_and_a_failed_open() {
        let mut view = View::default();
        view.begin(1, 0);
        view.finish(1, folder::Listing::default(), None);

        // B finishes, but the UI starts C before accepting it, and C fails.
        view.begin(2, 1);
        view.finish(2, folder::Listing::default(), None);
        view.begin(3, 1);

        assert_eq!(held(&view), [1]);
    }

    #[test]
    fn a_drag_sweep_takes_only_old_folders() {
        let root = std::env::temp_dir().join(format!("perli-drag-sweep-{}", std::process::id()));
        let now = since_1970().as_nanos();
        let (old, new) = (root.join((now - 2_000_000_000).to_string()), root.join(now.to_string()));
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(old.join("a.txt"), "a").unwrap();

        sweep_drags(&root, Duration::from_secs(1));
        assert!(!old.exists());
        assert!(new.exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_read_starts_by_handing_back_what_the_shown_rows_watch() {
        let mut view = View::default();
        view.begin(1, 0);
        view.finish(1, folder::Listing::default(), Some(Watch::new([PathBuf::from(r"C:\shown")])));
        view.begin(2, 1);
        view.finish(2, folder::Listing::default(), Some(Watch::new([PathBuf::from(r"C:\dropped")])));

        // The UI never took B's rows, so C's start puts the watch back on A's folder.
        let back = view.begin(3, 1).expect("A's watch");
        assert!(back.same_folders(&Watch::new([PathBuf::from(r"C:\shown")])));
    }

    #[test]
    fn slower_older_read_is_not_stored() {
        let mut view = View::default();
        view.begin(1, 0);
        view.begin(2, 0);

        assert!(view.finish(2, folder::Listing::default(), None));
        assert!(!view.finish(1, folder::Listing::default(), None));
        assert_eq!(held(&view), [2]);
    }

    #[test]
    fn old_snapshot_stays_until_rows_of_the_new_one_are_asked_for() {
        let mut view = View::default();
        view.begin(1, 0);
        view.finish(1, folder::Listing::default(), None);
        view.begin(2, 1);
        view.finish(2, folder::Listing::default(), None);

        assert!(!view.replaced_by(1));
        assert!(view.replaced_by(2));

        view.drop_older_than(2);
        assert_eq!(held(&view), [2]);
    }
}
