//! Runs the engine against real files in a temp folder. `sys::test_guard` fails any test that
//! writes outside it.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use windows::core::{implement, Interface, Ref, BOOL, HRESULT, HSTRING};
use windows::Win32::Foundation::{DV_E_FORMATETC, E_ABORT, E_NOTIMPL, HGLOBAL, S_OK, SIZE};
use windows::Win32::Storage::FileSystem::{GetLogicalDrives, FILE_ATTRIBUTE_DIRECTORY};
use windows::Win32::System::Com::{
    CoCreateInstance, IAdviseSink, IBindCtx, IDataObject, IDataObject_Impl, IEnumFORMATETC, IEnumSTATDATA, IPersistFile,
    CLSCTX_INPROC_SERVER, FORMATETC, STGMEDIUM, STGMEDIUM_0, STGM_READ, TYMED_HGLOBAL, TYMED_ISTREAM,
};
use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::Shell::{
    IDataObjectAsyncCapability, IDataObjectAsyncCapability_Impl, IShellLinkW, SHCreateMemStream, ShellLink, CFSTR_FILECONTENTS, CFSTR_FILEDESCRIPTORW, FD_ATTRIBUTES,
    FD_FILESIZE, FILEDESCRIPTORW,
};

use super::bin::{parse_info, read_root};
use super::names::check as check_name;
use super::sys::test_guard;
use super::*;

static NEXT_FOLDER: AtomicU32 = AtomicU32::new(0);

/// Parallel tests must not pick the same drive letter.
static DRIVE_LETTERS: Mutex<()> = Mutex::new(());

/// The folder a test may touch, removed at the end.
pub(super) struct Sandbox(PathBuf);

