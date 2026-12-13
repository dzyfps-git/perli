//! What the quick preview and the details panel show: text in pieces, Markdown made safe, every
//! property Windows knows, and a SHA-256 checksum. All of it blocks, so call it off the main thread.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use pulldown_cmark::{html, CowStr, Event, Options, Parser, Tag, TagEnd};
use serde::Serialize;
use windows::core::{Interface, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Globalization::{
    GetACP, GetLocaleInfoEx, IsDBCSLeadByteEx, MultiByteToWideChar, WideCharToMultiByte, LOCALE_IDEFAULTANSICODEPAGE, LOCALE_RETURN_NUMBER,
    MULTI_BYTE_TO_WIDE_CHAR_FLAGS, WC_NO_BEST_FIT_CHARS,
};
use windows::Win32::Security::Cryptography::{
    BCryptCreateHash, BCryptDestroyHash, BCryptFinishHash, BCryptHashData, BCRYPT_HASH_HANDLE,
    BCRYPT_MD5_ALG_HANDLE, BCRYPT_SHA1_ALG_HANDLE, BCRYPT_SHA256_ALG_HANDLE, BCRYPT_SHA512_ALG_HANDLE,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToFileTime, PropVariantToInt32};
use windows::Win32::System::Variant::PSTF_UTC;
use windows::Win32::UI::Shell::PropertiesSystem::{
    IPropertyDescription, IPropertyStore, PSFormatPropertyValue, PSGetPropertyDescription, PSGetPropertyKeyFromName,
    SHGetPropertyStoreFromParsingName, GPS_DEFAULT, GPS_FASTPROPERTIESONLY, PDFF_DEFAULT, PDTF_ISVIEWABLE,
};

use crate::inside;
use crate::ops::Com;
use crate::thumbs;

/// One piece of a text file. Big files come in many, as the user scrolls.
const PIECE_BYTES: usize = 256 * 1024;
/// Bigger Markdown shows as plain text, since rendering needs all of it at once.
const MARKDOWN_BYTES: u64 = 4 * 1024 * 1024;
const HASH_BYTES: usize = 1024 * 1024;
/// The most of each text that a compare reads.
const COMPARE_BYTES: u64 = 4 * 1024 * 1024;
/// The most a 3D model, or one file it points to, may take.
const MODEL_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Preview {
    /// `next` is where the following piece starts, if there is one.
    #[serde(rename_all = "camelCase")]
    /// `seen` says how the file stood when it was read, for a quick edit to save over it. Only a
    /// whole file has it: one that comes in pieces is too big to edit here.
    Text {
        text: String,
        next: Option<u64>,
        end: u64,
        encoding: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        seen: Option<String>,
    },
    Markdown { html: String, source: String, seen: Option<String> },
    /// What an archive holds.
    Archive(inside::Contents),
    /// A comic's pages, by their names inside it.
    Comic { pages: Vec<String> },
    /// A book's title, its chapters by their names inside it, and its table of contents.
    Book { title: String, chapters: Vec<String>, contents: Vec<inside::Heading> },
    /// A 3D model, drawn by the window from the file's bytes.
    Model,
    /// A SQLite database's tables and views, or why they can't be read.
    Database { tables: Vec<crate::tables::Table>, failure: Option<String> },
    /// A Parquet file, which the window reads the parts of that it shows.
    Parquet,
    /// A mail saved as a file: who, when, its text and its attachments.
    Mail(crate::mail::Mail),
    /// A font's faces, each with what it says about itself. The window loads a face to draw with.
    Font { faces: Vec<crate::fonts::Facts> },
    /// A PDF, which the window reads the parts of that it shows.
    Pdf,
    /// A MIDI file, played through the bundled SoundFont.
    Song,
    /// A sound file the window plays itself, streamed from disk.
    Audio,
    /// A film the window plays itself, streamed from disk.
    Video,
    /// Anything else shows Windows' own picture of it.
    Picture,
    /// A file only in the cloud, so nothing of it is read. Windows' picture shows, if it has one.
    Cloud,
    /// A Word, Excel or PowerPoint file, or a LibreOffice one: what Perli knows of it before it
    /// is read, which Office's own previewer or Perli's reader then shows.
    Office(crate::office::Facts),
    /// A file Perli has no viewer for but Windows has a previewer for, such as a Visio drawing.
    /// `marked` when it came from the internet, so the previewer waits to be asked for.
    Windows { marked: bool },
}

/// How a text file's bytes stand for its letters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Encoding {
    Utf8,
    Utf16 { big: bool },
    /// Windows' own code page for this PC, as Notepad saves "ANSI".
    Ansi,
}

impl Encoding {
    /// What a file's start says it is, and how long its byte order mark is. Without a mark, text
    /// that is not UTF-8 is taken as ANSI.
    pub fn of(start: &[u8]) -> (Self, usize) {
        if start.starts_with(b"\xEF\xBB\xBF") {
            (Self::Utf8, 3)
        } else if start.starts_with(b"\xFF\xFE") {
            (Self::Utf16 { big: false }, 2)
        } else if start.starts_with(b"\xFE\xFF") {
            (Self::Utf16 { big: true }, 2)
        } else {
            match std::str::from_utf8(start) {
                // The start may be cut in the middle of a character.
                Err(cut) if cut.error_len().is_some() => (Self::Ansi, 0),
                _ => (Self::Utf8, 0),
            }
        }
    }

    /// The name the text view shows, as Notepad names it.
    pub fn label(self, mark: usize) -> String {
        match self {
            Self::Utf8 if mark > 0 => "UTF-8 with BOM".into(),
            Self::Utf8 => "UTF-8".into(),
            Self::Utf16 { big: false } => "UTF-16 LE".into(),
            Self::Utf16 { big: true } => "UTF-16 BE".into(),
            Self::Ansi => match ansi_page() {
                page @ 1250..=1258 => format!("Windows-{page}"),
                page => format!("Code page {page}"),
            },
        }
    }

