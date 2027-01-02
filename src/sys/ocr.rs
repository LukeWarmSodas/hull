//! Reading the text on a part of the screen or in a picture, with the text recognition that comes with Windows (`Windows.Media.Ocr`): on this
//! PC, in the languages of the user that have it. The picture is only in memory.

use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::*;

use super::image;

/// Room around what is read: letters at the very side of a picture are missed.
const ROOM: usize = 24;

/// A picture of a part of the screen, `scale` times as large, with `ROOM` around it in its first pixel's colour: its width,
/// its height and the pixels (BGRA).
fn grab(r: RECT, scale: i32) -> Option<(usize, usize, Vec<u8>)> {
    let (w, h) = ((r.right - r.left) * scale, (r.bottom - r.top) * scale);
    if w <= 0 || h <= 0 {
        return None;
    }
    let mut px = vec![0u8; w as usize * h as usize * 4];
    let ok = unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let was = SelectObject(mem, bmp.into());
        SetStretchBltMode(mem, HALFTONE);
        let drawn = StretchBlt(mem, 0, 0, w, h, Some(screen), r.left, r.top, r.right - r.left, r.bottom - r.top, SRCCOPY).as_bool();
        SelectObject(mem, was);
        let mut info = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() }, ..Default::default() };
        let lines = GetDIBits(mem, bmp, 0, h as u32, Some(px.as_mut_ptr() as *mut _), &mut info, DIB_RGB_COLORS);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        drawn && lines == h
    };
    ok.then(|| with_room(w as usize, h as usize, &px))
}

/// Pure.
fn with_room(w: usize, h: usize, px: &[u8]) -> (usize, usize, Vec<u8>) {
    let (ww, hh) = (w + ROOM * 2, h + ROOM * 2);
    let mut out: Vec<u8> = px[..4].iter().copied().cycle().take(ww * hh * 4).collect();
    for (y, line) in px.chunks_exact(w * 4).enumerate() {
        let at = ((y + ROOM) * ww + ROOM) * 4;
        out[at..at + w * 4].copy_from_slice(line);
    }
    out.iter_mut().skip(3).step_by(4).for_each(|a| *a = 255);
    (ww, hh, out)
}

/// What reads, and the longest side a picture may have for it.
fn engine() -> Result<(OcrEngine, i32), String> {
    let engine = OcrEngine::TryCreateFromUserProfileLanguages().map_err(|_| "Windows has no text recognition for your languages".to_string())?;
    Ok((engine, OcrEngine::MaxImageDimension().unwrap_or(2600) as i32 - ROOM as i32 * 2))
}

/// Letters of an ordinary size are read better at twice that: how many times as large something is read that is `long`. Pure.
fn scale_for(long: i32, most: i32) -> i32 {
    if long <= 2400 && long * 2 <= most { 2 } else { 1 }
}

/// The text on a part of the screen, line by line; empty when there is none. A worker thread, with COM.
pub fn read(r: RECT) -> Result<String, String> {
    let (engine, most) = engine()?;
    let scale = scale_for((r.right - r.left).max(r.bottom - r.top), most);
    let r = RECT { right: r.right.min(r.left + most), bottom: r.bottom.min(r.top + most), ..r };
    let (w, h, px) = grab(r, scale).ok_or("The screen could not be read")?;
    recognise(&engine, w, h, &px)
}

/// The text in a picture file, in the same way.
pub fn read_picture(file: &[u8]) -> Result<String, String> {
    let (engine, most) = engine()?;
    let img = image::size(file).and_then(|(w, h)| {
        let long = w.max(h).min(most as u32) as i32;
        image::decode_to(file, (long * scale_for(long, most)) as u32)
    });
    let img = img.ok_or("This picture could not be read")?;
    let (w, h, px) = with_room(img.w as usize, img.h as usize, &on_white(&img.px));
    recognise(&engine, w, h, &px)
}

/// Pixels that may be see-through, on white. Pure.
fn on_white(px: &[u8]) -> Vec<u8> {
    px.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2], 0].map(|v| v.saturating_add(255 - p[3]))).collect()
}

fn recognise(engine: &OcrEngine, w: usize, h: usize, px: &[u8]) -> Result<String, String> {
    let read = || -> windows::core::Result<Vec<String>> {
        let d = DataWriter::new()?;
        d.WriteBytes(px)?;
        let bmp = SoftwareBitmap::CreateCopyFromBuffer(&d.DetachBuffer()?, BitmapPixelFormat::Bgra8, w as i32, h as i32)?;
        engine.RecognizeAsync(&bmp)?.join()?.Lines()?.into_iter().map(|l| Ok(l.Text()?.to_string_lossy())).collect()
    };
    let lines = read().map_err(|e| {
        crate::log!("text recognition: {e}");
        "The text could not be read".to_string()
    })?;
    Ok(lines.join("\r\n").trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_pictures_are_read_larger() {
        assert_eq!([(300, 10_000), (2400, 10_000), (2401, 10_000), (1500, 2552)].map(|(long, most)| scale_for(long, most)), [2, 2, 1, 1]);
        // Solid, half see-through (its colours are premultiplied), and clear: white.
        assert_eq!(on_white(&[1, 2, 3, 255, 0, 0, 100, 100, 0, 0, 0, 0]), [1, 2, 3, 0, 155, 155, 255, 155, 255, 255, 255, 255]);
    }

    #[test]
    fn room_all_around() {
        let (w, h, p) = with_room(2, 1, &[1, 2, 3, 0, 9, 9, 9, 0]);
        assert_eq!((w, h, p.len()), (2 + ROOM * 2, 1 + ROOM * 2, w * h * 4));
        let at = |x: usize, y: usize| &p[(y * w + x) * 4..][..4];
        assert_eq!((at(0, 0), at(ROOM, ROOM), at(ROOM + 1, ROOM), at(ROOM + 2, ROOM)), (&[1, 2, 3, 255][..], &[1, 2, 3, 255][..], &[9, 9, 9, 255][..], &[1, 2, 3, 255][..]));
    }
}