impl Sandbox {
    pub(super) fn new() -> Self {
        let number = NEXT_FOLDER.fetch_add(1, AtomicOrdering::Relaxed);
        let root = test_guard::temp().join(format!("perli-ops-{}-{number}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        test_guard::enter(&root);
        Self(root)
    }

    pub(super) fn path(&self, relative: &str) -> PathBuf {
        self.0.join(relative)
    }

    pub(super) fn file(&self, relative: &str, text: &str) -> PathBuf {
        let path = self.path(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }

    fn folder(&self, relative: &str) -> PathBuf {
        let path = self.path(relative);
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn junction(&self, relative: &str, target: &Path) -> PathBuf {
        let path = self.path(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let made = Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&path)
            .arg(target)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        path
    }

    pub(super) fn names(&self, relative: &str) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.path(relative))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Answers questions from a list, then skips. `during` runs on every progress report.
/// Runs on each progress report, to change things mid-job.
type During = Box<dyn Fn(&Progress)>;

#[derive(Default)]
pub(super) struct Script {
    replies: RefCell<VecDeque<Reply>>,
    pub(super) questions: RefCell<Vec<Question>>,
    during: Option<During>,
    verify: bool,
    kept: Option<PathBuf>,
    /// How many small files go at once, or 4 when not set.
    lanes: Option<usize>,
}

impl Script {
    pub(super) fn answering(answers: &[Answer]) -> Self {
        let replies = answers.iter().map(|&answer| Reply { answer, all: false });
        Self {
            replies: RefCell::new(replies.collect()),
            ..Self::default()
        }
    }

    fn always(answer: Answer) -> Self {
        Self {
            replies: RefCell::new(VecDeque::from([Reply { answer, all: true }])),
            ..Self::default()
        }
    }

    fn asked(&self) -> usize {
        self.questions.borrow().len()
    }
}

impl Host for Script {
    fn progress(&self, progress: &Progress) {
        if let Some(during) = &self.during {
            during(progress);
        }
    }

    fn ask(&self, question: Question) -> Reply {
        self.questions.borrow_mut().push(question);
        self.replies.borrow_mut().pop_front().unwrap_or(Reply {
            answer: Answer::Skip,
            all: false,
        })
    }

    fn verify_copies(&self) -> bool {
        self.verify
    }

    fn kept_folder(&self) -> Option<PathBuf> {
        self.kept.clone()
    }

    fn lanes(&self) -> Option<usize> {
        self.lanes.or(Some(4))
    }
}

fn run_with(job: Job, host: &Script) -> Outcome {
    run(job, host, &Arc::new(Control::default()))
}

fn go(job: Job) -> Outcome {
    run_with(job, &Script::default())
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

fn copy(source: &Path, folder: &Path) -> Job {
    Job::Copy {
        sources: vec![source.to_path_buf()],
        folder: folder.to_path_buf(),
    }
}

fn moving(source: &Path, folder: &Path) -> Job {
    Job::Move {
        sources: vec![source.to_path_buf()],
        folder: folder.to_path_buf(),
    }
}

/// Writes down which folders a job said it would use.
#[derive(Default)]
struct Noting {
    folders: RefCell<Vec<PathBuf>>,
}

impl Host for Noting {
    fn progress(&self, _progress: &Progress) {}

    fn ask(&self, _question: Question) -> Reply {
        panic!("nothing here should ask");
    }

    fn temp_folder(&self, folder: &Path) {
        self.folders.borrow_mut().push(folder.to_path_buf());
    }
}

/// Removes what a test put in the real Recycle Bin, one item at a time, then the test's own
/// permission to touch it.
fn purge(outcome: &Outcome) {
    for record in &outcome.done {
        if let Done::Recycled { item, .. } = record {
            purge_item(item);
        }
    }
}

fn purge_item(item: &Path) {
    let name = item.file_name().unwrap().to_string_lossy();
    let info = item.with_file_name(format!("$I{}", &name[2..]));
    test_guard::allow(item);
    test_guard::allow(&info);
    // Only this item's own tree, by exact path.
    fn allow_tree(folder: &Path) {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            test_guard::allow(&path);
            if path.is_dir() {
                allow_tree(&path);
            }
        }
    }
    if item.is_dir() {
        allow_tree(item);
    }
    go(Job::Purge {
        items: vec![BinItem {
            item: item.to_path_buf(),
            original: PathBuf::new(),
            size: 0,
            deleted: 0,
            is_dir: item.is_dir(),
        }],
    });
}

pub(super) fn allow_bin_copy(outcome: &Outcome) {
    for record in &outcome.done {
        if let Done::Recycled { item, .. } = record {
            let name = item.file_name().unwrap().to_string_lossy();
            test_guard::allow(item);
            test_guard::allow(&item.with_file_name(format!("$I{}", &name[2..])));
        }
    }
}

pub(super) fn undo(outcome: Outcome) -> Outcome {
    allow_bin_copy(&outcome);
    go(Job::Undo {
        records: outcome.done,
    })
}

/// A drive letter with no Recycle Bin, pointing at a folder.
struct SubstDrive(String);

impl SubstDrive {
    fn new(folder: &Path) -> Self {
        let _picking = DRIVE_LETTERS.lock().unwrap_or_else(|error| error.into_inner());
        let used = unsafe { GetLogicalDrives() };
        let letter = (b'P'..=b'Z')
            .rev()
            .find(|letter| used & (1 << (letter - b'A')) == 0)
            .unwrap();
        let drive = format!("{}:", char::from(letter));
        let made = Command::new("subst").arg(&drive).arg(folder).status().unwrap();
        assert!(made.success());
        Self(drive)
    }
}

impl Drop for SubstDrive {
    fn drop(&mut self) {
        let _ = Command::new("subst").arg(&self.0).arg("/D").status();
    }
}

/// A file nobody else can open until this drops.
fn lock(path: &Path) -> fs::File {
    fs::OpenOptions::new().read(true).share_mode(0).open(path).unwrap()
}

fn long_folder(sandbox: &Sandbox) -> PathBuf {
    let mut path = sandbox.0.clone();
    while path.as_os_str().len() < 300 {
        path.push("a-rather-long-folder-name");
    }
    sys::create_dirs(&path).unwrap();
    path
}

fn write_extended(path: &Path, text: &str) {
    fs::write(sys::extended(path).to_os_string(), text).unwrap();
}

fn read_extended(path: &Path) -> String {
    fs::read_to_string(sys::extended(path).to_os_string()).unwrap()
}

fn exists(path: &Path) -> bool {
    matches!(sys::stat(path), Ok(Some(_)))
}

#[test]
fn a_listing_stops_as_soon_as_its_visitor_says_so() {
    let sandbox = Sandbox::new();
    let folder = sandbox.path("list");
    fs::create_dir(&folder).unwrap();
    for at in 0..6 {
        fs::write(folder.join(format!("{at}.txt")), "x").unwrap();
    }
    let mut seen = 0;
    sys::each_entry_while(&sys::extended(&folder.join("*")), |_| {
        seen += 1;
        seen < 3
    })
    .unwrap();
    assert_eq!(seen, 3);
    let mut all = 0;
    sys::each_entry(&sys::extended(&folder.join("*")), |_| all += 1).unwrap();
    // The six files, and "." and "..".
    assert_eq!(all, 8);
}

// The guard.

#[test]
#[should_panic(expected = "outside its temp folder")]
fn guard_stops_a_write_outside_the_sandbox() {
    let _sandbox = Sandbox::new();
    let _ = sys::delete_file(Path::new(r"C:\Windows\perli-never.txt"));
}

#[test]
#[should_panic(expected = "outside its temp folder")]
fn guard_stops_a_write_on_a_thread_with_no_sandbox() {
    let _ = sys::create_dir(&std::env::temp_dir().join("perli-never"));
}

#[test]
#[should_panic(expected = "outside its temp folder")]
fn guard_stops_a_climb_out_of_the_sandbox() {
    let sandbox = Sandbox::new();
    let _ = sys::delete_file(&sandbox.path(r"..\perli-never.txt"));
}

#[test]
#[should_panic(expected = "outside its temp folder")]
fn guard_stops_a_recycle_outside_the_sandbox() {
    let _sandbox = Sandbox::new();
    go(Job::Recycle {
        paths: vec![PathBuf::from(r"C:\Windows\win.ini")],
    });
}

#[test]
#[should_panic(expected = "never empty")]
fn tests_can_never_empty_the_real_bin() {
    let _sandbox = Sandbox::new();
    go(Job::Empty);
}

// Copy.

#[test]
fn copies_a_folder_tree_as_one_undoable_record() {
    let sandbox = Sandbox::new();
    sandbox.file(r"from\tree\a.txt", "a");
    sandbox.file(r"from\tree\sub\b.txt", "b");
    let empty = sandbox.folder(r"from\tree\empty");
    let target = sandbox.folder("to");

    let outcome = go(copy(&sandbox.path(r"from\tree"), &target));

    assert_eq!(read(&sandbox.path(r"to\tree\sub\b.txt")), "b");
    assert!(sandbox.path(r"to\tree\empty").is_dir());
    assert!(empty.is_dir());
    assert_eq!(
        outcome.done,
        [Done::Created {
            path: sandbox.path(r"to\tree")
        }]
    );
    assert!(outcome.touched.contains(&target));
    assert_eq!(sandbox.names(r"to\tree"), ["a.txt", "empty", "sub"]);
}

#[test]
fn copy_keeps_modified_time_and_read_only() {
    let sandbox = Sandbox::new();
    let source = sandbox.file(r"from\a.txt", "a");
    let mut permissions = fs::metadata(&source).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&source, permissions).unwrap();
    let target = sandbox.folder("to");

    go(copy(&source, &target));

    let copied = fs::metadata(sandbox.path(r"to\a.txt")).unwrap();
    assert!(copied.permissions().readonly());
    assert_eq!(copied.modified().unwrap(), fs::metadata(&source).unwrap().modified().unwrap());
    for path in [source, sandbox.path(r"to\a.txt")] {
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        fs::set_permissions(&path, permissions).unwrap();
    }
}

#[test]
fn copy_onto_its_own_folder_makes_numbered_copies() {
    let sandbox = Sandbox::new();
    let source = sandbox.file(r"here\a.txt", "a");
    let folder = sandbox.path("here");

    go(copy(&source, &folder));
    go(copy(&source, &folder));

    assert_eq!(sandbox.names("here"), ["a - Copy (2).txt", "a - Copy.txt", "a.txt"]);
}

#[test]
fn folder_cannot_be_copied_into_itself() {
    let sandbox = Sandbox::new();
    sandbox.file(r"tree\a.txt", "a");
    let inner = sandbox.folder(r"tree\inner");
    let script = Script::default();

    let outcome = run_with(copy(&sandbox.path("tree"), &inner), &script);

    assert!(outcome.done.is_empty());
    assert_eq!(script.asked(), 1);
    assert!(matches!(
        &script.questions.borrow()[0],
        Question::Problem { choices, .. } if !choices.contains(&Answer::Retry)
    ));
    assert_eq!(sandbox.names(r"tree\inner"), [""; 0]);
}

#[test]
fn folder_cannot_be_copied_into_itself_through_a_junction() {
    let sandbox = Sandbox::new();
    let tree = sandbox.folder("tree");
    sandbox.file(r"tree\a.txt", "a");
    let alias = sandbox.junction("alias", &tree);
    let script = Script::default();

    let outcome = run_with(copy(&tree, &alias), &script);

    assert!(outcome.done.is_empty());
    assert_eq!(script.asked(), 1);
    assert_eq!(sandbox.names("tree"), ["a.txt"]);
}

#[test]
fn replace_sends_the_old_file_to_the_bin_and_undo_brings_it_back() {
    let sandbox = Sandbox::new();
    let source = sandbox.file(r"from\a.txt", "new");
    let old = sandbox.file(r"to\a.txt", "old");
    let script = Script::answering(&[Answer::Replace]);

    let outcome = run_with(copy(&source, &sandbox.path("to")), &script);

    assert_eq!(read(&old), "new");
    assert!(matches!(outcome.done[0], Done::Recycled { .. }));
    assert!(matches!(outcome.done[1], Done::Created { .. }));
    assert_eq!(sandbox.names("to"), ["a.txt"]);

    // The new file goes to the bin, and the old one returns.
    let undone = undo(outcome);
    assert_eq!(read(&old), "old");
    purge(&undone);
}

#[test]
fn keep_both_numbers_the_new_file() {
    let sandbox = Sandbox::new();
    let source = sandbox.file(r"from\a.txt", "new");
    let old = sandbox.file(r"to\a.txt", "old");
    sandbox.file(r"to\a (2).txt", "older");
    let script = Script::answering(&[Answer::KeepBoth]);

    run_with(copy(&source, &sandbox.path("to")), &script);

    assert_eq!(read(&old), "old");
    assert_eq!(read(&sandbox.path(r"to\a (3).txt")), "new");
}

#[test]
fn skip_leaves_both_files_alone() {
    let sandbox = Sandbox::new();
    let source = sandbox.file(r"from\a.txt", "new");
    let old = sandbox.file(r"to\a.txt", "old");
    let script = Script::answering(&[Answer::Skip]);

    let outcome = run_with(copy(&source, &sandbox.path("to")), &script);

    assert_eq!(read(&old), "old");
    assert!(outcome.done.is_empty());
}

#[test]
fn apply_to_all_asks_once() {
    let sandbox = Sandbox::new();
    let sources = vec![sandbox.file(r"from\a.txt", "new"), sandbox.file(r"from\b.txt", "new")];
    sandbox.file(r"to\a.txt", "old");
    sandbox.file(r"to\b.txt", "old");
    let script = Script::always(Answer::KeepBoth);

    run_with(
        Job::Copy {
            sources,
            folder: sandbox.path("to"),
        },
        &script,
    );

    assert_eq!(script.asked(), 1);
    assert_eq!(sandbox.names("to"), ["a (2).txt", "a.txt", "b (2).txt", "b.txt"]);
}

#[test]
fn merge_fills_the_existing_folder_and_asks_about_each_clash() {
    let sandbox = Sandbox::new();
    sandbox.file(r"from\tree\new.txt", "new");
    sandbox.file(r"from\tree\same.txt", "theirs");
    sandbox.file(r"to\tree\same.txt", "ours");
    sandbox.file(r"to\tree\kept.txt", "kept");
    let script = Script::answering(&[Answer::Merge, Answer::Skip]);

    let outcome = run_with(copy(&sandbox.path(r"from\tree"), &sandbox.path("to")), &script);

    assert_eq!(sandbox.names(r"to\tree"), ["kept.txt", "new.txt", "same.txt"]);
    assert_eq!(read(&sandbox.path(r"to\tree\same.txt")), "ours");
    assert_eq!(script.asked(), 2);
    // Only what is new: the folder was already there, so undo must keep it.
    assert_eq!(
        outcome.done,
        [Done::Created {
            path: sandbox.path(r"to\tree\new.txt")
        }]
    );
}

#[test]
fn file_against_folder_offers_no_replace_or_merge() {
    let sandbox = Sandbox::new();
    let source = sandbox.file(r"from\thing", "file");
    sandbox.file(r"to\thing\inside.txt", "kept");
    let script = Script::answering(&[Answer::KeepBoth]);

    run_with(copy(&source, &sandbox.path("to")), &script);

    assert!(matches!(
        &script.questions.borrow()[0],
        Question::Conflict { choices, .. }
            if *choices == [Answer::KeepBoth, Answer::Skip, Answer::Cancel]
    ));
    assert_eq!(read(&sandbox.path(r"to\thing\inside.txt")), "kept");
    assert_eq!(read(&sandbox.path(r"to\thing (2)")), "file");
}

#[test]
fn copy_makes_a_junction_a_junction_and_stays_out_of_it() {
    let sandbox = Sandbox::new();
    let outside = sandbox.file(r"outside\secret.txt", "secret");
    sandbox.file(r"from\tree\a.txt", "a");
    sandbox.junction(r"from\tree\link", outside.parent().unwrap());

    go(copy(&sandbox.path(r"from\tree"), &sandbox.folder("to")));

    let copied = sys::stat(&sandbox.path(r"to\tree\link")).unwrap().unwrap();
    assert!(copied.is_link());
    assert_eq!(read(&sandbox.path(r"to\tree\link\secret.txt")), "secret");
    assert_eq!(sandbox.names("outside"), ["secret.txt"]);
}

#[test]
fn copy_makes_a_symlink_a_symlink_or_reports_why_not() {
    let sandbox = Sandbox::new();
    let outside = sandbox.file("outside.txt", "secret");
    let link = sandbox.path(r"from\link.txt");
    fs::create_dir(sandbox.path("from")).unwrap();
    if std::os::windows::fs::symlink_file(&outside, &link).is_err() {
        // This account can't make symlinks, so a copy can't either.
        return;
    }
    let target = sandbox.folder("to");

    go(copy(&link, &target));

    assert!(sys::stat(&sandbox.path(r"to\link.txt")).unwrap().unwrap().is_link());
    assert_eq!(read(&outside), "secret");
}

#[test]
fn cancel_leaves_no_partial_file_and_keeps_the_source() {
    let sandbox = Sandbox::new();
    let source = sandbox.path(r"from\big.bin");
    fs::create_dir(sandbox.path("from")).unwrap();
    fs::write(&source, vec![7u8; 8 * 1024 * 1024]).unwrap();
    let target = sandbox.folder("to");
    let control = Arc::new(Control::default());
    let stopper = control.clone();
    let script = Script {
        during: Some(Box::new(move |progress: &Progress| {
            if progress.bytes > 0 {
                stopper.cancel();
            }
        })),
        ..Script::default()
    };

    let outcome = run(copy(&source, &target), &script, &control);

    assert!(outcome.cancelled);
    assert!(outcome.done.is_empty());
    assert_eq!(sandbox.names("to"), [""; 0]);
    assert_eq!(fs::metadata(&source).unwrap().len(), 8 * 1024 * 1024);
}

/// `count` small files in `folder`, each holding its own number.
fn many(sandbox: &Sandbox, folder: &str, count: usize) {
    for number in 0..count {
        sandbox.file(&format!(r"{folder}\{number}.txt"), &number.to_string());
    }
}

#[test]
fn files_copied_side_by_side_each_land_whole_and_undo_as_one() {
    for verify in [false, true] {
        let sandbox = Sandbox::new();
        many(&sandbox, r"from\tree", 60);
        many(&sandbox, r"from\tree\deep", 20);
        let target = sandbox.folder("to");
        let last = Arc::new(Mutex::new(Progress::default()));
        let seen = last.clone();
        let during: During = Box::new(move |progress: &Progress| *seen.lock().unwrap() = progress.clone());
        let script = Script { verify, during: Some(during), ..Script::default() };

        let outcome = run_with(copy(&sandbox.path(r"from\tree"), &target), &script);

        assert_eq!(outcome.done, [Done::Created { path: sandbox.path(r"to\tree") }]);
        assert_eq!(sandbox.names(r"to\tree").len(), 61, "no part files stay");
        for number in 0..60 {
            assert_eq!(read(&sandbox.path(&format!(r"to\tree\{number}.txt"))), number.to_string());
        }
        assert_eq!(sandbox.names(r"to\tree\deep").len(), 20);
        assert_eq!(script.asked(), 0);
        let last = last.lock().unwrap();
        assert_eq!((last.items, last.bytes), (last.total_items, last.total_bytes));
    }
}

#[test]
fn a_locked_file_among_many_asks_and_the_rest_land() {
    let sandbox = Sandbox::new();
    many(&sandbox, r"from\tree", 30);
    let target = sandbox.folder("to");
    let _held = lock(&sandbox.path(r"from\tree\7.txt"));
    let script = Script::answering(&[Answer::Skip]);

    let outcome = run_with(copy(&sandbox.path(r"from\tree"), &target), &script);

    assert_eq!(script.asked(), 1);
    assert_eq!(outcome.failed.len(), 1);
    assert_eq!(outcome.failed[0].source, sandbox.path(r"from\tree\7.txt"));
    let names = sandbox.names(r"to\tree");
    assert_eq!(names.len(), 29);
    assert!(!names.contains(&"7.txt".to_string()));
}

#[test]
fn picks_of_one_name_and_names_already_there_still_ask() {
    let sandbox = Sandbox::new();
    let sources = vec![
        sandbox.file(r"one\a.txt", "one"),
        sandbox.file(r"two\A.txt", "two"),
        sandbox.file(r"one\b.txt", "b"),
        sandbox.file(r"one\c.txt", "c"),
    ];
    sandbox.file(r"to\c.txt", "there first");
    let script = Script::always(Answer::KeepBoth);

    let outcome = run_with(Job::Copy { sources, folder: sandbox.path("to") }, &script);

    assert_eq!(outcome.done.len(), 4);
    assert_eq!(sandbox.names("to").len(), 5);
    assert_eq!(read(&sandbox.path(r"to\a.txt")), "one");
    assert_eq!(read(&sandbox.path(r"to\c.txt")), "there first");
}

#[test]
fn cancel_among_many_leaves_only_whole_files() {
    let sandbox = Sandbox::new();
    many(&sandbox, r"from\tree", 200);
    let target = sandbox.folder("to");
    let control = Arc::new(Control::default());
    let stopper = control.clone();
    let during: During = Box::new(move |progress: &Progress| {
        if progress.items >= 5 {
            stopper.cancel();
        }
    });
    let script = Script { during: Some(during), ..Script::default() };

    let outcome = run(copy(&sandbox.path(r"from\tree"), &target), &script, &control);

    assert!(outcome.cancelled);
    assert_eq!(outcome.done, [Done::Created { path: sandbox.path(r"to\tree") }]);
    for name in sandbox.names(r"to\tree") {
        assert_eq!(read(&sandbox.path(&format!(r"to\tree\{name}"))), name.trim_end_matches(".txt"));
    }
}

#[test]
fn many_files_moved_across_drives_all_go() {
    let sandbox = Sandbox::new();
    many(&sandbox, r"from\tree", 40);
    let target = sandbox.folder("to");
    test_guard::pretend_other_drive(true);
    let outcome = run_with(moving(&sandbox.path(r"from\tree"), &target), &Script::default());
    test_guard::pretend_other_drive(false);

    assert_eq!(outcome.done.len(), 1);
    assert!(!exists(&sandbox.path(r"from\tree")));
    assert_eq!(sandbox.names(r"to\tree").len(), 40);
}

/// Prints how long many small files take one at a time and side by side:
/// `cargo test --release copy_speed -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement, not a check"]
fn copy_speed() {
    let sandbox = Sandbox::new();
    let tree = sandbox.folder("from");
    for number in 0..5000 {
        fs::write(tree.join(format!("{number}.bin")), vec![number as u8; 4096]).unwrap();
    }
    println!("the drive says it has no moving parts: {}", sys::seeks_freely(&tree));
    for (round, lanes) in [1, 8, 1, 8, 1, 8].into_iter().enumerate() {
        let target = sandbox.folder(&format!("to-{round}"));
        let start = std::time::Instant::now();
        let outcome = run_with(copy(&tree, &target), &Script { lanes: Some(lanes), ..Script::default() });
        assert_eq!(outcome.done.len(), 1);
        println!("5,000 files of 4 KB, {lanes} at a time: {:.2} s", start.elapsed().as_secs_f64());
    }
}

#[test]
fn pause_holds_the_job_until_resume() {
    let sandbox = Sandbox::new();
    let source = sandbox.file(r"from\a.txt", "a");
    let target = sandbox.folder("to");
    let root = sandbox.0.clone();
    let control = Arc::new(Control::default());
    control.pause();

    let job = {
        let control = control.clone();
        thread::spawn(move || {
            test_guard::enter(&root);
            run(copy(&source, &target), &Script::default(), &control).done.len()
        })
    };
    thread::sleep(Duration::from_millis(150));
    assert!(!job.is_finished());
    assert_eq!(sandbox.names("to"), [""; 0]);

    control.resume();
    assert_eq!(job.join().unwrap(), 1);
    assert_eq!(sandbox.names("to"), ["a.txt"]);
}

#[test]
fn locked_source_can_be_retried_after_it_unlocks() {
    let sandbox = Sandbox::new();
    let source = sandbox.file(r"from\a.txt", "a");
    let target = sandbox.folder("to");
    let held = RefCell::new(Some(lock(&source)));
    // Copying reads the whole file, so the lock stops it with a sharing error.
    struct Unlocks<'a>(Script, &'a RefCell<Option<fs::File>>);
    impl Host for Unlocks<'_> {
        fn progress(&self, progress: &Progress) {
            self.0.progress(progress);
        }
        fn ask(&self, question: Question) -> Reply {
            self.1.borrow_mut().take();
            self.0.ask(question)
        }
    }
    let host = Unlocks(Script::answering(&[Answer::Retry]), &held);

    let outcome = run(copy(&source, &target), &host, &Arc::new(Control::default()));

    assert_eq!(host.0.asked(), 1);
    assert_eq!(outcome.done.len(), 1);
    assert_eq!(read(&sandbox.path(r"to\a.txt")), "a");
}

#[test]
fn name_ending_in_a_dot_is_a_different_file_from_the_one_without() {
    let sandbox = Sandbox::new();
    let plain = sandbox.file(r"from\thing", "plain");
    let dotted = sandbox.path(r"from\thing.");
    write_extended(&dotted, "dotted");
    let target = sandbox.folder("to");

    go(copy(&dotted, &target));
    assert_eq!(read_extended(&sandbox.path(r"to\thing.")), "dotted");

    go(Job::Delete {
        paths: vec![dotted.clone()],
    });
    assert!(!exists(&dotted));
    assert_eq!(read(&plain), "plain");
}

// Move.

#[test]
fn move_on_one_drive_renames_and_undo_moves_back() {
    let sandbox = Sandbox::new();
    let source = sandbox.file(r"from\tree\a.txt", "a");
    let tree = sandbox.path(r"from\tree");
    let target = sandbox.folder("to");

    let outcome = go(moving(&tree, &target));

    assert_eq!(read(&sandbox.path(r"to\tree\a.txt")), "a");
    assert!(!tree.exists());
    assert_eq!(
        outcome.done,
        [Done::Moved {
            from: tree.clone(),
            to: sandbox.path(r"to\tree")
        }]
    );

    undo(outcome);
    assert_eq!(read(&source), "a");
    assert_eq!(sandbox.names("to"), [""; 0]);
}

#[test]
fn gather_makes_a_folder_moves_the_picks_in_and_undo_puts_all_of_it_back() {
    let sandbox = Sandbox::new();
    let one = sandbox.file(r"here\Trip.jpg", "1");
    let two = sandbox.file(r"here\notes.txt", "2");
    let here = sandbox.path("here");

    let outcome = go(Job::Gather { sources: vec![one.clone(), two.clone()], folder: here.clone(), name: Some("Trip".to_string()) });

    assert_eq!(sandbox.names("here"), ["Trip"]);
    assert_eq!(sandbox.names(r"here\Trip"), ["Trip.jpg", "notes.txt"]);
    assert!(matches!(&outcome.done[0], Done::Created { path } if *path == sandbox.path(r"here\Trip")));

    undo(outcome);
    assert_eq!(sandbox.names("here"), ["Trip.jpg", "notes.txt"]);
    assert_eq!(read(&one), "1");
    assert_eq!(read(&two), "2");
}

#[test]
fn gather_with_a_name_windows_refuses_or_a_taken_one_still_makes_a_folder() {
    let sandbox = Sandbox::new();
    let here = sandbox.folder("here");
    sandbox.folder(r"here\Trip");

    go(Job::Gather { sources: Vec::new(), folder: here.clone(), name: Some("Trip".to_string()) });
    go(Job::Gather { sources: Vec::new(), folder: here.clone(), name: Some("a:b".to_string()) });

    assert_eq!(sandbox.names("here"), ["New folder", "Trip", "Trip (2)"]);
}

#[test]
fn a_conflict_says_how_many_names_are_taken_and_how_many_are_free() {
    let sandbox = Sandbox::new();
    let sources = vec![sandbox.file(r"from\a.txt", "new"), sandbox.file(r"from\b.txt", "new"), sandbox.file(r"from\c.txt", "new")];
    sandbox.file(r"to\a.txt", "old");
    let host = Script::always(Answer::Skip);
    run_with(Job::Copy { sources, folder: sandbox.path("to") }, &host);

    let asked = host.questions.borrow_mut().pop();
    match asked {
        Some(Question::Conflict { clashes, fresh, source_path, target_path, .. }) => {
            assert_eq!((clashes, fresh), (1, 2));
            assert_eq!(source_path, Some(sandbox.path(r"from\a.txt").to_string_lossy().into_owned()));
            assert_eq!(target_path, sandbox.path(r"to\a.txt").to_string_lossy().into_owned());
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_conflict_count_looks_inside_folders_that_merge() {
    let sandbox = Sandbox::new();
    for name in ["a", "b", "c"] {
        sandbox.file(&format!(r"from\pics\{name}"), "new");
    }
    sandbox.file(r"to\pics\a", "old");
    let host = Script::always(Answer::Skip);
    run_with(Job::Copy { sources: vec![sandbox.path(r"from\pics")], folder: sandbox.path("to") }, &host);

    let first = host.questions.borrow_mut().drain(..).next();
    match first {
        Some(Question::Conflict { clashes, fresh, .. }) => assert_eq!((clashes, fresh), (1, 2)),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_copy_lists_what_it_skipped_after_a_problem_for_a_later_try() {
    let sandbox = Sandbox::new();
    let locked = sandbox.file(r"from\locked.txt", "x");
    let fine = sandbox.file(r"from\fine.txt", "y");
    let to = sandbox.folder("to");
    let held = lock(&locked);

    let outcome = run_with(Job::Copy { sources: vec![locked.clone(), fine], folder: to.clone() }, &Script::always(Answer::Skip));

    assert_eq!(outcome.failed, [Failed { source: locked.clone(), folder: to.clone(), moving: false }]);
    assert_eq!(sandbox.names("to"), ["fine.txt"]);
    drop(held);
}

/// Takes away one of the user's rights on `folder` until dropped, such as `RD` to list it.
struct Denied(PathBuf);

impl Denied {
    fn new(folder: &Path, right: &str) -> Self {
        let user = std::env::var("USERNAME").unwrap();
        let denied = Command::new("icacls").arg(folder).args(["/deny", &format!("{user}:({right})")]).output().unwrap();
        assert!(denied.status.success(), "{denied:?}");
        Self(folder.to_path_buf())
    }
}

impl Drop for Denied {
    fn drop(&mut self) {
        let user = std::env::var("USERNAME").unwrap();
        let _ = Command::new("icacls").arg(&self.0).args(["/remove:d", &user]).output();
    }
}

#[test]
fn a_folder_that_cant_be_listed_is_listed_as_skipped() {
    let sandbox = Sandbox::new();
    sandbox.file(r"from\tree\fine.txt", "y");
    let closed = sandbox.folder(r"from\tree\closed");
    let to = sandbox.folder("to");
    let held = Denied::new(&closed, "RD");

    let outcome = run_with(Job::Copy { sources: vec![sandbox.path(r"from\tree")], folder: to.clone() }, &Script::always(Answer::Skip));
    drop(held);

    assert_eq!(outcome.failed, [Failed { source: closed, folder: to.join("tree"), moving: false }]);
    assert_eq!(read(&sandbox.path(r"to\tree\fine.txt")), "y");
}

#[test]
fn an_undo_lists_what_it_skipped_but_offers_no_try_again() {
    let sandbox = Sandbox::new();
    let moved = go(moving(&sandbox.file(r"from\a.txt", "a"), &sandbox.folder("to")));
    let copied = go(copy(&sandbox.file(r"from\b.txt", "b"), &sandbox.path("to")));
    let (a, b) = (sandbox.path(r"to\a.txt"), sandbox.path(r"to\b.txt"));
    let held = (lock(&a), lock(&b));

    let mut records = moved.done;
    records.extend(copied.done);
    let outcome = run_with(Job::Undo { records }, &Script::always(Answer::Skip));

    let mut skipped: Vec<PathBuf> = outcome.failed.iter().map(|failed| failed.source.clone()).collect();
    skipped.sort();
    assert_eq!(skipped, [a, b]);
    assert!(!outcome.retries);
    drop(held);
    assert!(go(copy(&sandbox.path(r"from\b.txt"), &sandbox.folder("again"))).retries);
}

#[test]
fn a_checked_copy_reads_back_the_same_bytes() {
    let sandbox = Sandbox::new();
    let a = sandbox.file("a.txt", "hello");
    let go_on = || true;
    assert!(sys::same_bytes(&a, &sandbox.file("b.txt", "hello"), &go_on).unwrap());
    assert!(!sys::same_bytes(&a, &sandbox.file("c.txt", "hellO"), &go_on).unwrap());
    assert!(!sys::same_bytes(&a, &sandbox.file("d.txt", "hello!"), &go_on).unwrap());
    assert!(sys::same_bytes(&a, &sandbox.path("b.txt"), &|| false).is_err(), "a cancel stops the check");

    let script = Script { verify: true, ..Script::default() };
    let outcome = run_with(copy(&a, &sandbox.folder("to")), &script);
    assert_eq!(script.asked(), 0);
    assert!(outcome.failed.is_empty());
    assert_eq!(read(&sandbox.path(r"to\a.txt")), "hello");
}

#[test]
fn move_onto_its_own_folder_does_nothing() {
    let sandbox = Sandbox::new();
    let source = sandbox.file(r"here\a.txt", "a");
    let script = Script::default();

    let outcome = run_with(moving(&source, &sandbox.path("here")), &script);

    assert_eq!(script.asked(), 0);
    assert!(outcome.done.is_empty());
    assert_eq!(read(&source), "a");
}

#[test]
fn folder_cannot_be_moved_into_itself() {
    let sandbox = Sandbox::new();
    sandbox.file(r"tree\a.txt", "a");
    let inner = sandbox.folder(r"tree\inner");
    let script = Script::default();

    let outcome = run_with(moving(&sandbox.path("tree"), &inner), &script);

    assert!(outcome.done.is_empty());
    assert_eq!(script.asked(), 1);
    assert_eq!(sandbox.names("tree"), ["a.txt", "inner"]);
}

#[test]
fn move_replace_keeps_the_old_file_in_the_bin() {
    let sandbox = Sandbox::new();
    let source = sandbox.file(r"from\a.txt", "new");
    let old = sandbox.file(r"to\a.txt", "old");
    let script = Script::answering(&[Answer::Replace]);

    let outcome = run_with(moving(&source, &sandbox.path("to")), &script);

    assert_eq!(read(&old), "new");
    assert!(!source.exists());
    assert_eq!(sandbox.names("to"), ["a.txt"]);

    undo(outcome);
    assert_eq!(read(&old), "old");
    assert_eq!(read(&source), "new");
}

#[test]
fn failed_replace_keeps_both_files_where_they_were() {
    let sandbox = Sandbox::new();
    let source = sandbox.file(r"from\a.txt", "new");
    let old = sandbox.file(r"to\a.txt", "old");
    let _held = lock(&old);
    let script = Script::answering(&[Answer::Replace, Answer::Skip]);

    let outcome = run_with(moving(&source, &sandbox.path("to")), &script);

    drop(_held);
    assert!(outcome.done.is_empty());
    assert_eq!(read(&source), "new");
    assert_eq!(read(&old), "old");
    assert_eq!(sandbox.names("to"), ["a.txt"]);
}

/// Sweeps as a later start would, while the job waits on a question.
struct SweepingAsk {
    script: Script,
    folder: PathBuf,
}

impl Host for SweepingAsk {
    fn progress(&self, _progress: &Progress) {}

    fn ask(&self, question: Question) -> Reply {
        remove_leftovers(&self.folder, std::process::id()).unwrap();
        self.script.ask(question)
    }
}

#[test]
fn a_sweep_never_takes_the_only_copy_of_a_move_that_stopped_midway() {
    let sandbox = Sandbox::new();
    let source = sandbox.file(r"from\a.txt", "new");
    let old = sandbox.file(r"to\a.txt", "old");
    let _held = lock(&old);
    let host = SweepingAsk {
        script: Script::answering(&[Answer::Replace, Answer::Skip]),
        folder: sandbox.path("to"),
    };

    run(moving(&source, &sandbox.path("to")), &host, &Arc::new(Control::default()));

    drop(_held);
    assert_eq!(read(&source), "new");
    assert_eq!(read(&old), "old");
}

#[test]
fn replace_through_a_junction_alias_never_destroys_the_source() {
    let sandbox = Sandbox::new();
    let source = sandbox.file(r"real\a.txt", "a");
    let alias = sandbox.junction("alias", &sandbox.path("real"));
    let script = Script::always(Answer::Replace);

    let outcome = run_with(moving(&alias.join("a.txt"), &sandbox.path("real")), &script);

    assert_eq!(script.asked(), 0);
    assert!(outcome.done.is_empty());
    assert_eq!(read(&source), "a");
}

#[test]
fn merge_on_one_drive_moves_the_contents_and_removes_the_emptied_folder() {
    let sandbox = Sandbox::new();
    sandbox.file(r"from\tree\sub\a.txt", "a");
    sandbox.file(r"to\tree\sub\b.txt", "b");
    let script = Script::always(Answer::Merge);

    let outcome = run_with(moving(&sandbox.path(r"from\tree"), &sandbox.path("to")), &script);

    assert_eq!(sandbox.names(r"to\tree\sub"), ["a.txt", "b.txt"]);
    assert_eq!(sandbox.names("from"), [""; 0]);

    undo(outcome);
    assert_eq!(read(&sandbox.path(r"from\tree\sub\a.txt")), "a");
    assert_eq!(sandbox.names(r"to\tree\sub"), ["b.txt"]);
}

#[test]
fn move_across_drives_copies_then_removes_and_undo_moves_back() {
    let sandbox = Sandbox::new();
    sandbox.file(r"from\tree\a.txt", "a");
    sandbox.file(r"from\tree\sub\b.txt", "b");
    sandbox.folder(r"from\tree\empty");
    let tree = sandbox.path(r"from\tree");
    let target = sandbox.folder("to");
    test_guard::pretend_other_drive(true);

    let outcome = go(moving(&tree, &target));

    assert_eq!(read(&sandbox.path(r"to\tree\sub\b.txt")), "b");
    assert!(sandbox.path(r"to\tree\empty").is_dir());
    assert!(!tree.exists());
    assert_eq!(
        outcome.done,
        [Done::Moved {
            from: tree.clone(),
            to: sandbox.path(r"to\tree")
        }]
    );

    undo(outcome);
    test_guard::pretend_other_drive(false);
    assert_eq!(read(&tree.join(r"sub\b.txt")), "b");
    assert_eq!(sandbox.names("to"), [""; 0]);
}

#[test]
fn move_across_drives_keeps_a_folders_dates() {
    let sandbox = Sandbox::new();
    sandbox.file(r"from\tree\a.txt", "a");
    let tree = sandbox.path(r"from\tree");
    let target = sandbox.folder("to");
    sys::set_times(&tree, 131_000_000_000_000_000, 132_000_000_000_000_000).unwrap();
    test_guard::pretend_other_drive(true);

    go(moving(&tree, &target));

    test_guard::pretend_other_drive(false);
    let moved = sys::stat(&sandbox.path(r"to\tree")).unwrap().unwrap();
    assert_eq!(moved.modified, 132_000_000_000_000_000);
    assert_eq!(moved.created, 131_000_000_000_000_000);
}

#[test]
fn cancelled_move_across_drives_keeps_every_source() {
    let sandbox = Sandbox::new();
    sandbox.file(r"from\tree\a.txt", "a");
    sandbox.file(r"from\tree\b.txt", "b");
    let tree = sandbox.path(r"from\tree");
    let target = sandbox.folder("to");
    test_guard::pretend_other_drive(true);
    let control = Arc::new(Control::default());
    let stopper = control.clone();
    let script = Script {
        during: Some(Box::new(move |progress: &Progress| {
            if progress.items >= 2 {
                stopper.cancel();
            }
        })),
        ..Script::default()
    };

    let outcome = run(moving(&tree, &target), &script, &control);

    test_guard::pretend_other_drive(false);
    assert!(outcome.cancelled);
    assert_eq!(sandbox.names(r"from\tree"), ["a.txt", "b.txt"]);
    // What landed is logged as a copy, so undo can remove it.
    assert_eq!(
        outcome.done,
        [Done::Created {
            path: sandbox.path(r"to\tree")
        }]
    );
}

#[test]
fn source_that_changes_during_a_move_across_drives_is_kept() {
    let sandbox = Sandbox::new();
    let changing = sandbox.file(r"from\tree\a.txt", "a");
    let tree = sandbox.path(r"from\tree");
    let target = sandbox.folder("to");
    test_guard::pretend_other_drive(true);
    let path = changing.clone();
    let script = Script {
        during: Some(Box::new(move |progress: &Progress| {
            if progress.items >= 2 {
                fs::write(&path, "a much newer version").unwrap();
            }
        })),
        ..Script::default()
    };

    let outcome = run_with(moving(&tree, &target), &script);

    test_guard::pretend_other_drive(false);
    assert_eq!(read(&changing), "a much newer version");
    assert_eq!(read(&sandbox.path(r"to\tree\a.txt")), "a");
    assert_eq!(outcome.kept, [changing]);
    assert!(tree.is_dir());
}

#[test]
fn folder_that_gains_a_file_during_a_move_across_drives_stays() {
    let sandbox = Sandbox::new();
    sandbox.file(r"from\tree\a.txt", "a");
    let tree = sandbox.path(r"from\tree");
    let target = sandbox.folder("to");
    test_guard::pretend_other_drive(true);
    let late = tree.join("late.txt");
    let written = late.clone();
    let script = Script {
        during: Some(Box::new(move |progress: &Progress| {
            if progress.items >= 2 {
                fs::write(&written, "late").unwrap();
            }
        })),
        ..Script::default()
    };

    run_with(moving(&tree, &target), &script);

    test_guard::pretend_other_drive(false);
    assert_eq!(read(&late), "late");
    assert_eq!(sandbox.names(r"from\tree"), ["late.txt"]);
}

#[test]
fn junction_moved_across_drives_leaves_its_target_alone() {
    let sandbox = Sandbox::new();
    let outside = sandbox.file(r"outside\secret.txt", "secret");
    let link = sandbox.junction(r"from\link", outside.parent().unwrap());
    let target = sandbox.folder("to");
    test_guard::pretend_other_drive(true);

    go(moving(&link, &target));

    test_guard::pretend_other_drive(false);
    assert!(!exists(&link));
    assert!(sys::stat(&sandbox.path(r"to\link")).unwrap().unwrap().is_link());
    assert_eq!(read(&outside), "secret");
}

// ZIP.

fn zip_of(path: &Path, entries: &[(&str, &[u8])]) {
    let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
    for (name, bytes) in entries {
        let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        zip.start_file(*name, stored).unwrap();
        std::io::Write::write_all(&mut zip, bytes).unwrap();
    }
    zip.finish().unwrap();
}

#[test]
fn rows_of_two_archives_and_a_file_copy_as_one_job_with_one_undo() {
    let sandbox = Sandbox::new();
    let first = sandbox.path("one.zip");
    let second = sandbox.path("two.zip");
    zip_of(&first, &[("a.txt", b"a"), ("skip.txt", b"no")]);
    zip_of(&second, &[("docs/b.txt", b"b")]);
    let plain = sandbox.file("c.txt", "c");
    let into = sandbox.path("to");
    fs::create_dir_all(&into).unwrap();
    let from = |archive: &Path, inner: &str| Job::Unzip {
        archives: vec![archive.to_path_buf()],
        own_folder: false,
        smart: false,
        only: vec![inner.into()],
        password: None,
        into: Some(into.clone()),
    };

    let outcome = go(Job::Several {
        jobs: vec![from(&first, "a.txt"), from(&second, "docs"), copy(&plain, &into)],
    });

    assert!(outcome.failed.is_empty());
    assert_eq!(sandbox.names("to"), ["a.txt", "c.txt", "docs"]);
    assert_eq!(read(&sandbox.path(r"to\docs\b.txt")), "b");
    undo(outcome);
    assert!(sandbox.names("to").is_empty());
}

#[test]
fn parts_of_a_job_of_several_share_the_bar_by_weight() {
    let near = |got: Vec<f64>, want: &[f64]| got.iter().zip(want).all(|(got, want)| (got - want).abs() < 1e-9);
    // One that can't be weighed counts as an average one.
    assert!(near(shares(&[1000, 0, 3000]), &[1.0 / 6.0, 2.0 / 6.0, 3.0 / 6.0]));
    assert!(near(shares(&[0, 0]), &[0.5, 0.5]), "with none weighed, each gets the same");
}

fn unzip(archive: &Path, own_folder: bool) -> Job {
    Job::Unzip {
        archives: vec![archive.to_path_buf()],
        own_folder,
        smart: false,
        only: Vec::new(),
        password: None,
        into: None,
    }
}

fn entries_of(archive: &Path) -> Vec<String> {
    let zip = zip::ZipArchive::new(fs::File::open(archive).unwrap()).unwrap();
    let mut names: Vec<String> = zip.file_names().map(|name| name.unwrap().into_owned()).collect();
    names.sort();
    names
}

#[test]
fn a_zip_holds_a_tree_and_extracts_to_the_same_tree() {
    let sandbox = Sandbox::new();
    let folder = sandbox.path(r"here\tree");
    sandbox.file(r"here\tree\top.txt", "top");
    sandbox.file(r"here\tree\deep\ünï.txt", "deep");
    fs::create_dir_all(folder.join("empty")).unwrap();
    let long_ago = sys::stat(&sandbox.path(r"here\tree\top.txt")).unwrap().unwrap().modified;

    let outcome = go(Job::Zip { sources: vec![folder], level: ZipLevel::Normal, password: None, format: ArchiveFormat::Zip, aes: false });

    let archive = sandbox.path(r"here\tree.zip");
    assert_eq!(outcome.done, [Done::Created { path: archive.clone() }]);
    assert_eq!(sandbox.names("here"), ["tree", "tree.zip"], "no working file stays");
    assert_eq!(entries_of(&archive), ["tree/", "tree/deep/", "tree/deep/ünï.txt", "tree/empty/", "tree/top.txt"]);

    fs::create_dir(sandbox.path("out")).unwrap();
    fs::rename(&archive, sandbox.path(r"out\tree.zip")).unwrap();
    let extracted = go(unzip(&sandbox.path(r"out\tree.zip"), false));

    assert_eq!(read(&sandbox.path(r"out\tree\top.txt")), "top");
    assert_eq!(read(&sandbox.path(r"out\tree\deep\ünï.txt")), "deep");
    assert!(sandbox.path(r"out\tree\empty").is_dir());
    assert_eq!(extracted.done, [Done::Created { path: sandbox.path(r"out\tree") }], "the top folder stands for the rest");
    let landed = sys::stat(&sandbox.path(r"out\tree\top.txt")).unwrap().unwrap().modified;
    let seconds = landed.abs_diff(long_ago) / 10_000_000;
    assert!(seconds <= 2, "ZIP keeps times to two seconds, this is {seconds} off");
}

#[test]
fn one_entry_extracts_beside_the_archive_on_its_own() {
    let sandbox = Sandbox::new();
    let archive = sandbox.path(r"out\pack.zip");
    fs::create_dir(sandbox.path("out")).unwrap();
    let entries: [(&str, &[u8]); 4] =
        [("docs/a.txt", b"a"), ("docs/img/b.png", b"b"), ("docs/img/c.png", b"c"), ("docs/imgs.txt", b"not inside img")];
    zip_of(&archive, &entries);
    let only = |name: &str| Job::Unzip { archives: vec![archive.clone()], own_folder: false, smart: false, only: vec![name.into()], password: None, into: None };

    let file = go(only("docs/a.txt"));
    assert_eq!(read(&sandbox.path(r"out\a.txt")), "a");
    assert_eq!(file.done, [Done::Created { path: sandbox.path(r"out\a.txt") }]);

    go(only("docs/img/"));
    assert_eq!(sandbox.names(r"out\img"), ["b.png", "c.png"]);
    assert_eq!(sandbox.names("out"), ["a.txt", "img", "pack.zip"], "a folder brings only what is inside it");
}

#[test]
fn one_entry_is_found_in_any_case_as_a_zip_opened_as_a_folder_shows_it() {
    let sandbox = Sandbox::new();
    let archive = sandbox.path(r"out\pack.zip");
    fs::create_dir(sandbox.path("out")).unwrap();
    // One folder spelled two ways, as some tools write it.
    zip_of(&archive, &[("Docs/a.txt", b"a"), ("docs/Deep/b.txt", b"b"), ("docs/Deeper.txt", b"not inside Deep")]);
    let only = |name: &str| Job::Unzip { archives: vec![archive.clone()], own_folder: false, smart: false, only: vec![name.into()], password: None, into: None };

    go(only("docs/a.txt"));
    assert_eq!(read(&sandbox.path(r"out\a.txt")), "a");

    go(only("DOCS/deep"));
    assert_eq!(read(&sandbox.path(r"out\Deep\b.txt")), "b");
    assert_eq!(sandbox.names("out"), ["Deep", "a.txt", "pack.zip"], "a folder brings only what is inside it");
}

#[test]
fn a_tar_and_a_locked_7z_extract_like_a_zip() {
    let sandbox = Sandbox::new();
    fs::create_dir(sandbox.path("out")).unwrap();
    let tar = sandbox.path(r"out\pics.tar.gz");
    let mut squeezed = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    std::io::Write::write_all(&mut squeezed, &crate::packs::tests::tar_bytes()).unwrap();
    fs::write(&tar, squeezed.finish().unwrap()).unwrap();
    let zone = b"[ZoneTransfer]\r\nZoneId=3\r\n";
    sys::write_zone(&tar, zone).unwrap();

    let extracted = go(Job::Unzip { archives: vec![tar.clone()], own_folder: false, smart: true, only: Vec::new(), password: None, into: None });

    // Two items on top, so they get a folder named for the archive, without `.tar.gz`.
    assert_eq!(extracted.done, [Done::Created { path: sandbox.path(r"out\pics") }]);
    assert_eq!(read(&sandbox.path(r"out\pics\docs\deeper\b.txt")), "beta!");
    let top = sandbox.path(r"out\pics\top.txt");
    assert_eq!(sys::read_zone(&top).as_deref(), Some(zone.as_slice()));
    assert_eq!(sys::stat(&top).unwrap().unwrap().modified, 1_700_000_000 * 10_000_000 + 116_444_736_000_000_000, "the mark keeps the file's time");

    let seven = sandbox.path(r"out\locked.7z");
    crate::packs::tests::seven(&seven, Some("open sesame"), true, false);
    let only = Job::Unzip { archives: vec![seven], own_folder: false, smart: false, only: vec!["DOCS/".into()], password: Some("open sesame".into()), into: None };
    go(only);
    assert_eq!(read(&sandbox.path(r"out\docs\a.txt")), "alpha");
    assert_eq!(read(&sandbox.path(r"out\docs\deeper\b.txt")), "beta!");
    assert!(!exists(&sandbox.path(r"out\top.txt")), "only what was picked comes out");
}

#[test]
fn a_zip_can_store_or_squeeze_and_lock_its_files() {
    let sandbox = Sandbox::new();
    let text = "the same words again and again ".repeat(400);
    let source = sandbox.file(r"here\words.txt", &text);
    let zip = |level, password: Option<&str>| {
        go(Job::Zip { sources: vec![source.clone()], level, password: password.map(String::from), format: ArchiveFormat::Zip, aes: false });
        let archive = sandbox.path(r"here\words.zip");
        let bytes = fs::read(&archive).unwrap();
        fs::remove_file(&archive).unwrap();
        bytes
    };
    let open = |bytes: Vec<u8>| zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();

    let stored = open(zip(ZipLevel::Store, None)).by_index_raw(0).unwrap().compression();
    assert_eq!(stored, zip::CompressionMethod::Stored);
    let (fast, best) = (zip(ZipLevel::Fast, None).len(), zip(ZipLevel::Best, None).len());
    assert!(best <= fast && fast < text.len(), "best {best}, fast {fast}");

    let mut locked = open(zip(ZipLevel::Normal, Some("secret")));
    assert!(locked.by_index_raw(0).unwrap().encrypted());
    assert!(locked.by_index(0).is_err(), "it needs the password");
    let mut words = String::new();
    std::io::Read::read_to_string(&mut locked.by_index_decrypt(0, b"secret").unwrap(), &mut words).unwrap();
    assert_eq!(words, text);
    assert!(!open(zip(ZipLevel::Normal, Some(""))).by_index_raw(0).unwrap().encrypted(), "an empty password locks nothing");
}

#[test]
fn smart_extract_makes_a_folder_only_for_many_items_on_top() {
    let sandbox = Sandbox::new();
    fs::create_dir(sandbox.path("out")).unwrap();
    let one = sandbox.path(r"out\one.zip");
    zip_of(&one, &[("album/a.jpg", b"a"), ("album/b.jpg", b"b")]);
    let many = sandbox.path(r"out\many.zip");
    zip_of(&many, &[("a.jpg", b"a"), ("b.jpg", b"b")]);
    let smart = |archive: &Path| Job::Unzip { archives: vec![archive.to_path_buf()], own_folder: false, smart: true, only: Vec::new(), password: None, into: None };

    go(smart(&one));
    go(smart(&many));

    assert_eq!(sandbox.names("out"), ["album", "many", "many.zip", "one.zip"], "the album stays as it was, the loose files get a folder");
    assert_eq!(sandbox.names(r"out\many"), ["a.jpg", "b.jpg"]);
}

#[test]
fn a_new_7z_tar_or_aes_zip_reads_back_as_it_went_in() {
    let sandbox = Sandbox::new();
    let folder = sandbox.path(r"here\tree");
    sandbox.file(r"here\tree\top.txt", "top");
    sandbox.file(r"here\tree\deep\ünï.txt", "deep");
    fs::create_dir_all(folder.join("empty")).unwrap();
    let make = |format, password: Option<&str>, aes| {
        go(Job::Zip { sources: vec![folder.clone()], level: ZipLevel::Fast, password: password.map(String::from), format, aes });
    };
    let names = |listed: &crate::packs::Listed| {
        let mut names: Vec<_> = listed.items.iter().map(|item| (item.name.clone(), item.folder)).collect();
        names.sort();
        names
    };
    let tree = [("tree", true), ("tree/deep", true), ("tree/deep/ünï.txt", false), ("tree/empty", true), ("tree/top.txt", false)]
        .map(|(name, folder)| (name.to_string(), folder));

    make(ArchiveFormat::SevenZ, Some("open sesame"), false);
    let seven = sandbox.path(r"here\tree.7z");
    assert!(crate::packs::list(&seven, None).unwrap().hidden, "a locked 7z locks its names too");
    assert_eq!(names(&crate::packs::list(&seven, Some("open sesame")).unwrap()), tree);
    assert_eq!(crate::packs::read(&seven, "tree/deep/ünï.txt", 100, true, Some("open sesame")).unwrap(), b"deep");

    make(ArchiveFormat::Tar, Some("ignored"), false);
    make(ArchiveFormat::TarGz, None, false);
    for tar in [sandbox.path(r"here\tree.tar"), sandbox.path(r"here\tree.tar.gz")] {
        let listed = crate::packs::list(&tar, None).unwrap();
        assert_eq!(names(&listed), tree);
        assert!(!listed.locked());
        assert_eq!(crate::packs::read(&tar, "tree/top.txt", 100, true, None).unwrap(), b"top");
    }

    make(ArchiveFormat::Zip, Some("open sesame"), true);
    let mut zip = zip::ZipArchive::new(fs::File::open(sandbox.path(r"here\tree.zip")).unwrap()).unwrap();
    let index = zip.index_for_name("tree/top.txt").unwrap();
    assert!(zip.get_aes_verification_key_and_salt(index).unwrap().is_some(), "locked with AES");
    let mut top = String::new();
    std::io::Read::read_to_string(&mut zip.by_index_decrypt(index, b"open sesame").unwrap(), &mut top).unwrap();
    assert_eq!(top, "top");
}

#[test]
fn a_file_that_fails_partway_into_a_7z_is_left_out_and_the_rest_goes_in() {
    let sandbox = Sandbox::new();
    sandbox.file(r"here\tree\a.txt", "alpha");
    let stuck = sandbox.file(r"here\tree\b.txt", "beta");
    sandbox.file(r"here\tree\c.txt", "gamma");
    // Opens fine, and then every read fails, as a file locked by another app does.
    let holder = fs::OpenOptions::new().read(true).write(true).open(&stuck).unwrap();
    holder.lock().unwrap();
    let script = Script::answering(&[Answer::Retry, Answer::Skip]);
    let job = Job::Zip { sources: vec![sandbox.path(r"here\tree")], level: ZipLevel::Fast, password: None, format: ArchiveFormat::SevenZ, aes: false };

    run_with(job, &script);
    drop(holder);

    let questions = script.questions.borrow();
    assert_eq!(questions.len(), 2, "asked again after a retry: {questions:?}");
    assert!(questions.iter().all(|question| matches!(question, Question::Problem { path, .. } if Path::new(path) == stuck)), "{questions:?}");
    let seven = sandbox.path(r"here\tree.7z");
    let mut names: Vec<_> = crate::packs::list(&seven, None).unwrap().items.iter().filter(|item| !item.folder).map(|item| item.name.clone()).collect();
    names.sort();
    assert_eq!(names, ["tree/a.txt", "tree/c.txt"]);
    assert_eq!(crate::packs::read(&seven, "tree/c.txt", 100, true, None).unwrap(), b"gamma");
}

#[test]
fn a_file_that_fails_partway_into_a_tar_is_left_out_and_the_rest_goes_in() {
    for (format, name) in [(ArchiveFormat::Tar, "tree.tar"), (ArchiveFormat::TarGz, "tree.tar.gz")] {
        let sandbox = Sandbox::new();
        sandbox.file(r"here\tree\a.txt", "alpha");
        let stuck = sandbox.file(r"here\tree\b.txt", "beta");
        sandbox.file(r"here\tree\c.txt", "gamma");
        let holder = fs::OpenOptions::new().read(true).write(true).open(&stuck).unwrap();
        holder.lock().unwrap();
        let script = Script::answering(&[Answer::Retry, Answer::Skip]);
        let job = Job::Zip { sources: vec![sandbox.path(r"here\tree")], level: ZipLevel::Fast, password: None, format, aes: false };

        run_with(job, &script);
        drop(holder);

        assert_eq!(script.questions.borrow().len(), 2, "asked again after a retry, {name}");
        let tar = sandbox.path(&format!(r"here\{name}"));
        let mut names: Vec<_> = crate::packs::list(&tar, None).unwrap().items.iter().filter(|item| !item.folder).map(|item| item.name.clone()).collect();
        names.sort();
        assert_eq!(names, ["tree/a.txt", "tree/c.txt"], "{name}");
        assert_eq!(crate::packs::read(&tar, "tree/c.txt", 100, true, None).unwrap(), b"gamma");
    }
}

#[test]
fn a_new_zip_gets_its_name_from_what_went_in() {
    let sandbox = Sandbox::new();
    let (a, b) = (sandbox.file(r"here\a.tar.txt", "a"), sandbox.file(r"here\b.txt", "b"));

    go(Job::Zip { sources: vec![a.clone()], level: ZipLevel::Normal, password: None, format: ArchiveFormat::Zip, aes: false });
    go(Job::Zip { sources: vec![a.clone(), b.clone()], level: ZipLevel::Normal, password: None, format: ArchiveFormat::Zip, aes: false });
    go(Job::Zip { sources: vec![a, b], level: ZipLevel::Normal, password: None, format: ArchiveFormat::Zip, aes: false });

    assert_eq!(
        sandbox.names("here"),
        ["a.tar.txt", "a.tar.zip", "b.txt", "here (2).zip", "here.zip"]
    );
}

#[test]
fn a_file_given_up_on_leaves_a_good_archive() {
    let sandbox = Sandbox::new();
    let good = sandbox.file(r"here\good.txt", "good");
    let held = sandbox.file(r"here\held.bin", &"x".repeat(1 << 20));
    let _lock = lock(&held);

    let outcome = go(Job::Zip { sources: vec![good, held.clone()], level: ZipLevel::Normal, password: None, format: ArchiveFormat::Zip, aes: false });

    let archive = sandbox.path(r"here\here.zip");
    assert_eq!(outcome.done.len(), 1);
    assert_eq!(entries_of(&archive), ["good.txt"]);
    go(unzip(&archive, true));
    assert_eq!(read(&sandbox.path(r"here\here\good.txt")), "good");
}

#[test]
fn a_cancelled_zip_leaves_nothing() {
    let sandbox = Sandbox::new();
    let a = sandbox.file(r"here\a.txt", "a");
    let b = sandbox.file(r"here\b.txt", "b");
    let control = Arc::new(Control::default());
    let cancel = control.clone();
    let script = Script {
        during: Some(Box::new(move |_: &Progress| cancel.cancel())),
        ..Script::default()
    };

    let outcome = run(Job::Zip { sources: vec![a, b], level: ZipLevel::Normal, password: None, format: ArchiveFormat::Zip, aes: false }, &script, &control);

    assert!(outcome.cancelled);
    assert!(outcome.done.is_empty());
    assert_eq!(sandbox.names("here"), ["a.txt", "b.txt"]);
}

#[test]
fn a_link_in_a_zip_stays_out_and_is_not_followed() {
    let sandbox = Sandbox::new();
    let outside = sandbox.folder("outside");
    sandbox.file(r"outside\secret.txt", "secret");
    sandbox.file(r"here\tree\a.txt", "a");
    sandbox.junction(r"here\tree\link", &outside);

    go(Job::Zip { sources: vec![sandbox.path(r"here\tree")], level: ZipLevel::Normal, password: None, format: ArchiveFormat::Zip, aes: false });

    assert_eq!(entries_of(&sandbox.path(r"here\tree.zip")), ["tree/", "tree/a.txt"]);
}

#[test]
fn names_from_an_archive_cannot_land_outside_or_break_windows() {
    let sandbox = Sandbox::new();
    let archive = sandbox.path(r"here\in\bad.zip");
    fs::create_dir_all(archive.parent().unwrap()).unwrap();
    zip_of(
        &archive,
        &[
            ("../evil1.txt", b"x"),
            (r"..\evil2.txt", b"x"),
            ("a/../../evil3.txt", b"x"),
            (r"C:\evil4.txt", b"x"),
            ("/evil5.txt", b"x"),
            ("CON.txt", b"x"),
            ("name:stream.txt", b"x"),
            ("trailing./fine.txt", b"x"),
            ("ok.txt", b"fine"),
        ],
    );
    let script = Script::always(Answer::Skip);

    let outcome = run_with(unzip(&archive, false), &script);

    // A rooted name loses its root, so it lands inside like any other.
    assert_eq!(sandbox.names(r"here\in"), ["bad.zip", "evil4.txt", "evil5.txt", "ok.txt"]);
    assert_eq!(sandbox.names("here"), ["in"]);
    assert!(!Path::new(r"C:\evil4.txt").exists());
    assert_eq!(outcome.done.len(), 3);
    assert_eq!(read(&sandbox.path(r"here\in\ok.txt")), "fine");
    assert_eq!(script.asked(), 1, "all answered by one Skip for all");
}

#[test]
fn a_link_entry_lands_as_a_plain_file() {
    let sandbox = Sandbox::new();
    let archive = sandbox.path(r"here\links.zip");
    fs::create_dir_all(archive.parent().unwrap()).unwrap();
    let mut zip = zip::ZipWriter::new(fs::File::create(&archive).unwrap());
    zip.add_symlink("link", r"C:\Windows", zip::write::SimpleFileOptions::default()).unwrap();
    zip.finish().unwrap();

    go(unzip(&archive, false));

    let stat = sys::stat(&sandbox.path(r"here\link")).unwrap().unwrap();
    assert!(stat.is_file());
    assert_eq!(read(&sandbox.path(r"here\link")), r"C:\Windows");
}

#[test]
fn extracting_never_goes_through_a_junction_in_the_way() {
    let sandbox = Sandbox::new();
    let outside = sandbox.folder("outside");
    sandbox.junction(r"here\sub", &outside);
    let archive = sandbox.path(r"here\a.zip");
    zip_of(&archive, &[("sub/payload.exe", b"bad"), ("sub/deep/more.txt", b"bad")]);

    let script = Script::always(Answer::Skip);
    let outcome = run_with(unzip(&archive, false), &script);

    assert!(sandbox.names("outside").is_empty(), "nothing lands through the link");
    assert!(outcome.done.is_empty());
    assert!(script.asked() >= 1);
}

#[test]
fn extracting_onto_a_file_gives_the_usual_choices() {
    let sandbox = Sandbox::new();
    let archive = sandbox.path(r"here\a.zip");
    let old = sandbox.file(r"here\a.txt", "old");
    zip_of(&archive, &[("a.txt", b"new")]);

    let skipped = run_with(unzip(&archive, false), &Script::answering(&[Answer::Skip]));
    assert_eq!(read(&old), "old");
    assert!(skipped.done.is_empty());

    let kept = run_with(unzip(&archive, false), &Script::answering(&[Answer::KeepBoth]));
    assert_eq!(read(&old), "old");
    assert_eq!(read(&sandbox.path(r"here\a (2).txt")), "new");
    assert_eq!(kept.done.len(), 1);

    let replaced = run_with(unzip(&archive, false), &Script::answering(&[Answer::Replace]));
    assert_eq!(read(&old), "new");
    allow_bin_copy(&replaced);
    purge(&replaced);
    assert_eq!(sandbox.names("here"), ["a (2).txt", "a.txt", "a.zip"]);
}

#[test]
fn an_archive_never_overwrites_itself() {
    let sandbox = Sandbox::new();
    let archive = sandbox.path(r"here\a.zip");
    fs::create_dir_all(archive.parent().unwrap()).unwrap();
    zip_of(&archive, &[("a.zip", b"not an archive")]);
    let before = fs::read(&archive).unwrap();

    let outcome = run_with(unzip(&archive, false), &Script::always(Answer::Replace));

    assert!(outcome.done.is_empty());
    assert_eq!(fs::read(&archive).unwrap(), before);
}

#[test]
fn extract_to_a_folder_picks_a_free_name_and_undoes_in_one_step() {
    let sandbox = Sandbox::new();
    let archive = sandbox.path(r"here\a.zip");
    sandbox.file(r"here\a\old.txt", "old");
    zip_of(&archive, &[("in.txt", b"in"), ("top.txt", b"top")]);

    let outcome = go(unzip(&archive, true));

    assert_eq!(read(&sandbox.path(r"here\a (2)\in.txt")), "in");
    assert_eq!(outcome.done, [Done::Created { path: sandbox.path(r"here\a (2)") }]);
    let undone = undo(outcome);
    assert_eq!(sandbox.names("here"), ["a", "a.zip"]);
    purge(&undone);
}

#[test]
fn files_landing_in_an_existing_folder_undo_one_by_one() {
    let sandbox = Sandbox::new();
    let archive = sandbox.path(r"here\a.zip");
    sandbox.file(r"here\sub\old.txt", "old");
    zip_of(&archive, &[("sub/new.txt", b"new"), ("sub/more/deep.txt", b"deep")]);

    let outcome = go(unzip(&archive, false));

    assert_eq!(
        outcome.done,
        [
            Done::Created { path: sandbox.path(r"here\sub\new.txt") },
            Done::Created { path: sandbox.path(r"here\sub\more") },
        ]
    );
    let undone = undo(outcome);
    assert_eq!(sandbox.names(r"here\sub"), ["old.txt"]);
    purge(&undone);
}

#[test]
fn a_cancelled_extract_keeps_what_landed() {
    let sandbox = Sandbox::new();
    let archive = sandbox.path(r"here\a.zip");
    fs::create_dir_all(archive.parent().unwrap()).unwrap();
    zip_of(&archive, &[("one.txt", b"1"), ("two.txt", b"2")]);
    let control = Arc::new(Control::default());
    let cancel = control.clone();
    let script = Script {
        during: Some(Box::new(move |progress: &Progress| {
            if progress.items > 0 {
                cancel.cancel();
            }
        })),
        ..Script::default()
    };

    let outcome = run(unzip(&archive, false), &script, &control);

    assert!(outcome.cancelled);
    assert_eq!(sandbox.names("here"), ["a.zip", "one.txt"]);
    assert_eq!(outcome.done.len(), 1);
}

#[test]
fn the_mark_of_the_web_travels_to_what_is_extracted() {
    let sandbox = Sandbox::new();
    let archive = sandbox.path(r"here\a.zip");
    fs::create_dir_all(archive.parent().unwrap()).unwrap();
    zip_of(&archive, &[("deep/a.txt", b"a")]);
    let zone = b"[ZoneTransfer]\r\nZoneId=3\r\n";
    sys::write_zone(&archive, zone).unwrap();

    go(unzip(&archive, false));

    assert_eq!(sys::read_zone(&sandbox.path(r"here\deep\a.txt")).as_deref(), Some(zone.as_slice()));
}

#[test]
fn a_damaged_entry_leaves_nothing_and_a_password_is_refused() {
    let sandbox = Sandbox::new();
    let archive = sandbox.path(r"here\a.zip");
    fs::create_dir_all(archive.parent().unwrap()).unwrap();
    zip_of(&archive, &[("damaged.txt", b"plain text kept as it is"), ("locked.txt", b"secret"), ("ok.txt", b"ok")]);
    let mut bytes = fs::read(&archive).unwrap();
    let at = |bytes: &[u8], word: &[u8]| bytes.windows(word.len()).position(|part| part == word).unwrap();
    let damaged = at(&bytes, b"plain text");
    bytes[damaged] ^= 0xff;
    // The second central record, with its "encrypted" flag on.
    let first = at(&bytes, b"PK\x01\x02");
    let second = first + 1 + at(&bytes[first + 1..], b"PK\x01\x02");
    bytes[second + 8] |= 1;
    fs::write(&archive, bytes).unwrap();
    let script = Script::default();

    run_with(unzip(&archive, false), &script);

    assert_eq!(sandbox.names("here"), ["a.zip", "ok.txt"]);
    let questions = script.questions.borrow();
    assert_eq!(questions.len(), 2, "{questions:?}");
    assert!(matches!(&questions[1], Question::Problem { message, .. } if message.contains("password")), "{questions:?}");
}

#[test]
fn something_that_is_no_archive_is_a_plain_problem() {
    let sandbox = Sandbox::new();
    let file = sandbox.file(r"here\not.zip", "nothing like an archive");
    let script = Script::default();

    let outcome = run_with(unzip(&file, true), &script);

    assert_eq!(script.asked(), 1);
    assert!(outcome.done.is_empty());
    assert_eq!(sandbox.names("here"), ["not.zip"]);
}

// Dragged files with no paths.

struct Virtual {
    name: &'static str,
    /// `None` for a folder. For a storage, the text of its one stream.
    bytes: Option<&'static [u8]>,
    medium: Medium,
}

/// How a source hands over a file's contents.
#[derive(Clone, Copy, PartialEq)]
enum Medium {
    Memory,
    Stream,
    /// A whole storage, as classic Outlook drags a mail.
    Storage,
}

/// A storage holding one stream called `subject`, as a mail's parts sit in one.
fn storage_with(text: &[u8]) -> windows::Win32::System::Com::StructuredStorage::IStorage {
    use windows::Win32::System::Com::StructuredStorage::{CreateILockBytesOnHGlobal, StgCreateDocfileOnILockBytes};
    use windows::Win32::System::Com::{STGC_DEFAULT, STGM_CREATE, STGM_READWRITE, STGM_SHARE_EXCLUSIVE};
    unsafe {
        let bytes = CreateILockBytesOnHGlobal(None, true).unwrap();
        let mode = STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE;
        let storage = StgCreateDocfileOnILockBytes(&bytes, mode, 0).unwrap();
        let stream = storage.CreateStream(windows::core::w!("subject"), mode, 0, 0).unwrap();
        stream.Write(text.as_ptr().cast(), text.len() as u32, None).ok().unwrap();
        storage.Commit(STGC_DEFAULT.0 as u32).unwrap();
        storage
    }
}

#[implement(IDataObject, IDataObjectAsyncCapability)]
struct Source(Vec<Virtual>);

thread_local! {
    /// What each source on this thread heard at the end of its operation.
    static ENDED: RefCell<Vec<HRESULT>> = const { RefCell::new(Vec::new()) };
}

#[allow(non_snake_case)]
impl IDataObjectAsyncCapability_Impl for Source_Impl {
    fn SetAsyncMode(&self, _: BOOL) -> windows::core::Result<()> {
        Ok(())
    }

    fn GetAsyncMode(&self) -> windows::core::Result<BOOL> {
        Ok(true.into())
    }

    fn StartOperation(&self, _: Ref<IBindCtx>) -> windows::core::Result<()> {
        Ok(())
    }

    fn InOperation(&self) -> windows::core::Result<BOOL> {
        Ok(false.into())
    }

    fn EndOperation(&self, outcome: HRESULT, _: Ref<IBindCtx>, _: u32) -> windows::core::Result<()> {
        ENDED.with_borrow_mut(|ended| ended.push(outcome));
        Ok(())
    }
}

fn global(bytes: &[u8]) -> HGLOBAL {
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).unwrap();
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), GlobalLock(memory).cast(), bytes.len());
        let _ = GlobalUnlock(memory);
        memory
    }
}

impl Source {
    fn descriptors(&self) -> Vec<u8> {
        let mut bytes = (self.0.len() as u32).to_le_bytes().to_vec();
        for item in &self.0 {
            let mut name = [0u16; 260];
            for (slot, unit) in name.iter_mut().zip(item.name.encode_utf16()) {
                *slot = unit;
            }
            let entry = FILEDESCRIPTORW {
                dwFlags: (FD_ATTRIBUTES.0 | FD_FILESIZE.0) as u32,
                sizel: SIZE::default(),
                dwFileAttributes: if item.bytes.is_none() { FILE_ATTRIBUTE_DIRECTORY.0 } else { 0 },
                nFileSizeLow: item.bytes.map_or(0, |bytes| bytes.len() as u32),
                cFileName: name,
                ..Default::default()
            };
            let raw = (&raw const entry).cast::<u8>();
            bytes.extend_from_slice(unsafe { std::slice::from_raw_parts(raw, size_of::<FILEDESCRIPTORW>()) });
        }
        bytes
    }
}

fn medium(tymed: i32, u: STGMEDIUM_0) -> STGMEDIUM {
    STGMEDIUM {
        tymed: tymed as u32,
        u,
        pUnkForRelease: std::mem::ManuallyDrop::new(None),
    }
}

#[allow(non_snake_case)]
impl IDataObject_Impl for Source_Impl {
    fn GetData(&self, format: *const FORMATETC) -> windows::core::Result<STGMEDIUM> {
        let format = unsafe { &*format };
        let descriptors = unsafe { RegisterClipboardFormatW(CFSTR_FILEDESCRIPTORW) };
        if u32::from(format.cfFormat) == descriptors {
            return Ok(medium(TYMED_HGLOBAL.0, STGMEDIUM_0 { hGlobal: global(&self.descriptors()) }));
        }
        let contents = unsafe { RegisterClipboardFormatW(CFSTR_FILECONTENTS) };
        let item = usize::try_from(format.lindex).ok().and_then(|index| self.0.get(index));
        let (Some(item), true) = (item, u32::from(format.cfFormat) == contents) else {
            return Err(DV_E_FORMATETC.into());
        };
        let bytes = item.bytes.ok_or(DV_E_FORMATETC)?;
        Ok(match item.medium {
            Medium::Stream => {
                let stream = std::mem::ManuallyDrop::new(unsafe { SHCreateMemStream(Some(bytes)) });
                medium(TYMED_ISTREAM.0, STGMEDIUM_0 { pstm: stream })
            }
            Medium::Storage => {
                let storage = std::mem::ManuallyDrop::new(Some(storage_with(bytes)));
                medium(windows::Win32::System::Com::TYMED_ISTORAGE.0, STGMEDIUM_0 { pstg: storage })
            }
            Medium::Memory => medium(TYMED_HGLOBAL.0, STGMEDIUM_0 { hGlobal: global(bytes) }),
        })
    }

    fn GetDataHere(&self, _: *const FORMATETC, _: *mut STGMEDIUM) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn QueryGetData(&self, format: *const FORMATETC) -> HRESULT {
        let descriptors = unsafe { RegisterClipboardFormatW(CFSTR_FILEDESCRIPTORW) };
        if u32::from(unsafe { &*format }.cfFormat) == descriptors { S_OK } else { DV_E_FORMATETC }
    }

    fn GetCanonicalFormatEtc(&self, _: *const FORMATETC, _: *mut FORMATETC) -> HRESULT {
        E_NOTIMPL
    }

    fn SetData(&self, _: *const FORMATETC, _: *const STGMEDIUM, _: BOOL) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn EnumFormatEtc(&self, _: u32) -> windows::core::Result<IEnumFORMATETC> {
        Err(E_NOTIMPL.into())
    }

    fn DAdvise(&self, _: *const FORMATETC, _: u32, _: Ref<IAdviseSink>) -> windows::core::Result<u32> {
        Err(E_NOTIMPL.into())
    }

    fn DUnadvise(&self, _: u32) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn EnumDAdvise(&self) -> windows::core::Result<IEnumSTATDATA> {
        Err(E_NOTIMPL.into())
    }
}

fn receive(sandbox: &Sandbox, items: Vec<Virtual>, script: &Script) -> Outcome {
    let _com = Com::enter();
    let data: IDataObject = Source(items).into();
    assert!(offers_files(&data));
    let folder = sandbox.path("into");
    fs::create_dir_all(&folder).unwrap();
    let incoming = Incoming::take_over(&data).unwrap();
    run_with(Job::Receive { incoming, folder }, script)
}

#[test]
fn dragged_files_land_with_their_folders_and_a_warning() {
    let sandbox = Sandbox::new();
    let items = vec![
        Virtual { name: "sub", bytes: None, medium: Medium::Memory },
        Virtual { name: r"sub\in stream.txt", bytes: Some(b"from a stream"), medium: Medium::Stream },
        Virtual { name: "from memory.txt", bytes: Some(b"from memory"), medium: Medium::Memory },
    ];

    let outcome = receive(&sandbox, items, &Script::default());

    assert_eq!(read(&sandbox.path(r"into\sub\in stream.txt")), "from a stream");
    let file = sandbox.path(r"into\from memory.txt");
    assert_eq!(read(&file), "from memory");
    assert_eq!(sys::read_zone(&file).as_deref(), Some(b"[ZoneTransfer]\r\nZoneId=3\r\n".as_slice()));
    assert_eq!(
        outcome.done,
        [Done::Created { path: sandbox.path(r"into\sub") }, Done::Created { path: file }]
    );
}

#[test]
fn a_mail_dragged_as_a_whole_storage_lands_as_a_msg_file() {
    let sandbox = Sandbox::new();
    let items = vec![Virtual { name: "Lunch on Friday.msg", bytes: Some(b"Lunch on Friday"), medium: Medium::Storage }];

    let outcome = receive(&sandbox, items, &Script::default());

    assert!(outcome.failed.is_empty());
    let landed = fs::read(sandbox.path(r"into\Lunch on Friday.msg")).unwrap();
    assert_eq!(landed[..8], [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1], "a compound file, as Outlook saves one");
    assert!(landed.windows(15).any(|bytes| bytes == b"Lunch on Friday"), "its stream came along");
}

#[test]
fn a_mails_attachments_land_by_their_own_names_and_undo_takes_them_away() {
    let sandbox = Sandbox::new();
    let mail = sandbox.file(
        "note.eml",
        "Subject: Files\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nHi\r\n--b\r\n\
Content-Disposition: attachment; filename=\"..\\\\evil\\\\a.txt\"\r\n\r\nalpha\r\n--b\r\n\
Content-Disposition: attachment; filename=\"b.txt\"\r\nContent-Transfer-Encoding: base64\r\n\r\nYmV0YQ==\r\n--b--\r\n",
    );
    let into = sandbox.path("into");
    fs::create_dir_all(&into).unwrap();

    let outcome = go(Job::Attachments { mail, folder: into.clone(), only: None });

    assert!(outcome.failed.is_empty());
    assert_eq!(sandbox.names("into"), ["a.txt", "b.txt"], "a sender's folders never come along");
    assert_eq!(read(&into.join("b.txt")), "beta");
    assert_eq!(sys::read_zone(&into.join("a.txt")).as_deref(), Some(b"[ZoneTransfer]\r\nZoneId=3\r\n".as_slice()));
    undo(outcome);
    assert!(sandbox.names("into").is_empty());
}

#[test]
fn a_drop_that_never_runs_still_frees_its_source() {
    let _com = Com::enter();
    let data: IDataObject = Source(Vec::new()).into();
    ENDED.with_borrow_mut(Vec::clear);

    drop(Incoming::take_over(&data).unwrap());

    assert_eq!(ENDED.with_borrow(Clone::clone), [E_ABORT]);
}

#[test]
fn a_finished_drop_tells_its_source_once() {
    let sandbox = Sandbox::new();
    ENDED.with_borrow_mut(Vec::clear);
    let items = vec![Virtual { name: "a.txt", bytes: Some(b"a"), medium: Medium::Memory }];

    receive(&sandbox, items, &Script::default());

    assert_eq!(ENDED.with_borrow(Clone::clone), [S_OK]);
}

#[test]
fn dragged_names_cannot_land_outside_and_conflicts_ask() {
    let sandbox = Sandbox::new();
    sandbox.file(r"into\taken.txt", "old");
    let items = vec![
        Virtual { name: r"..\evil.txt", bytes: Some(b"x"), medium: Medium::Memory },
        Virtual { name: "taken.txt", bytes: Some(b"new"), medium: Medium::Memory },
    ];
    let script = Script::answering(&[Answer::Skip, Answer::KeepBoth]);

    receive(&sandbox, items, &script);

    assert_eq!(sandbox.names("into"), ["taken (2).txt", "taken.txt"]);
    assert_eq!(read(&sandbox.path(r"into\taken (2).txt")), "new");
    assert_eq!(sandbox.names(""), ["into"]);
    assert!(matches!(&script.questions.borrow()[1], Question::Conflict { .. }));
}

// Rename and new items.

#[test]
fn rename_and_undo() {
    let sandbox = Sandbox::new();
    let path = sandbox.file(r"here\a.txt", "a");

    let outcome = go(Job::Rename {
        path: path.clone(),
        name: "b.txt".to_string(),
    });

    assert_eq!(sandbox.names("here"), ["b.txt"]);
    undo(outcome);
    assert_eq!(read(&path), "a");
}

#[test]
fn rename_that_only_changes_case_and_its_undo() {
    let sandbox = Sandbox::new();
    let path = sandbox.file(r"here\a.txt", "a");

    let outcome = go(Job::Rename {
        path,
        name: "A.txt".to_string(),
    });

    assert_eq!(sandbox.names("here"), ["A.txt"]);
    undo(outcome);
    assert_eq!(sandbox.names("here"), ["a.txt"]);
}

fn rename_all(sandbox: &Sandbox, renames: &[(&str, &str)]) -> Job {
    let path = |(from, to): &(&str, &str)| (sandbox.path(&format!(r"here\{from}")), to.to_string());
    Job::RenameAll {
        renames: renames.iter().map(path).collect(),
    }
}

/// Files that each hold their own name.
fn lettered(sandbox: &Sandbox, names: &[&str]) {
    for name in names {
        sandbox.file(&format!(r"here\{name}"), name);
    }
}

fn holds(sandbox: &Sandbox, names: &[&str]) -> Vec<String> {
    names.iter().map(|name| read(&sandbox.path(&format!(r"here\{name}")))).collect()
}

const RING: [(&str, &str); 3] = [("a", "b"), ("b", "c"), ("c", "a")];

#[test]
fn many_renames_land_and_undo_together() {
    let sandbox = Sandbox::new();
    lettered(&sandbox, &["a", "b", "same"]);

    let outcome = go(rename_all(&sandbox, &[("a", "1"), ("b", "2"), ("same", "same")]));

    assert_eq!(sandbox.names("here"), ["1", "2", "same"]);
    assert_eq!(outcome.done.len(), 2);
    undo(outcome);
    assert_eq!(sandbox.names("here"), ["a", "b", "same"]);
}

#[test]
fn a_chain_of_renames_waits_for_each_name_to_come_free() {
    let sandbox = Sandbox::new();
    lettered(&sandbox, &["a", "b", "c"]);

    let outcome = go(rename_all(&sandbox, &[("a", "b"), ("b", "c"), ("c", "d")]));

    assert_eq!(holds(&sandbox, &["b", "c", "d"]), ["a", "b", "c"]);
    assert_eq!(sandbox.names("here"), ["b", "c", "d"]);
    undo(outcome);
    assert_eq!(holds(&sandbox, &["a", "b", "c"]), ["a", "b", "c"]);
}

#[test]
fn a_ring_of_renames_swaps_and_undoes() {
    let sandbox = Sandbox::new();
    lettered(&sandbox, &["a", "b", "c"]);

    let outcome = go(rename_all(&sandbox, &RING));
    assert_eq!(holds(&sandbox, &["a", "b", "c"]), ["c", "a", "b"]);
    assert_eq!(sandbox.names("here"), ["a", "b", "c"]);

    undo(outcome);
    assert_eq!(holds(&sandbox, &["a", "b", "c"]), ["a", "b", "c"]);
    assert_eq!(sandbox.names("here"), ["a", "b", "c"]);
}

#[test]
fn a_ring_and_a_new_case_work_on_folders_too() {
    let sandbox = Sandbox::new();
    sandbox.file(r"here\a\inside-a", "a");
    sandbox.file(r"here\b\inside-b", "b");
    sandbox.file(r"here\low", "low");

    let outcome = go(rename_all(&sandbox, &[("a", "b"), ("b", "a"), ("low", "LOW")]));

    assert_eq!(sandbox.names(r"here\a"), ["inside-b"]);
    assert_eq!(sandbox.names(r"here\b"), ["inside-a"]);
    assert_eq!(sandbox.names("here"), ["LOW", "a", "b"]);
    undo(outcome);
    assert_eq!(sandbox.names(r"here\a"), ["inside-a"]);
    assert_eq!(sandbox.names("here"), ["a", "b", "low"]);
}

#[test]
fn a_ring_stays_whole_when_one_item_is_skipped() {
    for locked in ["a", "b", "c"] {
        let sandbox = Sandbox::new();
        lettered(&sandbox, &["a", "b", "c"]);
        let held = lock(&sandbox.path(&format!(r"here\{locked}")));

        let outcome = go(rename_all(&sandbox, &RING));

        drop(held);
        assert_eq!(sandbox.names("here"), ["a", "b", "c"], "{locked}");
        assert_eq!(holds(&sandbox, &["a", "b", "c"]), ["a", "b", "c"], "{locked}");
        assert!(outcome.done.is_empty(), "{locked}: {:?}", outcome.done);
    }
}

#[test]
fn a_ring_cancelled_half_way_goes_back() {
    let sandbox = Sandbox::new();
    lettered(&sandbox, &["a", "b", "c"]);
    let control = Arc::new(Control::default());
    let cancel = control.clone();
    let script = Script {
        during: Some(Box::new(move |_: &Progress| cancel.cancel())),
        ..Script::default()
    };

    let outcome = run(rename_all(&sandbox, &RING), &script, &control);

    assert!(outcome.cancelled);
    assert!(outcome.done.is_empty(), "{:?}", outcome.done);
    assert_eq!(sandbox.names("here"), ["a", "b", "c"]);
    assert_eq!(holds(&sandbox, &["a", "b", "c"]), ["a", "b", "c"]);
}

#[test]
fn batch_checks_know_which_names_come_free() {
    let sandbox = Sandbox::new();
    lettered(&sandbox, &["a", "b", "stays"]);
    let check = |renames: &[(&str, &str)]| {
        let Job::RenameAll { renames } = rename_all(&sandbox, renames) else { unreachable!() };
        check_renames(&renames)
    };

    assert_eq!(check(&[("a", "b"), ("b", "a"), ("stays", "stays")]), [None, None, None]);
    assert_eq!(check(&[("a", "A")]), [None]);
    assert!(check(&[("a", "stays")])[0].is_some_and(|problem| problem.contains("taken")));
    assert!(check(&[("a", "x"), ("b", "X")]).iter().all(|problem| problem.is_some_and(|text| text.contains("same"))));
    assert!(check(&[("a", "bad?")])[0].is_some());
    assert!(check(&[("a", "b"), ("b", "b")])[0].is_some());
}

#[test]
fn rename_onto_a_taken_name_asks_and_replaces_nothing() {
    let sandbox = Sandbox::new();
    let path = sandbox.file(r"here\a.txt", "a");
    let other = sandbox.file(r"here\b.txt", "b");
    let script = Script::default();

    let outcome = run_with(
        Job::Rename {
            path: path.clone(),
            name: "b.txt".to_string(),
        },
        &script,
    );

    assert_eq!(script.asked(), 1);
    assert!(outcome.done.is_empty());
    assert_eq!(read(&path), "a");
    assert_eq!(read(&other), "b");
}

#[test]
fn new_items_take_free_names_and_undo_recycles_them() {
    let sandbox = Sandbox::new();
    let folder = sandbox.folder("here");
    let new = |directory| {
        go(Job::New {
            folder: folder.clone(),
            directory,
        })
    };

    new(true);
    new(true);
    new(false);
    let outcome = new(false);

    assert_eq!(
        sandbox.names("here"),
        ["New file (2).txt", "New file.txt", "New folder", "New folder (2)"]
    );
    let undone = undo(outcome);
    assert_eq!(sandbox.names("here"), ["New file.txt", "New folder", "New folder (2)"]);
    purge(&undone);
}

#[test]
fn a_template_fills_the_new_file_and_undo_recycles_it() {
    let sandbox = Sandbox::new();
    let folder = sandbox.folder("here");
    let blank = folder.join("blank.bin");
    fs::write(&blank, "from a file").unwrap();
    let new = |content| {
        let template = Template {
            stem: "New Note".to_string(),
            extension: ".note".to_string(),
            content,
        };
        go(Job::Template {
            folder: folder.clone(),
            template,
            named: false,
        })
    };

    new(Content::Empty);
    new(Content::Bytes(b"from the registry".to_vec()));
    let outcome = new(Content::Copy(blank));

    assert_eq!(read(&folder.join("New Note.note")), "");
    assert_eq!(read(&folder.join("New Note (2).note")), "from the registry");
    assert_eq!(read(&folder.join("New Note (3).note")), "from a file");
    let undone = undo(outcome);
    assert!(!folder.join("New Note (3).note").exists());
    purge(&undone);
}

#[test]
fn a_folder_template_lands_whole_with_its_names_filled_in_and_undo_takes_it_all() {
    let sandbox = Sandbox::new();
    let folder = sandbox.folder("here");
    let source = sandbox.folder("Trip {date}");
    fs::create_dir_all(source.join("{name} photos")).unwrap();
    fs::write(source.join("{name} photos").join("plan {date}.txt"), "plan").unwrap();
    fs::write(source.join("list.txt"), "list").unwrap();
    let tokens = vec![("{date}".to_string(), "2026-03-05".to_string()), ("{name}".to_string(), "Rome".to_string())];
    let template = Template {
        stem: "Trip 2026-03-05".to_string(),
        extension: String::new(),
        content: Content::Tree { folder: source.clone(), tokens },
    };

    let outcome = go(Job::Template { folder: folder.clone(), template, named: true });

    let made = folder.join("Trip 2026-03-05");
    assert_eq!(read(&made.join("Rome photos").join("plan 2026-03-05.txt")), "plan");
    assert_eq!(read(&made.join("list.txt")), "list");
    assert_eq!(outcome.done, [Done::Created { path: made.clone() }], "one step for the whole folder");
    assert!(source.join("{name} photos").exists(), "the template stays as it is");
    let undone = undo(outcome);
    assert!(!made.exists());
    purge(&undone);
}

/// Windows copies a part that needs admin rights as it finds it, so it gets one with the names
/// filled in. Nothing here runs what was handed over, which would ask UAC for real.
#[test]
fn a_folder_template_handed_over_for_admin_rights_keeps_its_names_filled_in() {
    let sandbox = Sandbox::new();
    let folder = sandbox.folder("here");
    let source = sandbox.folder("Trip {date}");
    fs::create_dir_all(source.join("{name} photos")).unwrap();
    fs::write(source.join("{name} photos").join("plan {date}.txt"), "plan").unwrap();
    let tokens = vec![("{date}".to_string(), "2026-03-05".to_string()), ("{name}".to_string(), "Rome".to_string())];
    let closed = Denied::new(&folder, "AD");
    let script = Script::answering(&[Answer::Elevate]);
    let control = Arc::new(Control::default());
    let mut run = Run::new(&script, &control);
    let target = folder.join("Trip 2026-03-05");

    assert!(run.new_tree(&source, target.clone(), tokens).is_ok());

    let [Elevated::Copy { source: staged, target: handed, .. }] = run.elevated.as_slice() else {
        panic!("the folder goes to Windows whole");
    };
    assert_eq!(handed, &target);
    assert_eq!(staged.file_name(), target.file_name());
    assert_eq!(read(&staged.join("Rome photos").join("plan 2026-03-05.txt")), "plan");
    let staged = staged.clone();
    run.unstage();
    assert!(!staged.exists(), "the filled-in copy goes with the job");
    assert!(source.join("{name} photos").exists(), "the template stays as it is");
    drop(closed);
}

/// The file a shortcut opens, by name, because the shell spells out a temp folder in 8.3 form.
fn linked_name(shortcut: &Path) -> String {
    let _com = shell::Com::enter();
    let mut path = [0; 260];
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
        let file = link.cast::<IPersistFile>().unwrap();
        file.Load(&HSTRING::from(shortcut.as_os_str()), STGM_READ).unwrap();
        link.GetPath(&mut path, std::ptr::null_mut(), 0).unwrap();
    }
    let end = path.iter().position(|&unit| unit == 0).unwrap();
    let path = String::from_utf16_lossy(&path[..end]);
    Path::new(&path).file_name().unwrap().to_str().unwrap().to_string()
}

#[test]
fn a_shortcut_opens_its_source_and_undo_recycles_it() {
    let sandbox = Sandbox::new();
    let folder = sandbox.folder("here");
    let source = sandbox.file("a.txt", "linked");
    let link = || {
        go(Job::Shortcut {
            sources: vec![source.clone()],
            folder: folder.clone(),
        })
    };

    link();
    let outcome = link();

    let (first, second) = (folder.join("a.txt - Shortcut.lnk"), folder.join("a.txt - Shortcut (2).lnk"));
    assert_eq!(linked_name(&first), "a.txt");
    assert_eq!(linked_name(&second), "a.txt");
    let undone = undo(outcome);
    assert!(!second.exists());
    assert!(first.exists());
    assert_eq!(read(&source), "linked");
    purge(&undone);
}

#[test]
fn a_locked_file_names_the_app_holding_it() {
    let sandbox = Sandbox::new();
    let folder = sandbox.folder("here");
    let file = folder.join("held.txt");
    fs::write(&file, "held").unwrap();
    let _held = lock(&file);

    let users = sys::users_of(&[folder]);

    // Windows names this test program by its product, not by its file.
    assert!(users.iter().any(|user| user.to_lowercase().contains("perli")), "{users:?}");
}

#[test]
fn a_file_that_fails_to_fill_goes_again_so_a_retry_finds_its_name_free() {
    let sandbox = Sandbox::new();
    let target = sandbox.path("new.txt");

    let failed = sys::fill_new(&target, |file| {
        std::io::Write::write_all(file, b"half")?;
        Err(std::io::Error::other("disk full"))
    });

    assert!(failed.is_err());
    assert!(!target.exists());
    sys::write_new(&target, b"whole").unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"whole");
}

