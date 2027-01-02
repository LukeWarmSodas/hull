//! Themes: whole looks, ten of them. Each sets the backdrop (background and foreground), the accent, the fonts, how round
//! corners are and how see-through panels are, together. Anything can be changed afterwards; nothing remembers
//! which theme it was, a theme is "on" when everything it sets is as it sets it.
//!
//! How they are made, so that a new one fits: greys, borders and fills are mixed from the backdrop's two colours, so each
//! has a little of the theme's own colour in it and none is a pure grey; one accent, calm enough to be on screen all day; a
//! face of its own only where that is what the theme is about.
//!
//! Fonts are ones Windows 11 comes with; one that is missing falls back to the usual one (`draw::own_font`).

use super::config::Config;
use crate::sys::wallpaper::contrast;

pub struct Look {
    pub id: &'static str,
    pub name: &'static str,
    pub about: &'static str,
    pub background: u32,
    pub foreground: u32,
    pub accent: u32,
    pub font: &'static str,
    pub mono: &'static str,
    /// "sharp", "soft" or "round" (see `CORNERS`).
    pub corners: &'static str,
    /// How see-through panels and bars are (0 to 100).
    pub glass: u32,
    /// Its colours are the wallpaper's; those above are for when there is none.
    pub wallpaper: bool,
}

/// Its colours, fonts, corners and glass, in the order they are listed.
const fn look(id: &'static str, name: &'static str, about: &'static str, colours: [u32; 3], fonts: [&'static str; 2], corners: &'static str, glass: u32) -> Look {
    let [background, foreground, accent] = colours;
    let [font, mono] = fonts;
    Look { id, name, about, background, foreground, accent, font, mono, corners, glass, wallpaper: false }
}

pub const LOOKS: [Look; 10] = [
    look("studio", "Studio", "Hull as it comes: graphite and indigo, quiet.", [0x141417, 0xfafafa, 0x7c8cff], ["", ""], "soft", 0),
    Look {
        wallpaper: true,
        ..look("wallpaper", "Wallpaper", "The colours of your wallpaper, on see-through panels. Change the picture and Hull follows.", [0x141417, 0xfafafa, 0x7c8cff], ["", ""], "round", 45)
    },
    look("harbour", "Harbour", "Deep water before dawn, with a cold light on it.", [0x0c1821, 0xdfebf1, 0x62c6e3], ["", "Cascadia Code"], "soft", 30),
    look("nocturne", "Nocturne", "A violet night, round and a little see-through.", [0x16141f, 0xebe8f5, 0xb7a1ff], ["Segoe UI Variable Display", "Cascadia Mono"], "round", 35),
    look("ember", "Ember", "Charcoal with the last of the fire in it.", [0x1a1614, 0xf4eae2, 0xf0955f], ["", "Consolas"], "round", 0),
    look("phosphor", "Phosphor", "A green terminal, square and solid.", [0x0b0f0c, 0xc6e8cd, 0x63dc8c], ["Cascadia Mono", "Cascadia Mono"], "sharp", 0),
    look("monolith", "Monolith", "Black and white, nothing else.", [0x000000, 0xf4f4f4, 0xffffff], ["Bahnschrift", "Consolas"], "sharp", 0),
    look("porcelain", "Porcelain", "Clean and light, with a clear blue.", [0xf7f8fa, 0x1b1e25, 0x2c67e0], ["", ""], "soft", 30),
    look("broadsheet", "Broadsheet", "Newsprint and ink, set in a book face.", [0xf5f0e6, 0x231f1a, 0xa63a1e], ["Sitka Text", "Consolas"], "sharp", 0),
    look("sorbet", "Sorbet", "Pale rose and berry, soft all over.", [0xfcf2f3, 0x35212b, 0xbe3a68], ["Segoe UI Variable Display", "Cascadia Code"], "round", 30),
];

/// Backdrops: only the background and foreground, for any theme.
pub const BACKDROPS: [(&str, u32, u32); 6] = [
    ("Ink", 0x141417, 0xfafafa),
    ("Slate", 0x1c1c1e, 0xf2f2f7),
    ("Midnight", 0x10152a, 0xe6e9f5),
    ("Void", 0x000000, 0xffffff),
    ("Paper", 0xf7f3ea, 0x24201a),
    ("Snow", 0xf4f4f5, 0x18181b),
];

/// What `[look] corners` takes, and what Settings calls each. No theme comes with the last: it is Windows' own shape, for any of them.
pub const CORNERS: [(&str, &str); 4] = [("sharp", "Sharp"), ("soft", "Soft"), ("round", "Round"), ("windows", "Windows 11")];

pub fn apply(c: &mut Config, l: &Look) {
    Mix::of(l).put(c);
}

/// All that a theme sets, as it is or changed by hand since.
#[derive(Clone, Debug, PartialEq)]
pub struct Mix {
    pub background: u32,
    pub foreground: u32,
    pub accent: u32,
    pub font: String,
    pub mono_font: String,
    pub corners: String,
    pub glass: u32,
    pub wallpaper_colours: bool,
}

