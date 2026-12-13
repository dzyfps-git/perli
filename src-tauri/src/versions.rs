//! Older copies of a file that Windows keeps on its own: in restore points (the volume's shadow
//! copies, which Explorer calls "Previous versions") and in File History. Perli only reads them;
//! a version is opened as a copy, or saved beside the file under a new name.

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::Serialize;

/// Where an older copy was kept.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Keeper {
    RestorePoint,
    FileHistory,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Version {
    /// Where the copy is read from.
    pub copy: PathBuf,
    /// When that copy was last saved, in ms since 1970.
    pub modified: Option<i64>,
    pub size: u64,
    pub from: Keeper,
}

/// Every older copy of `path` found, newest first, leaving out any that are the same as the file
/// now, or the same as a newer one.
pub fn list(path: &Path) -> Vec<Version> {
    let mut found = restore_points(path);
    found.extend(file_history(path));
    let now = std::fs::metadata(path).ok().map(|meta| (modified_of(&meta), meta.len()));
    kept(found, now)
}

fn modified_of(meta: &std::fs::Metadata) -> Option<i64> {
    meta.modified().ok().and_then(|time| time.duration_since(UNIX_EPOCH).ok()).map(|since| since.as_millis() as i64)
}

fn version(copy: PathBuf, from: Keeper) -> Option<Version> {
    let meta = std::fs::metadata(&copy).ok().filter(std::fs::Metadata::is_file)?;
    Some(Version { modified: modified_of(&meta), size: meta.len(), copy, from })
}

/// Newest first, with copies that match the file now or a newer copy left out. Two copies with
/// the same time and size are the same save, kept in two places.
fn kept(mut found: Vec<Version>, now: Option<(Option<i64>, u64)>) -> Vec<Version> {
    found.sort_by(|one, two| two.modified.cmp(&one.modified).then((one.from as u8).cmp(&(two.from as u8))));
    let mut seen: Vec<(Option<i64>, u64)> = now.into_iter().collect();
    found.retain(|version| {
        let key = (version.modified, version.size);
        if seen.contains(&key) {
            return false;
        }
        seen.push(key);
        true
    });
    found
}

/// File History names each copy for when it was taken: "Plan (2026_12_01 10_30_00 UTC).docx".
/// Whether `name` is such a copy of `stem` plus `extension`.
fn history_copy_of(name: &str, stem: &str, extension: &str) -> bool {
    let Some(rest) = name.strip_suffix(extension) else { return false };
    let Some(stamp) = rest.strip_prefix(stem).and_then(|rest| rest.strip_prefix(" (")).and_then(|rest| rest.strip_suffix(" UTC)")) else { return false };
    let bytes = stamp.as_bytes();
    bytes.len() == 19
        && bytes.iter().enumerate().all(|(at, &byte)| match at {
            4 | 7 | 13 | 16 => byte == b'_',
            10 => byte == b' ',
            _ => byte.is_ascii_digit(),
        })
}

/// The stem and extension of a name as File History splits it: the extension with its dot.
fn split_name(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 => (&name[..dot], &name[dot..]),
        _ => (name, ""),
    }
}

/// Copies of `path` in File History's folder for this user and PC.
fn file_history(path: &Path) -> Vec<Version> {
    let Some(data) = history_data() else { return Vec::new() };
    let Some(copies) = history_folder(&data, path) else { return Vec::new() };
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else { return Vec::new() };
    let (stem, extension) = split_name(name);
    let Ok(entries) = std::fs::read_dir(&copies) else { return Vec::new() };
    entries
        .flatten()
        .filter(|entry| entry.file_name().to_str().is_some_and(|found| history_copy_of(found, stem, extension)))
        .filter_map(|entry| version(entry.path(), Keeper::FileHistory))
        .collect()
}

/// Where File History keeps the copies of what is in `path`'s folder: its drive letter, then the
/// rest of the path, under the "Data" folder.
fn history_folder(data: &Path, path: &Path) -> Option<PathBuf> {
    let text = path.to_str()?;
    let bytes = text.as_bytes();
    if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' || bytes[2] != b'\\' {
        return None;
    }
    let folder = Path::new(&text[3..]).parent()?;
    Some(data.join(&text[..1]).join(folder))
}