#[test]
fn a_name_another_job_took_is_passed_over_and_left_alone() {
    let sandbox = Sandbox::new();
    let taken = sandbox.file("a.lnk", "theirs");
    let free = sandbox.path("a (2).lnk");
    let mut names = vec![free.clone(), taken.clone()];

    let claimed = names::claim(|| names.pop().unwrap()).unwrap();

    assert_eq!(claimed, free);
    assert!(free.exists());
    assert_eq!(read(&taken), "theirs");
}

#[test]
fn a_name_that_never_comes_free_is_an_error() {
    let sandbox = Sandbox::new();
    let taken = sandbox.file("a.lnk", "theirs");

    assert!(names::claim(|| taken.clone()).is_err());
    assert_eq!(read(&taken), "theirs");
}

#[test]
fn only_perlis_own_temp_names_count() {
    assert!(is_temp_name("~perli-12-3.part"));
    assert!(is_temp_name("~perli-12-3.moved"));
    assert!(!is_temp_name("~perli-12-3.txt"));
    assert!(!is_temp_name("~perli-a-3.part"));
    assert!(!is_temp_name("~perli-12.part"));
    assert!(!is_temp_name("notes.part"));
}

#[test]
fn name_rules() {
    for bad in ["", ".", "..", "a/b", "a\\b", "a:b", "a*b", "a?b", "a\"b", "a<b", "a>b", "a|b"] {
        assert!(check_name(bad).is_err(), "{bad}");
    }
    for bad in ["a.", "a ", "CON", "con", "nul.txt", "COM1", "lpt9.tar.gz", "a\tb"] {
        assert!(check_name(bad).is_err(), "{bad}");
    }
    assert!(check_name(&"x".repeat(256)).is_err());
    for good in ["a", "a.txt", ".gitignore", "CONSOLE", "COM10", "lpt", "ä b", &"x".repeat(255)] {
        assert!(check_name(good).is_ok(), "{good}");
    }
}

