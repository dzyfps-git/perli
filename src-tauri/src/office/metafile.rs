//! EMF and WMF pictures, the drawings Office keeps for charts, clip art and pasted shapes, which
//! Windows' imaging doesn't read. GDI plays them onto a white page, as Office itself shows them.

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteEnhMetaFile, DeleteObject, GdiFlush, GetEnhMetaFileHeader, PlayEnhMetaFile, SelectObject,
    SetEnhMetaFileBits, SetStretchBltMode, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, ENHMETAHEADER, HALFTONE, HENHMETAFILE, MM_ANISOTROPIC,
};
use windows::Win32::System::DataExchange::{SetWinMetaFileBits, METAFILEPICT};

/// What a metafile is, from its first bytes.
#[derive(Debug, PartialEq)]
pub(super) enum Kind {
    Enhanced,
    /// A WMF with Aldus' placeable header, and its size from that, in hundredths of a millimetre.
    Placeable { width: i32, height: i32 },
    Windows,
}

pub(super) fn kind(bytes: &[u8]) -> Option<Kind> {
    let word = |at: usize| bytes.get(at..at + 2).map(|two| u16::from_le_bytes([two[0], two[1]]));
    let long = |at: usize| bytes.get(at..at + 4).map(|four| u32::from_le_bytes([four[0], four[1], four[2], four[3]]));
    // EMR_HEADER first, with " EMF" at byte 40.
    if long(0) == Some(1) && long(40) == Some(0x464D_4520) {
        return Some(Kind::Enhanced);
    }
    if long(0) == Some(0x9AC6_CDD7) {
        let signed = |at: usize| word(at).map(|value| i32::from(value as i16));
        let (left, top, right, bottom) = (signed(6)?, signed(8)?, signed(10)?, signed(12)?);
        let inch = i32::from(word(14)?).max(1);
        return Some(Kind::Placeable { width: (right - left).abs() * 2540 / inch, height: (bottom - top).abs() * 2540 / inch });
    }
    // A WMF's own header: in memory or on disk, 9 words long, version 1 or 3.
    if matches!(word(0), Some(1 | 2)) && word(2) == Some(9) && matches!(word(4), Some(0x0100 | 0x0300)) {
        return Some(Kind::Windows);
    }
    None
}

/// The size to draw at: the picture's own at 96 dpi, scaled to `edge` on its longest side, never
/// past four times its own size.
pub(super) fn fitted(hundredths: (i32, i32), edge: u32) -> (u32, u32) {
    let own = |value: i32| (f64::from(value.max(1)) / 2540.0 * 96.0).max(1.0);
    let (width, height) = (own(hundredths.0), own(hundredths.1));
    let scale = (f64::from(edge) / width.max(height)).min(4.0);
    (((width * scale).round() as u32).clamp(1, edge.max(1)), ((height * scale).round() as u32).clamp(1, edge.max(1)))
}

/// The picture as `width`, `height` and RGBA pixels, the way `inside::decode` gives one.
pub(super) fn draw(bytes: &[u8], edge: u32) -> Result<Vec<u8>, String> {
    let kind = kind(bytes).ok_or("This isn't a picture Perli can draw")?;
    unsafe {
        let enhanced = match kind {
            Kind::Enhanced => SetEnhMetaFileBits(bytes),
            Kind::Placeable { width, height } => {
                let frame = METAFILEPICT { mm: MM_ANISOTROPIC.0, xExt: width, yExt: height, ..METAFILEPICT::default() };
                SetWinMetaFileBits(&bytes[22..], None, Some(&raw const frame))
            }
            Kind::Windows => SetWinMetaFileBits(bytes, None, None),
        };
        if enhanced.is_invalid() {
            return Err("The drawing is damaged".into());
        }
        let drawn = play(enhanced, edge);
        let _ = DeleteEnhMetaFile(Some(enhanced));
        drawn
    }
}

