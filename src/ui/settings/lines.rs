//! The second line under some settings' names, seen without the "i": what it costs or sends, what follows from it, or why it
//! does nothing now. Only where the name does not say it, about one row in four: if each row had one, none would be read.

use super::Config;
use crate::sys::status;
use crate::ui::{anim, gdi};

/// What of this PC decides whether a setting does anything.
struct Now {
    /// Windows' own animation effects are off.
    still: bool,
    one_screen: bool,
    battery: bool,
    /// Windows can blur what is behind a window.
    blurs: bool,
}

/// The line of the setting, item or button `key`.
pub(super) fn of(key: &str, c: &Config) -> Option<&'static str> {
    let now = Now { still: anim::reduced() && !c.reduce_motion, one_screen: gdi::monitors().len() < 2, battery: status::battery().is_some(), blurs: status::transparency() };
    line(key, c, &now)
}

/// Pure.
fn line(key: &str, c: &Config, now: &Now) -> Option<&'static str> {
    Some(match key {
        // What it costs or sends.
        "glass" if now.blurs && !c.glass_wallpaper => "What is behind is blurred live, which takes some power",
        "weather_place" => "Sent to Open-Meteo while the weather shows",
        "search_web" if c.search_web != "off" => "Nothing is sent until you choose its row",
        "updates" => match c.updates.as_str() {
            "tell" => "GitHub is asked once a day",
            "install" => "GitHub is asked once a day, and Hull starts again by itself",
            _ => "GitHub is asked only when you press Check",
        },
        "clipboard_history" => "Kept on this PC only, encrypted",
        "search_remember" => "Stays here, encrypted",
        "save_copy" => "Without your calendars, place and accounts",
        // What follows from it.
        "takeover" => "Windows' taskbar, tray and Start are hidden meanwhile",
        "dock_reserve" | "bar_reserve" => "What is maximised gets a little smaller",
        "dock_hide_minimized" => "Alt+Tab or Task View brings them back",
        "wallpaper_colours" => "Your own accent, background and text wait meanwhile",
        "load_copy" => "Takes the place of what you set here",
        "reset_all" => "Pinned apps, calendars and accounts stay",
        "reset_own" => "Pinned apps, calendars and accounts go as well",
        "quit" => "The taskbar and Start come back",
        // Why it does nothing now.
        "reduce_motion" if now.still => "Already so: animation effects are off in Windows",
        "dock_all_monitors" | "bar_all_monitors" | "dock_windows" | "popup_screen" if now.one_screen => "Only one monitor is connected now",
        "dock_two_rows" if c.dock_size == "small" => "The tiles are too low for it now",
        "battery" if !now.battery => "This PC has none",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::super::model::{self, Kind, P_PRIVACY, Row, Set};
    use super::super::{PAGES, on_test};
    use super::*;

    const WORST: Now = Now { still: true, one_screen: true, battery: false, blurs: true };

    fn pages(c: &Config) -> Vec<(String, Vec<Row>)> {
        let _held = crate::ui::draw::tests::LOOK.lock();
        let st = on_test();
        // Privacy says these things in its notes.
        let mut v: Vec<(String, Vec<Row>)> = (0..PAGES.len()).filter(|p| *p != P_PRIVACY).map(|p| (PAGES[p].1.into(), model::rows(p, true, c, &st.s, &[]))).collect();
        v.push(("Top bar".into(), model::rows(0, false, c, &st.s, &[])));
        v
    }

    /// As it comes, and with everything that brings more rows or lines.
    fn kinds() -> Vec<Config> {
        let full = Config { dock_all_monitors: true, bar_all_monitors: true, glass: 40, dock_size: "small".into(), updates: "install".into(), wallpaper_colours: true, ..Config::default() };
        vec![Config::default(), Config { dock_auto_hide: true, bar_auto_hide: true, takeover: false, search_web: "off".into(), ..full.clone() }, full]
    }

    #[test]
    fn pages_stay_calm() {
        for c in kinds() {
            let (mut all, mut with) = (0, 0);
            for (name, rows) in pages(&c) {
                let mut run = 0;
                for r in &rows {
                    let has = matches!(r, Row::Set(s) if line(s.key, &c, &WORST).is_some());
                    run = if has { run + 1 } else { 0 };
                    assert!(run <= 2, "{name}: three in a row");
                    all += usize::from(matches!(r, Row::Set(_)));
                    with += usize::from(has);
                }
            }
            assert!(with * 4 <= all + 8, "{with} of {all} rows have one");
        }
    }

    #[test]
    fn a_line_says_something_else_than_the_name() {
        let words = |s: &str| s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 3 && !matches!(*w, "what" | "from" | "this" | "with")).map(String::from).collect::<Vec<_>>();
        for c in kinds() {
            for s in pages(&c).iter().flat_map(|p| &p.1).filter_map(|r| if let Row::Set(s) = r { Some(s) } else { None }) {
                let Some(l) = line(s.key, &c, &WORST) else { continue };
                assert!(!words(&s.title).iter().any(|w| words(l).contains(w)), "{}: {l}", s.title);
                assert!(l.chars().count() <= 64 && !l.ends_with('.'), "{l}");
            }
        }
    }

    #[test]
    fn the_search_finds_a_line() {
        let _held = crate::ui::draw::tests::LOOK.lock();
        let (c, st) = (Config::default(), on_test());
        assert!(line("glass", &c, &WORST).is_some() && line("glass", &c, &Now { blurs: false, ..WORST }).is_none());
        for (q, key) in [("gets a little smaller", "dock_reserve"), ("encrypted only", "clipboard_history"), ("sent to open-meteo", "weather_place")] {
            assert!(model::find(q, &c, &st.s, &[]).iter().any(|r| matches!(r, Row::Set(Set { key: k, kind: Kind::Toggle | Kind::Text(_), .. }) if *k == key)), "{q}");
        }
    }
}