// Permanent delete.

#[test]
fn permanent_delete_removes_a_tree_with_read_only_files() {
    let sandbox = Sandbox::new();
    let file = sandbox.file(r"tree\sub\a.txt", "a");
    let mut permissions = fs::metadata(&file).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&file, permissions).unwrap();

    let outcome = go(Job::Delete {
        paths: vec![sandbox.path("tree")],
    });

    assert!(!sandbox.path("tree").exists());
    assert!(outcome.done.is_empty());
    assert!(outcome.touched.contains(&sandbox.0));
}

#[test]
fn deleting_a_junction_leaves_its_target_alone() {
    let sandbox = Sandbox::new();
    let outside = sandbox.file(r"outside\secret.txt", "secret");
    sandbox.file(r"tree\a.txt", "a");
    sandbox.junction(r"tree\link", outside.parent().unwrap());

    go(Job::Delete {
        paths: vec![sandbox.path("tree")],
    });

    assert!(!sandbox.path("tree").exists());
    assert_eq!(read(&outside), "secret");
}

#[test]
fn locked_file_stops_only_its_own_folder_from_going() {
    let sandbox = Sandbox::new();
    let locked = sandbox.file(r"tree\keep\locked.txt", "a");
    sandbox.file(r"tree\keep\free.txt", "b");
    sandbox.file(r"tree\gone\c.txt", "c");
    let _held = lock(&locked);
    let script = Script::default();

    run_with(
        Job::Delete {
            paths: vec![sandbox.path("tree")],
        },
        &script,
    );

    assert_eq!(script.asked(), 1);
    assert_eq!(sandbox.names("tree"), ["keep"]);
    assert_eq!(sandbox.names(r"tree\keep"), ["locked.txt"]);
}