unsafe fn play(enhanced: HENHMETAFILE, edge: u32) -> Result<Vec<u8>, String> {
    let mut header = ENHMETAHEADER::default();
    if GetEnhMetaFileHeader(enhanced, size_of::<ENHMETAHEADER>() as u32, Some(&raw mut header)) == 0 {
        return Err("The drawing is damaged".into());
    }
    let frame = header.rclFrame;
    let (width, height) = fitted((frame.right - frame.left, frame.bottom - frame.top), edge.clamp(1, 4096));
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            // Negative: rows from the top down, as the pixels go out.
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..BITMAPINFOHEADER::default()
        },
        ..BITMAPINFO::default()
    };
    let dc = CreateCompatibleDC(None);
    let mut bits = std::ptr::null_mut();
    let bitmap = CreateDIBSection(Some(dc), &raw const info, DIB_RGB_COLORS, &raw mut bits, None, 0).map_err(|error| error.message())?;
    let old = SelectObject(dc, bitmap.into());
    let count = width as usize * height as usize * 4;
    let pixels = std::slice::from_raw_parts_mut(bits.cast::<u8>(), count);
    pixels.fill(0xFF);
    SetStretchBltMode(dc, HALFTONE);
    let page = RECT { left: 0, top: 0, right: width as i32, bottom: height as i32 };
    let played = PlayEnhMetaFile(dc, enhanced, &raw const page).as_bool();
    let _ = GdiFlush();
    let mut out = Vec::with_capacity(8 + count);
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    // GDI writes blue, green, red and leaves the fourth byte as it found it.
    for pixel in pixels.chunks_exact(4) {
        out.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 0xFF]);
    }
    SelectObject(dc, old);
    let _ = DeleteObject(bitmap.into());
    let _ = DeleteDC(dc);
    if played { Ok(out) } else { Err("The drawing couldn't be drawn".into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metafiles_are_told_by_their_first_bytes() {
        let mut emf = vec![0u8; 88];
        emf[0] = 1;
        emf[40..44].copy_from_slice(&0x464D_4520u32.to_le_bytes());
        assert_eq!(kind(&emf), Some(Kind::Enhanced));
        let mut placeable = vec![0u8; 40];
        placeable[..4].copy_from_slice(&0x9AC6_CDD7u32.to_le_bytes());
        placeable[10..12].copy_from_slice(&1440i16.to_le_bytes());
        placeable[12..14].copy_from_slice(&720i16.to_le_bytes());
        placeable[14..16].copy_from_slice(&1440u16.to_le_bytes());
        assert_eq!(kind(&placeable), Some(Kind::Placeable { width: 2540, height: 1270 }), "one inch by half an inch");
        assert_eq!(kind(&[1, 0, 9, 0, 0, 3, 0, 0]), Some(Kind::Windows));
        assert_eq!(kind(b"\x89PNG\r\n\x1a\n"), None);
        assert_eq!(kind(&[]), None);
    }

    #[test]
    fn drawings_fit_the_edge_and_grow_at_most_four_times() {
        // One inch is 96 pixels.
        assert_eq!(fitted((2540, 1270), 1024), (384, 192), "small: four times its size at most");
        assert_eq!(fitted((25400, 12700), 480), (480, 240));
        assert_eq!(fitted((0, 0), 64), (4, 4));
    }

    #[test]
    fn an_emf_draws_on_white() {
        // The smallest EMF: a header and an end, drawing nothing, one centimetre square.
        let mut emf = Vec::new();
        let long = |out: &mut Vec<u8>, value: u32| out.extend_from_slice(&value.to_le_bytes());
        long(&mut emf, 1);
        long(&mut emf, 88);
        for value in [0u32, 0, 37, 37, 0, 0, 1000, 1000, 0x464D_4520, 0x10000, 108, 2, 1, 0, 0, 0, 1920, 1080, 508, 286] {
            long(&mut emf, value);
        }
        emf.resize(88, 0);
        for value in [14u32, 20, 0, 16, 20] {
            long(&mut emf, value);
        }
        let drawn = draw(&emf, 64).unwrap();
        let (width, height) = (u32::from_le_bytes(drawn[..4].try_into().unwrap()), u32::from_le_bytes(drawn[4..8].try_into().unwrap()));
        assert_eq!((width, height), (64, 64));
        assert_eq!(&drawn[8..12], &[0xFF, 0xFF, 0xFF, 0xFF]);
    }
}
