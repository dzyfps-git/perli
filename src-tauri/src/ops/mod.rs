//! The file engine: copy, move, delete, recycle, restore and undo. It knows nothing about the
//! UI. A job talks to the outside through `Host`, and `Control` pauses or cancels it.

mod archive;
mod bin;
mod cloud;
mod edits;
mod incoming;
mod names;
mod rename;
mod replace;
mod shell;
pub mod sys;
mod transfer;
mod tree;
mod wallpaper;

#[cfg(test)]
mod tests;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::mem;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use serde::{Deserialize, Serialize};
use windows::core::{Error, Result};
use windows::Win32::Foundation::E_FAIL;

pub use archive::{safe as safe_relative, ticks_of as zip_ticks};
pub use bin::{limit as bin_limit, read as read_bin, BinItem};
pub use incoming::{offers_files, Incoming};
pub use names::{check as check_name, check_rename, check_renames, free as free_name};
pub use replace::{seen, sweep as sweep_kept, Seen};
pub use shell::{shell_item, Com};
pub use wallpaper::shown as wallpaper_shown;
#[cfg(test)]
pub use shell::write_shortcut;
pub use transfer::{is_temp_name, put_back, remove_leftovers};
pub use tree::measure;
pub(crate) use bin::user_sid;
pub use wallpaper::Screens;

/// One unit of work, run to the end by `run`.
pub enum Job {
    Copy { sources: Vec<PathBuf>, folder: PathBuf },
    Move { sources: Vec<PathBuf>, folder: PathBuf },
    Rename { path: PathBuf, name: String },
    /// Each path with its new name. One's new name may be another's old name.
    RenameAll { renames: Vec<(PathBuf, String)> },
    New { folder: PathBuf, directory: bool },
    /// A new folder in `folder`, called `name` if that works, with `sources` moved into it.
    Gather { sources: Vec<PathBuf>, folder: PathBuf, name: Option<String> },
    /// `named` means the user already named it, so nothing asks them to rename it.
    Template { folder: PathBuf, template: Template, named: bool },
    Shortcut { sources: Vec<PathBuf>, folder: PathBuf },
    /// A new archive beside the first source, its files locked with `password` if there is one
    /// and the format can lock. With `aes`, a ZIP's lock is AES-256 rather than ZipCrypto.
    Zip { sources: Vec<PathBuf>, level: ZipLevel, password: Option<String>, format: ArchiveFormat, aes: bool },
    /// Each archive beside itself, loose or in a new folder of its own. `smart` gives an archive
    /// its own folder only when more than one item sits at its top. With `only`, just that entry
    /// of each, a file or a folder with all it holds, lands beside the archive. With `into`, they land
    /// there instead, the way a copy out of a ZIP opened as a folder lands.
    Unzip { archives: Vec<PathBuf>, own_folder: bool, smart: bool, only: Vec<String>, password: Option<String>, into: Option<PathBuf> },
    /// Files dragged in with no paths of their own.
    Receive { incoming: Incoming, folder: PathBuf },
    Recycle { paths: Vec<PathBuf> },
    Delete { paths: Vec<PathBuf> },
    Restore { items: Vec<BinItem> },
    Purge { items: Vec<BinItem> },
    Empty,
    Undo { records: Vec<Done> },
    /// Text the user edited, written over the file it came from. `read` is how the file stood
    /// when they read it, which a change since is asked about.
    Save { path: PathBuf, bytes: Vec<u8>, read: Option<Seen> },
    Picture { paths: Vec<PathBuf>, edit: crate::picture::Edit, keep: crate::picture::Keep },
    Wallpaper { picture: PathBuf },
    /// A tag put on or taken off files. Only the files that change are undone.
    Tag { paths: Vec<PathBuf>, tag: u32, on: bool },
    DeleteTag { id: u32 },
    /// Every attachment of a mail file, or with `only` the one at that place, landed in `folder`
    /// as dragged files land.
    Attachments { mail: PathBuf, folder: PathBuf, only: Option<usize> },
    /// One after another under one card, such as rows of two archives and a folder copied at once.
    Several { jobs: Vec<Job> },
    /// A run of a sync pair: the two sides are compared first, then what differs goes over.
    Sync { pair: crate::sync::Pair },
    /// Files of a cloud place, and every file in its folders, kept on this PC or let go.
    KeepOffline { paths: Vec<PathBuf>, keep: bool },
}

/// What one item weighs on the bar beyond its bytes, as the window counts it.
const ITEM_WORK: u64 = 4096;