#[cfg(windows)]
fn history_data() -> Option<PathBuf> {
    use windows::Win32::Storage::FileHistory::{FhConfigMgr, IFhConfigMgr, FH_TARGET_URL};
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    let _com = crate::ops::Com::enter();
    let target = unsafe {
        let manager: IFhConfigMgr = CoCreateInstance(&FhConfigMgr, None, CLSCTX_INPROC_SERVER).ok()?;
        // No configuration means File History was never turned on.
        manager.LoadConfiguration().ok()?;
        manager.GetDefaultTarget().ok()?.GetStringProperty(FH_TARGET_URL).ok()?.to_string()
    };
    let user = std::env::var("USERNAME").ok()?;
    let computer = std::env::var("COMPUTERNAME").ok()?;
    let data = Path::new(&target).join("FileHistory").join(user).join(computer).join("Data");
    data.is_dir().then_some(data)
}

#[cfg(not(windows))]
fn history_data() -> Option<PathBuf> {
    None
}

/// Copies of `path` in the restore points of its volume.
#[cfg(windows)]
fn restore_points(path: &Path) -> Vec<Version> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::GetVolumePathNameW;
    let mut root = [0u16; 260];
    if unsafe { GetVolumePathNameW(&HSTRING::from(path.as_os_str()), &mut root) }.is_err() {
        return Vec::new();
    }
    let root = String::from_utf16_lossy(&root[..root.iter().position(|&unit| unit == 0).unwrap_or(0)]);
    let Ok(inside) = path.strip_prefix(&root) else { return Vec::new() };
    let Some(serial) = serial_of(path) else { return Vec::new() };
    shadow_copies()
        .into_iter()
        .filter_map(|device| {
            let copy = PathBuf::from(format!(r"\\?\GLOBALROOT\Device\{device}")).join(inside);
            // Each volume's restore points are listed together; only this volume's will do.
            (serial_of(&copy) == Some(serial)).then(|| version(copy, Keeper::RestorePoint)).flatten()
        })
        .collect()
}

#[cfg(not(windows))]
fn restore_points(_: &Path) -> Vec<Version> {
    Vec::new()
}

/// The serial number of the volume a file is on. A restore point keeps its volume's.
#[cfg(windows)]
fn serial_of(path: &Path) -> Option<u32> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION};
    let file = std::fs::File::open(path).ok()?;
    let mut facts = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut facts) }.ok()?;
    Some(facts.dwVolumeSerialNumber)
}

#[cfg(windows)]
mod nt {
    use std::ffi::c_void;

    #[repr(C)]
    pub struct UnicodeString {
        pub length: u16,
        pub most: u16,
        pub buffer: *const u16,
    }

    #[repr(C)]
    pub struct ObjectAttributes {
        pub length: u32,
        pub root: *mut c_void,
        pub name: *const UnicodeString,
        pub attributes: u32,
        pub security: *const c_void,
        pub quality: *const c_void,
    }

    /// One entry of an object folder: its name, then its type's name.
    #[repr(C)]
    pub struct DirectoryEntry {
        pub name: UnicodeString,
        pub kind: UnicodeString,
    }

    pub const DIRECTORY_QUERY: u32 = 1;
    pub const STATUS_MORE_ENTRIES: i32 = 0x105;

    #[link(name = "ntdll")]
    unsafe extern "system" {
        pub fn NtOpenDirectoryObject(handle: *mut *mut c_void, access: u32, attributes: *const ObjectAttributes) -> i32;
        pub fn NtQueryDirectoryObject(handle: *mut c_void, buffer: *mut c_void, length: u32, single: u8, restart: u8, context: *mut u32, returned: *mut u32) -> i32;
        pub fn NtClose(handle: *mut c_void) -> i32;
    }
}

/// The names of the restore points' devices, as Windows lists them under \Device. Anyone may
/// list them; reading a file inside still goes by that file's own permissions.
#[cfg(windows)]
fn shadow_copies() -> Vec<String> {
    use std::ffi::c_void;
    let name: Vec<u16> = r"\Device".encode_utf16().collect();
    let unicode = nt::UnicodeString { length: (name.len() * 2) as u16, most: (name.len() * 2) as u16, buffer: name.as_ptr() };
    let attributes = nt::ObjectAttributes {
        length: size_of::<nt::ObjectAttributes>() as u32,
        root: std::ptr::null_mut(),
        name: &unicode,
        attributes: 0x40, // OBJ_CASE_INSENSITIVE
        security: std::ptr::null(),
        quality: std::ptr::null(),
    };
    let mut handle: *mut c_void = std::ptr::null_mut();
    if unsafe { nt::NtOpenDirectoryObject(&mut handle, nt::DIRECTORY_QUERY, &attributes) } < 0 {
        return Vec::new();
    }
    let mut found = Vec::new();
    // Entries come a buffer at a time, each buffer an array of entries ending in an empty one.
    let mut buffer = vec![0u64; 8 * 1024];
    let mut context = 0u32;
    let mut first = true;
    loop {
        let mut returned = 0u32;
        let status = unsafe { nt::NtQueryDirectoryObject(handle, buffer.as_mut_ptr().cast(), (buffer.len() * 8) as u32, 0, u8::from(first), &mut context, &mut returned) };
        first = false;
        if status < 0 {
            break;
        }
        let entries = buffer.as_ptr().cast::<nt::DirectoryEntry>();
        for at in 0.. {
            if (at + 1) * size_of::<nt::DirectoryEntry>() > buffer.len() * 8 {
                break;
            }
            let entry = unsafe { &*entries.add(at) };
            if entry.name.buffer.is_null() {
                break;
            }
            let units = unsafe { std::slice::from_raw_parts(entry.name.buffer, usize::from(entry.name.length / 2)) };
            let name = String::from_utf16_lossy(units);
            if is_shadow_copy(&name) {
                found.push(name);
            }
        }
        if status != nt::STATUS_MORE_ENTRIES {
            break;
        }
    }
    unsafe { nt::NtClose(handle) };
    found
}