/// What each of the two looks is at first, while they follow Windows.
pub const LIGHT: &str = "porcelain";
pub const DARK: &str = "studio";

impl Mix {
    pub fn of(l: &Look) -> Mix {
        Mix { background: l.background, foreground: l.foreground, accent: l.accent, font: l.font.into(), mono_font: l.mono.into(), corners: l.corners.into(), glass: l.glass, wallpaper_colours: l.wallpaper }
    }

    pub fn first(dark: bool) -> Mix {
        Mix::of(find(if dark { DARK } else { LIGHT }).unwrap_or(&LOOKS[0]))
    }

    /// The one the settings have now.
    pub fn now(c: &Config) -> Mix {
        Mix { background: c.background, foreground: c.foreground, accent: c.accent, font: c.font.clone(), mono_font: c.mono_font.clone(), corners: c.corners.clone(), glass: c.glass, wallpaper_colours: c.wallpaper_colours }
    }

    pub fn put(self, c: &mut Config) {
        (c.background, c.foreground, c.accent) = (self.background, self.foreground, self.accent);
        (c.font, c.mono_font, c.corners) = (self.font, self.mono_font, self.corners);
        (c.glass, c.wallpaper_colours) = (self.glass, self.wallpaper_colours);
    }

    /// Whether it goes with a dark (or a light) Windows: the wallpaper's colours go with both.
    fn suits(&self, dark: bool) -> bool {
        self.wallpaper_colours || is_dark(self.background) == dark
    }

    /// The theme it is, if nobody changed it.
    pub fn theme(&self) -> Option<&'static Look> {
        LOOKS.iter().find(|l| Mix::of(l) == *self)
    }
}

/// Whether text on it is the lighter of the two. Pure.
fn is_dark(background: u32) -> bool {
    contrast(background, 0xffffff) > contrast(background, 0)
}

/// Two looks, one for a light Windows and one for a dark one. What is drawn, and changed by hand, is always the settings' own
/// look; the other one waits in `other_look`, and they change places when Windows changes.
impl Config {
    /// Windows is light or dark now: the look for it is the one that is on. While they do not follow, the two are kept so
    /// that what shows now has its own side when they begin to. Pure.
    pub fn follow_mode(&mut self, dark: bool) {
        if self.follow_windows { self.turn_to(dark) } else { self.take_sides(dark) }
    }

    /// The look that is on gets the side it goes with, and the other side a look that goes with that. Pure.
    pub fn take_sides(&mut self, dark: bool) {
        self.look_dark = if self.wallpaper_colours { dark } else { is_dark(self.background) };
        if !self.other_look.suits(!self.look_dark) {
            self.other_look = Mix::first(!self.look_dark);
        }
    }

    /// The same settings, with the look for the light or the dark Windows as the one that is on. Pure.
    pub fn turn_to(&mut self, dark: bool) {
        if self.look_dark != dark {
            let now = Mix::now(self);
            std::mem::replace(&mut self.other_look, now).put(self);
            self.look_dark = dark;
        }
    }

    /// The look for a light or a dark Windows. Pure.
    pub fn look_for(&self, dark: bool) -> Mix {
        if self.look_dark == dark { Mix::now(self) } else { self.other_look.clone() }
    }

    pub fn set_look_for(&mut self, dark: bool, m: Mix) {
        if self.look_dark == dark { m.put(self) } else { self.other_look = m }
    }

    /// Whether one of the looks that may come on has the wallpaper's colours: they are read ahead then.
    pub fn needs_wallpaper(&self) -> bool {
        self.wallpaper_colours || self.follow_windows && self.other_look.wallpaper_colours
    }
}

/// Background, foreground and accent as they would be drawn: the wallpaper's own for the one that takes them.
pub fn colours(l: &Look) -> (u32, u32, u32) {
    let mut c = Config::default();
    apply(&mut c, l);
    super::config::colours(&c)
}

/// The theme that is on, if any.
pub fn current(c: &Config) -> Option<&'static Look> {
    LOOKS.iter().find(|l| {
        let mut x = c.clone();
        apply(&mut x, l);
        x == *c
    })
}

pub fn find(name: &str) -> Option<&'static Look> {
    LOOKS.iter().find(|l| l.id.eq_ignore_ascii_case(name) || l.name.eq_ignore_ascii_case(name))
}

