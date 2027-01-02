//! The wallpaper: its colours, for a look that goes with it, and the whole of it out of focus, for glass that is made from it
//! (`ui::glass`). Both are taken from a small copy of the picture, which is not kept. On a worker: reading a big one takes a
//! moment.

use windows::Win32::Foundation::RECT;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree};
use windows::Win32::UI::Shell::{DWPOS_CENTER, DWPOS_FIT, DWPOS_SPAN, DWPOS_STRETCH, DWPOS_TILE, DesktopWallpaper, IDesktopWallpaper};
use windows::core::{HSTRING, PWSTR};
use windows::Win32::UI::WindowsAndMessaging::{SPI_GETDESKWALLPAPER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW};

use super::image;
use crate::util;

/// Windows notes here that the wallpaper changed.
pub const WHERE: &str = r"Control Panel\Desktop";

/// The three colours a look is made of.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colours {
    pub background: u32,
    pub foreground: u32,
    pub accent: u32,
}

pub struct Wallpaper {
    pub dark: Colours,
    pub light: Colours,
}

/// The file it is in: the one chosen, or the copy Windows made of it.
fn file() -> Option<String> {
    let mut b = [0u16; 1024];
    let ok = unsafe { SystemParametersInfoW(SPI_GETDESKWALLPAPER, b.len() as u32, Some(b.as_mut_ptr() as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) }.is_ok();
    let chosen = util::from_wide(&b);
    if ok && !chosen.is_empty() && std::path::Path::new(&chosen).exists() {
        return Some(chosen);
    }
    let copy = std::path::PathBuf::from(std::env::var_os("APPDATA")?).join(r"Microsoft\Windows\Themes\TranscodedWallpaper");
    (!chosen.is_empty() && copy.exists()).then(|| copy.to_string_lossy().into_owned())
}

/// None: a plain colour, or a picture that cannot be read.
pub fn read() -> Option<Wallpaper> {
    of(&*image::from_file(&file()?, 160)?)
}

/// What is taken from a picture, given small.
pub fn of(small: &image::Image) -> Option<Wallpaper> {
    let (dark, light) = colours(&small.px)?;
    Some(Wallpaper { dark, light })
}

// ------------------------------------------------------------------------------------------------- the desktop, out of focus

/// How Windows lays the picture on a screen ("Choose a fit").
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fit {
    Centre,
    Tile,
    Stretch,
    Fit,
    Fill,
    /// One picture over all screens.
    Span,
}

/// What a screen's desktop is made of. Two that are equal look the same.
#[derive(Clone, Debug, PartialEq)]
pub struct Desktop {
    pub screen: RECT,
    /// All screens together (for `Fit::Span`).
    all: RECT,
    file: Option<String>,
    /// The same file may be written anew: Windows' own copy is.
    written: Option<std::time::SystemTime>,
    fit: Fit,
    /// Where there is no picture.
    colour: u32,
}

/// The desktops of these screens. Asks Windows for each one's picture: on a worker.
pub fn desktops(screens: &[RECT]) -> Vec<Desktop> {
    let all = screens.iter().fold(screens.first().copied().unwrap_or_default(), |a, s| RECT { left: a.left.min(s.left), top: a.top.min(s.top), right: a.right.max(s.right), bottom: a.bottom.max(s.bottom) });
    let own = unsafe { CoCreateInstance::<_, IDesktopWallpaper>(&DesktopWallpaper, None, CLSCTX_ALL) }.ok();
    let fit = own.as_ref().and_then(|d| unsafe { d.GetPosition() }.ok()).map_or(Fit::Fill, |p| match p {
        DWPOS_CENTER => Fit::Centre,
        DWPOS_TILE => Fit::Tile,
        DWPOS_STRETCH => Fit::Stretch,
        DWPOS_FIT => Fit::Fit,
        DWPOS_SPAN => Fit::Span,
        _ => Fit::Fill,
    });
    // Windows has red first.
    let colour = own.as_ref().and_then(|d| unsafe { d.GetBackgroundColor() }.ok()).map_or(0, |c| c.0.swap_bytes() >> 8);
    let each = own.as_ref().map(pictures).unwrap_or_default();
    let usual = file();
    screens
        .iter()
        .map(|s| {
            let file = each.iter().find(|e| e.0 == *s).map(|e| e.1.clone()).filter(|f| std::path::Path::new(f).exists()).or_else(|| usual.clone());
            let written = file.as_ref().and_then(|f| std::fs::metadata(f).ok()?.modified().ok());
            Desktop { screen: *s, all, file, written, fit, colour }
        })
        .collect()
}

/// Each screen's own picture, as Windows has them.
fn pictures(d: &IDesktopWallpaper) -> Vec<(RECT, String)> {
    let taken = |p: PWSTR| unsafe {
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    };
    unsafe {
        (0..d.GetMonitorDevicePathCount().unwrap_or(0))
            .filter_map(|i| {
                let id = HSTRING::from(taken(d.GetMonitorDevicePathAt(i).ok()?));
                Some((d.GetMonitorRECT(&id).ok()?, taken(d.GetWallpaper(&id).ok()?)))
            })
            .filter(|p| !p.1.is_empty())
            .collect()
    }
}

/// The longer side of a blurred desktop: more would not be seen.
const SMALL: u32 = 160;
/// How far each of the three passes of the blur reaches, in its pixels: some 40 of a full HD screen's in all, as Windows' own.
const REACH: usize = 3;
/// How much stronger the colours are made, which a blur mixes towards grey.
const VIVID: f32 = 1.45;

/// A desktop as it looks out of focus, small, to be stretched over the screen. On a worker.
pub fn blurred(d: &Desktop) -> image::Image {
    let bytes = d.file.as_ref().and_then(|f| std::fs::read(f).ok()).unwrap_or_default();
    let pic = image::decode(&bytes, SMALL * 2).zip(image::size(&bytes));
    let side = |r: &RECT| ((r.right - r.left).max(1) as f32, (r.bottom - r.top).max(1) as f32);
    let (sw, sh) = side(&d.screen);
    // A spanned picture lies on all screens, of which this is a part.
    let (on, from) = if d.fit == Fit::Span { (side(&d.all), ((d.screen.left - d.all.left) as f32, (d.screen.top - d.all.top) as f32)) } else { ((sw, sh), (0.0, 0.0)) };
    let k = SMALL as f32 / sw.max(sh);
    let (w, h) = (((sw * k).round() as usize).max(1), ((sh * k).round() as usize).max(1));
    let plain = [16, 8, 0].map(|s| (d.colour >> s & 255) as f32);
    let mut px = vec![plain; w * h];
    if let Some((pic, size)) = &pic {
        let (left, top, pw, ph) = lies(d.fit, on, (size.0 as f32, size.1 as f32));
        for (i, p) in px.iter_mut().enumerate() {
            let (x, y) = ((i % w) as f32 + 0.5, (i / w) as f32 + 0.5);
            let (mut u, mut v) = ((from.0 + x / k - left) / pw, (from.1 + y / k - top) / ph);
            if d.fit == Fit::Tile {
                (u, v) = (u.rem_euclid(1.0), v.rem_euclid(1.0));
            }
            if (0.0..1.0).contains(&u) && (0.0..1.0).contains(&v) {
                let at = ((v * pic.h as f32) as usize * pic.w as usize + (u * pic.w as f32) as usize) * 4;
                // What is see-through in it shows the colour behind.
                let gone = 1.0 - pic.px[at + 3] as f32 / 255.0;
                *p = [2, 1, 0].map(|c| pic.px[at + c] as f32 + plain[2 - c] * gone);
            }
        }
    }
    for _ in 0..3 {
        px = blur(&blur(&px, w, h, 1), w, h, w);
    }
    let out = px
        .iter()
        .flat_map(|c| {
            let grey = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
            let [r, g, b] = c.map(|v| (grey + (v - grey) * VIVID).round().clamp(0.0, 255.0) as u8);
            [b, g, r, 255]
        })
        .collect();
    image::Image { id: 0, w: w as u32, h: h as u32, px: out, symbol: false }
}

/// Where a picture lies on a screen: its left, top, width and height, in the screen's pixels. Pure.
fn lies(fit: Fit, (sw, sh): (f32, f32), (pw, ph): (f32, f32)) -> (f32, f32, f32, f32) {
    let k = match fit {
        Fit::Tile => return (0.0, 0.0, pw, ph),
        Fit::Stretch => return (0.0, 0.0, sw, sh),
        Fit::Centre => 1.0,
        Fit::Fit => (sw / pw).min(sh / ph),
        Fit::Fill | Fit::Span => (sw / pw).max(sh / ph),
    };
    let (w, h) = (pw * k, ph * k);
    ((sw - w) / 2.0, (sh - h) / 2.0, w, h)
}

/// Each pixel becomes the mean of those up to `REACH` from it, `step` apart: 1 along the rows, `w` down the columns. Past an
/// edge the picture goes on as it ends. Pure.
fn blur(px: &[[f32; 3]], w: usize, h: usize, step: usize) -> Vec<[f32; 3]> {
    let n = 2 * REACH + 1;
    (0..w * h)
        .map(|i| {
            let (at, len) = if step == 1 { (i % w, w) } else { (i / w, h) };
            let mut sum = [0.0; 3];
            for o in 0..n {
                let p = px[i - at * step + (at + o).saturating_sub(REACH).min(len - 1) * step];
                for c in 0..3 {
                    sum[c] += p[c];
                }
            }
            sum.map(|s| s / n as f32)
        })
        .collect()
}

/// A made-up one, for pictures of Hull: hills at dusk. Pure.
pub fn sample() -> image::Image {
    let (w, h) = (480u32, 270u32);
    let mix = |a: [f32; 3], b: [f32; 3], t: f32| [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t];
    let px = (0..w * h)
        .flat_map(|i| {
            let (x, y) = ((i % w) as f32 / w as f32, (i / w) as f32 / h as f32);
            let mut c = mix([44.0, 52.0, 110.0], [240.0, 150.0, 120.0], (y * 1.3).min(1.0));
            let sun = ((x - 0.72) * 1.78).hypot(y - 0.5);
            c = mix(c, [255.0, 214.0, 150.0], (1.0 - sun * 3.2).clamp(0.0, 1.0));
            for (k, (base, col)) in [(0.62, [104.0, 78.0, 128.0]), (0.74, [62.0, 56.0, 104.0]), (0.87, [30.0, 34.0, 66.0])].into_iter().enumerate() {
                if y > base - (x * (5.0 + k as f32 * 3.0) + k as f32 * 2.0).sin() * 0.07 {
                    c = col;
                }
            }
            [c[2] as u8, c[1] as u8, c[0] as u8, 255]
        })
        .collect();
    image::Image { id: 0, w, h, px, symbol: false }
}

// ---------------------------------------------------------------------------------------------------------------- colours (pure)

/// Hue (0 to 360), saturation and lightness of a colour.
fn hsl(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let (hi, lo) = (r.max(g).max(b), r.min(g).min(b));
    let (l, d) = ((hi + lo) / 2.0, hi - lo);
    if d < 1e-4 {
        return (0.0, 0.0, l);
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs()).max(1e-4);
    let h = if hi == r { ((g - b) / d).rem_euclid(6.0) } else if hi == g { (b - r) / d + 2.0 } else { (r - g) / d + 4.0 };
    (h * 60.0, s.min(1.0), l)
}

pub fn rgb(h: f32, s: f32, l: f32) -> u32 {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0).rem_euclid(2.0) - 1.0).abs());
    let (r, g, b) = match (h / 60.0).rem_euclid(6.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    let v = |x: f32| ((x + m).clamp(0.0, 1.0) * 255.0).round() as u32;
    v(r) << 16 | v(g) << 8 | v(b)
}