    /// `bytes` as text, and how many of them that took. A character cut at the end is left for
    /// the next piece when `more` follows. UTF-8 that turns out not to be is read as ANSI.
    pub fn decode(self, bytes: &[u8], more: bool) -> Option<(String, usize)> {
        match self {
            Self::Utf8 => match std::str::from_utf8(bytes) {
                Ok(text) => Some((text.to_string(), bytes.len())),
                Err(cut) if more && cut.error_len().is_none() => Some((std::str::from_utf8(&bytes[..cut.valid_up_to()]).ok()?.to_string(), cut.valid_up_to())),
                Err(_) => Self::Ansi.decode(bytes, more),
            },
            Self::Utf16 { big } => {
                if !more && bytes.len() % 2 == 1 {
                    return None;
                }
                let mut units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|&pair| if big { u16::from_be_bytes(pair) } else { u16::from_le_bytes(pair) }).collect();
                if more && units.last().is_some_and(|unit| (0xD800..0xDC00).contains(unit)) {
                    units.pop();
                }
                Some((String::from_utf16(&units).ok()?, units.len() * 2))
            }
            Self::Ansi => {
                // A two-byte code page such as Shift-JIS can have a letter cut at the end of a
                // piece whose line runs past it. It waits for the next piece.
                let bytes = if more { &bytes[..whole_letters(bytes, ansi_page())] } else { bytes };
                if bytes.is_empty() {
                    return Some((String::new(), 0));
                }
                let flags = MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0);
                let length = unsafe { MultiByteToWideChar(ansi_page(), flags, bytes, None) };
                let mut wide = vec![0; usize::try_from(length).ok().filter(|&length| length > 0)?];
                unsafe { MultiByteToWideChar(ansi_page(), flags, bytes, Some(&mut wide)) };
                Some((String::from_utf16(&wide).ok()?, bytes.len()))
            }
        }
    }

    /// `text` as this encoding writes it, with a byte order mark when `mark` says the file had one.
    /// `None` when a letter has no place in the ANSI code page.
    pub fn encode(self, text: &str, mark: usize) -> Option<Vec<u8>> {
        match self {
            Self::Utf8 => Some([if mark > 0 { &b"\xEF\xBB\xBF"[..] } else { &[] }, text.as_bytes()].concat()),
            Self::Utf16 { big } => {
                let units = std::iter::once(0xFEFF).chain(text.encode_utf16());
                Some(units.flat_map(|unit| if big { unit.to_be_bytes() } else { unit.to_le_bytes() }).collect())
            }
            Self::Ansi => {
                let wide: Vec<u16> = text.encode_utf16().collect();
                if wide.is_empty() {
                    return Some(Vec::new());
                }
                let mut missing = windows::core::BOOL(0);
                let flags = WC_NO_BEST_FIT_CHARS;
                let length = unsafe { WideCharToMultiByte(ansi_page(), flags, &wide, None, None, Some(&raw mut missing)) };
                let mut bytes = vec![0; usize::try_from(length).ok().filter(|&length| length > 0)?];
                unsafe { WideCharToMultiByte(ansi_page(), flags, &wide, Some(&mut bytes), None, Some(&raw mut missing)) };
                (!missing.as_bool()).then_some(bytes)
            }
        }
    }

    /// How many of `bytes` run up to and through their last line end, if they have one.
    fn line_end(self, bytes: &[u8]) -> Option<usize> {
        match self {
            Self::Utf16 { big } => bytes.as_chunks::<2>().0.iter().rposition(|pair| *pair == if big { [0, b'\n'] } else { [b'\n', 0] }).map(|at| at * 2 + 2),
            // In UTF-8 and the ANSI code pages a `\n` byte is always a line end, never part of a letter.
            _ => bytes.iter().rposition(|&byte| byte == b'\n').map(|at| at + 1),
        }
    }
}

/// How many of `bytes` hold whole letters of code `page`: all, unless the last is the first byte
/// of a two-byte letter.
fn whole_letters(bytes: &[u8], page: u32) -> usize {
    let mut at = 0;
    while at < bytes.len() {
        at += if unsafe { IsDBCSLeadByteEx(page, bytes[at]) }.is_ok() { 2 } else { 1 };
    }
    if at > bytes.len() { bytes.len() - 1 } else { at }
}

/// The code page Notepad calls ANSI: the user's language's own, even when Windows is set to use
/// UTF-8 for programs (its "worldwide language support"), where old files are still in it.
fn ansi_page() -> u32 {
    const UTF8: u32 = 65001;
    let mut number = [0u16; 2];
    let asked = LOCALE_IDEFAULTANSICODEPAGE | LOCALE_RETURN_NUMBER;
    let found = unsafe { GetLocaleInfoEx(PCWSTR::null(), asked, Some(&mut number)) } > 0;
    let page = if found { u32::from(number[0]) | (u32::from(number[1]) << 16) } else { 0 };
    match page {
        0 | UTF8 => match unsafe { GetACP() } {
            UTF8 => 1252,
            page => page,
        },
        page => page,
    }
}

/// How a file stands now, as a quick edit hands it back to say what it read.
pub fn seen_text(path: &Path) -> Option<String> {
    crate::ops::seen(path).map(|(modified, size)| format!("{modified}:{size}"))
}

/// What `seen_text` said, read back.
pub fn parse_seen(text: &str) -> Option<crate::ops::Seen> {
    let (modified, size) = text.split_once(':')?;
    Some((modified.parse().ok()?, size.parse().ok()?))
}

/// Edited text as the bytes of the file it came from: in its encoding, with its byte order
/// mark, and with Windows line ends if it had them.
pub fn encoded(path: &Path, text: &str) -> Result<Vec<u8>, String> {
    let mut head = Vec::new();
    let file = File::open(path).map_err(|error| error.to_string())?;
    file.take(PIECE_BYTES as u64).read_to_end(&mut head).map_err(|error| error.to_string())?;
    let (encoding, mark) = Encoding::of(&head);
    let windows_ends = encoding.decode(&head[mark..], true).is_some_and(|(text, _)| text.contains("\r\n"));
    let text = text.replace("\r\n", "\n");
    let text = if windows_ends { text.replace('\n', "\r\n") } else { text };
    encoding
        .encode(&text, mark)
        .ok_or_else(|| format!("Some of its letters have no place in {}, so nothing was saved.", encoding.label(mark)))
}

