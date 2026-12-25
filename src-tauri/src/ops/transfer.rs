//! Copy and move.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::mem;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use windows::core::Error;
use windows::Win32::Foundation::ERROR_FILE_CORRUPT;

use super::sys::{self, Stat};
use super::tree::Node;
use super::{names, Answer, Control, Done, Elevated, Facts, Flow, Key, Question, Run};

const TEMP_PREFIX: &str = "~perli-";

static TEMP_NUMBER: AtomicU64 = AtomicU64::new(0);

/// Files up to this size are copied side by side. Each spends most of its time being opened and
/// closed, where a bigger one already keeps the drive busy on its own.
const SMALL: u64 = 8 << 20;
/// How often the progress moves on while files are copied side by side.
const TICK: Duration = Duration::from_millis(50);

fn with_tokens(name: &OsStr, tokens: &[(String, String)]) -> OsString {
    match name.to_str() {
        Some(text) if !tokens.is_empty() => tokens.iter().fold(text.to_string(), |text, (token, value)| text.replace(token, value)).into(),
        _ => name.to_os_string(),
    }
}

/// Copies `from` to `to` with `tokens` filled in on every name inside.
fn copy_filled(from: &Path, to: &Path, tokens: &[(String, String)]) -> io::Result<()> {
    if !fs::symlink_metadata(from)?.is_dir() {
        return fs::copy(from, to).map(drop);
    }
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        copy_filled(&entry.path(), &to.join(with_tokens(&entry.file_name(), tokens)), tokens)?;
    }
    Ok(())
}

/// A copy is written here and renamed when whole, so a real name never holds half a file.
pub(super) fn temp_path(folder: &Path) -> PathBuf {
    let number = TEMP_NUMBER.fetch_add(1, Ordering::Relaxed);
    folder.join(format!("{TEMP_PREFIX}{}-{number}.part", std::process::id()))
}

/// Holds the source of a move while the file it replaces leaves. This is the only copy of
/// that file, so unlike a `temp_path` file it never counts as a leftover.
pub(super) fn staged_path(folder: &Path) -> PathBuf {
    temp_path(folder).with_extension("moved")
}

/// True for a name `temp_path` or `staged_path` gave out. These are Perli's working files.
pub fn is_temp_name(name: &str) -> bool {
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let numbers = name
        .strip_prefix(TEMP_PREFIX)
        .and_then(|rest| rest.strip_suffix(".part").or_else(|| rest.strip_suffix(".moved")));
    numbers
        .and_then(|numbers| numbers.split_once('-'))
        .is_some_and(|(process, number)| digits(process) && digits(number))
}

/// Returns a staged file to `source`, or beside it if something took that name meanwhile.
pub fn put_back(staged: &Path, source: &Path) -> windows::core::Result<()> {
    let folder = sys::parent(source);
    sys::create_dirs(&folder)?;
    if sys::rename(staged, source).is_ok() {
        return Ok(());
    }
    sys::rename(staged, &names::keep_both(&folder, file_name(source), false))
}

/// Removes what a process that is gone left behind in `folder`, as `temp_path` named it.
pub fn remove_leftovers(folder: &Path, process: u32) -> io::Result<()> {
    let prefix = format!("{TEMP_PREFIX}{process}-");
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        let number = name
            .to_str()
            .and_then(|name| name.strip_prefix(&prefix)?.strip_suffix(".part"));
        let digits = number.is_some_and(|number| {
            !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
        });
        if digits && entry.file_type()?.is_file() {
            let _ = sys::delete_file(&entry.path());
        }
    }
    Ok(())
}

pub(super) fn file_name(path: &Path) -> &OsStr {
    path.file_name().unwrap_or(path.as_os_str())
}