/// The one after the one that is on.
pub fn next(c: &Config) -> &'static Look {
    let i = current(c).and_then(|l| LOOKS.iter().position(|x| x.id == l.id)).map(|i| i + 1).unwrap_or(0);
    &LOOKS[i % LOOKS.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lum(c: u32) -> f64 {
        let ch = |s: u32| {
            let v = ((c >> s) & 255) as f64 / 255.0;
            if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0)
    }
    fn contrast(a: u32, b: u32) -> f64 {
        let (a, b) = (lum(a), lum(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn no_more_than_ten() {
        assert!(LOOKS.len() <= 10);
        // Some of each, and names are not used twice.
        let light = LOOKS.iter().filter(|l| lum(l.background) > 0.5).count();
        assert!(light >= 3 && LOOKS.len() - light >= 3);
        let mut seen = std::collections::HashSet::new();
        assert!(LOOKS.iter().all(|l| seen.insert(l.id) && seen.insert(l.name)));
    }

    #[test]
    fn every_theme_reads_and_is_its_own() {
        for l in &LOOKS {
            assert!(contrast(l.background, l.foreground) > 10.0, "{}: text", l.name);
            assert!(contrast(l.background, l.accent) > 4.0, "{}: accent {:.1}", l.name, contrast(l.background, l.accent));
            let mut c = Config::default();
            apply(&mut c, l);
            assert_eq!(current(&c).map(|x| x.id), Some(l.id));
        }
        assert_eq!(current(&Config::default()).map(|l| l.id), Some("studio"));
        let mut c = Config::default();
        assert_eq!(next(&c).id, "wallpaper");
        c.accent = 1;
        assert!(current(&c).is_none() && next(&c).id == "studio");
    }

    #[test]
    fn a_look_for_light_and_one_for_dark() {
        let on = |c: &Config| current(c).map(|l| l.id);
        let with = |id: &str| {
            let mut c = Config::default();
            apply(&mut c, find(id).unwrap());
            c
        };
        // As it comes nothing follows, whatever Windows does.
        for id in ["studio", "broadsheet", "wallpaper"] {
            for dark in [true, false] {
                let mut c = with(id);
                c.follow_mode(dark);
                assert_eq!(on(&c), Some(id));
            }
        }
        // Switched on, what shows stays for the Windows it goes with, and the other one is there for the other.
        for (id, light, dark) in [("ember", "porcelain", "ember"), ("broadsheet", "broadsheet", "studio")] {
            for now in [true, false] {
                let mut c = with(id);
                c.follow_mode(now);
                c.follow_windows = true;
                c.follow_mode(now);
                assert_eq!(on(&c), Some(if now { dark } else { light }), "{id}");
                c.follow_mode(!now);
                assert_eq!(on(&c), Some(if now { light } else { dark }), "{id}");
            }
        }
        // A change by hand belongs to the one that is on, and comes back with it.
        let mut c = with("broadsheet");
        c.follow_mode(false);
        c.follow_windows = true;
        c.accent = 0x123456;
        c.set_look_for(true, Mix::of(find("ember").unwrap()));
        c.follow_mode(true);
        assert_eq!((on(&c), c.look_for(false).accent, c.look_for(false).theme().is_none()), (Some("ember"), 0x123456, true));
        c.follow_mode(true);
        assert_eq!(on(&c), Some("ember"), "told twice");
        let file = Config::parse(&c.to_toml());
        assert_eq!(file, c);
        c.follow_mode(false);
        assert_eq!((c.accent, c.background), (0x123456, 0xf5f0e6));
        // Started the next morning: the file still has the evening's.
        let mut start = file;
        start.follow_mode(false);
        assert_eq!(start, c);
    }

    #[test]
    fn greys_read_and_can_be_told_apart() {
        use crate::ui::draw::theme::{card, greys};
        let mut all: Vec<(String, u32, u32)> = LOOKS.iter().map(|l| (l.name.into(), l.background, l.foreground)).collect();
        all.extend(BACKDROPS.iter().map(|b| (b.0.into(), b.1, b.2)));
        // What a wallpaper gives, dark and light.
        let w = crate::sys::wallpaper::of(&crate::sys::wallpaper::sample()).unwrap();
        all.extend([("wallpaper, dark".into(), w.dark.background, w.dark.foreground), ("wallpaper, light".into(), w.light.background, w.light.foreground)]);
        for (name, bg, fg) in all {
            let [muted, faint, dim, pale] = greys(bg, fg);
            let on = |c: u32| contrast(c, bg).min(contrast(c, card(bg, fg)));
            for (what, c) in [("muted", muted), ("faint", faint), ("dim", dim)] {
                assert!(on(c) >= 4.5, "{name}: {what} {:.2}", on(c));
            }
            assert!(on(pale) >= 3.0, "{name}: pale {:.2}", on(pale));
            // Each is a step from the next.
            for (a, b) in [(fg, muted), (muted, faint), (faint, dim), (dim, pale)] {
                assert!(on(a) / on(b) > 1.15, "{name}: {a:06x} and {b:06x}");
            }
        }
        // Own colours that are hard to read themselves: no grey is harder than the text needs it to be.
        let [muted, faint, dim, pale] = greys(0x777777, 0xffffff);
        assert!([muted, faint, dim].iter().all(|c| contrast(*c, card(0x777777, 0xffffff)) > 3.5) && pale != 0x777777);
        assert_eq!(greys(0x202020, 0x202020), [0x202020; 4]);
    }
}
