//! Windows' contrast themes: whether one is on, and its colours.

use windows::Win32::Graphics::Gdi::{COLOR_GRAYTEXT, COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT, COLOR_WINDOW, COLOR_WINDOWTEXT, GetSysColor, SYS_COLOR_INDEX};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::WindowsAndMessaging::{SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW};

use super::wallpaper::contrast;

/// What Hull takes from one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colours {
    pub background: u32,
    pub text: u32,
    /// What is on or selected, and what lies on that.
    pub accent: u32,
    pub on_accent: u32,
    /// What is switched off.
    pub grey: u32,
}

impl Colours {
    /// Somebody's own may have a grey that is hard to read: then it is the text's colour. Pure.
    fn sound(self) -> Colours {
        Colours { grey: if contrast(self.grey, self.background) >= 4.5 { self.grey } else { self.text }, ..self }
    }
}

/// The contrast theme that is on, if any.
pub fn now() -> Option<Colours> {
    let size = std::mem::size_of::<HIGHCONTRASTW>() as u32;
    let mut h = HIGHCONTRASTW { cbSize: size, ..Default::default() };
    unsafe { SystemParametersInfoW(SPI_GETHIGHCONTRAST, size, Some(&mut h as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) }.ok()?;
    if h.dwFlags.0 & HCF_HIGHCONTRASTON.0 == 0 {
        return None;
    }
    Some(Colours { background: of(COLOR_WINDOW), text: of(COLOR_WINDOWTEXT), accent: of(COLOR_HIGHLIGHT), on_accent: of(COLOR_HIGHLIGHTTEXT), grey: of(COLOR_GRAYTEXT) }.sound())
}

fn of(i: SYS_COLOR_INDEX) -> u32 {
    // Windows has red first.
    unsafe { GetSysColor(i) }.swap_bytes() >> 8
}

/// The four that come with Windows 11, for the tests of what is drawn with them.
#[cfg(test)]
pub const FOUR: [(&str, Colours); 4] = [
    ("Aquatic", Colours { background: 0x202020, text: 0xffffff, accent: 0x8ee3f0, on_accent: 0x263b50, grey: 0xa6a6a6 }),
    ("Desert", Colours { background: 0xfffaef, text: 0x3d3d3d, accent: 0x903909, on_accent: 0xfff5e3, grey: 0x676767 }),
    ("Dusk", Colours { background: 0x2d3236, text: 0xffffff, accent: 0xa1bfde, on_accent: 0x212d3b, grey: 0xa6a6a6 }),
    ("Night sky", Colours { background: 0x000000, text: 0xffffff, accent: 0xd6b4fd, on_accent: 0x2b2b2b, grey: 0xa6a6a6 }),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_four_read_as_hull_uses_them() {
        for (name, c) in FOUR {
            assert_eq!(c.sound(), c, "{name}: its own grey");
            for (what, a, b, least) in [("text", c.text, c.background, 7.0), ("accent", c.accent, c.background, 4.5), ("on the accent", c.on_accent, c.accent, 4.5), ("grey", c.grey, c.background, 4.5)] {
                assert!(contrast(a, b) >= least, "{name}: {what} {:.1}", contrast(a, b));
            }
        }
        let own = Colours { grey: 0x333333, ..FOUR[3].1 };
        assert_eq!(own.sound().grey, 0xffffff);
    }
}
