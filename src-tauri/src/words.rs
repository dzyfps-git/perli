//! The words in pictures: screenshots, scans and photos of pages, read on this PC by Windows' own
//! OCR, in the languages the user has. Nothing goes online. Each picture is read once; its words
//! are kept with its size and time, and read again only when the picture changes.

use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension};

const DATABASE: &str = "words.db";
/// Pictures read for words, by extension.
pub const PICTURE_TYPES: &[&str] = &["png", "jpg", "jpeg", "jfif", "bmp", "gif", "tif", "tiff", "webp", "heic"];
/// Bigger pictures than this are photos, not pages, and take too long to read in a search.
pub const MOST_BYTES: u64 = 30 * 1024 * 1024;

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS words(path TEXT PRIMARY KEY, size INTEGER NOT NULL, modified INTEGER NOT NULL, words TEXT NOT NULL);";

static KEPT: Mutex<Option<Connection>> = Mutex::new(None);

fn with_kept<T>(use_it: impl FnOnce(&Connection) -> Option<T>) -> Option<T> {
    let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    if kept.is_none() {
        let path = crate::session::data_file(DATABASE)?;
        if let Some(folder) = path.parent() {
            let _ = std::fs::create_dir_all(folder);
        }
        let connection = Connection::open(path).ok()?;
        connection.busy_timeout(Duration::from_secs(5)).ok()?;
        connection.execute_batch(SCHEMA).ok()?;
        *kept = Some(connection);
    }
    use_it(kept.as_ref()?)
}

/// Whether a file of this extension is read for words.
pub fn is_picture(extension: &str) -> bool {
    PICTURE_TYPES.contains(&extension.to_ascii_lowercase().as_str())
}

/// The words in a picture, read before or now. `None` when it can't be read, as when Windows has
/// no OCR language installed.
pub fn of(path: &Path, size: u64, modified: u64) -> Option<String> {
    let key = path.to_string_lossy().to_lowercase();
    let (size, modified) = (size as i64, modified as i64);
    let known = with_kept(|db| {
        db.query_row("SELECT words FROM words WHERE path = ? AND size = ? AND modified = ?", rusqlite::params![key, size, modified], |row| row.get::<_, String>(0))
            .optional()
            .ok()
            .flatten()
    });
    if known.is_some() {
        return known;
    }
    let words = read(path)?;
    with_kept(|db| {
        db.execute(
            "INSERT INTO words(path, size, modified, words) VALUES(?, ?, ?, ?) ON CONFLICT(path) DO UPDATE SET size = excluded.size, modified = excluded.modified, words = excluded.words",
            rusqlite::params![key, size, modified, words],
        )
        .ok()
    });
    Some(words)
}

/// The words in a picture, read now, for the file as it is.
pub fn of_file(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as u64;
    of(path, meta.len(), modified)
}

/// Lines as OCR gives them, one to a line, with empty ones left out.
fn joined(lines: &[String]) -> String {
    lines.iter().map(|line| line.trim()).filter(|line| !line.is_empty()).collect::<Vec<_>>().join("\n")
}

#[cfg(windows)]
fn read(path: &Path) -> Option<String> {
    use windows::core::HSTRING;
    use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapDecoder, BitmapInterpolationMode, BitmapPixelFormat, BitmapTransform, ColorManagementMode, ExifOrientationMode};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::{FileAccessMode, StorageFile};
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

    struct Apartment(bool);
    impl Drop for Apartment {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }
    let _apartment = Apartment(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok());

    let engine = OcrEngine::TryCreateFromUserProfileLanguages().ok()?;
    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path.as_os_str())).ok()?.join().ok()?;
    let stream = file.OpenAsync(FileAccessMode::Read).ok()?.join().ok()?;
    let decoder = BitmapDecoder::CreateAsync(&stream).ok()?.join().ok()?;
    let (width, height) = (decoder.OrientedPixelWidth().ok()?, decoder.OrientedPixelHeight().ok()?);
    let most = OcrEngine::MaxImageDimension().ok()?;
    let transform = BitmapTransform::new().ok()?;
    let (scaled_width, scaled_height) = fitted(width, height, most);
    if (scaled_width, scaled_height) != (width, height) {
        transform.SetScaledWidth(scaled_width).ok()?;
        transform.SetScaledHeight(scaled_height).ok()?;
        transform.SetInterpolationMode(BitmapInterpolationMode::Fant).ok()?;
    }
    let bitmap = decoder
        .GetSoftwareBitmapTransformedAsync(BitmapPixelFormat::Bgra8, BitmapAlphaMode::Premultiplied, &transform, ExifOrientationMode::RespectExifOrientation, ColorManagementMode::DoNotColorManage)
        .ok()?
        .join()
        .ok()?;
    let result = engine.RecognizeAsync(&bitmap).ok()?.join().ok()?;
    let lines: Vec<String> = result.Lines().ok()?.into_iter().filter_map(|line| line.Text().ok()).map(|text| text.to_string()).collect();
    Some(joined(&lines))
}

#[cfg(not(windows))]
fn read(_: &Path) -> Option<String> {
    None
}

/// A picture's size scaled down, keeping its shape, so neither side passes `most`.
#[cfg_attr(not(windows), allow(dead_code))]
fn fitted(width: u32, height: u32, most: u32) -> (u32, u32) {
    let longest = width.max(height);
    if longest <= most || longest == 0 {
        return (width, height);
    }
    let scale = |side: u32| ((u64::from(side) * u64::from(most)) / u64::from(longest)).max(1) as u32;
    (scale(width), scale(height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_big_picture_is_scaled_to_fit() {
        assert_eq!(fitted(800, 600, 10_000), (800, 600));
        assert_eq!(fitted(20_000, 5_000, 10_000), (10_000, 2_500));
        assert_eq!(fitted(3, 40_000, 10_000), (1, 10_000));
    }

    #[test]
    fn lines_join_without_empty_ones() {
        assert_eq!(joined(&["  Invoice 42 ".into(), String::new(), "Total 9.50".into()]), "Invoice 42\nTotal 9.50");
    }

    #[test]
    fn knows_pictures_by_extension() {
        assert!(is_picture("PNG"));
        assert!(is_picture("jpeg"));
        assert!(!is_picture("txt"));
    }
}