#[cfg_attr(not(windows), allow(dead_code))]
fn is_shadow_copy(name: &str) -> bool {
    name.strip_prefix("HarddiskVolumeShadowCopy").is_some_and(|number| !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()))
}

/// Copies a version beside the file it is of, as `name` or the first free name like it.
pub fn save(copy: &Path, folder: &Path, name: &str) -> Result<PathBuf, String> {
    let (stem, extension) = split_name(name);
    let target = crate::ops::free_name(folder, stem, extension);
    std::fs::copy(copy, &target).map_err(|error| error.to_string())?;
    Ok(target)
}

/// Copies a version into Perli's own temporary folder as `name`, read-only, so it opens in its
/// app without touching the file or the restore point.
pub fn open_copy(copy: &Path, name: &str) -> Result<PathBuf, String> {
    let folder = std::env::temp_dir().join("Perli versions");
    std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    let (stem, extension) = split_name(name);
    let target = crate::ops::free_name(&folder, stem, extension);
    std::fs::copy(copy, &target).map_err(|error| error.to_string())?;
    let mut permissions = std::fs::metadata(&target).map_err(|error| error.to_string())?.permissions();
    permissions.set_readonly(true);
    let _ = std::fs::set_permissions(&target, permissions);
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_file_historys_names() {
        assert!(history_copy_of("Plan (2026_12_01 10_30_00 UTC).docx", "Plan", ".docx"));
        assert!(history_copy_of("notes (2026_01_02 03_04_05 UTC)", "notes", ""));
        assert!(!history_copy_of("Plan (2).docx", "Plan", ".docx"));
        assert!(!history_copy_of("Plan B (2026_12_01 10_30_00 UTC).docx", "Plan", ".docx"));
        assert!(!history_copy_of("Plan (2026_12_01 10_30_00 UTC).txt", "Plan", ".docx"));
        assert_eq!(split_name("archive.tar.gz"), ("archive.tar", ".gz"));
        assert_eq!(split_name(".gitignore"), (".gitignore", ""));
    }

    #[test]
    fn file_history_keeps_the_drive_then_the_path() {
        let data = Path::new(r"E:\FileHistory\maria\DESK\Data");
        assert_eq!(history_folder(data, Path::new(r"C:\Users\maria\Plan.docx")), Some(data.join("C").join(r"Users\maria")));
        assert_eq!(history_folder(data, Path::new(r"\\server\share\Plan.docx")), None);
    }

    #[test]
    fn knows_restore_point_devices() {
        assert!(is_shadow_copy("HarddiskVolumeShadowCopy12"));
        assert!(!is_shadow_copy("HarddiskVolumeShadowCopy"));
        assert!(!is_shadow_copy("HarddiskVolume3"));
    }

    fn at(modified: i64, size: u64, from: Keeper) -> Version {
        Version { copy: PathBuf::from(format!("{modified}-{size}")), modified: Some(modified), size, from }
    }

    #[test]
    fn keeps_each_save_once_newest_first() {
        let found = vec![
            at(10, 5, Keeper::RestorePoint),
            at(30, 5, Keeper::FileHistory),
            at(20, 5, Keeper::FileHistory),
            at(20, 5, Keeper::RestorePoint),
            at(40, 9, Keeper::RestorePoint),
        ];
        let kept = kept(found, Some((Some(40), 9)));
        let shown: Vec<(Option<i64>, Keeper)> = kept.iter().map(|version| (version.modified, version.from)).collect();
        assert_eq!(shown, [(Some(30), Keeper::FileHistory), (Some(20), Keeper::RestorePoint), (Some(10), Keeper::RestorePoint)]);
    }
}