/// Whether text has only letters and the control characters text files use.
fn plain(text: &str) -> bool {
    text.chars().all(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t' | '\x0c'))
}

/// A PDF's first lines read as ANSI text, high bytes and all, before its binary parts start.
fn is_pdf(start: &[u8]) -> bool {
    start.starts_with(b"%PDF-")
}

/// A file's bytes as text, in the encoding their start says, or `None` if it is not text at all.
/// A cut in the middle of a character is fine when more follows.
pub fn as_text(bytes: &[u8], more: bool) -> Option<String> {
    if is_pdf(bytes) {
        return None;
    }
    let (encoding, mark) = Encoding::of(bytes);
    let (text, _) = encoding.decode(&bytes[mark..], more)?;
    plain(&text).then_some(text)
}

/// A file's bytes as text for a search to look through, even with odd bytes in it.
pub fn searchable(bytes: &[u8]) -> String {
    let (encoding, mark) = Encoding::of(bytes);
    encoding.decode(&bytes[mark..], false).map_or_else(|| String::from_utf8_lossy(bytes).into_owned(), |(text, _)| text)
}

/// A whole text file, for a compare. `None` when it is not text. A file only online is never
/// fetched for it, and a huge one is refused.
pub fn whole_text(path: &Path) -> Result<Option<String>, String> {
    if thumbs::is_online_only(path) {
        return Err("It is only online. Download it first to compare it.".into());
    }
    let size = path.metadata().map_err(|error| error.to_string())?.len();
    if size > COMPARE_BYTES {
        return Err(format!("It is over {} MB, too big to compare here.", COMPARE_BYTES / 1024 / 1024));
    }
    if let Some(text) = crate::office::plain_text(path) {
        return Ok(Some(text));
    }
    let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
    Ok(as_text(&bytes, false))
}

fn is_markdown(path: &Path) -> bool {
    let extension = path.extension().map(|extension| extension.to_string_lossy().to_lowercase());
    matches!(extension.as_deref(), Some("md" | "markdown" | "mdown" | "mkd"))
}

/// A LaTeX document, which shows as a page to read, its math drawn.
fn is_latex(path: &Path) -> bool {
    let extension = path.extension().map(|extension| extension.to_string_lossy().to_lowercase());
    matches!(extension.as_deref(), Some("tex" | "latex" | "ltx"))
}

/// A Mermaid diagram on its own, which shows as a Markdown page holding just that diagram.
fn is_diagram(path: &Path) -> bool {
    let extension = path.extension().map(|extension| extension.to_string_lossy().to_lowercase());
    matches!(extension.as_deref(), Some("mmd" | "mermaid"))
}

/// The page a diagram file shows as: one Mermaid block, which the window draws.
fn diagram(source: &str) -> String {
    format!("<pre><code class=\"language-mermaid\">{}</code></pre>\n", escape(source))
}

/// Names a new, empty file is written under: plain text, notes, settings, code and web pages.
fn is_written(path: &Path) -> bool {
    let extension = path.extension().map(|extension| extension.to_string_lossy().to_lowercase());
    matches!(
        extension.as_deref(),
        Some(
            "txt" | "text" | "nfo" | "log" | "md" | "markdown" | "mdown" | "mkd" | "ini" | "cfg" | "conf" | "env" | "json" | "jsonc"
                | "yaml" | "yml" | "toml" | "xml" | "csv" | "tsv" | "html" | "htm" | "css" | "js" | "mjs" | "ts" | "tsx" | "jsx"
                | "py" | "rs" | "c" | "h" | "cpp" | "cs" | "java" | "go" | "rb" | "php" | "lua" | "sql" | "bat" | "cmd" | "ps1"
                | "sh" | "reg" | "srt" | "vtt" | "mmd" | "mermaid" | "tex"
        )
    )
}

/// What a file shows, starting at `offset` for the later pieces of a text.
pub fn read(path: &Path, offset: u64) -> Preview {
    if path.is_dir() {
        return Preview::Picture;
    }
    if thumbs::is_online_only(path) {
        return Preview::Cloud;
    }
    if offset == 0 {
        if let Some(preview) = inside_of(path) {
            return preview;
        }
    }
    if offset == 0 && crate::tables::is_database(path) {
        return match crate::tables::tables(path) {
            Ok(tables) => Preview::Database { tables, failure: None },
            Err(failure) => Preview::Database { tables: Vec::new(), failure: Some(failure) },
        };
    }
    let size = path.metadata().map_or(0, |data| data.len());
    // A text file with nothing in it yet still shows as text, so it can be written in.
    if offset == 0 && size == 0 && is_written(path) {
        let seen = seen_text(path);
        return if is_markdown(path) || is_diagram(path) || is_latex(path) {
            Preview::Markdown { html: String::new(), source: String::new(), seen }
        } else {
            Preview::Text { text: String::new(), next: None, end: 0, encoding: "UTF-8".into(), seen }
        };
    }
    if offset == 0 && (is_markdown(path) || is_diagram(path) || is_latex(path)) && size <= MARKDOWN_BYTES {
        // Before the read, so a change during it shows as a change.
        let seen = seen_text(path);
        let read = std::fs::read(path).ok();
        if let Some(source) = read.as_deref().and_then(|bytes| as_text(bytes, false)) {
            let html = if is_diagram(path) {
                diagram(&source)
            } else if is_latex(path) {
                crate::latex::html(&source, path.parent())
            } else {
                markdown(&source)
            };
            return Preview::Markdown { html, source, seen };
        }
    }
    piece(path, offset).unwrap_or_else(|| {
        if offset == 0 && crate::previewers::find(path).is_some() {
            Preview::Windows { marked: crate::office::from_internet(path) }
        } else {
            Preview::Picture
        }
    })
}

/// A comic or a book that can't be read still shows what it holds, as any ZIP does.
fn inside_of(path: &Path) -> Option<Preview> {
    let extension = path.extension()?.to_string_lossy().to_lowercase();
    let listed = || inside::entries(path).ok().map(Preview::Archive);
    match extension.as_str() {
        "zip" => listed(),
        "cbz" | "cbr" | "cb7" => match inside::pages(path) {
            Ok(pages) if !pages.is_empty() => Some(Preview::Comic { pages }),
            _ => listed(),
        },
        "epub" => match inside::book(path) {
            Ok(book) if !book.chapters.is_empty() => Some(Preview::Book { title: book.title, chapters: book.chapters, contents: book.contents }),
            _ => listed(),
        },
        "glb" | "gltf" | "obj" | "stl" | "usdz" | "usd" | "usda" | "usdc" | "fbx" | "ply" | "3mf" => Some(Preview::Model),
        "mid" | "midi" => Some(Preview::Song),
        "parquet" | "parq" => Some(Preview::Parquet),
        "pdf" => Some(Preview::Pdf),
        // A mail that can't be read shows as its text, as an .eml is.
        "eml" | "msg" => crate::mail::read(path).ok().map(Preview::Mail),
        // A font that can't be read still shows Windows' own picture of it.
        "ttf" | "otf" | "woff" | "woff2" | "ttc" | "otc" => crate::fonts::faces(path).ok().map(|faces| Preview::Font { faces }),
        "mp3" | "m4a" | "aac" | "wav" | "flac" | "ogg" | "oga" | "opus" | "weba" | "aif" | "aiff" | "aifc" => Some(Preview::Audio),
        "mp4" | "m4v" | "webm" | "mov" | "mkv" | "ogv" => Some(Preview::Video),
        _ if crate::office::family_of(path).is_some() => crate::office::facts(path, crate::previewers::find(path).is_some()).map(Preview::Office),
        // Windows' own previewer draws RTF as it is laid out, which its text alone is not.
        "rtf" if crate::previewers::find(path).is_some() => Some(Preview::Windows { marked: crate::office::from_internet(path) }),
        _ if crate::packs::kind_of(path.file_name()?).is_some() => listed(),
        _ => None,
    }
}

/// A 3D model's file or, with `part`, a file it points to. Like Markdown pictures, parts come
/// only from this PC, by a path relative to the model's folder, never from the web, and never
/// from outside that folder, even through `..` or a link.
pub fn model_file(path: &Path, part: Option<&str>) -> Result<Vec<u8>, String> {
    let path = match part {
        None => path.to_path_buf(),
        Some(part) if !part.is_empty() && !part.contains(':') && !part.starts_with(['/', '\\']) => {
            let folder = path.parent().ok_or("The model has no folder")?;
            let folder = folder.canonicalize().map_err(|error| error.to_string())?;
            let found = folder.join(part).canonicalize().map_err(|error| error.to_string())?;
            if !found.starts_with(&folder) {
                return Err("Only files beside the model can load".into());
            }
            found
        }
        Some(_) => return Err("Only files beside the model can load".into()),
    };
    let size = path.metadata().map_err(|error| error.to_string())?.len();
    if size > MODEL_BYTES {
        return Err(format!("Files over {} MB don't show", MODEL_BYTES / 1024 / 1024));
    }
    std::fs::read(&path).map_err(|error| error.to_string())
}

/// Words that go with a file and sit beside it under its name: a song's lyrics, a film's subtitles.
const BESIDE: [&str; 3] = ["lrc", "srt", "vtt"];
const BESIDE_BYTES: u64 = 2 * 1024 * 1024;

/// The text of the file beside `path` with the same name and `extension`, if there is one.
pub fn beside_text(path: &Path, extension: &str) -> Option<String> {
    if !BESIDE.contains(&extension) {
        return None;
    }
    let beside = path.with_extension(extension);
    if thumbs::is_online_only(&beside) || beside.metadata().ok()?.len() > BESIDE_BYTES {
        return None;
    }
    let bytes = std::fs::read(beside).ok()?;
    Some(searchable(&bytes))
}

const FRAME_BYTES: usize = 64 * 1024 * 1024;
const PDF_BYTES: usize = 1024 * 1024 * 1024;

/// A filled-in PDF waiting for the job that writes it over its file. Only the latest is kept.
static STAGED_PDF: Mutex<Option<(u64, Vec<u8>)>> = Mutex::new(None);
static STAGED_TICKETS: AtomicU64 = AtomicU64::new(0);

fn check_pdf(pdf: &[u8]) -> Result<(), String> {
    match pdf.starts_with(b"%PDF-") && pdf.len() <= PDF_BYTES {
        true => Ok(()),
        false => Err("Only a PDF can be saved here".into()),
    }
}

/// Keeps a filled-in PDF for the job that saves it over its file, and gives its ticket.
pub fn stage_pdf(pdf: Vec<u8>) -> Result<u64, String> {
    check_pdf(&pdf)?;
    let ticket = STAGED_TICKETS.fetch_add(1, Ordering::Relaxed) + 1;
    *STAGED_PDF.lock().unwrap_or_else(PoisonError::into_inner) = Some((ticket, pdf));
    Ok(ticket)
}

/// The PDF staged under `ticket`, taken out.
pub fn take_staged_pdf(ticket: u64) -> Result<Vec<u8>, String> {
    let mut staged = STAGED_PDF.lock().unwrap_or_else(PoisonError::into_inner);
    match staged.take() {
        Some((held, pdf)) if held == ticket => Ok(pdf),
        other => {
            *staged = other;
            Err("The filled-in PDF is gone. Save it again.".into())
        }
    }
}

/// Writes a filled-in PDF beside the one it came from, as "name (filled).pdf", and says the name.
pub fn save_pdf_copy(original: &Path, pdf: &[u8]) -> Result<String, String> {
    check_pdf(pdf)?;
    let folder = original.parent().ok_or("The PDF has no folder")?;
    let stem = original.file_stem().unwrap_or_default().to_string_lossy();
    let path = crate::ops::free_name(folder, &format!("{stem} (filled)"), ".pdf");
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&path).map_err(|error| error.to_string())?;
    // Half a copy is no copy.
    std::io::Write::write_all(&mut file, pdf).map_err(|error| {
        drop(file);
        let _ = std::fs::remove_file(&path);
        error.to_string()
    })?;
    Ok(path.file_name().unwrap_or_default().to_string_lossy().into_owned())
}