#[test]
fn deleting_something_already_gone_is_fine() {
    let sandbox = Sandbox::new();
    let script = Script::default();

    run_with(
        Job::Delete {
            paths: vec![sandbox.path("nope")],
        },
        &script,
    );

    assert_eq!(script.asked(), 0);
}

// Long paths.

#[test]
fn long_paths_work_for_copy_move_rename_and_delete() {
    let sandbox = Sandbox::new();
    let long = long_folder(&sandbox);
    let file = long.join("a.txt");
    write_extended(&file, "a");
    let to = long.join("to");
    sys::create_dir(&to).unwrap();

    go(copy(&file, &to));
    assert_eq!(read_extended(&to.join("a.txt")), "a");

    go(Job::Rename {
        path: to.join("a.txt"),
        name: "b.txt".to_string(),
    });
    go(moving(&to.join("b.txt"), &long));
    assert_eq!(read_extended(&long.join("b.txt")), "a");

    test_guard::pretend_other_drive(true);
    go(moving(&file, &to));
    test_guard::pretend_other_drive(false);
    assert_eq!(read_extended(&to.join("a.txt")), "a");
    assert!(!exists(&file));

    go(Job::Delete {
        paths: vec![sandbox.path("a-rather-long-folder-name")],
    });
    assert_eq!(sandbox.names(""), [""; 0]);
}

