//! Writes down what goes wrong in Perli, in a file that stays on this PC: a part of it that
//! panicked, an error in the window's page, and a crash in Windows' code or in another program's
//! add-on, with the file it happened in. Nothing is ever sent.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use windows::core::PCWSTR;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::Diagnostics::Debug::{SetUnhandledExceptionFilter, EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS};
use windows::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
};
use windows::Win32::System::SystemInformation::GetLocalTime;

const FILE: &str = "problems.log";
/// The log keeps its newer half once it is longer than this.
const LONGEST: usize = 256 * 1024;
/// An error that comes again and again must not fill the log.
const MOST_FROM_PAGE: u32 = 30;
/// More of one page error than this says nothing new.
const LONGEST_NOTE: usize = 4000;

fn file() -> Option<PathBuf> {
    crate::session::data_file(FILE)
}

fn entry(what: &str) -> String {
    let now = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}  Perli {}\n{}\n\n",
        now.wYear,
        now.wMonth,
        now.wDay,
        now.wHour,
        now.wMinute,
        now.wSecond,
        env!("CARGO_PKG_VERSION"),
        what.trim_end()
    )
}

/// Never fails out loud: it runs where something has gone wrong already.
fn note(what: &str) {
    let Some(file) = file() else { return };
    if let Some(folder) = file.parent() {
        let _ = fs::create_dir_all(folder);
    }
    if let Ok(mut log) = OpenOptions::new().create(true).append(true).open(file) {
        let _ = log.write_all(entry(what).as_bytes());
    }
}

/// The newer half of a log grown too long, from the start of an entry. None while it is short.
fn trimmed(text: &str) -> Option<&str> {
    if text.len() <= LONGEST {
        return None;
    }
    let from = text.ceil_char_boundary(text.len() - LONGEST / 2);
    let rest = &text[from..];
    Some(rest.find("\n\n").map_or(rest, |end| &rest[end + 2..]))
}

fn trim(file: &Path) {
    let Ok(bytes) = fs::read(file) else { return };
    let text = String::from_utf8_lossy(&bytes);
    if let Some(rest) = trimmed(&text) {
        let _ = fs::write(file, rest);
    }
}

/// The program or add-on whose code is at `address`, and how far into it.
fn place_of(address: usize) -> String {
    let mut module = HMODULE::default();
    let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
    if unsafe { GetModuleHandleExW(flags, PCWSTR(address as *const u16), &mut module) }.is_err() {
        return format!("{address:#x}");
    }
    let mut name = [0u16; 512];
    let length = unsafe { GetModuleFileNameW(Some(module), &mut name) } as usize;
    format!("{} + {:#x}", String::from_utf16_lossy(&name[..length]), address - module.0 as usize)
}

unsafe extern "system" fn crashed(info: *const EXCEPTION_POINTERS) -> i32 {
    if let Some(record) = info.as_ref().and_then(|info| info.ExceptionRecord.as_ref()) {
        let place = place_of(record.ExceptionAddress as usize);
        note(&format!("Perli crashed: {:#010x} in {place}", record.ExceptionCode.0));
    }
    // Windows goes on with its own report, as it would have.
    EXCEPTION_CONTINUE_SEARCH
}

pub fn install() {
    if let Some(file) = file() {
        std::thread::spawn(move || trim(&file));
    }
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        let thread = std::thread::current();
        note(&format!("A part of Perli stopped, on thread {}: {panic}", thread.name().unwrap_or("without a name")));
        before(panic);
    }));
    unsafe { SetUnhandledExceptionFilter(Some(crashed)) };
}

/// An error in the window's page.
#[tauri::command]
pub fn note_problem(text: String) {
    static NOTED: AtomicU32 = AtomicU32::new(0);
    if NOTED.fetch_add(1, Ordering::Relaxed) < MOST_FROM_PAGE {
        note(&format!("In the window: {}", text.chars().take(LONGEST_NOTE).collect::<String>()));
    }
}

/// The log, if anything was ever written down.
#[tauri::command]
pub fn problem_log() -> Option<PathBuf> {
    file().filter(|file| file.exists())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_grown_too_long_keeps_its_newer_whole_entries() {
        assert_eq!(trimmed("short"), None);
        let text: String = (0..20_000).map(|number| format!("entry {number} é\n\n")).collect();
        let rest = trimmed(&text).unwrap();
        assert!(rest.len() <= LONGEST / 2 && rest.len() > LONGEST / 3);
        assert!(rest.starts_with("entry ") && rest.ends_with("entry 19999 é\n\n"));
    }

    #[test]
    fn code_is_named_by_the_file_it_is_in() {
        let own = std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy().to_lowercase();
        assert!(place_of(trimmed as *const () as usize).to_lowercase().contains(&own));
        assert_eq!(place_of(0x10), "0x10");
    }
}