/// Each part's share of the bar, from what each weighs. One that can't be weighed gets the share
/// of an average one, and with none weighed each gets the same.
fn shares(weights: &[u64]) -> Vec<f64> {
    let known: Vec<f64> = weights.iter().filter(|&&weight| weight > 0).map(|&weight| weight as f64).collect();
    let average = if known.is_empty() { 1.0 } else { known.iter().sum::<f64>() / known.len() as f64 };
    let weights: Vec<f64> = weights.iter().map(|&weight| if weight > 0 { weight as f64 } else { average }).collect();
    let whole: f64 = weights.iter().sum();
    weights.iter().map(|weight| weight / whole).collect()
}

/// How hard a new archive squeezes its files.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum ZipLevel {
    /// Kept as they are, which is quickest for photos and films that squeeze no further.
    Store,
    Fast,
    #[default]
    Normal,
    Best,
}

/// What kind of archive a new one is.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
pub enum ArchiveFormat {
    #[default]
    #[serde(rename = "zip")]
    Zip,
    #[serde(rename = "7z")]
    SevenZ,
    #[serde(rename = "tar")]
    Tar,
    #[serde(rename = "tar.gz")]
    TarGz,
}

/// A new file of a type Windows knows, such as a blank spreadsheet.
#[derive(Clone, Debug, PartialEq)]
pub struct Template {
    /// The name before any number, such as "New Text Document".
    pub stem: String,
    /// Starts with a dot.
    pub extension: String,
    pub content: Content,
}

/// What a new file starts with.
#[derive(Clone, Debug, PartialEq)]
pub enum Content {
    Empty,
    Bytes(Vec<u8>),
    /// A blank document of that type, to copy.
    Copy(PathBuf),
    /// A folder to copy whole. Each `(token, text)` pair is filled in on the names inside it.
    Tree { folder: PathBuf, tokens: Vec<(String, String)> },
}

/// One change a job made, in a form that can be undone.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub enum Done {
    Created { path: PathBuf },
    Moved { from: PathBuf, to: PathBuf },
    Recycled { original: PathBuf, item: PathBuf },
    /// A file written over, whose old content is kept at `kept`.
    Replaced { path: PathBuf, kept: PathBuf },
    /// The desktop picture changed to `after`. `before` is each screen's picture until then.
    Wallpaper { before: Screens, after: PathBuf },
    /// `tag`, called `name` then, put on or taken off just these files. `keys` tell the files
    /// apart for the undo, since by then a path may name another file.
    Tagged { paths: Vec<PathBuf>, keys: Vec<crate::tags::FileKey>, tag: u32, name: String, on: bool },
    TagDeleted { removed: crate::tags::Removed },
    /// A deleted tag brought back, which deleting it again undoes.
    TagRevived { tag: crate::tags::Tag },
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub bytes: u64,
    pub total_bytes: u64,
    pub items: u64,
    pub total_items: u64,
    pub current: String,
    /// In a job of several parts, which one this is and how many there are. Each part counts
    /// from nothing. Both 0 in a job of one.
    pub part: u32,
    pub parts: u32,
    /// In a job of several parts, where this part starts on the bar and how much of it it has,
    /// each from 0 to 1, by what its files weigh.
    pub start: f64,
    pub share: f64,
}

/// What the job can do next. The UI shows one button for each it is offered.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Answer {
    Replace,
    KeepBoth,
    Merge,
    Skip,
    Retry,
    Elevate,
    Permanent,
    Cancel,
}