#[test]
fn long_path_recycle_works_or_asks_and_never_deletes_quietly() {
    let sandbox = Sandbox::new();
    let long = long_folder(&sandbox);
    let file = long.join("a.txt");
    write_extended(&file, "a");
    let script = Script::default();

    let outcome = run_with(
        Job::Recycle {
            paths: vec![file.clone()],
        },
        &script,
    );

    if outcome.done.is_empty() {
        assert_eq!(script.asked(), 1);
        assert_eq!(read_extended(&file), "a");
    } else {
        purge(&outcome);
    }
}

// Recycle Bin.

#[test]
fn recycled_file_lands_in_the_bin_and_undo_restores_it() {
    let sandbox = Sandbox::new();
    let file = sandbox.file(r"here\a.txt", "a");

    let outcome = go(Job::Recycle {
        paths: vec![file.clone()],
    });

    assert!(!file.exists());
    let Done::Recycled { original, item } = &outcome.done[0] else {
        panic!("{:?}", outcome.done);
    };
    assert_eq!(original, &file);
    assert_eq!(read(item), "a");

    undo(outcome);
    assert_eq!(read(&file), "a");
}

#[test]
fn several_items_recycle_in_one_job_and_a_folder_goes_whole() {
    let sandbox = Sandbox::new();
    let paths = [sandbox.file(r"here\a.txt", "a"), sandbox.file(r"here\tree\b.txt", "b")];
    let tree = sandbox.path(r"here\tree");

    let outcome = go(Job::Recycle {
        paths: vec![paths[0].clone(), tree.clone()],
    });

    assert_eq!(sandbox.names("here"), [""; 0]);
    assert_eq!(outcome.done.len(), 2);
    undo(outcome);
    assert_eq!(read(&paths[1]), "b");
}