/// How well one colour can be read on another (WCAG's contrast).
pub fn contrast(a: u32, b: u32) -> f32 {
    let lum = |c: u32| {
        let ch = |s: u32| {
            let v = ((c >> s) & 255) as f32 / 255.0;
            if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0)
    };
    let (a, b) = (lum(a), lum(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// The looks, dark and light, that go with a picture (BGRA): its strongest colour as the accent, and a hint of the colour there
/// is most of in the background.
fn colours(px: &[u8]) -> Option<(Colours, Colours)> {
    const N: usize = 36;
    // For each part of the circle of hues: how much there is, how vivid; and its colours, added up.
    let mut much = [0.0f32; N];
    let mut vivid = [0.0f32; N];
    let mut sat = [0.0f32; N];
    let mut all = 0.0f32;
    for p in px.chunks_exact(4) {
        let (h, s, l) = hsl(p[2] as f32 / 255.0, p[1] as f32 / 255.0, p[0] as f32 / 255.0);
        let i = (h / 360.0 * N as f32) as usize % N;
        // Near black and near white, a hue is not seen.
        let seen = s * (1.0 - (2.0 * l - 1.0).abs()).min(0.8);
        much[i] += seen;
        vivid[i] += seen * s;
        sat[i] += seen * s;
        all += 1.0;
    }
    if all == 0.0 {
        return None;
    }
    // Neighbours count too: a sky is not one hue.
    let round = |v: &[f32; N], i: usize| v[(i + N - 1) % N] * 0.6 + v[i] + v[(i + 1) % N] * 0.6;
    let most = |v: &[f32; N]| (0..N).max_by(|a, b| round(v, *a).total_cmp(&round(v, *b))).unwrap_or(0);
    let (main, strong) = (most(&much), most(&vivid));
    let share = much.iter().sum::<f32>() / all;
    let hue = |i: usize| (i as f32 + 0.5) * 360.0 / N as f32;
    // A picture without colours gets a look without any.
    let grey = share < 0.02;
    let tint = if grey { 0.0 } else { (share * 1.6).clamp(0.10, 0.34) };
    let s = if grey { 0.0 } else { (sat[strong] / much[strong].max(1e-4)).clamp(0.45, 0.75) };
    let made = |background: u32, foreground: u32, mut l: f32, way: f32| {
        // As light (or dark) as it takes to be read.
        let mut accent = rgb(hue(strong), s, l);
        while contrast(accent, background) < 4.6 && (0.05..0.95).contains(&l) {
            l += way;
            accent = rgb(hue(strong), s, l);
        }
        Colours { background, foreground, accent }
    };
    Some((
        // The dark one is nearly black, and nearly grey: the accent is the colour there is.
        made(rgb(hue(main), tint * 0.45, 0.072), rgb(hue(main), tint.min(0.25), 0.96), 0.66, 0.02),
        made(rgb(hue(main), tint.max(if grey { 0.0 } else { 0.2 }), 0.955), rgb(hue(main), tint, 0.12), 0.42, -0.02),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(parts: &[(u32, usize)]) -> Vec<u8> {
        parts.iter().flat_map(|(c, n)| std::iter::repeat_n([*c as u8, (*c >> 8) as u8, (*c >> 16) as u8, 255], *n)).flatten().collect()
    }

    #[test]
    fn colours_can_be_read_whatever_the_picture() {
        for p in [
            picture(&[(0x1d3b6f, 900), (0xff8a4c, 60), (0x000000, 200)]),
            picture(&[(0xffffff, 100)]),
            picture(&[(0x000000, 100)]),
            picture(&[(0x808080, 100)]),
            picture(&[(0xffee00, 100)]),
            picture(&[(0x00ff00, 50), (0x0000ff, 50)]),
        ] {
            let (d, l) = colours(&p).unwrap();
            for c in [d, l] {
                assert!(contrast(c.background, c.foreground) > 10.0, "{c:x?}");
                assert!(contrast(c.background, c.accent) > 4.5, "{c:x?}");
            }
            assert!(contrast(d.background, 0xffffff) > 12.0 && contrast(l.background, 0) > 12.0, "one dark, one light");
        }
        let (d, _) = colours(&picture(&[(0x808080, 100)])).unwrap();
        assert_eq!((d.accent >> 16, d.accent >> 8 & 255), (d.accent & 255, d.accent & 255), "grey stays grey");
        assert!(colours(&[]).is_none());
    }

    #[test]
    fn a_picture_lies_as_windows_lays_it() {
        let (screen, pic) = ((1920.0, 1080.0), (1000.0, 1000.0));
        assert_eq!(lies(Fit::Fill, screen, pic), (0.0, -420.0, 1920.0, 1920.0));
        assert_eq!(lies(Fit::Fit, screen, pic), (420.0, 0.0, 1080.0, 1080.0));
        assert_eq!(lies(Fit::Centre, screen, pic), (460.0, 40.0, 1000.0, 1000.0));
        assert_eq!(lies(Fit::Stretch, screen, pic), (0.0, 0.0, 1920.0, 1080.0));
        assert_eq!(lies(Fit::Tile, screen, pic), (0.0, 0.0, 1000.0, 1000.0));
    }

    /// A desktop with a picture of `w` by `h`, left half red and right half blue, on a screen at `left`.
    fn desk(name: &str, fit: Fit, screen: RECT, all: RECT) -> image::Image {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        // The plainest picture file: a BMP.
        let (w, h) = (64u32, 36u32);
        let px: Vec<u8> = (0..w * h).flat_map(|i| if i % w < w / 2 { [0, 0, 200, 0] } else { [200, 0, 0, 0] }).collect();
        let mut f = b"BM".to_vec();
        for v in [54 + px.len() as u32, 0, 54, 40, w, h, 1 | 32 << 16, 0, px.len() as u32, 0, 0, 0, 0] {
            f.extend(v.to_le_bytes());
        }
        f.extend(px);
        let path = std::env::temp_dir().join(format!("hull-desk-{}-{name}.bmp", std::process::id()));
        std::fs::write(&path, f).unwrap();
        let d = Desktop { screen, all, file: Some(path.to_string_lossy().into_owned()), written: None, fit, colour: 0x00ff00 };
        let out = blurred(&d);
        std::fs::remove_file(path).unwrap();
        out
    }

    #[test]
    fn a_desktop_out_of_focus() {
        let at = |i: &image::Image, x: u32, y: u32| [2, 1, 0].map(|c| i.px[((y * i.w + x) * 4 + c) as usize]);
        let one = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let i = desk("fill", Fit::Fill, one, one);
        assert_eq!((i.w, i.h), (160, 90));
        // Red, blue, and no edge where they meet.
        let (l, r) = (at(&i, 5, 45), at(&i, 154, 45));
        assert!(l[0] > 200 && l[2] < 20 && r[2] > 200 && r[0] < 20, "{l:?} {r:?}");
        assert!((1..160).all(|x| at(&i, x, 45)[0].abs_diff(at(&i, x - 1, 45)[0]) < 50), "a soft edge");
        // Spanned over two screens, each has its half.
        let (two, all) = (RECT { left: 1920, right: 3840, ..one }, RECT { right: 3840, ..one });
        let (a, b) = (desk("span-a", Fit::Span, one, all), desk("span-b", Fit::Span, two, all));
        assert!(at(&a, 60, 45)[0] > 200 && at(&b, 100, 45)[2] > 200);
        // Small in the middle: Windows' colour around it.
        let i = desk("centre", Fit::Centre, one, one);
        assert_eq!(at(&i, 10, 10), [0, 255, 0]);
        assert!(at(&i, 80, 45)[1] < 255);
        // No picture at all.
        let i = blurred(&Desktop { screen: one, all: one, file: None, written: None, fit: Fit::Fill, colour: 0x204060 });
        assert!(i.px.chunks_exact(4).all(|p| p == &i.px[..4]), "one colour stays one");
    }

    #[test]
    fn hues_go_round() {
        for c in [0xff0000u32, 0x00ff00, 0x0000ff, 0x7c8cff, 0x123456, 0xabcdef] {
            let (h, s, l) = hsl(((c >> 16) & 255) as f32 / 255.0, ((c >> 8) & 255) as f32 / 255.0, (c & 255) as f32 / 255.0);
            let r = rgb(h, s, l);
            for s in [0, 8, 16] {
                assert!(((c >> s) & 255).abs_diff((r >> s) & 255) <= 2, "{c:x} {r:x}");
            }
        }
    }
}