#[derive(Clone, Copy, Debug, Deserialize)]
pub struct Reply {
    pub answer: Answer,
    /// Use the same answer for every later case of this kind.
    pub all: bool,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Facts {
    pub size: u64,
    /// FILETIME ticks.
    pub modified: u64,
    pub folder: bool,
}

impl From<sys::Stat> for Facts {
    fn from(stat: sys::Stat) -> Self {
        Self {
            size: stat.size,
            modified: stat.modified,
            folder: stat.is_dir(),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum Question {
    #[serde(rename_all = "camelCase")]
    Conflict {
        name: String,
        source: Facts,
        target: Facts,
        /// The file coming in, when it is one on a disk, for its picture.
        source_path: Option<String>,
        target_path: String,
        /// Of everything picked for this job, how many names are taken where they are going,
        /// and how many are free. Both zero when the job never counted.
        clashes: u64,
        fresh: u64,
        choices: Vec<Answer>,
    },
    Problem {
        path: String,
        message: String,
        choices: Vec<Answer>,
    },
    NoBin {
        path: String,
        choices: Vec<Answer>,
    },
}

/// The world outside a job.
pub trait Host {
    fn progress(&self, progress: &Progress);
    fn ask(&self, question: Question) -> Reply;

    /// The window a UAC prompt belongs to.
    fn owner(&self) -> isize {
        0
    }

    /// The job is about to write partial files in `folder`. Called once for each folder.
    fn temp_folder(&self, _folder: &Path) {}

    /// The job is about to move `source` to `staged`, which then holds the only copy of it.
    fn staged(&self, _staged: &Path, _source: &Path) {}

    /// Reads each copied file back and compares it with its original.
    fn verify_copies(&self) -> bool {
        false
    }

    /// How many small files to copy at once. None goes by the drives.
    fn lanes(&self) -> Option<usize> {
        None
    }

    /// Windows is about to ask for admin rights, which covers the screen with UAC.
    fn elevating(&self) {}

    /// Where the old content of a file written over is kept for Undo. None keeps nothing.
    fn kept_folder(&self) -> Option<PathBuf> {
        None
    }
}

/// Pauses or cancels a running job from another thread.
#[derive(Default)]
pub struct Control {
    paused: Mutex<bool>,
    resumed: Condvar,
    cancelled: AtomicBool,
}

impl Control {
    pub fn pause(&self) {
        *self.paused.lock().unwrap_or_else(|error| error.into_inner()) = true;
    }

    pub fn resume(&self) {
        *self.paused.lock().unwrap_or_else(|error| error.into_inner()) = false;
        self.resumed.notify_all();
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
        self.resume();
    }

    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    /// Waits out any pause. False once cancelled.
    pub fn proceed(&self) -> bool {
        let mut paused = self.paused.lock().unwrap_or_else(|error| error.into_inner());
        while *paused {
            paused = self
                .resumed
                .wait(paused)
                .unwrap_or_else(|error| error.into_inner());
        }
        !self.cancelled()
    }
}

/// The job was cancelled, so everything up the call stack stops.
struct Stopped;

type Flow<T = ()> = std::result::Result<T, Stopped>;

/// The kinds of question an "apply to all" answer covers.
#[derive(Eq, Hash, PartialEq)]
enum Key {
    Files,
    Folders,
    Mixed,
    NoBin,
    Refused,
    Changed,
    Problem(i32),
}

/// Work put off to the end of the job, to run with admin rights.
enum Elevated {
    /// `replace` is set when the user chose to write over what is at `target`.
    Copy { source: PathBuf, target: PathBuf, replace: bool },
    Move { source: PathBuf, target: PathBuf, replace: bool },
    New { target: PathBuf, directory: bool },
    Delete { path: PathBuf },
    Recycle { path: PathBuf },
}

/// What a job left behind.
pub struct Outcome {
    pub done: Vec<Done>,
    /// Folders whose contents changed.
    pub touched: BTreeSet<PathBuf>,
    /// Sources a move left alone because they changed while it ran.
    pub kept: Vec<PathBuf>,
    /// What the job skipped after a problem.
    pub failed: Vec<Failed>,
    /// True if `failed` can be tried again as a copy or a move. A restore or an undo only lists it.
    pub retries: bool,
    pub cancelled: bool,
}

/// One item a copy or a move skipped after a problem, and the folder it was going to.
#[derive(Clone, Debug, PartialEq)]
pub struct Failed {
    pub source: PathBuf,
    pub folder: PathBuf,
    pub moving: bool,
}

struct Run<'a> {
    host: &'a dyn Host,
    control: &'a Arc<Control>,
    progress: Progress,
    memo: HashMap<Key, Answer>,
    done: Vec<Done>,
    touched: BTreeSet<PathBuf>,
    kept: Vec<PathBuf>,
    failed: Vec<Failed>,
    /// Folders a scan was told to skip because they couldn't be listed, until a copy or move
    /// records each as skipped with where it was going.
    unread: Vec<PathBuf>,
    /// Folders a merge moved everything out of, children first.
    emptied: Vec<PathBuf>,
    elevated: Vec<Elevated>,
    /// An undo only ever moves things back, so it never deletes for good.
    undoing: bool,
    temp_folders: HashSet<PathBuf>,
    /// Whether the drive under each folder asked about has no moving parts.
    quick: HashMap<PathBuf, bool>,
    /// Names taken and names free where this job's picks are going.
    tally: (u64, u64),
    /// Filled in on the names a folder template copies, such as `{date}`. Empty for any other copy.
    tokens: Vec<(String, String)>,
    /// Temp folders holding template parts with their names filled in, for Windows to copy with
    /// admin rights. They go once the job ends.
    staged: Vec<PathBuf>,
}

impl<'a> Run<'a> {
    fn new(host: &'a dyn Host, control: &'a Arc<Control>) -> Self {
        Self {
            host,
            control,
            progress: Progress::default(),
            memo: HashMap::new(),
            done: Vec::new(),
            touched: BTreeSet::new(),
            kept: Vec::new(),
            failed: Vec::new(),
            unread: Vec::new(),
            emptied: Vec::new(),
            elevated: Vec::new(),
            undoing: false,
            temp_folders: HashSet::new(),
            quick: HashMap::new(),
            tally: (0, 0),
            tokens: Vec::new(),
            staged: Vec::new(),
        }
    }

    fn unstage(&mut self) {
        for stage in self.staged.drain(..) {
            let _ = std::fs::remove_dir_all(stage);
        }
    }

    fn job(&mut self, job: Job) -> Flow {
        match job {
            Job::Copy { sources, folder } => self.copy(sources, &folder),
            Job::Move { sources, folder } => self.move_sources(sources, &folder),
            Job::Rename { path, name } => self.rename(&path, &name),
            Job::RenameAll { renames } => self.rename_all(renames),
            Job::New { folder, directory } => self.new_item(&folder, directory),
            Job::Gather { sources, folder, name } => self.gather(sources, &folder, name.as_deref()),
            Job::Template { folder, template, .. } => self.new_from(&folder, &template),
            Job::Shortcut { sources, folder } => self.shortcuts(&sources, &folder),
            Job::Zip { sources, level, password, format, aes } => self.zip(sources, level, password.as_deref(), format, aes),
            Job::Unzip { archives, own_folder, smart, only, password, into } => {
                self.unzip(archives, own_folder, smart, &only, password.as_deref(), into.as_deref())
            }
            Job::Receive { incoming, folder } => self.receive(incoming, &folder),
            Job::Attachments { mail, folder, only } => self.save_attachments(&mail, &folder, only),
            Job::Tag { paths, tag, on } => self.tag(&paths, None, tag, on),
            Job::DeleteTag { id } => self.delete_tag(id),
            Job::Recycle { paths } => {
                self.add_total(paths.len() as u64, 0);
                self.recycle(paths)
            }
            Job::Delete { paths } => self.delete_paths(&paths),
            Job::Restore { items } => {
                self.restore(items.into_iter().map(|item| (item.item, item.original)).collect())
            }
            Job::Purge { items } => self.purge(items),
            Job::Empty => {
                self.attempt(Path::new("Recycle Bin"), None, |_| sys::empty_bin())?;
                Ok(())
            }
            Job::Undo { records } => self.undo(records),
            Job::Save { path, bytes, read } => self.save(&path, &bytes, read),
            Job::Picture { paths, edit, keep } => self.edit_pictures(&paths, edit, keep),
            Job::Wallpaper { picture } => self.set_wallpaper(&picture),
            Job::Sync { pair } => {
                let compared = self.attempt(&pair.from, None, |_| crate::sync::preview(&pair).map_err(|message| Error::new(E_FAIL, message.as_str())))?;
                let Some(preview) = compared else { return Ok(()) };
                // The first run into a folder on this PC not made yet makes it, and a new folder
                // holding something left out is made before what goes in it, each with an undo.
                let mut made: Vec<PathBuf> = if crate::remote::is_remote(&pair.to) {
                    Vec::new()
                } else {
                    pair.to.ancestors().take_while(|folder| matches!(sys::stat(folder), Ok(None))).map(Path::to_path_buf).collect()
                };
                made.reverse();
                made.extend(preview.folders.iter().cloned());
                if preview.copies.is_empty() && preview.removes.is_empty() {
                    return Ok(());
                }
                for folder in &made {
                    if !self.make_sync_folder(folder)? {
                        return Ok(());
                    }
                }
                match crate::sync::job(preview) {
                    Some(job) => self.job(job),
                    None => Ok(()),
                }
            }
            Job::KeepOffline { paths, keep } => self.keep_offline(&paths, keep),
            Job::Several { jobs } => {
                let parts = jobs.len() as u32;
                let shares = shares(&jobs.iter().map(|job| self.weigh(job)).collect::<Vec<_>>());
                let mut start = 0.0;
                jobs.into_iter().zip(shares).enumerate().try_for_each(|(part, (job, share))| {
                    self.progress = Progress { part: part as u32, parts, start, share, ..Progress::default() };
                    start += share;
                    self.job(job)
                })
            }
        }
    }

    /// What a part of a job of several weighs on the bar, as the bar counts: its bytes, and a
    /// little for each item. 0 when that can't be told before it starts, as in the cloud.
    fn weigh(&self, job: &Job) -> u64 {
        let paths = match job {
            Job::Copy { sources, .. } | Job::Move { sources, .. } | Job::Zip { sources, .. } => sources,
            Job::Recycle { paths } | Job::Delete { paths } => paths,
            // A few rows out of an archive weigh far less than the whole of it.
            Job::Unzip { archives, only, .. } if only.is_empty() => archives,
            _ => return 0,
        };
        let (items, bytes) = self.measured(paths);
        bytes + items * ITEM_WORK
    }

    /// Makes one folder a sync run needs, on this PC or in a place, noted so Undo takes it away.
    /// False when it couldn't be made, and the run stops there.
    fn make_sync_folder(&mut self, folder: &Path) -> Flow<bool> {
        let name = folder.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let made = self.attempt(folder, None, |_| match crate::remote::at(&sys::parent(folder)) {
            Some(at) => {
                let at = at.map_err(|message| Error::new(E_FAIL, message.as_str()))?;
                at.service.make_folder(&at.inner, &name).map_err(|message| Error::new(E_FAIL, message.as_str()))
            }
            None => sys::create_dir(folder),
        })?;
        if made.is_none() {
            return Ok(false);
        }
        self.done.push(Done::Created { path: folder.to_path_buf() });
        crate::remote::forget(&[folder.to_path_buf()]);
        Ok(true)
    }

    fn rename(&mut self, path: &Path, name: &str) -> Flow {
        self.add_total(1, 0);
        if crate::remote::is_remote(path) {
            return self.cloud_moves(vec![(path.to_path_buf(), path.with_file_name(name))]);
        }
        self.rename_to(path, &path.with_file_name(name), true)?;
        self.step(1, 0);
        Ok(())
    }

    /// False if it was skipped.
    fn rename_to(&mut self, path: &Path, target: &Path, can_elevate: bool) -> Flow<bool> {
        // The shell's rename takes the same route as a move within one folder.
        let elevated = can_elevate.then(|| Elevated::Move {
            source: path.to_path_buf(),
            target: target.to_path_buf(),
            replace: false,
        });
        let renamed = self.attempt(path, elevated, |_| sys::rename(path, target))?.is_some();
        if renamed {
            self.done.push(Done::Moved {
                from: path.to_path_buf(),
                to: target.to_path_buf(),
            });
        }
        Ok(renamed)
    }

    fn new_item(&mut self, folder: &Path, directory: bool) -> Flow {
        if crate::remote::is_remote(folder) {
            return self.cloud_new(folder, directory);
        }
        self.add_total(1, 0);
        let target = names::new_item(folder, directory);
        let elevated = Elevated::New {
            target: target.clone(),
            directory,
        };
        let made = self.attempt(folder, Some(elevated), |_| {
            if directory {
                sys::create_dir(&target)
            } else {
                sys::create_file(&target)
            }
        })?;
        if made.is_some() {
            self.done.push(Done::Created { path: target });
        }
        self.step(1, 0);
        Ok(())
    }

    /// One undo step: the moves go back first, then the empty folder goes to the Recycle Bin.
    fn gather(&mut self, sources: Vec<PathBuf>, folder: &Path, name: Option<&str>) -> Flow {
        let target = names::new_folder(folder, name);
        if self.attempt(folder, None, |_| sys::create_dir(&target))?.is_none() {
            return Ok(());
        }
        self.done.push(Done::Created { path: target.clone() });
        self.touched.insert(folder.to_path_buf());
        if sources.is_empty() {
            return Ok(());
        }
        self.move_sources(sources, &target)
    }

    /// Counts, before anything moves, how many of `sources` would meet their own name in
    /// `folder` and how many are new. A folder that meets a folder merges, so what is inside
    /// counts instead, as far down as both sides go. A new folder counts as one.
    fn count_clashes(&mut self, sources: &[PathBuf], folder: &Path) {
        let mut tally = (0, 0);
        let go_on = || self.control.proceed();
        for source in sources {
            if source.parent() == Some(folder) {
                tally.1 += 1;
            } else {
                count_clash(source, &folder.join(transfer::file_name(source)), &mut tally, &go_on);
            }
        }
        self.tally = tally;
    }

    // ponytail: no admin route for templates, as the shell's new item can't carry their content.
    fn new_from(&mut self, folder: &Path, template: &Template) -> Flow {
        let target = names::free(folder, &template.stem, &template.extension);
        if let Content::Tree { folder: source, tokens } = &template.content {
            return self.new_tree(source, target, tokens.clone());
        }
        self.add_total(1, 0);
        let made = self.attempt(folder, None, |_| match &template.content {
            Content::Empty => sys::create_file(&target),
            Content::Bytes(bytes) => sys::write_new(&target, bytes),
            Content::Copy(file) => sys::copy_file(file, &target, false, |_| true),
            Content::Tree { .. } => unreachable!("a folder template is copied as a tree"),
        })?;
        if made.is_some() {
            self.done.push(Done::Created { path: target });
        }
        self.step(1, 0);
        Ok(())
    }

    fn shortcuts(&mut self, sources: &[PathBuf], folder: &Path) -> Flow {
        if crate::remote::is_remote(folder) {
            return self.refuse(folder, crate::remote::ON_THIS_PC);
        }
        self.add_total(sources.len() as u64, 0);
        for source in sources {
            // A drive has no name of its own to go by.
            let name = source.file_name().map_or("Drive".into(), |name| name.to_string_lossy());
            let stem = format!("{name} - Shortcut");
            let made = self.attempt(source, None, |_| {
                let target = names::claim(|| names::free(folder, &stem, ".lnk"))?;
                shell::write_shortcut(source, &target).inspect_err(|_| {
                    let _ = sys::delete_file(&target);
                })?;
                Ok(target)
            })?;
            if let Some(path) = made {
                self.done.push(Done::Created { path });
            }
            self.step(1, 0);
        }
        Ok(())
    }

    /// Applies records backwards, each kind in one batch where they sit together.
    fn undo(&mut self, records: Vec<Done>) -> Flow {
        self.undoing = true;
        for group in undo_batches(records) {
            let group = &group[..];
            match &group[0] {
                Done::Created { .. } => {
                    let paths: Vec<PathBuf> = group
                        .iter()
                        .filter_map(|record| match record {
                            Done::Created { path } => Some(path.clone()),
                            _ => None,
                        })
                        .collect();
                    self.add_total(paths.len() as u64, 0);
                    self.recycle(paths)?;
                }
                Done::Moved { .. } => {
                    self.move_all(group.iter().filter_map(|record| match record {
                        Done::Moved { from, to } => Some((to.clone(), from.clone())),
                        _ => None,
                    }).collect())?;
                }
                Done::Recycled { .. } => {
                    self.restore(group.iter().filter_map(|record| match record {
                        Done::Recycled { original, item } => Some((item.clone(), original.clone())),
                        _ => None,
                    }).collect())?;
                }
                Done::Replaced { .. } | Done::Wallpaper { .. } | Done::Tagged { .. } | Done::TagDeleted { .. } | Done::TagRevived { .. } => {
                    for record in group {
                        match record {
                            Done::Replaced { path, kept } if cloud::is_cloud_version(kept) => self.cloud_put_back(path, kept)?,
                            Done::Replaced { path, kept } => self.put_back_kept(path, kept)?,
                            Done::Wallpaper { before, .. } => self.put_back_wallpaper(before)?,
                            Done::Tagged { paths, keys, tag, on, .. } => self.tag(paths, Some(keys), *tag, !on)?,
                            Done::TagDeleted { removed } => self.revive_tag(removed)?,
                            Done::TagRevived { tag } => self.delete_tag(tag.id)?,
                            _ => {}
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Only the files whose tags change go in the undo step, so an undo leaves alone what had the
    /// tag before.
    /// `keys`, from an undo step, pick the files in place of `paths`.
    fn tag(&mut self, paths: &[PathBuf], keys: Option<&[crate::tags::FileKey]>, tag: u32, on: bool) -> Flow {
        let place = paths.first().map_or(Path::new(""), PathBuf::as_path);
        let change = |_: &mut Self| {
            match keys {
                Some(keys) => crate::tags::change_by_key(paths, keys, tag, on),
                None => crate::tags::change(paths, tag, on),
            }
            .map_err(|message| Error::new(E_FAIL, message.as_str()))
        };
        let Some(changed) = self.attempt(place, None, change)? else {
            return Ok(());
        };
        let (paths, keys): (Vec<PathBuf>, Vec<_>) = changed.into_iter().unzip();
        self.touched.extend(paths.iter().map(|path| sys::parent(path)));
        if !paths.is_empty() {
            self.done.push(Done::Tagged { paths, keys, tag, name: crate::tags::name_of(tag), on });
        }
        Ok(())
    }

    fn delete_tag(&mut self, id: u32) -> Flow {
        let remove = |_: &mut Self| crate::tags::remove(id).map_err(|message| Error::new(E_FAIL, message.as_str()));
        if let Some(removed) = self.attempt(Path::new("Tags"), None, remove)? {
            self.done.push(Done::TagDeleted { removed });
        }
        Ok(())
    }

    fn revive_tag(&mut self, removed: &crate::tags::Removed) -> Flow {
        let revive = |_: &mut Self| crate::tags::revive(removed).map_err(|message| Error::new(E_FAIL, message.as_str()));
        if self.attempt(Path::new("Tags"), None, revive)?.is_some() {
            self.done.push(Done::TagRevived { tag: removed.tag.clone() });
        }
        Ok(())
    }

    /// A pause point. Fails once cancelled.
    fn check(&self) -> Flow {
        if self.control.proceed() {
            Ok(())
        } else {
            Err(Stopped)
        }
    }

    fn stop(&self) -> Stopped {
        self.control.cancel();
        Stopped
    }

    fn add_total(&mut self, items: u64, bytes: u64) {
        self.progress.total_items += items;
        self.progress.total_bytes += bytes;
    }

    fn step(&mut self, items: u64, bytes: u64) {
        self.progress.items += items;
        self.progress.bytes += bytes;
        self.host.progress(&self.progress);
    }

    /// Reports a copy in flight. False cancels the copy.
    fn copied(&mut self, bytes: u64) -> bool {
        self.progress.bytes = bytes;
        self.host.progress(&self.progress);
        self.control.proceed()
    }

    fn ask(&mut self, key: Key, question: Question) -> Flow<Answer> {
        if let Some(answer) = self.memo.get(&key) {
            return Ok(*answer);
        }
        let reply = self.host.ask(question);
        if reply.answer == Answer::Cancel {
            return Err(self.stop());
        }
        if reply.all && reply.answer != Answer::Retry {
            self.memo.insert(key, reply.answer);
        }
        Ok(reply.answer)
    }

    fn problem(&mut self, path: &Path, error: &Error, can_elevate: bool) -> Flow<Answer> {
        let mut choices = vec![Answer::Retry, Answer::Skip, Answer::Cancel];
        if can_elevate && sys::is_access_denied(error) {
            choices.insert(1, Answer::Elevate);
        }
        let users = if sys::is_in_use(error) {
            sys::users_of(&[path.to_path_buf()])
        } else {
            Vec::new()
        };
        let question = Question::Problem {
            path: path.to_string_lossy().into_owned(),
            message: with_users(&error.message(), &users),
            choices,
        };
        self.ask(Key::Problem(error.code().0), question)
    }

    /// Tells the user about something that can't be retried, and moves on past it.
    fn refuse(&mut self, path: &Path, message: &str) -> Flow {
        self.tell(path, message)?;
        self.step(1, 0);
        Ok(())
    }

    fn tell(&mut self, path: &Path, message: &str) -> Flow {
        let question = Question::Problem {
            path: path.to_string_lossy().into_owned(),
            message: message.to_string(),
            choices: vec![Answer::Skip, Answer::Cancel],
        };
        self.ask(Key::Refused, question)?;
        Ok(())
    }

    /// Runs `action` until it works or the user gives up, giving `None` for a skip. With
    /// `elevated`, the user may hand the work over to run with admin rights.
    fn attempt<T>(
        &mut self,
        path: &Path,
        elevated: Option<Elevated>,
        mut action: impl FnMut(&mut Self) -> Result<T>,
    ) -> Flow<Option<T>> {
        let can_elevate = elevated.is_some();
        let mut elevated = elevated;
        self.progress.current = path.to_string_lossy().into_owned();
        loop {
            self.check()?;
            let error = match action(self) {
                Ok(value) => return Ok(Some(value)),
                Err(error) => error,
            };
            // A cancelled copy fails with an error of its own.
            self.check()?;
            match self.problem(path, &error, can_elevate)? {
                Answer::Retry => {}
                Answer::Elevate => {
                    self.elevated.extend(elevated.take());
                    return Ok(None);
                }
                _ => return Ok(None),
            }
        }
    }

    fn finish(mut self, cancelled: bool) -> Outcome {
        for record in &self.done {
            match record {
                Done::Created { path } => self.touched.insert(sys::parent(path)),
                Done::Moved { from, to } => {
                    self.touched.insert(sys::parent(from));
                    self.touched.insert(sys::parent(to))
                }
                Done::Recycled { original, .. } | Done::Replaced { path: original, .. } => self.touched.insert(sys::parent(original)),
                Done::Wallpaper { .. } | Done::TagDeleted { .. } | Done::TagRevived { .. } => false,
                Done::Tagged { paths, .. } => {
                    self.touched.extend(paths.iter().map(|path| sys::parent(path)));
                    false
                }
            };
        }
        Outcome {
            done: self.done,
            touched: self.touched,
            kept: self.kept,
            failed: self.failed,
            retries: false,
            cancelled,
        }
    }

    /// Records each folder under `source` that its scan skipped, as going where `target` puts it.
    fn note_unread(&mut self, source: &Path, target: &Path, moving: bool) {
        let handed = self.elevated.len();
        for path in mem::take(&mut self.unread) {
            let inside = path.strip_prefix(source).unwrap_or(Path::new(""));
            self.note_skip(&path, &target.join(inside), moving, handed);
        }
    }

    /// `attempt` gave nothing back. Unless the work went to the admin run, the user skipped it.
    fn note_skip(&mut self, source: &Path, target: &Path, moving: bool, handed: usize) {
        if self.elevated.len() == handed {
            self.failed.push(Failed { source: source.to_path_buf(), folder: sys::parent(target), moving });
        }
    }
}

/// Adds the apps holding a file to what Windows said about it.
/// Adds `source` to `tally` as a clash or a fresh name at `target`. Two folders merge, so their
/// names are counted one level down instead, and so on. Stops when `go_on` says so.
fn count_clash(source: &Path, target: &Path, tally: &mut (u64, u64), go_on: &dyn Fn() -> bool) {
    let Ok(Some(there)) = sys::stat(target) else {
        tally.1 += 1;
        return;
    };
    let both_folders = there.is_folder() && matches!(sys::stat(source), Ok(Some(stat)) if stat.is_folder());
    if !both_folders {
        tally.0 += 1;
        return;
    }
    for (name, _) in sys::read_dir(source).unwrap_or_default() {
        if !go_on() {
            return;
        }
        count_clash(&source.join(&name), &target.join(&name), tally, go_on);
    }
}

fn with_users(message: &str, users: &[String]) -> String {
    if users.is_empty() {
        return message.to_string();
    }
    format!("{} Open in {}.", message.trim_end(), users.join(", "))
}

/// Runs a job to its end on this thread, which also hosts any shell work it needs.
pub fn run(job: Job, host: &dyn Host, control: &Arc<Control>) -> Outcome {
    let _com = shell::Com::enter();
    let mut run = Run::new(host, control);
    // A restore or an undo lists what it skipped, but has no "try again" of its own.
    let retries = matches!(job, Job::Copy { .. } | Job::Move { .. });
    let worked = run.job(job).and_then(|()| run.finish_elevated());
    run.unstage();
    let mut outcome = run.finish(worked.is_err() || control.cancelled());
    outcome.retries = retries;
    outcome
}

/// The records to reverse, newest first, in batches of one kind that can run together. A move
/// that reverses onto or out of a place an earlier move of the batch uses waits for a batch of its
/// own: undoing a rename and then a move of the same file must finish one before the other.
fn undo_batches(records: Vec<Done>) -> Vec<Vec<Done>> {
    let lower = |path: &Path| PathBuf::from(path.to_string_lossy().to_lowercase());
    let related = |a: &Path, b: &Path| {
        let (a, b) = (lower(a), lower(b));
        a.starts_with(&b) || b.starts_with(&a)
    };
    let needs = |batch: &[Done], record: &Done| match record {
        Done::Moved { from, to } => batch.iter().any(|earlier| {
            matches!(earlier, Done::Moved { from: was, to: now } if related(was, to) || related(now, from))
        }),
        _ => false,
    };
    let mut batches: Vec<Vec<Done>> = Vec::new();
    for record in records.into_iter().rev() {
        match batches.last_mut() {
            Some(batch) if mem::discriminant(&batch[0]) == mem::discriminant(&record) && !needs(batch, &record) => batch.push(record),
            _ => batches.push(vec![record]),
        }
    }
    batches
}