/// Saves a frame of a film as a PNG beside it, named after the film and the moment, and gives
/// the new file's name. A file already there is never written over.
pub fn save_frame(film: &Path, seconds: u64, png: &[u8]) -> Result<String, String> {
    if !png.starts_with(b"\x89PNG\r\n\x1a\n") || png.len() > FRAME_BYTES {
        return Err("Only a PNG picture can be saved".into());
    }
    let folder = film.parent().ok_or("The film has no folder")?;
    let stem = film.file_stem().unwrap_or_default().to_string_lossy();
    let moment = format!("{}.{:02}", seconds / 60, seconds % 60);
    for copy in 1..1000 {
        let name = if copy == 1 { format!("{stem} at {moment}.png") } else { format!("{stem} at {moment} ({copy}).png") };
        match std::fs::OpenOptions::new().write(true).create_new(true).open(folder.join(&name)) {
            Ok(mut file) => {
                std::io::Write::write_all(&mut file, png).map_err(|error| error.to_string())?;
                return Ok(name);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    Err("Too many frames of this moment are saved already".into())
}

fn piece(path: &Path, offset: u64) -> Option<Preview> {
    let seen = if offset == 0 { seen_text(path) } else { None };
    let mut file = File::open(path).ok()?;
    let (encoding, mark) = if offset == 0 {
        (Encoding::Utf8, 0)
    } else {
        // The same bytes the first piece judged by, so every piece decodes as it did.
        let mut head = Vec::new();
        (&file).take(PIECE_BYTES as u64).read_to_end(&mut head).ok()?;
        Encoding::of(&head)
    };
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut bytes = Vec::with_capacity(PIECE_BYTES);
    file.take(PIECE_BYTES as u64 + 1).read_to_end(&mut bytes).ok()?;
    let more = bytes.len() > PIECE_BYTES;
    bytes.truncate(PIECE_BYTES);
    // The first piece says the encoding from all of itself, so its label holds for what shows.
    if offset == 0 && is_pdf(&bytes) {
        return None;
    }
    let (encoding, mark) = if offset == 0 { Encoding::of(&bytes) } else { (encoding, mark) };
    let skipped = if offset == 0 { mark } else { 0 };
    let body = &bytes[skipped..];
    // A piece ends after a whole line, so no line is split between two of them.
    let body = if more { encoding.line_end(body).map_or(body, |end| &body[..end]) } else { body };
    let (text, used) = encoding.decode(body, more)?;
    if !plain(&text) || (offset == 0 && text.is_empty()) {
        return None;
    }
    // Where this piece stops, which is where a file that is still growing is read on from.
    let end = offset + (skipped + used) as u64;
    let seen = seen.filter(|_| !more);
    Some(Preview::Text { text, next: more.then_some(end), end, encoding: encoding.label(mark), seen })
}

/// HTML for Markdown, with no HTML of its own: tags in the text show as text, links that are not
/// web or mail links do nothing, and only pictures on this PC show. Their `<canvas>` carries the
/// full path for the window to draw.
pub fn markdown(text: &str) -> String {
    let (front, text) = front_matter(text);
    let parser = Parser::new_ext(text, Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS);
    let mut events = Vec::new();
    let mut picture: Option<(CowStr, String)> = None;
    for event in parser {
        if let Some((_, alt)) = &mut picture {
            match event {
                Event::End(TagEnd::Image) => {
                    let (dest, alt) = picture.take().unwrap();
                    events.push(Event::Html(picture_html(&dest, &alt).into()));
                }
                Event::Text(text) | Event::Code(text) => alt.push_str(&text),
                _ => {}
            }
            continue;
        }
        match event {
            Event::Start(Tag::Image { dest_url, .. }) => picture = Some((dest_url, String::new())),
            Event::Start(Tag::Link { link_type, dest_url, title, id }) => {
                let safe = is_web_link(&dest_url);
                let dest_url = if safe { dest_url } else { CowStr::Borrowed("") };
                events.push(Event::Start(Tag::Link { link_type, dest_url, title, id }));
            }
            Event::Html(raw) | Event::InlineHtml(raw) => events.push(Event::Text(raw)),
            other => events.push(other),
        }
    }
    let mut out = String::new();
    if !front.is_empty() {
        out.push_str("<dl class=\"md-front\">");
        for (name, value) in &front {
            out.push_str(&format!("<dt>{}</dt><dd>{}</dd>", escape(name), escape(value)));
        }
        out.push_str("</dl>\n");
    }
    html::push_html(&mut out, events.into_iter());
    out
}

/// The block between two `---` lines that many Markdown files start with, as names and values,
/// and the text after it. The items of a list join their name's value. A block that never
/// closes is not one.
fn front_matter(text: &str) -> (Vec<(String, String)>, &str) {
    let Some(rest) = text.strip_prefix("---\n").or_else(|| text.strip_prefix("---\r\n")) else {
        return (Vec::new(), text);
    };
    let mut found: Vec<(String, String)> = Vec::new();
    let mut at = 0;
    for line in rest.split_inclusive('\n') {
        at += line.len();
        let line = line.trim_end();
        if line == "---" || line == "..." {
            return (found, &rest[at..]);
        }
        let unquote = |value: &str| value.trim().trim_matches(['"', '\'']).to_string();
        if let Some(item) = line.trim_start().strip_prefix("- ") {
            if let Some((_, value)) = found.last_mut() {
                if !value.is_empty() {
                    value.push_str(", ");
                }
                value.push_str(&unquote(item));
            }
        } else if let Some((name, value)) = line.split_once(':') {
            if !name.is_empty() && !name.starts_with([' ', '\t', '#']) {
                found.push((name.trim().to_string(), unquote(value)));
            }
        }
    }
    (Vec::new(), text)
}

pub(crate) fn is_web_link(dest: &str) -> bool {
    let lower = dest.to_ascii_lowercase();
    ["https://", "http://", "mailto:"].iter().any(|scheme| lower.starts_with(scheme))
}

pub(crate) fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// A picture beside the file stays on this PC, so it shows. One from the web would tell a server
/// the file was opened, so it never loads.
pub(crate) fn picture_html(dest: &str, alt: &str) -> String {
    let local = !dest.contains(':') && !dest.starts_with("//") && !dest.is_empty();
    if local {
        format!(r#"<canvas class="md-picture" data-picture="{}" aria-label="{}"></canvas>"#, escape(dest), escape(alt))
    } else {
        let label = if alt.is_empty() { "Picture from the web" } else { alt };
        format!(r#"<span class="md-blocked">{}</span>"#, escape(label))
    }
}

/// A song's own name, artist and album, from its tags, where it has them.
#[derive(Debug, Default, Serialize)]
pub struct Tags {
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
}

/// A file's property store, or nothing where Windows can't read one.
fn store_of(path: &Path) -> Option<IPropertyStore> {
    // Windows can't read a cloud place, and each try costs a failed network call.
    if crate::remote::is_remote(path) {
        return None;
    }
    let flags = if thumbs::is_online_only(path) { GPS_FASTPROPERTIESONLY } else { GPS_DEFAULT };
    unsafe { SHGetPropertyStoreFromParsingName::<_, _, IPropertyStore>(&HSTRING::from(path.as_os_str()), None, flags) }.ok()
}

fn key_of(name: &str) -> Option<PROPERTYKEY> {
    let mut key = PROPERTYKEY::default();
    unsafe { PSGetPropertyKeyFromName(&HSTRING::from(name), &raw mut key) }.ok()?;
    Some(key)
}

/// A property as Windows would show it, such as `System.Music.Artist`.
fn shown(store: &IPropertyStore, name: &str) -> Option<String> {
    let key = key_of(name)?;
    let mut raw = std::ptr::null_mut();
    unsafe { PSGetPropertyDescription(&raw const key, &IPropertyDescription::IID, &raw mut raw) }.ok()?;
    let description = unsafe { IPropertyDescription::from_raw(raw) };
    let value = owned(unsafe { PSFormatPropertyValue(store, &description, PDFF_DEFAULT) }.ok()?);
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_string())
}

/// A date property in milliseconds since 1970, read as the raw time, since the shown text
/// follows the user's locale and carries direction marks.
fn date(store: &IPropertyStore, name: &str) -> Option<u64> {
    let key = key_of(name)?;
    let mut value = unsafe { store.GetValue(&raw const key) }.ok()?;
    let time = unsafe { PropVariantToFileTime(&raw const value, PSTF_UTC) };
    let _ = unsafe { PropVariantClear(&raw mut value) };
    let time = time.ok()?;
    unix_ms((u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime))
}

/// A whole number property, such as a drive's `System.Volume.BitLockerProtection`.
pub fn whole_number(path: &Path, name: &str) -> Option<i32> {
    let _com = Com::enter();
    number_in(&store_of(path)?, name)
}

fn number_in(store: &IPropertyStore, name: &str) -> Option<i32> {
    let key = key_of(name)?;
    let mut value = unsafe { store.GetValue(&raw const key) }.ok()?;
    let number = unsafe { PropVariantToInt32(&raw const value) };
    let _ = unsafe { PropVariantClear(&raw mut value) };
    number.ok()
}

/// A video's width over its height as it plays, turned as its rotation says, from what Windows
/// reads of it. A phone's tall video is stored wide, with a turn of 90 or 270 degrees.
pub fn video_aspect(path: &Path) -> Option<f32> {
    let _com = Com::enter();
    let store = store_of(path)?;
    let width = number_in(&store, "System.Video.FrameWidth")?;
    let height = number_in(&store, "System.Video.FrameHeight")?;
    if width <= 0 || height <= 0 {
        return None;
    }
    let turned = matches!(number_in(&store, "System.Video.Orientation"), Some(90 | 270));
    Some(if turned { height as f32 / width as f32 } else { width as f32 / height as f32 })
}

/// FILETIME ticks since 1601 as milliseconds since 1970. Nothing for a time before 1970 or none.
fn unix_ms(ticks: u64) -> Option<u64> {
    const TICKS_PER_MS: u64 = 10_000;
    const FROM_1601_MS: u64 = 11_644_473_600_000;
    (ticks / TICKS_PER_MS).checked_sub(FROM_1601_MS).filter(|&ms| ms > 0)
}

pub fn tags(path: &Path) -> Tags {
    let _com = Com::enter();
    let Some(store) = store_of(path) else {
        return Tags::default();
    };
    Tags {
        title: shown(&store, "System.Title"),
        artist: shown(&store, "System.Music.Artist"),
        album: shown(&store, "System.Music.AlbumTitle"),
    }
}

/// What `names` read for each of `paths`, as Windows shows them, for the list's extra columns. A
/// name that starts with `date:` is a date, read as milliseconds since 1970 so the UI writes it
/// its own way.
/// The column of a cloud folder's rows that shows what the service says of each.
pub const CLOUD_NOTE: &str = "cloud:note";

pub fn props_of(paths: &[PathBuf], names: &[String]) -> Vec<Vec<Option<String>>> {
    let _com = Com::enter();
    let read = |store: &IPropertyStore, name: &String| match name.strip_prefix("date:") {
        Some(name) => date(store, name).map(|ms| ms.to_string()),
        None => shown(store, name),
    };
    let each = |path: &PathBuf| match store_of(path) {
        // A cloud row's own column comes from its service, as Windows can't read the cloud.
        None if crate::remote::is_remote(path) => names.iter().map(|name| (name == CLOUD_NOTE).then(|| crate::remote::note(path)).flatten()).collect(),
        Some(store) => names.iter().map(|name| read(&store, name)).collect(),
        None => vec![None; names.len()],
    };
    // A picture's colour is Perli's own reading, done for all of them at once on a few threads.
    let colour = names.iter().position(|name| name == crate::looks::COLOUR);
    let colours = colour.map(|_| crate::looks::looks_of(paths)).unwrap_or_default();
    paths
        .iter()
        .enumerate()
        .map(|(at, path)| {
            let mut values = each(path);
            if let Some(slot) = colour {
                values[slot] = colours[at].map(|look| crate::looks::colour_text(&look));
            }
            values
        })
        .collect()
}

/// What a batch rename's name tokens read from one item. Dates are milliseconds since 1970,
/// which the UI shows in the user's own time.
#[derive(Debug, Default, Serialize)]
pub struct NameFacts {
    modified: Option<u64>,
    /// When a picture was taken, if it says.
    taken: Option<u64>,
    artist: Option<String>,
    title: Option<String>,
    /// The name of the folder it is in.
    folder: String,
}

/// `deep` reads the file's own properties too, which is slower and only needed for some tokens.
pub fn name_facts(path: &Path, deep: bool) -> NameFacts {
    let modified = std::fs::metadata(path).and_then(|meta| meta.modified()).ok();
    let modified = modified.and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok());
    let folder = path.parent().and_then(Path::file_name).map(|name| name.to_string_lossy().into_owned());
    let mut facts = NameFacts {
        modified: modified.map(|since| since.as_millis() as u64),
        folder: folder.unwrap_or_default(),
        ..NameFacts::default()
    };
    if deep {
        let _com = Com::enter();
        if let Some(store) = store_of(path) {
            facts.taken = date(&store, "System.Photo.DateTaken");
            facts.artist = shown(&store, "System.Music.Artist");
            facts.title = shown(&store, "System.Title");
        }
    }
    facts
}

/// Takes a string Windows allocated.
fn owned(text: PWSTR) -> String {
    let value = unsafe { text.to_string() }.unwrap_or_default();
    unsafe { CoTaskMemFree(Some(text.0 as _)) };
    value
}

/// The heading a property goes under, from Windows' own name for it, such as `System.Image.Dimensions`.
fn group_of(canonical: &str) -> &'static str {
    let name = canonical.strip_prefix("System.").unwrap_or(canonical);
    let area = name.split('.').next().unwrap_or_default();
    match area {
        "Image" | "Photo" | "GPS" => "Picture",
        "Audio" | "Music" | "Media" | "Video" | "DRM" => "Media",
        "Document" | "Author" | "Title" | "Subject" | "Comment" | "Keywords" | "Category" | "Company" => "Document",
        _ if area.starts_with("Date") => "Dates",
        _ if canonical.starts_with("System.") && !name.contains('.') => "File",
        _ => "More",
    }
}

/// The order the headings show in.
const GROUPS: [&str; 6] = ["File", "Dates", "Picture", "Media", "Document", "More"];

/// Every property Windows can show for the item, as heading, display name and value. Headings
/// come in `GROUPS` order, and each keeps Windows' own order inside.
pub fn properties(path: &Path) -> windows::core::Result<Vec<(&'static str, String, String)>> {
    let _com = Com::enter();
    // Reading a file in the cloud for its properties would download it.
    let flags = if thumbs::is_online_only(path) { GPS_FASTPROPERTIESONLY } else { GPS_DEFAULT };
    let store: IPropertyStore = unsafe { SHGetPropertyStoreFromParsingName(&HSTRING::from(path.as_os_str()), None, flags) }?;
    let mut found = Vec::new();
    for at in 0..unsafe { store.GetCount() }? {
        let mut key = PROPERTYKEY::default();
        if unsafe { store.GetAt(at, &raw mut key) }.is_err() {
            continue;
        }
        let mut raw = std::ptr::null_mut();
        if unsafe { PSGetPropertyDescription(&raw const key, &IPropertyDescription::IID, &raw mut raw) }.is_err() {
            continue;
        }
        let description = unsafe { IPropertyDescription::from_raw(raw) };
        let viewable = unsafe { description.GetTypeFlags(PDTF_ISVIEWABLE) }.is_ok_and(|flags| flags == PDTF_ISVIEWABLE);
        let Ok(label) = (unsafe { description.GetDisplayName() }).map(owned) else { continue };
        let group = group_of(&unsafe { description.GetCanonicalName() }.map(owned).unwrap_or_default());
        let Ok(value) = (unsafe { PSFormatPropertyValue(&store, &description, PDFF_DEFAULT) }).map(owned) else {
            continue;
        };
        // Windows marks some text with direction marks, which only get in the way here.
        let value: String = value.chars().filter(|c| !matches!(c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}')).collect();
        if viewable && !label.is_empty() && !value.trim().is_empty() && !found.iter().any(|(_, known, _)| known == &label) {
            found.push((group, label, value));
        }
    }
    // Stable, so each heading keeps Windows' order.
    found.sort_by_key(|(group, ..)| GROUPS.iter().position(|known| known == group));
    Ok(found)
}

static HASH_TICKETS: AtomicU64 = AtomicU64::new(0);
/// The latest ticket of each lane.
static LATEST_HASH: Mutex<Option<HashMap<u32, u64>>> = Mutex::new(None);

/// Properties' lane. A details panel uses its view's id.
pub const PROPERTIES_LANE: u32 = u32::MAX;

fn latest_in(lane: u32) -> u64 {
    LATEST_HASH.lock().unwrap().get_or_insert_default().get(&lane).copied().unwrap_or(0)
}

/// A file's size, time and change time, from `sys::stamp`.
type Stamp = (u64, u64, u64);
type Entries<V> = HashMap<String, (Stamp, V)>;

/// What was worked out from files' bytes, by a key such as the file's lowercase path, each with
/// the stamp the file had then. A file changed since has another change time, even one rewritten
/// with its old time put back, so what was known of it is never given, and a look again reads
/// only files that changed.
pub struct Known<V> {
    known: Mutex<Option<Entries<V>>>,
    /// Past this many, what is known starts over.
    most: usize,
}

impl<V: Clone> Known<V> {
    pub const fn new(most: usize) -> Self {
        Self { known: Mutex::new(None), most }
    }

    /// What is known for `key`, if it was worked out for the same stamp.
    pub fn get(&self, key: &str, stamp: Stamp) -> Option<V> {
        let known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        known.as_ref()?.get(key).filter(|(was, _)| *was == stamp).map(|(_, value)| value.clone())
    }

    pub fn put(&self, key: String, stamp: Stamp, value: V) {
        let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        let known = known.get_or_insert_default();
        if known.len() >= self.most {
            known.clear();
        }
        known.insert(key, (stamp, value));
    }
}

/// Checksums worked out already, by path and kind.
static KNOWN_HASHES: Known<String> = Known::new(50_000);

/// The file's checksum by `algorithm` (md5, sha1, sha256 or sha512) in lowercase hex, through
/// Windows' own crypto. `None` once a newer checksum was asked for in the same `lane`: each place
/// that shows one has its own, so one never cancels another's. One worked out before, for a file
/// unchanged since, is given at once.
pub fn hash(path: &Path, algorithm: &str, lane: u32) -> std::io::Result<Option<String>> {
    let stamp = crate::ops::sys::stamp(path)?;
    let key = format!("{}\n{algorithm}", path.to_string_lossy().to_lowercase());
    if let Some(digest) = KNOWN_HASHES.get(&key, stamp) {
        return Ok(Some(digest));
    }
    let digest = hash_anew(path, algorithm, lane)?;
    if let Some(digest) = &digest {
        KNOWN_HASHES.put(key, stamp, digest.clone());
    }
    Ok(digest)
}

fn hash_anew(path: &Path, algorithm: &str, lane: u32) -> std::io::Result<Option<String>> {
    let (handle, length) = match algorithm {
        "md5" => (BCRYPT_MD5_ALG_HANDLE, 16),
        "sha1" => (BCRYPT_SHA1_ALG_HANDLE, 20),
        "sha256" => (BCRYPT_SHA256_ALG_HANDLE, 32),
        "sha512" => (BCRYPT_SHA512_ALG_HANDLE, 64),
        _ => return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "Unknown checksum kind")),
    };
    let ticket = HASH_TICKETS.fetch_add(1, Ordering::SeqCst) + 1;
    LATEST_HASH.lock().unwrap().get_or_insert_default().insert(lane, ticket);
    let mut file = File::open(path)?;
    let mut hash = BCRYPT_HASH_HANDLE::default();
    unsafe { BCryptCreateHash(handle, &raw mut hash, None, None, 0) }.ok()?;
    let digest = (|| {
        let mut buffer = vec![0; HASH_BYTES];
        loop {
            if latest_in(lane) != ticket {
                return Ok(None);
            }
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            unsafe { BCryptHashData(hash, &buffer[..count], 0) }.ok()?;
        }
        let mut digest = vec![0u8; length];
        unsafe { BCryptFinishHash(hash, &mut digest, 0) }.ok()?;
        Ok(Some(digest.iter().map(|byte| format!("{byte:02x}")).collect()))
    })();
    let _ = unsafe { BCryptDestroyHash(hash) };
    digest
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_filled_pdf_lands_beside_its_own_and_a_staged_one_waits_for_its_ticket() {
        let folder = std::env::temp_dir().join(format!("perli-pdf-save-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let original = folder.join("form.pdf");
        std::fs::write(&original, b"%PDF-1.7 original").unwrap();

        assert_eq!(super::save_pdf_copy(&original, b"%PDF-1.7 filled").unwrap(), "form (filled).pdf");
        assert_eq!(std::fs::read(folder.join("form (filled).pdf")).unwrap(), b"%PDF-1.7 filled");
        assert_ne!(super::save_pdf_copy(&original, b"%PDF-1.7 again").unwrap(), "form (filled).pdf", "a second copy takes a name of its own");
        assert!(super::save_pdf_copy(&original, b"not a pdf").is_err());
        assert_eq!(std::fs::read(&original).unwrap(), b"%PDF-1.7 original", "the original stays as it was");

        let ticket = super::stage_pdf(b"%PDF-1.7 over".to_vec()).unwrap();
        assert!(super::take_staged_pdf(ticket + 1).is_err(), "another ticket takes nothing");
        assert_eq!(super::take_staged_pdf(ticket).unwrap(), b"%PDF-1.7 over");
        assert!(super::take_staged_pdf(ticket).is_err(), "taken once");
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_shift_jis_piece_never_ends_halfway_through_a_letter() {
        // "日本" in Shift-JIS is 93 FA 96 7B, each letter two bytes.
        let text = [0x93, 0xFA, 0x96, 0x7B];
        assert_eq!(super::whole_letters(&text, 932), 4);
        assert_eq!(super::whole_letters(&text[..3], 932), 2, "the cut letter waits");
        assert_eq!(super::whole_letters(b"ab\x93", 932), 2);
        // A one-byte page has no letters to cut.
        assert_eq!(super::whole_letters(&text[..3], 1252), 3);
    }

    #[test]
    fn file_times_turn_into_unix_milliseconds() {
        assert_eq!(super::unix_ms(116_444_736_000_000_000 + 10_000), Some(1));
        assert_eq!(super::unix_ms(116_444_736_000_000_000), None);
        assert_eq!(super::unix_ms(0), None);
    }

    use std::fs;
    use std::path::PathBuf;

    use super::*;

    fn folder(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("perli-preview-{name}-{}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn a_compare_reads_whole_texts_in_their_encoding_and_refuses_the_rest() {
        let folder = folder("compare");
        let utf16 = folder.join("wide.txt");
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend("héllo\r\nworld".encode_utf16().flat_map(u16::to_le_bytes));
        fs::write(&utf16, bytes).unwrap();
        assert_eq!(whole_text(&utf16).unwrap().as_deref(), Some("héllo\r\nworld"));

        let binary = folder.join("tool.bin");
        fs::write(&binary, [0u8, 1, 2, 0, 0, 255, 254, 0]).unwrap();
        assert_eq!(whole_text(&binary).unwrap(), None);

        let huge = folder.join("huge.txt");
        fs::write(&huge, vec![b'a'; COMPARE_BYTES as usize + 1]).unwrap();
        assert!(whole_text(&huge).unwrap_err().contains("too big"));
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn an_edit_saves_in_the_files_own_encoding_and_line_ends() {
        let folder = folder("encoded");
        let wide = folder.join("wide.txt");
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend("a\r\nb".encode_utf16().flat_map(u16::to_le_bytes));
        fs::write(&wide, &bytes).unwrap();
        let mut expected = vec![0xFF, 0xFE];
        expected.extend("a\r\nb\r\nc".encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(encoded(&wide, "a\nb\nc").unwrap(), expected);

        let unix = folder.join("unix.txt");
        fs::write(&unix, "\u{FEFF}one\ntwo").unwrap();
        assert_eq!(encoded(&unix, "one\r\nthree").unwrap(), "\u{FEFF}one\nthree".as_bytes());

        let ansi = folder.join("ansi.txt");
        fs::write(&ansi, b"caf\xE9\n").unwrap();
        assert!(encoded(&ansi, "café 日本").unwrap_err().contains("no place"));
        assert_eq!(parse_seen("133:12"), Some((133, 12)));
        assert_eq!(parse_seen("12"), None);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn big_text_comes_in_whole_lines_that_join_up() {
        let folder = folder("pieces");
        let file = folder.join("big.log");
        let line = "é line of text\n";
        let whole = format!("\u{FEFF}{}", line.repeat(PIECE_BYTES * 2 / line.len()));
        fs::write(&file, &whole).unwrap();

        let mut joined = String::new();
        let mut offset = 0;
        let mut pieces = 0;
        loop {
            let Preview::Text { text, next, .. } = read(&file, offset) else { panic!("not text") };
            assert!(text.ends_with('\n'));
            joined.push_str(&text);
            pieces += 1;
            match next {
                Some(at) => offset = at,
                None => break,
            }
        }
        assert_eq!(joined, whole.trim_start_matches('\u{FEFF}'));
        assert!(pieces >= 2);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn utf16_text_comes_in_whole_lines_that_join_up() {
        let folder = folder("utf16");
        let line = "\u{1F600} wide line\r\n";
        let whole = line.repeat(PIECE_BYTES / line.len());
        for big in [false, true] {
            let file = folder.join(format!("wide-{big}.txt"));
            let mut bytes: Vec<u8> = if big { vec![0xFE, 0xFF] } else { vec![0xFF, 0xFE] };
            for unit in whole.encode_utf16() {
                bytes.extend(if big { unit.to_be_bytes() } else { unit.to_le_bytes() });
            }
            fs::write(&file, &bytes).unwrap();

            let (mut joined, mut offset, mut labels) = (String::new(), 0, Vec::new());
            loop {
                let Preview::Text { text, next, encoding, .. } = read(&file, offset) else { panic!("not text") };
                assert!(text.ends_with('\n'));
                joined.push_str(&text);
                labels.push(encoding);
                match next {
                    Some(at) => offset = at,
                    None => break,
                }
            }
            assert_eq!(joined, whole);
            assert!(labels.len() >= 2);
            assert!(labels.iter().all(|label| label == if big { "UTF-16 BE" } else { "UTF-16 LE" }), "{labels:?}");
        }
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn later_pieces_keep_the_encoding_the_first_one_found() {
        let folder = folder("ansi-late");
        let file = folder.join("old.log");
        // The one ANSI letter sits past the first 64 KiB. Later, `C3 A9` would also read as UTF-8.
        let mut bytes = b"plain ascii line\n".repeat(80 * 1024 / 17);
        bytes.extend(b"caf\xE9\n");
        while bytes.len() < PIECE_BYTES * 2 {
            bytes.extend(b"\xC3\xA9 two letters in ANSI\n");
        }
        fs::write(&file, &bytes).unwrap();

        let Preview::Text { encoding: first, next, .. } = read(&file, 0) else { panic!("not text") };
        let Preview::Text { encoding: later, text, .. } = read(&file, next.unwrap()) else { panic!("not text") };
        assert_eq!(later, first);
        assert!(!text.contains('\u{e9}'), "read as UTF-8: {}", &text[..40]);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn ansi_text_shows_in_the_pcs_code_page_and_binary_still_does_not() {
        let folder = folder("ansi");
        fs::write(folder.join("old.txt"), b"caf\xE9 au lait\r\n").unwrap();
        fs::write(folder.join("tool.exe"), b"MZ\x90\x00\x03\x00\x00\x00\xFF\xFF").unwrap();
        let Preview::Text { text, encoding, .. } = read(&folder.join("old.txt"), 0) else { panic!("not text") };
        assert!(text.starts_with("caf") && text.ends_with(" au lait\r\n"), "{text}");
        assert!(encoding.starts_with("Windows-") || encoding.starts_with("Code page"), "{encoding}");
        if ansi_page() == 1252 {
            assert_eq!((text.as_str(), encoding.as_str()), ("caf\u{e9} au lait\r\n", "Windows-1252"));
        }
        assert_eq!(read(&folder.join("tool.exe"), 0), Preview::Picture);
        assert_eq!(searchable(b"\xFF\xFEh\0i\0"), "hi");
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn markdown_renders_but_its_html_links_and_web_pictures_do_not() {
        let html = markdown(
            "# Hi\n\n<script>alert(1)</script>\n\n[web](https://a.b) [bad](javascript:alert(1)) [file](notes.md)\n\n\
             ![cat *pic*](pics/cat.png) ![](https://evil.example/t.png)\n\n| a | b |\n|---|---|\n| 1 | 2 |\n",
        );
        assert!(html.contains("<h1>Hi</h1>"), "{html}");
        assert!(html.contains("&lt;script&gt;"), "{html}");
        assert!(!html.contains("<script"), "{html}");
        assert!(html.contains(r#"<a href="https://a.b">web</a>"#), "{html}");
        assert!(!html.contains("javascript"), "{html}");
        assert!(!html.contains("notes.md"), "{html}");
        assert!(html.contains(r#"data-picture="pics/cat.png" aria-label="cat pic""#), "{html}");
        assert!(!html.contains("evil.example"), "{html}");
        assert!(html.contains("<table>"), "{html}");
    }

    #[test]
    fn markdown_files_render_and_others_fall_back() {
        let folder = folder("kinds");
        fs::write(folder.join("read.md"), "*hi*").unwrap();
        fs::write(folder.join("a.bin"), b"MZ\0\0").unwrap();
        fs::write(folder.join("empty.txt"), "").unwrap();
        fs::write(folder.join("empty.png"), "").unwrap();

        assert_eq!(read(&folder.join("read.md"), 0), Preview::Markdown { html: "<p><em>hi</em></p>\n".into(), source: "*hi*".into(), seen: seen_text(&folder.join("read.md")) });
        // A diagram file is one Mermaid block, its text kept as text.
        fs::write(folder.join("flow.mmd"), "graph TD\nA-->B<b>").unwrap();
        assert_eq!(
            read(&folder.join("flow.mmd"), 0),
            Preview::Markdown {
                html: "<pre><code class=\"language-mermaid\">graph TD\nA--&gt;B&lt;b&gt;</code></pre>\n".into(),
                source: "graph TD\nA-->B<b>".into(),
                seen: seen_text(&folder.join("flow.mmd")),
            }
        );
        // A LaTeX document is a page, its source kept to show and edit.
        fs::write(folder.join("note.tex"), "\\section{Tide} $x$").unwrap();
        let Preview::Markdown { html, source, .. } = read(&folder.join("note.tex"), 0) else { panic!("not a page") };
        assert!(html.starts_with("<h2>Tide</h2><p><math"), "{html}");
        assert_eq!(source, "\\section{Tide} $x$");
        // A text that is still being written is read on from where the last piece stopped.
        std::fs::write(folder.join("grow.log"), "one\n").unwrap();
        let Preview::Text { end, next, encoding, .. } = read(&folder.join("grow.log"), 0) else { panic!("not text") };
        assert_eq!((end, next, encoding.as_str()), (4, None, "UTF-8"));
        std::fs::write(folder.join("grow.log"), "one\ntwo\n").unwrap();
        assert_eq!(read(&folder.join("grow.log"), end), Preview::Text { text: "two\n".into(), next: None, end: 8, encoding: "UTF-8".into(), seen: None });
        assert_eq!(read(&folder.join("grow.log"), 8), Preview::Text { text: String::new(), next: None, end: 8, encoding: "UTF-8".into(), seen: None });
        assert_eq!(read(&folder.join("a.bin"), 0), Preview::Picture);
        let seen = seen_text(&folder.join("empty.txt"));
        assert_eq!(read(&folder.join("empty.txt"), 0), Preview::Text { text: String::new(), next: None, end: 0, encoding: "UTF-8".into(), seen });
        assert_eq!(read(&folder.join("empty.png"), 0), Preview::Picture, "only a text name is shown as text when empty");
        assert_eq!(read(&folder, 0), Preview::Picture);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn model_parts_load_only_from_beside_the_model() {
        let folder = folder("model");
        std::fs::create_dir_all(folder.join("textures")).unwrap();
        let model = folder.join("ship.gltf");
        std::fs::write(&model, "{}").unwrap();
        std::fs::write(folder.join("textures").join("hull.png"), "png").unwrap();

        assert_eq!(read(&model, 0), Preview::Model);
        assert_eq!(model_file(&model, None).unwrap(), b"{}");
        assert_eq!(model_file(&model, Some("textures/hull.png")).unwrap(), b"png");
        assert_eq!(model_file(&model, Some("textures/../textures/hull.png")).unwrap(), b"png");
        let inner = folder.join("inner");
        std::fs::create_dir_all(&inner).unwrap();
        let inner_model = inner.join("cube.gltf");
        std::fs::write(&inner_model, "{}").unwrap();
        for outside in ["../ship.gltf", r"..\ship.gltf", r"..\textures\hull.png", "../textures/hull.png"] {
            assert!(model_file(&inner_model, Some(outside)).is_err(), "{outside}");
        }
        for outside in ["https://example.com/hull.png", "C:/Windows/win.ini", "//server/share/x", r"\\server\x", "/x", ""] {
            assert!(model_file(&model, Some(outside)).is_err(), "{outside}");
        }
    }

    #[test]
    fn every_checksum_kind_matches_its_known_answer() {
        let folder = folder("hash");
        let file = folder.join("abc.txt");
        fs::write(&file, "abc").unwrap();
        for (kind, known) in [
            ("md5", "900150983cd24fb0d6963f7d28e17f72"),
            ("sha1", "a9993e364706816aba3e25717850c26c9cd0d89d"),
            ("sha256", "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"),
            (
                "sha512",
                "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a\
                 2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
            ),
        ] {
            assert_eq!(hash(&file, kind, 0).unwrap().unwrap(), known, "{kind}");
        }
        assert!(hash(&file, "crc", 0).is_err());
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_file_lists_its_properties_by_name() {
        let folder = folder("props");
        let file = folder.join("a.txt");
        fs::write(&file, "hello").unwrap();
        let found = properties(&file).unwrap();
        assert!(found.len() >= 3, "{found:?}");
        assert!(found.iter().any(|(_, _, value)| value.contains("a.txt")), "{found:?}");
        // Headings never go back to one already left.
        let places: Vec<_> = found.iter().map(|(group, ..)| GROUPS.iter().position(|known| known == group).unwrap()).collect();
        assert!(places.is_sorted(), "{found:?}");
        assert!(found.iter().any(|(group, ..)| *group == "Dates"), "{found:?}");
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn properties_go_under_the_heading_their_name_says() {
        for (name, group) in [
            ("System.Size", "File"),
            ("System.ItemTypeText", "File"),
            ("System.DateModified", "Dates"),
            ("System.Image.Dimensions", "Picture"),
            ("System.Photo.CameraModel", "Picture"),
            ("System.Music.Artist", "Media"),
            ("System.Video.FrameRate", "Media"),
            ("System.Document.PageCount", "Document"),
            ("System.Title", "Document"),
            ("System.Link.TargetParsingPath", "More"),
            ("Vendor.Thing", "More"),
        ] {
            assert_eq!(group_of(name), group, "{name}");
        }
    }
}

#[cfg(test)]
mod front_matter_tests {
    use super::*;

    #[test]
    fn front_matter_becomes_a_card_and_leaves_the_text() {
        let html = markdown("---\ntitle: \"A <b>\"\ntags:\n  - one\n  - two\n# note\n---\n# Head\n");
        assert_eq!(html, "<dl class=\"md-front\"><dt>title</dt><dd>A &lt;b&gt;</dd><dt>tags</dt><dd>one, two</dd></dl>\n<h1>Head</h1>\n");
    }

    #[test]
    fn a_rule_at_the_top_that_never_closes_is_no_front_matter() {
        assert_eq!(front_matter("---\ntitle: x\ntext").0, Vec::new());
        assert_eq!(front_matter("plain").1, "plain");
        assert!(markdown("---\ntext\n").contains("<hr />"));
    }
}