/// True for undoing a rename that only changed case, the one rename onto its own file.
fn same_but_for_case(a: &Path, b: &Path) -> bool {
    a != b && a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

/// What to do at a target, once any conflict has an answer.
#[derive(Clone)]
pub(super) enum Plan {
    /// Nothing is there.
    Write(PathBuf),
    /// A file is there and goes to the Recycle Bin once the new one is ready.
    Replace(PathBuf),
    /// A folder is there and takes the contents.
    Merge(PathBuf),
    Skip,
}

/// One small file on its way, copied beside others.
struct Errand {
    source: PathBuf,
    temp: PathBuf,
    target: PathBuf,
}

impl Errand {
    /// Copies the file and gives it its real name. False leaves nothing behind, for the file to
    /// be tried again on its own, where a problem can be asked about.
    fn run(&self, moving: bool, verify: bool, control: &Control, bytes: &AtomicU64) -> bool {
        let mut seen = 0;
        let copied = sys::copy_file(&self.source, &self.temp, moving, |so_far| {
            bytes.fetch_add(so_far.saturating_sub(seen), Ordering::Relaxed);
            seen = seen.max(so_far);
            control.proceed()
        });
        let landed = copied.is_ok()
            && (!verify || matches!(sys::same_bytes(&self.source, &self.temp, &|| control.proceed()), Ok(true)))
            && sys::rename(&self.temp, &self.target).is_ok();
        if !landed {
            let _ = sys::delete_file(&self.temp);
            bytes.fetch_sub(seen, Ordering::Relaxed);
        }
        landed
    }
}

/// An item a rename could not move because its target is on another drive.
struct Crossing {
    source: PathBuf,
    stat: Stat,
    plan: Plan,
}

impl Run<'_> {
    pub(super) fn copy(&mut self, sources: Vec<PathBuf>, folder: &Path) -> Flow {
        if crate::remote::is_remote(folder) || sources.iter().any(|source| crate::remote::is_remote(source)) {
            return self.cloud(sources, folder, false);
        }
        let Some(identity) = self.folder_identity(folder)? else {
            return Ok(());
        };
        self.count_clashes(&sources, folder);
        let mut nodes = Vec::with_capacity(sources.len());
        for source in sources {
            let Some(stat) = self.check_source(&source, &identity)? else {
                continue;
            };
            let scanned = self.scan(&source, stat)?;
            self.note_unread(&source, &folder.join(source.file_name().unwrap_or_default()), false);
            if let Some(node) = scanned {
                self.add_total(node.items, node.bytes);
                nodes.push(node);
            }
        }
        let copied = self.copy_nodes(&mut nodes, folder, &identity);
        for node in &nodes {
            self.settle(node, false);
        }
        copied
    }

    /// A folder template, copied whole to `target` the way a copy would, with `tokens` filled in on
    /// the names inside. One undo step takes it all back.
    pub(super) fn new_tree(&mut self, source: &Path, target: PathBuf, tokens: Vec<(String, String)>) -> Flow {
        let Some(found) = self.attempt(source, None, |_| sys::stat(source))? else {
            return Ok(());
        };
        let Some(stat) = found.filter(|stat| stat.is_folder()) else {
            return self.refuse(source, "The template folder is gone");
        };
        let Some(mut node) = self.scan(source, stat)? else {
            return Ok(());
        };
        self.add_total(node.items, node.bytes);
        self.tokens = tokens;
        let handed = self.elevated.len();
        let placed = self.place(&mut node, Plan::Write(target), false);
        self.stage_filled(handed);
        self.settle(&node, false);
        placed
    }

    /// Windows copies what needs admin rights as it finds it, so each template folder handed over
    /// since `from` is swapped for a copy in the temp folder with its names filled in. One that
    /// can't be made keeps the template's own names.
    fn stage_filled(&mut self, from: usize) {
        for entry in &mut self.elevated[from..] {
            // A file's own name is filled in already.
            let Elevated::Copy { source, target, .. } = entry else { continue };
            if !source.is_dir() {
                continue;
            }
            let number = TEMP_NUMBER.fetch_add(1, Ordering::Relaxed);
            let stage = std::env::temp_dir().join(format!("perli-template-{}-{number}", std::process::id()));
            let staged = stage.join(file_name(target));
            if copy_filled(source, &staged, &self.tokens).is_ok() {
                *source = staged;
            }
            self.staged.push(stage);
        }
    }

    /// A name inside a folder template with its tokens filled in. Any other copy keeps its names.
    fn filled(&self, name: &OsStr) -> OsString {
        with_tokens(name, &self.tokens)
    }

    fn copy_nodes(&mut self, nodes: &mut [Node], folder: &Path, identity: &str) -> Flow {
        let from_here = |node: &Node| sys::final_path(&sys::parent(&node.path)).is_ok_and(|parent| parent == identity);
        let (small, rest) = self.pick_small(nodes.iter_mut().map(|node| {
            let target = folder.join(file_name(&node.path));
            (node, target)
        }), |node, target| !from_here(node) && matches!(sys::stat(target), Ok(None)));
        self.place_small(small, false)?;
        for (node, _) in rest {
            let name = file_name(&node.path);
            let same_folder = from_here(node);
            let plan = if same_folder {
                Plan::Write(names::copy_of(folder, name, node.stat.is_dir()))
            } else {
                self.resolve(Some(&node.path), node.stat, &folder.join(name))?
            };
            self.place(node, plan, false)?;
        }
        Ok(())
    }

    pub(super) fn move_sources(&mut self, sources: Vec<PathBuf>, folder: &Path) -> Flow {
        if crate::remote::is_remote(folder) || sources.iter().any(|source| crate::remote::is_remote(source)) {
            return self.cloud(sources, folder, true);
        }
        self.count_clashes(&sources, folder);
        let moves = sources
            .into_iter()
            .map(|source| {
                let target = folder.join(file_name(&source));
                (source, target)
            })
            .collect();
        self.move_all(moves)
    }

    /// Moves each source to the exact path paired with it.
    pub(super) fn move_all(&mut self, moves: Vec<(PathBuf, PathBuf)>) -> Flow {
        self.add_total(moves.len() as u64, 0);
        let (cloud, moves): (Vec<_>, Vec<_>) = moves.into_iter().partition(|(source, target)| crate::remote::is_remote(source) || crate::remote::is_remote(target));
        if !cloud.is_empty() {
            self.cloud_moves(cloud)?;
        }
        let mut crossing = Vec::new();
        let moved = self
            .move_each(moves, &mut crossing)
            .and_then(|()| self.cross_drives(crossing));
        for folder in mem::take(&mut self.emptied) {
            // Windows refuses if something stayed behind, which is what we want.
            let _ = sys::remove_dir(&folder);
        }
        moved
    }

    fn move_each(
        &mut self,
        moves: Vec<(PathBuf, PathBuf)>,
        crossing: &mut Vec<Crossing>,
    ) -> Flow {
        for (source, target) in moves {
            let folder = sys::parent(&target);
            let made = self.attempt(&folder, None, |_| sys::create_dirs(&folder))?;
            let identity = match made {
                Some(()) => self.folder_identity(&folder)?,
                None => None,
            };
            let Some(identity) = identity else {
                self.step(1, 0);
                continue;
            };
            let Some(stat) = self.check_source(&source, &identity)? else {
                continue;
            };
            let same_place = file_name(&source) == file_name(&target)
                && sys::final_path(&sys::parent(&source)).is_ok_and(|parent| parent == identity);
            if same_place {
                self.step(1, 0);
                continue;
            }
            // Undoing a ring of renames steps through a spare name, which only the list leads back from.
            if is_temp_name(&file_name(&target).to_string_lossy()) {
                self.host.staged(&target, &source);
            }
            self.move_item(&source, stat, &target, crossing)?;
        }
        Ok(())
    }

    /// Moves one item by rename, which is one step however big it is.
    fn move_item(
        &mut self,
        source: &Path,
        stat: Stat,
        target: &Path,
        crossing: &mut Vec<Crossing>,
    ) -> Flow {
        let plan = self.resolve(Some(source), stat, target)?;
        let cross_drive = |plan: Plan, crossing: &mut Vec<Crossing>| {
            crossing.push(Crossing {
                source: source.to_path_buf(),
                stat,
                plan,
            });
        };
        match &plan {
            Plan::Skip => self.step(1, 0),
            Plan::Merge(folder) => {
                let Some(entries) = self.attempt(source, None, |_| sys::read_dir(source))? else {
                    // Left where it is, and offered again with the skipped items.
                    self.note_skip(source, folder, true, self.elevated.len());
                    self.step(1, 0);
                    return Ok(());
                };
                self.add_total(entries.len() as u64, 0);
                for (name, stat) in entries {
                    self.move_item(&source.join(&name), stat, &folder.join(&name), crossing)?;
                }
                self.emptied.push(source.to_path_buf());
                self.touched.insert(sys::parent(source));
                self.step(1, 0);
            }
            Plan::Write(target) => {
                let elevated = Elevated::Move {
                    source: source.to_path_buf(),
                    target: target.clone(),
                    replace: false,
                };
                match self.first_rename(source, target, elevated)? {
                    Renamed::Done => {
                        self.done.push(Done::Moved {
                            from: source.to_path_buf(),
                            to: target.clone(),
                        });
                        self.step(1, 0);
                    }
                    Renamed::Skipped => self.step(1, 0),
                    Renamed::OtherDrive => cross_drive(plan.clone(), crossing),
                }
            }
            Plan::Replace(target) => {
                let staged = staged_path(&sys::parent(target));
                self.host.staged(&staged, source);
                let elevated = Elevated::Move {
                    source: source.to_path_buf(),
                    target: target.clone(),
                    replace: true,
                };
                match self.first_rename(source, &staged, elevated)? {
                    Renamed::Done => {
                        let swapped = self.swap_in(&staged, target, true);
                        if !matches!(swapped, Ok(true)) {
                            // If this fails too, the list stays and the next start tries again.
                            let _ = put_back(&staged, source);
                        }
                        if swapped? {
                            self.done.push(Done::Moved {
                                from: source.to_path_buf(),
                                to: target.clone(),
                            });
                        }
                        self.step(1, 0);
                    }
                    Renamed::Skipped => self.step(1, 0),
                    Renamed::OtherDrive => cross_drive(plan.clone(), crossing),
                }
            }
        }
        Ok(())
    }

    /// Tells a rename that worked from one that needs the slower way across drives.
    fn first_rename(&mut self, from: &Path, to: &Path, elevated: Elevated) -> Flow<Renamed> {
        let handed = self.elevated.len();
        let mut other_drive = false;
        let renamed = self.attempt(from, Some(elevated), |_| match sys::move_path(from, to) {
            Err(error) if sys::is_cross_drive(&error) => {
                other_drive = true;
                Ok(())
            }
            renamed => renamed,
        })?;
        Ok(match renamed {
            Some(()) if other_drive => Renamed::OtherDrive,
            Some(()) => Renamed::Done,
            None => {
                self.note_skip(from, to, true, handed);
                Renamed::Skipped
            }
        })
    }

    /// Copies everything first and removes sources only if the whole job got that far, so a
    /// cancelled move leaves every source in place.
    fn cross_drives(&mut self, crossing: Vec<Crossing>) -> Flow {
        let mut nodes = Vec::with_capacity(crossing.len());
        for Crossing { source, stat, plan } in crossing {
            let scanned = self.scan(&source, stat)?;
            if let Plan::Write(target) | Plan::Replace(target) | Plan::Merge(target) = &plan {
                self.note_unread(&source, target, true);
            }
            if let Some(node) = scanned {
                // `move_all` already counted the item itself.
                self.add_total(node.items - 1, node.bytes);
                nodes.push((node, plan));
            }
        }
        let copied = self.place_crossing(&mut nodes);
        for (node, _) in &nodes {
            self.settle(node, copied.is_ok());
        }
        copied
    }

    fn place_crossing(&mut self, nodes: &mut [(Node, Plan)]) -> Flow {
        let (mut free, mut rest) = (Vec::new(), Vec::new());
        for (node, plan) in nodes {
            match plan {
                Plan::Write(target) => free.push((node, target.clone())),
                plan => rest.push((node, plan.clone())),
            }
        }
        let (small, others) = self.pick_small(free.into_iter(), |_, _| true);
        self.place_small(small, true)?;
        rest.extend(others.into_iter().map(|(node, target)| (node, Plan::Write(target))));
        rest.into_iter().try_for_each(|(node, plan)| self.place(node, plan, true))
    }

    /// Splits off the files that can be copied side by side: small ones between two drives with
    /// no moving parts, each going to a name of its own that is `free`.
    #[allow(clippy::type_complexity)]
    fn pick_small<'n>(
        &mut self,
        items: impl Iterator<Item = (&'n mut Node, PathBuf)>,
        free: impl Fn(&Node, &Path) -> bool,
    ) -> (Vec<(&'n mut Node, PathBuf)>, Vec<(&'n mut Node, PathBuf)>) {
        let mut names = HashSet::new();
        items.partition(|(node, target)| {
            node.stat.is_file()
                && node.stat.size <= SMALL
                && self.lanes_between(&sys::parent(&node.path), &sys::parent(target)) > 1
                && names.insert(target.to_string_lossy().to_lowercase())
                && free(node, target)
        })
    }

    /// How many files to copy at once between two folders. A spinning disk loses more by jumping
    /// between files than it gains, and so may a drive that doesn't say what it is.
    fn lanes_between(&mut self, from: &Path, to: &Path) -> usize {
        if let Some(lanes) = self.host.lanes() {
            return lanes;
        }
        let mut quick = |folder: &Path| match self.quick.get(folder) {
            Some(quick) => *quick,
            None => {
                let quick = sys::seeks_freely(folder);
                self.quick.insert(folder.to_path_buf(), quick);
                quick
            }
        };
        if quick(from) && quick(to) {
            thread::available_parallelism().map_or(1, |cores| cores.get().clamp(2, 8))
        } else {
            1
        }
    }

    /// Copies small files to free names, several at a time. One that fails is copied again on its
    /// own by `place`, which asks about the problem as for any other file.
    fn place_small(&mut self, files: Vec<(&mut Node, PathBuf)>, moving: bool) -> Flow {
        let Some((first, target)) = files.first() else {
            return Ok(());
        };
        let lanes = self.lanes_between(&sys::parent(&first.path), &sys::parent(target)).min(files.len());
        if lanes < 2 {
            return files.into_iter().try_for_each(|(node, target)| self.place(node, Plan::Write(target), moving));
        }
        self.check()?;
        let errands: Vec<Errand> = files
            .iter()
            .map(|(node, target)| Errand { source: node.path.clone(), temp: self.temp_beside(target), target: target.clone() })
            .collect();
        let verify = self.host.verify_copies();
        let control = self.control;
        let (start, copied, next) = (self.progress.bytes, AtomicU64::new(0), AtomicUsize::new(0));
        let mut landed = vec![false; errands.len()];
        let guarded = sys::Guarded::here();
        thread::scope(|scope| {
            let (sender, results) = mpsc::channel();
            for _ in 0..lanes {
                let sender = sender.clone();
                let (errands, copied, next, guarded) = (&errands, &copied, &next, guarded.clone());
                scope.spawn(move || {
                    guarded.take_on();
                    while control.proceed() {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(errand) = errands.get(index) else { break };
                        if sender.send((index, errand.run(moving, verify, control, copied))).is_err() {
                            break;
                        }
                    }
                });
            }
            // The last lane to finish drops the last sender, which ends the wait below.
            drop(sender);
            loop {
                match results.recv_timeout(TICK) {
                    Ok((index, true)) => {
                        landed[index] = true;
                        self.progress.items += 1;
                        self.progress.current = errands[index].source.to_string_lossy().into_owned();
                    }
                    Ok((_, false)) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
                self.progress.bytes = start + copied.load(Ordering::Relaxed);
                self.host.progress(&self.progress);
            }
        });
        self.progress.bytes = start;
        let mut again = Vec::new();
        for ((node, target), landed) in files.into_iter().zip(landed) {
            if landed {
                self.progress.bytes += node.bytes;
                node.landed = Some(target);
            } else {
                again.push((node, target));
            }
        }
        self.check()?;
        again.into_iter().try_for_each(|(node, target)| self.place(node, Plan::Write(target), moving))
    }

    /// Stands in for the real location of `folder`, for comparing.
    fn folder_identity(&mut self, folder: &Path) -> Flow<Option<String>> {
        self.attempt(folder, None, |_| sys::final_path(folder))
    }

    /// Reads the source's facts, refusing a folder aimed at its own inside.
    fn check_source(&mut self, source: &Path, identity: &str) -> Flow<Option<Stat>> {
        let found = self.attempt(source, None, |_| sys::stat(source))?;
        let Some(found) = found else {
            self.step(1, 0);
            return Ok(None);
        };
        let Some(stat) = found else {
            self.refuse(source, "This item no longer exists.")?;
            return Ok(None);
        };
        if stat.is_folder() {
            let inside = sys::final_path(source).is_ok_and(|own| sys::is_inside(identity, &own));
            if inside {
                self.refuse(source, "The destination is inside this folder.")?;
                return Ok(None);
            }
        }
        Ok(Some(stat))
    }

    /// Looks at `target` and settles what to do there, asking if something is in the way.
    /// With no `source`, what lands has no file of its own to compare.
    pub(super) fn resolve(&mut self, source: Option<&Path>, stat: Stat, target: &Path) -> Flow<Plan> {
        let found = self.attempt(target, None, |_| sys::stat(target))?;
        let Some(found) = found else {
            return Ok(Plan::Skip);
        };
        let Some(existing) = found else {
            return Ok(Plan::Write(target.to_path_buf()));
        };
        // A replace through a junction alias would destroy the source.
        if let Some(source) = source {
            match self.attempt(target, None, |_| sys::same_file(source, target))? {
                Some(false) => {}
                Some(true) if same_but_for_case(source, target) => {
                    return Ok(Plan::Write(target.to_path_buf()));
                }
                _ => return Ok(Plan::Skip),
            }
        }

        let (key, choices): (Key, &[Answer]) = if stat.is_folder() && existing.is_folder() {
            (Key::Folders, &[Answer::Merge, Answer::KeepBoth, Answer::Skip, Answer::Cancel])
        } else if stat.is_file() && existing.is_file() {
            (Key::Files, &[Answer::Replace, Answer::KeepBoth, Answer::Skip, Answer::Cancel])
        } else {
            (Key::Mixed, &[Answer::KeepBoth, Answer::Skip, Answer::Cancel])
        };
        let question = Question::Conflict {
            name: file_name(target).to_string_lossy().into_owned(),
            source: Facts::from(stat),
            target: Facts::from(existing),
            source_path: source.map(|source| source.to_string_lossy().into_owned()),
            target_path: target.to_string_lossy().into_owned(),
            clashes: self.tally.0,
            fresh: self.tally.1,
            choices: choices.to_vec(),
        };
        Ok(match self.ask(key, question)? {
            Answer::Replace => Plan::Replace(target.to_path_buf()),
            Answer::Merge => Plan::Merge(target.to_path_buf()),
            Answer::KeepBoth => {
                let folder = sys::parent(target);
                Plan::Write(names::keep_both(&folder, file_name(target), stat.is_dir()))
            }
            _ => Plan::Skip,
        })
    }

    /// Copies a snapshot to its planned target. `moving` makes sure each file is on the disk
    /// before the source can go.
    fn place(&mut self, node: &mut Node, plan: Plan, moving: bool) -> Flow {
        let (target, replace) = match plan {
            Plan::Skip => {
                self.step(node.items, node.bytes);
                return Ok(());
            }
            Plan::Merge(target) => {
                self.step(1, 0);
                node.landed = Some(target.clone());
                return self.fill(node, &target, moving);
            }
            Plan::Write(target) => (target, false),
            Plan::Replace(target) => (target, true),
        };
        if node.stat.is_folder() {
            self.place_folder(node, &target, moving)
        } else if node.stat.is_link() {
            self.place_link(node, &target)
        } else {
            self.place_file(node, &target, replace, moving)
        }
    }

    fn elevated_copy(node: &Node, target: &Path, moving: bool, replace: bool) -> Elevated {
        let (source, target) = (node.path.clone(), target.to_path_buf());
        if moving {
            Elevated::Move { source, target, replace }
        } else {
            Elevated::Copy { source, target, replace }
        }
    }

    fn place_folder(&mut self, node: &mut Node, target: &Path, moving: bool) -> Flow {
        let elevated = Self::elevated_copy(node, target, moving, false);
        let stat = node.stat;
        let handed = self.elevated.len();
        let made = self.attempt(&node.path.clone(), Some(elevated), |_| {
            sys::create_dir_like(target, stat)
        })?;
        if made.is_none() {
            self.note_skip(&node.path.clone(), target, moving, handed);
            self.step(node.items, node.bytes);
            return Ok(());
        }
        self.step(1, 0);
        node.landed = Some(target.to_path_buf());
        node.fresh = true;
        self.fill(node, target, moving)?;
        if moving {
            let _ = sys::set_times(target, stat.created, stat.modified);
        }
        Ok(())
    }

    fn fill(&mut self, node: &mut Node, target: &Path, moving: bool) -> Flow {
        let fresh = node.fresh;
        let children: Vec<_> = node
            .children
            .iter_mut()
            .flatten()
            .map(|child| {
                let child_target = target.join(self.filled(file_name(&child.path)));
                (child, child_target)
            })
            .collect();
        let (small, rest) = self.pick_small(children.into_iter(), |_, target| fresh || matches!(sys::stat(target), Ok(None)));
        self.place_small(small, moving)?;
        for (child, child_target) in rest {
            let plan = if fresh {
                Plan::Write(child_target)
            } else {
                self.resolve(Some(&child.path.clone()), child.stat, &child_target)?
            };
            self.place(child, plan, moving)?;
        }
        Ok(())
    }

    fn place_link(&mut self, node: &mut Node, target: &Path) -> Flow {
        let directory = node.stat.is_dir();
        let path = node.path.clone();
        let made = self.attempt(&path, None, |_| {
            sys::write_link(target, &sys::read_link(&path)?, directory)
        })?;
        node.landed = made.map(|()| target.to_path_buf());
        self.step(1, 0);
        Ok(())
    }

    /// A temp name in the folder of `target`.
    pub(super) fn temp_beside(&mut self, target: &Path) -> PathBuf {
        let folder = sys::parent(target);
        if self.temp_folders.insert(folder.clone()) {
            self.host.temp_folder(&folder);
        }
        temp_path(&folder)
    }

    fn place_file(&mut self, node: &mut Node, target: &Path, replace: bool, moving: bool) -> Flow {
        let temp = self.temp_beside(target);
        let base = self.progress.bytes;
        let path = node.path.clone();
        let elevated = Self::elevated_copy(node, target, moving, replace);
        let handed = self.elevated.len();
        let verify = self.host.verify_copies();
        let copied = self.attempt(&path, Some(elevated), |run| {
            sys::copy_file(&path, &temp, moving, |bytes| run.copied(base + bytes))?;
            // A retry copies again from the start, into the same temp name, so a copy that
            // fails its check or can't be read back goes first.
            let checked = if verify { sys::same_bytes(&path, &temp, &|| run.control.proceed()) } else { Ok(true) };
            if !matches!(checked, Ok(true)) {
                let _ = sys::delete_file(&temp);
            }
            if !checked? {
                return Err(Error::new(ERROR_FILE_CORRUPT.to_hresult(), "The copy doesn't match the original."));
            }
            Ok(())
        });
        if !matches!(copied, Ok(Some(()))) {
            let _ = sys::delete_file(&temp);
        }
        if matches!(copied, Ok(None)) {
            self.note_skip(&path, target, moving, handed);
        }
        let landed = match copied? {
            Some(()) => {
                let swapped = self.swap_in(&temp, target, replace);
                if !matches!(swapped, Ok(true)) {
                    let _ = sys::delete_file(&temp);
                }
                swapped?
            }
            None => false,
        };
        if landed {
            node.landed = Some(target.to_path_buf());
        }
        self.progress.bytes = base + node.bytes;
        self.step(1, 0);
        Ok(())
    }

    /// Gives a finished temp file its real name. An old file goes to the Recycle Bin first and
    /// stays if the user skips. False if the file did not land.
    pub(super) fn swap_in(&mut self, temp: &Path, target: &Path, replace: bool) -> Flow<bool> {
        if replace {
            self.add_total(1, 0);
            self.recycle(vec![target.to_path_buf()])?;
            if !matches!(sys::stat(target), Ok(None)) {
                return Ok(false);
            }
        }
        Ok(self.attempt(target, None, |_| sys::rename(temp, target))?.is_some())
    }

    /// Writes down what landed. With `remove_sources` it also removes each source that is
    /// safely at its target. True when this node's source is gone.
    fn settle(&mut self, node: &Node, remove_sources: bool) -> bool {
        let Some(target) = &node.landed else {
            return false;
        };
        let Some(children) = &node.children else {
            let gone = remove_sources && self.remove_source(node);
            self.done.push(if gone {
                Done::Moved {
                    from: node.path.clone(),
                    to: target.clone(),
                }
            } else {
                Done::Created {
                    path: target.clone(),
                }
            });
            return gone;
        };

        let mark = self.done.len();
        if node.fresh {
            // First, so undo reaches the folder after its contents.
            self.done.push(Done::Created {
                path: target.clone(),
            });
        }
        let mut gone = node.whole;
        for child in children {
            gone &= self.settle(child, remove_sources);
        }
        if !remove_sources {
            if node.fresh {
                self.done.truncate(mark);
                self.done.push(Done::Created {
                    path: target.clone(),
                });
            }
            return false;
        }
        // Windows refuses a folder that gained a file meanwhile, and that folder stays.
        let gone = gone && sys::remove_dir(&node.path).is_ok();
        if gone && node.fresh {
            self.done.truncate(mark);
            self.done.push(Done::Moved {
                from: node.path.clone(),
                to: target.clone(),
            });
        }
        gone
    }

    /// A file that changed since the snapshot may hold data the copy lacks, so it stays.
    fn remove_source(&mut self, node: &Node) -> bool {
        if self.control.cancelled() {
            return false;
        }
        let path = &node.path;
        let unchanged = sys::stat(path).is_ok_and(|now| {
            now.is_some_and(|now| now.size == node.stat.size && now.modified == node.stat.modified)
        });
        if !unchanged {
            self.kept.push(path.clone());
            return false;
        }
        let directory = node.stat.is_dir();
        let elevated = Elevated::Delete { path: path.clone() };
        let removed = self.attempt(path, Some(elevated), |_| {
            if directory {
                sys::remove_dir(path)
            } else {
                sys::delete_file(path)
            }
        });
        matches!(removed, Ok(Some(())))
    }
}

enum Renamed {
    Done,
    Skipped,
    OtherDrive,
}