#[test]
fn drive_with_no_bin_asks_before_deleting_for_good() {
    let sandbox = Sandbox::new();
    sandbox.file(r"drive\a.txt", "a");
    let drive = SubstDrive::new(&sandbox.path("drive"));
    let root = PathBuf::from(format!(r"{}\", drive.0));
    test_guard::enter(&root);
    let file = root.join("a.txt");
    let script = Script::answering(&[Answer::Skip, Answer::Permanent]);
    let recycle = || Job::Recycle {
        paths: vec![file.clone()],
    };

    let skipped = run_with(recycle(), &script);
    assert!(skipped.done.is_empty());
    assert!(exists(&file), "skip keeps the file");
    assert!(matches!(&script.questions.borrow()[0], Question::NoBin { .. }));

    run_with(recycle(), &script);
    assert!(!exists(&file), "answering permanent deletes it");
    assert_eq!(script.asked(), 2);
    test_guard::enter(&sandbox.0);
}

#[test]
fn a_job_names_each_folder_before_writing_temp_files_there() {
    let sandbox = Sandbox::new();
    sandbox.file(r"from\a.txt", "a");
    sandbox.file(r"from\b.txt", "b");
    let folder = sandbox.folder("to");
    let host = Noting::default();

    let job = Job::Copy {
        sources: vec![sandbox.path(r"from\a.txt"), sandbox.path(r"from\b.txt")],
        folder: folder.clone(),
    };
    run(job, &host, &Arc::new(Control::default()));

    assert_eq!(*host.folders.borrow(), [folder]);
}

#[test]
fn leftovers_go_only_for_the_exact_process_and_name() {
    let sandbox = Sandbox::new();
    let gone = sandbox.file(r"here\~perli-4242-7.part", "half");
    let kept = [
        sandbox.file(r"here\~perli-4243-7.part", "another process"),
        sandbox.file(r"here\~perli-4242-x.part", "not a number"),
        sandbox.file(r"here\~perli-4242-.part", "no number"),
        sandbox.file(r"here\~perli-4242-7.part.txt", "another name"),
        sandbox.file(r"here\a.txt", "a"),
    ];
    let folder = sandbox.folder(r"here\~perli-4242-8.part");
    sandbox.file(r"here\~perli-4242-8.part\inside.txt", "a folder is never ours");

    remove_leftovers(&sandbox.path("here"), 4242).unwrap();

    assert!(!gone.exists());
    assert!(kept.iter().all(|path| path.exists()));
    assert!(folder.exists());
}

#[test]
fn only_a_process_that_ended_counts_as_gone() {
    assert!(sys::is_running(std::process::id()));

    let mut ended = Command::new("cmd").args(["/c", "exit"]).spawn().unwrap();
    let id = ended.id();
    ended.wait().unwrap();
    drop(ended);
    assert!(!sys::is_running(id));
}

#[test]
fn undo_never_offers_to_delete_for_good() {
    let sandbox = Sandbox::new();
    sandbox.file(r"drive\a.txt", "a");
    let drive = SubstDrive::new(&sandbox.path("drive"));
    let root = PathBuf::from(format!(r"{}\", drive.0));
    test_guard::enter(&root);
    let file = root.join("a.txt");
    let script = Script::answering(&[Answer::Permanent]);

    let outcome = run_with(
        Job::Undo {
            records: vec![Done::Created { path: file.clone() }],
        },
        &script,
    );

    assert!(exists(&file), "undo leaves what the bin refuses");
    assert!(outcome.done.is_empty());
    let questions = script.questions.borrow();
    assert!(
        matches!(&questions[0], Question::Problem { choices, .. } if !choices.contains(&Answer::Permanent)),
        "{:?}",
        questions[0]
    );
    test_guard::enter(&sandbox.0);
}

#[test]
fn an_existing_target_does_not_prove_an_elevated_copy() {
    let sandbox = Sandbox::new();
    let target = sandbox.file("to.txt", "untouched");
    let script = Script::default();
    let control = Arc::new(Control::default());
    let mut run = Run::new(&script, &control);
    // The missing source stops this before anything could ask for admin rights.
    run.elevated.push(Elevated::Copy {
        source: sandbox.path("missing.txt"),
        target: target.clone(),
        replace: false,
    });

    assert!(run.finish_elevated().is_ok());

    assert!(run.done.is_empty(), "undo would recycle the untouched file");
}

#[test]
fn replace_on_a_drive_with_no_bin_keeps_the_old_file_on_skip() {
    let sandbox = Sandbox::new();
    sandbox.file(r"drive\to\a.txt", "old");
    let source = sandbox.file(r"from\a.txt", "new");
    let drive = SubstDrive::new(&sandbox.path("drive"));
    let root = PathBuf::from(format!(r"{}\", drive.0));
    test_guard::enter(&root);
    let script = Script::answering(&[Answer::Replace, Answer::Skip]);

    run_with(copy(&source, &root.join("to")), &script);

    assert_eq!(read(&sandbox.path(r"drive\to\a.txt")), "old");
    assert_eq!(sandbox.names(r"drive\to"), ["a.txt"]);
    test_guard::enter(&sandbox.0);
}

fn write_bin_item(sandbox: &Sandbox, id: &str, original: &Path, text: &str) -> BinItem {
    let wide: Vec<u16> = original.to_string_lossy().encode_utf16().collect();
    let mut info = Vec::new();
    info.extend(2u64.to_le_bytes());
    info.extend((text.len() as u64).to_le_bytes());
    info.extend(133_000_000_000_000_000u64.to_le_bytes());
    info.extend((wide.len() as u32 + 1).to_le_bytes());
    info.extend(wide.iter().chain(&[0]).flat_map(|unit| unit.to_le_bytes()));
    fs::create_dir_all(sandbox.path("bin")).unwrap();
    fs::write(sandbox.path(&format!(r"bin\$I{id}")), info).unwrap();
    let item = sandbox.file(&format!(r"bin\$R{id}"), text);
    BinItem {
        item,
        original: original.to_path_buf(),
        size: text.len() as u64,
        deleted: 133_000_000_000_000_000,
        is_dir: false,
    }
}

#[test]
fn reads_both_info_file_formats() {
    let mut old = Vec::new();
    old.extend(1u64.to_le_bytes());
    old.extend(5u64.to_le_bytes());
    old.extend(9u64.to_le_bytes());
    let name: Vec<u16> = r"C:\a.txt".encode_utf16().collect();
    old.extend(name.iter().flat_map(|unit| unit.to_le_bytes()));
    old.resize(24 + 520, 0);

    assert_eq!(parse_info(&old), Some((5, 9, PathBuf::from(r"C:\a.txt"))));
    assert_eq!(parse_info(&[0; 8]), None);
    assert_eq!(parse_info(&[2, 0, 0]), None);
}

#[test]
fn bin_listing_skips_info_files_with_no_data() {
    let sandbox = Sandbox::new();
    let item = write_bin_item(&sandbox, "ABC.txt", &sandbox.path(r"gone\a.txt"), "a");
    write_bin_item(&sandbox, "XYZ.txt", &sandbox.path(r"gone\b.txt"), "b");
    fs::remove_file(sandbox.path(r"bin\$RXYZ.txt")).unwrap();

    assert_eq!(read_root(&sandbox.path("bin")), [item]);
}

#[test]
fn restore_recreates_parents_removes_both_bin_files_and_undo_recycles_again() {
    let sandbox = Sandbox::new();
    let original = sandbox.path(r"gone\deep\a.txt");
    let item = write_bin_item(&sandbox, "ABC.txt", &original, "a");

    let outcome = go(Job::Restore { items: vec![item] });

    assert_eq!(read(&original), "a");
    assert_eq!(sandbox.names("bin"), [""; 0]);
    assert_eq!(outcome.done, [Done::Created { path: original.clone() }]);

    let undone = undo(outcome);
    assert!(!original.exists());
    purge(&undone);
}

#[test]
fn restore_onto_a_taken_name_uses_the_conflict_answers() {
    let sandbox = Sandbox::new();
    let original = sandbox.file(r"here\a.txt", "new");
    let item = write_bin_item(&sandbox, "ABC.txt", &original, "old");
    let script = Script::answering(&[Answer::KeepBoth]);

    run_with(Job::Restore { items: vec![item] }, &script);

    assert_eq!(read(&original), "new");
    assert_eq!(read(&sandbox.path(r"here\a (2).txt")), "old");
}

#[test]
fn purge_removes_both_bin_files_and_a_skipped_restore_keeps_them() {
    let sandbox = Sandbox::new();
    let original = sandbox.file(r"here\a.txt", "new");
    let item = write_bin_item(&sandbox, "ABC.txt", &original, "old");

    run_with(
        Job::Restore {
            items: vec![item.clone()],
        },
        &Script::answering(&[Answer::Skip]),
    );
    assert_eq!(sandbox.names("bin"), ["$IABC.txt", "$RABC.txt"]);

    go(Job::Purge { items: vec![item] });
    assert_eq!(sandbox.names("bin"), [""; 0]);
    assert_eq!(read(&original), "new");
}

// Measuring.

#[test]
fn measure_counts_a_tree_and_stays_out_of_junctions() {
    let sandbox = Sandbox::new();
    let outside = sandbox.file(r"outside\big.txt", "0123456789");
    sandbox.file(r"tree\a.txt", "abc");
    sandbox.junction(r"tree\link", outside.parent().unwrap());

    assert_eq!(measure(&[sandbox.path("tree")]), (3, 3));
}

// The guard itself.

#[test]
#[should_panic(expected = "outside its temp folder")]
fn guard_stops_a_write_outside_the_temp_folder() {
    let sandbox = Sandbox::new();
    let outside = sandbox.0.parent().unwrap().join("perli-guard-outside.txt");
    let _ = sys::create_file(&outside);
}

#[test]
#[should_panic(expected = "outside its temp folder")]
fn guard_stops_a_write_when_no_test_folder_is_set() {
    let path = std::env::temp_dir().join("perli-guard-no-root.txt");
    thread::spawn(move || sys::create_file(&path))
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        .unwrap();
}

#[test]
#[should_panic(expected = "outside its temp folder")]
fn guard_stops_a_path_that_climbs_out() {
    let sandbox = Sandbox::new();
    let _ = sys::create_file(&sandbox.0.join(r"..\perli-guard-climb.txt"));
}

#[test]
#[should_panic(expected = "tests never empty")]
fn tests_can_never_empty_the_recycle_bin() {
    let _ = sys::empty_bin();
}

#[test]
fn rename_checks_catch_taken_names_but_allow_a_new_case() {
    let sandbox = Sandbox::new();
    let file = sandbox.file("a.txt", "a");
    sandbox.file("b.txt", "b");

    assert_eq!(check_rename(&file, "b.txt"), Err("That name is already taken."));
    assert_eq!(check_rename(&file, "A.TXT"), Ok(()));
    assert_eq!(check_rename(&file, "c.txt"), Ok(()));
    assert!(check_rename(&file, "c?.txt").is_err());
}

#[test]
fn undoing_a_rename_then_a_move_of_the_same_file_runs_them_in_turn() {
    let sandbox = Sandbox::new();
    let (a, b, moved) = (sandbox.path("a.txt"), sandbox.path("b.txt"), sandbox.path(r"sub\b.txt"));
    sandbox.file(r"sub\b.txt", "x");
    let records = vec![
        Done::Moved { from: a.clone(), to: b.clone() },
        Done::Moved { from: b.clone(), to: moved.clone() },
    ];
    let batches = super::undo_batches(records.clone());
    assert_eq!(batches.len(), 2, "the move back from sub waits for nothing, the rename back waits for it");

    go(Job::Undo { records });

    assert!(exists(&a) && !exists(&b) && !exists(&moved));
}

/// A host that keeps what a write replaces in `kept`, inside the sandbox.
fn keeping(sandbox: &Sandbox) -> Script {
    Script { kept: Some(sandbox.path("kept")), ..Script::default() }
}

#[test]
fn a_save_keeps_the_old_text_for_undo_and_redo() {
    let sandbox = Sandbox::new();
    let notes = sandbox.file(r"docs\notes.txt", "old");
    let zone = b"[ZoneTransfer]\r\nZoneId=3\r\n";
    sys::write_zone(&notes, zone).unwrap();
    let host = keeping(&sandbox);

    let saved = run_with(Job::Save { path: notes.clone(), bytes: b"new".to_vec(), read: seen(&notes) }, &host);
    assert_eq!(read(&notes), "new");
    assert_eq!(sys::read_zone(&notes).as_deref(), Some(&zone[..]), "the mark of where it came from stays");
    let [Done::Replaced { path, kept }] = &saved.done[..] else { panic!("{:?}", saved.done) };
    assert_eq!((path, read(kept)), (&notes, "old".to_string()));
    assert_eq!(sandbox.names("docs"), ["notes.txt"], "nothing is left beside it");

    let undone = run_with(Job::Undo { records: saved.done.clone() }, &host);
    assert_eq!(read(&notes), "old");
    assert!(!exists(kept), "what came back is no longer kept");
    let redone = run_with(Job::Undo { records: undone.done }, &host);
    assert_eq!(read(&notes), "new");
    assert_eq!(redone.done.len(), 1);
}

#[test]
fn a_save_over_a_file_that_changed_asks_first() {
    let sandbox = Sandbox::new();
    let notes = sandbox.file("notes.txt", "old");
    let read_then = seen(&notes);
    fs::write(&notes, "theirs").unwrap();
    let save = || Job::Save { path: notes.clone(), bytes: b"mine".to_vec(), read: read_then };

    let host = Script::answering(&[Answer::Cancel]);
    run_with(save(), &host);
    assert_eq!((read(&notes), host.asked()), ("theirs".to_string(), 1));
    // Only Replace writes over it.
    run_with(save(), &Script::default());
    assert_eq!(read(&notes), "theirs");
    run_with(save(), &Script::answering(&[Answer::Replace]));
    assert_eq!(read(&notes), "mine");
    // Nothing to compare with, nothing to ask.
    let host = Script::default();
    run_with(Job::Save { path: notes.clone(), bytes: b"again".to_vec(), read: None }, &host);
    assert_eq!((read(&notes), host.asked()), ("again".to_string(), 0));
}

#[test]
fn a_skipped_save_says_so() {
    let sandbox = Sandbox::new();
    let notes = sandbox.file("notes.txt", "old");
    let held = lock(&notes);
    let saved = run_with(Job::Save { path: notes.clone(), bytes: b"new".to_vec(), read: None }, &keeping(&sandbox));
    drop(held);
    assert_eq!(read(&notes), "old");
    assert_eq!(saved.failed, [Failed { source: notes.clone(), folder: sandbox.path(""), moving: false }]);
    assert!(saved.done.is_empty());
}

#[test]
fn old_content_stays_beside_the_file_when_perlis_folder_cannot_take_it() {
    let sandbox = Sandbox::new();
    let notes = sandbox.file(r"docs\notes.txt", "old");
    // A file where the folder should be, so the folder can't be made.
    let host = Script { kept: Some(sandbox.file("kept", "in the way")), ..Script::default() };

    let saved = run_with(Job::Save { path: notes.clone(), bytes: b"new".to_vec(), read: None }, &host);
    assert_eq!(read(&notes), "new");
    let old = sandbox.path(r"docs\notes (old).txt");
    assert_eq!(read(&old), "old");
    assert!(matches!(&saved.done[..], [Done::Replaced { kept, .. }] if *kept == old), "{:?}", saved.done);
    assert_eq!(host.asked(), 1, "the user hears why");
    assert!(saved.failed.is_empty() && !saved.cancelled);

    run_with(Job::Undo { records: saved.done }, &host);
    assert_eq!(read(&notes), "old");
}

#[test]
fn a_sweep_judges_age_by_when_the_content_was_kept() {
    let sandbox = Sandbox::new();
    let now = std::time::SystemTime::now();
    let millis = |at: std::time::SystemTime| at.duration_since(std::time::UNIX_EPOCH).unwrap().as_millis();
    let two_days = Duration::from_secs(2 * 24 * 60 * 60);
    let fresh = sandbox.file(&format!(r"kept\{}-1-0-notes.txt", millis(now)), "fresh");
    let stale = sandbox.file(&format!(r"kept\{}-1-1-notes.txt", millis(now - two_days)), "stale");
    // A move keeps the file's own time, which can be years old.
    for path in [&fresh, &stale] {
        fs::File::options().write(true).open(path).unwrap().set_modified(now - two_days * 100).unwrap();
    }
    sweep_kept(&sandbox.path("kept"), &std::collections::HashSet::new());
    assert!(exists(&fresh) && !exists(&stale));
}

#[test]
fn pictures_turn_in_place_and_change_as_copies() {
    use crate::picture::{Edit, Format};
    let sandbox = Sandbox::new();
    let photo = sandbox.path("photo.jpg");
    let original = crate::inside::tests::turned_jpeg(1);
    fs::write(&photo, &original).unwrap();
    let host = keeping(&sandbox);
    let edit = |edit: Edit, path: &Path| run_with(Job::Picture { paths: vec![path.to_path_buf()], edit, keep: crate::picture::Keep::default() }, &host);

    // A JPEG's turn changes one number, so it is as long as before.
    let turned = edit(Edit::Turn { quarters: 1, flip: false }, &photo);
    let now = fs::read(&photo).unwrap();
    assert!(now != original && now.len() == original.len());
    run_with(Job::Undo { records: turned.done }, &host);
    assert_eq!(fs::read(&photo).unwrap(), original);

    edit(Edit::Resize { longest: 32 }, &photo);
    edit(Edit::Convert { format: Format::Png }, &photo);
    edit(Edit::Share, &photo);
    assert_eq!(sandbox.names(""), ["kept", "photo (32×16).jpg", "photo (to share).jpg", "photo.jpg", "photo.png"]);

    // Any other picture is drawn again, standing the new way.
    let png = sandbox.path("photo.png");
    let size = |path: &Path| {
        let bytes = fs::read(path).unwrap();
        (u32::from_be_bytes(bytes[16..20].try_into().unwrap()), u32::from_be_bytes(bytes[20..24].try_into().unwrap()))
    };
    assert_eq!(size(&png), (64, 32));
    // A crop is a copy of the part asked for, and one reaching past the edge stops at it.
    edit(Edit::Crop { left: 0.156_25, top: 0.125, width: 0.3125, height: 2.0 }, &png);
    assert_eq!(size(&sandbox.path("photo (cropped).png")), (20, 28));
    let made = edit(Edit::Turn { quarters: 1, flip: true }, &png);
    assert_eq!(size(&png), (32, 64));
    assert!(matches!(made.done[..], [Done::Replaced { .. }]));
}

#[test]
fn the_wallpaper_goes_back_on_undo_to_each_screen_still_there() {
    use super::wallpaper::desktop::SCREENS;
    let sandbox = Sandbox::new();
    let sea = sandbox.file("sea.jpg", "x");
    let shown = || SCREENS.with(|screens| screens.borrow().iter().map(|(_, picture)| picture.clone()).collect::<Vec<_>>());
    let old = shown();

    let set = go(Job::Wallpaper { picture: sea.clone() });
    assert_eq!(shown(), [sea.clone(), sea.clone()]);
    let undone = go(Job::Undo { records: set.done });
    assert_eq!(shown(), old);
    go(Job::Undo { records: undone.done });
    assert_eq!(shown(), [sea.clone(), sea.clone()]);

    // A screen unplugged since is left out.
    let set = go(Job::Wallpaper { picture: sea.clone() });
    SCREENS.with(|screens| screens.borrow_mut().pop());
    let undone = go(Job::Undo { records: set.done });
    assert!(undone.failed.is_empty());
    assert_eq!(shown(), [sea]);
}

#[test]
fn a_sync_makes_its_folders_with_an_undo_and_leaves_out_what_it_skips() {
    let sandbox = Sandbox::new();
    sandbox.file(r"from\new\keep.txt", "k");
    sandbox.file(r"from\new\cache.tmp", "c");
    let to = sandbox.path(r"to\deeper");
    let pair = crate::sync::Pair { id: String::new(), from: sandbox.path("from"), to: to.clone(), mirror: false, skip: "*.tmp".into(), every: 0, changed: false, ran: 0 };
    let outcome = go(Job::Sync { pair });
    assert!(outcome.failed.is_empty());
    assert_eq!(read(&to.join(r"new\keep.txt")), "k");
    assert!(!to.join(r"new\cache.tmp").exists(), "what is left out stays out of a new folder");
    let undone = go(Job::Undo { records: outcome.done });
    assert!(undone.failed.is_empty());
    assert!(!sandbox.path("to").exists(), "Undo takes away the folders the run made");
}
