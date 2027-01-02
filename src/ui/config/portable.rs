//! A copy of the settings for another PC, or of the look alone.
//!
//! What is read is somebody else's file until it is checked. Each setting that may travel is named in [`checked`] with what it
//! can be: what is not there, or not one of those, is left out and said, and the rest loads. So a copy from a newer Hull
//! loads what this one knows. A file that is not written as settings are changes nothing. No path in a copy is opened or
//! started; a pinned app comes along only when it is on this PC.
//!
//! What stays behind, both ways: what is private (calendars, the weather's place, accounts, which programs are in the tray),
//! what is about this PC (the start button's picture, the switches' state, its screens, disks and cards), and what decides
//! about keeping and going online (the clipboard history, what the search remembers, updates).

use super::*;
use crate::sys::apps::{Entry, Target};
use crate::ui::commands::{self, COMMANDS};
use std::collections::HashSet;
use std::io::Read;

/// The section of one screen alone, as [`lines`] has it: a file can have many.
const SCREEN: &str = "[screen]";
const MOST: usize = 256 << 10;
/// Stands for the user's own folder in a program's path: another name on another PC, and nobody else's business.
const HOME: &str = "%USERPROFILE%";

/// A copy that was read and checked.
#[derive(Debug, Default)]
pub struct Copy {
    settings: String,
    /// The items it has a place for.
    placed: Vec<String>,
    dock: Option<Vec<String>>,
    search: Option<Vec<String>>,
    keys: Option<Vec<(&'static str, Vec<u32>)>>,
    /// What this Hull does not know; what stays as it is on this PC; how many pinned apps are not here.
    unknown: Vec<String>,
    stays: Vec<String>,
    missing: usize,
}

impl Copy {
    /// These settings with the copy's in place of them. What it does not have stays. Pure.
    pub fn apply(&self, now: &Config) -> Config {
        let mut c = now.clone();
        // It may have a place for an item that is somewhere else now.
        for item in &self.placed {
            c.set_zone(item, None);
        }
        let mut c = c.with_settings(&self.settings);
        for (pins, new) in [(&mut c.dock_pinned, &self.dock), (&mut c.search_pinned, &self.search)] {
            // None of them is here: the ones there are stay, rather than an empty dock.
            if let Some(new) = new.as_ref().filter(|n| !n.is_empty()) {
                pins.clone_from(new);
            }
        }
        if let Some(keys) = &self.keys {
            c.keys.clear();
            for (id, chords) in keys {
                commands::set_keys(&mut c, id, chords.clone());
            }
        }
        c
    }

    /// Leaves out the pinned apps that are not on this PC. `file`: whether a program's path is one here.
    fn look_up(&mut self, apps: &[Entry], file: impl Fn(&str) -> bool) {
        let listed = |p: &str| {
            apps.iter().any(|a| {
                let (Target::Packaged(id) | Target::Path(id) | Target::Shell(id)) = &a.target;
                id.eq_ignore_ascii_case(p)
            })
        };
        let before = self.pins();
        if let Some(d) = &mut self.dock {
            d.retain(|p| listed(p) || file(p));
        }
        if let Some(s) = &mut self.search {
            s.retain(|p| listed(p));
        }
        self.missing = before - self.pins();
    }

    fn pins(&self) -> usize {
        self.dock.iter().chain(&self.search).map(Vec::len).sum()
    }

    /// What did not come along ("": all of it did). Pure.
    pub fn left_out(&self) -> String {
        let some = |v: &[String]| {
            let more = if v.len() > 6 { format!(" and {} more", v.len() - 6) } else { String::new() };
            format!("{}{more}", v[..v.len().min(6)].join(", "))
        };
        let mut out = Vec::new();
        if !self.unknown.is_empty() {
            out.push(format!("This Hull does not know {}.", some(&self.unknown)));
        }
        if self.missing > 0 {
            out.push(if self.missing == 1 { "1 pinned app is not on this PC.".into() } else { format!("{} pinned apps are not on this PC.", self.missing) });
        }
        if !self.stays.is_empty() {
            out.push(format!("Left as they are here: {}.", some(&self.stays)));
        }
        out.join(" ")
    }
}

/// Every setting as it comes. What is the user's own stays, unless `all`: pinned apps, calendars and accounts. So does how
/// this PC's switches were left. Pure.
pub fn reset(c: &mut Config, all: bool) {
    let d = Config::default();
    let now = std::mem::replace(c, d);
    (c.keep_awake, c.airplane, c.airplane_off, c.settings_size) = (now.keep_awake, now.airplane, now.airplane_off, now.settings_size);
    if !all {
        (c.dock_pinned, c.search_pinned, c.calendars) = (now.dock_pinned, now.search_pinned, now.calendars);
        (c.limit_folders, c.limits_off) = (now.limit_folders, now.limits_off);
    }
}

// --------------------------------------------------------------------------------------------------------------- checking

/// A section's or a setting's name.
fn is_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 60 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
}

fn quoted(v: &str) -> Option<&str> {
    v.strip_prefix('"')?.strip_suffix('"').filter(|s| !s.contains('"'))
}

/// `["a", "b, c"]` → a and b, c. None: not a list as Hull writes them.
fn list(v: &str) -> Option<Vec<&str>> {
    let mut rest = v.strip_prefix('[')?.strip_suffix(']')?.trim();
    let mut out = Vec::new();
    while !rest.is_empty() {
        let (s, tail) = rest.strip_prefix('"')?.split_once('"')?;
        out.push(s);
        rest = match tail.trim() {
            "" => "",
            t => t.strip_prefix(',')?.trim(),
        };
    }
    Some(out)
}

fn is_value(v: &str) -> bool {
    let number = |v: &str| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit() || b"+-._".contains(&b));
    matches!(v, "true" | "false") || number(v) || quoted(v).is_some() || list(v).is_some()
}

/// An item or a control in a size it can have ("cpu:l"); a control also without one.
fn sized(e: &str, controls: bool) -> bool {
    let (id, size) = e.split_once(':').unwrap_or((e, ""));
    let sizes = if controls { control(id).map_or(&[] as &[Size], |c| c.sizes) } else { sizes_of(id) };
    controls && size.is_empty() && !sizes.is_empty() && e == id || SIZES.iter().any(|s| s.1 == size && sizes.contains(&s.0))
}

/// What a setting can be in a copy. None: it does not travel (or this Hull does not have it). Some: the value as far as it is
/// known, and whether that is all of it. Pure.
fn checked(section: &str, key: &str, v: &str) -> Option<(Option<String>, bool)> {
    let one = |ok: bool| Some((ok.then(|| v.to_string()), ok));
    let word = |ok: &dyn Fn(&str) -> bool| one(quoted(v).is_some_and(ok));
    let of = |all: &[&str]| one(quoted(v).is_some_and(|s| all.contains(&s)));
    let number = |from: u32, to: u32| one(v.parse::<u32>().is_ok_and(|n| (from..=to).contains(&n)));
    let flag = || one(matches!(v, "true" | "false"));
    let items = |ok: &dyn Fn(&str) -> bool| {
        let Some(all) = list(v) else { return one(false) };
        let known: Vec<String> = all.iter().filter(|s| ok(s)).map(|s| format!("\"{s}\"")).collect();
        Some((Some(format!("[{}]", known.join(", "))), known.len() == all.len()))
    };
    let hex = |s: &str| s.strip_prefix('#').is_some_and(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()));
    match (section, key) {
        ("look" | "other_look", "accent" | "background" | "foreground") => word(&hex),
        ("look", "icon_color") => word(&|s| s.is_empty() || hex(s)),
        ("look" | "other_look", "font" | "mono_font") => word(&|s| s.len() <= 100 && s.chars().all(|c| c.is_alphanumeric() || " ._+-()&".contains(c))),
        ("look" | "other_look", "corners") => word(&|s| crate::ui::looks::CORNERS.iter().any(|x| x.0 == s)),
        ("look", "text_size") => number(80, 130),
        ("look" | "other_look", "glass") | ("dock", "magnify") => number(0, 100),
        ("look", "glass_from") => of(&["live", "wallpaper"]),
        ("other_look", "for") => of(&["light", "dark"]),
        ("look", "clock_24h" | "show_app_name" | "reduce_motion" | "wallpaper_colours" | "follow_windows") | ("other_look", "wallpaper_colours") => flag(),
        ("items", "network_bits") | ("limits", "tell") | ("popups", "keyboard_hints") => flag(),
        ("items", "sizes") => items(&|s| sized(s, false)),
        ("island", "shows") => items(&|s| ISLAND_SHOWS.iter().any(|i| i.0 == s)),
        ("search", "position") => of(&["center", "icon"]),
        ("search", "web") => word(&|s| s == "off" || ENGINES.iter().any(|e| e.0 == s)),
        ("search", "everywhere") | ("weather", "fahrenheit") | ("scroll", "reverse_levels") | ("popups", "dnd") | ("desktop", "menu") => flag(),
        ("calendar", "remind") => number(0, 1440),
        ("dock" | "topbar", "auto_hide" | "hide_for_windows" | "instant" | "reserve" | "all_monitors") => flag(),
        ("dock", "previews" | "preview_minimized" | "hide_minimized" | "separate_windows" | "two_rows" | "shelf_keep" | "attention" | "apps" | "wheel" | "progress") => flag(),
        ("dock", "middle_click") => of(&["new", "close"]),
        ("dock" | "topbar", "hide_delay") => number(0, 10_000),
        ("dock" | "topbar", "edge") => word(&|s| Edge::parse(s).is_some()),
        ("dock" | "topbar", "size") | ("search", "pinned_size") => of(&["small", "medium", "large"]),
        ("dock" | "topbar", "left" | "right") | ("dock", "far_left" | "far_right") | ("topbar", "center") => items(&|s| BAR_ITEMS.iter().any(|b| b.0 == item_id(s))),
        ("dock", "windows") => of(&["all", "here"]),
        ("dock", "shelf") => of(&["auto", "always", "off"]),
        // Its picture stays where it is.
        ("dock", "start_button") if v == "\"image\"" => Some((Some("\"hull\"".into()), true)),
        ("dock", "start_button") => of(&["windows", "search", "hull", "none"]),
        ("dock", "style") => of(&["islands", "bar"]),
        ("dock", "align") => of(&["start", "center", "end"]),
        ("topbar", "style") => word(&|s| BAR_FORMS.iter().any(|f| f.0 == s)),
        ("topbar", "tray") => of(&["windows", "all"]),
        ("popups", "osd") => of(&["top", "bottom"]),
        ("popups", "notifications") => of(&NOTE_PLACES),
        ("popups", "seconds") => number(2, 60),
        ("popups", "screen") => of(&["main", "pointer"]),
        ("picker", "format") => of(&crate::ui::picker::FORMATS),
        ("picker", "left_click") => of(&["copy", "values", "both"]),
        ("picker", "right_click") => of(&["values", "copy", "cancel"]),
        ("control_centre", "controls") => items(&|s| s == PAGE || sized(s, true)),
        ("trackpad", k) if matches!(k, "three_finger_click" | "four_finger_click") || SWIPES.iter().any(|s| s.toml == k) => word(&|s| GESTURES.iter().any(|g| g.0 == s)),
        ("takeover", "enabled" | "alt_tab" | "win_keys" | "banners" | "osd") => flag(),
        ("touch", "gestures" | "keyboard") | ("controller", "enabled") => flag(),
        ("touch", "larger") => of(&["touch", "always", "off"]),
        ("controller", "open") => word(&|s| crate::sys::gamepad::CALLS.iter().any(|x| x.0 == s)),
        _ => None,
    }
}

/// What of it is the look, to give to somebody else: colours, fonts, corners and glass.
fn is_look(section: &str, key: &str) -> bool {
    section == "other_look"
        || section == "look" && matches!(key, "accent" | "background" | "foreground" | "icon_color" | "font" | "mono_font" | "corners" | "glass" | "glass_from" | "wallpaper_colours" | "follow_windows")
}

/// Every setting of this Hull's file, as `section.key`.
fn known() -> HashSet<String> {
    lines(&Config::default().to_toml()).map(|(_, s, k, _)| format!("{s}.{k}")).collect()
}

/// The settings in a text that Hull wrote: line, section, key and value. Pure.
fn lines(text: &str) -> impl Iterator<Item = (usize, &str, &str, &str)> {
    let mut section = "";
    text.lines().enumerate().filter_map(move |(i, l)| {
        let l = strip_comment(l).trim();
        match l.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            Some(s) => section = s,
            None => return l.split_once('=').map(|(k, v)| (i, section, k.trim(), v.trim())),
        }
        None
    })
}

// --------------------------------------------------------------------------------------------------------------- a pinned app

/// A pinned app's path with `HOME` for the user's own folder, and back. Pure.
fn without_home(p: &str, home: &str) -> String {
    match p.get(..home.len()) {
        Some(start) if !home.is_empty() && start.eq_ignore_ascii_case(home) && p[home.len()..].starts_with('\\') => format!("{HOME}{}", &p[home.len()..]),
        _ => p.to_string(),
    }
}

fn with_home(p: &str, home: &str) -> String {
    match p.strip_prefix(HOME) {
        Some(rest) if rest.starts_with('\\') => format!("{home}{rest}"),
        _ => p.to_string(),
    }
}

fn home() -> String {
    std::env::var("USERPROFILE").unwrap_or_default().trim_end_matches('\\').to_string()
}

/// Whether a path is a program on a disk of this PC. Nothing on a network is asked: that would tell it who asks.
fn is_here(p: &str) -> bool {
    use windows::Win32::Storage::FileSystem::GetDriveTypeW;
    let b = p.as_bytes();
    let local = b.len() > 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\' && !p.contains("..") && !p.contains('/');
    // 2 and 3: one that can be taken out, and one that cannot.
    local && p.to_lowercase().ends_with(".exe") && matches!(unsafe { GetDriveTypeW(&windows::core::HSTRING::from(&p[..3])) }, 2 | 3) && Path::new(p).is_file()
}

// ------------------------------------------------------------------------------------------------------------ there and back

/// The settings as a copy to take along, or the look alone. Pure.
pub fn export(c: &Config, look: bool) -> String {
    export_of(c, look, &home())
}

fn export_of(c: &Config, look: bool, home: &str) -> String {
    let mut out = String::from(if look { "# The look of a Hull. Load it in Settings > Updates and about.\n" } else { "# Hull settings for another PC. Load them in Settings > Updates and about.\n" });
    let text = c.to_toml();
    let mut last = "";
    for (_, section, key, v) in lines(&text) {
        let value = match (section, key) {
            _ if look && !is_look(section, key) => None,
            ("dock" | "search", "pinned") => {
                let pins = if section == "dock" { &c.dock_pinned } else { &c.search_pinned };
                // Another PC's are not on the next one either.
                let pins: Vec<String> = pins.iter().filter(|p| !p.starts_with(r"\\")).map(|p| format!("\"{}\"", without_home(p, home).replace('\\', r"\\").replace('"', ""))).collect();
                Some(format!("[{}]", pins.join(", ")))
            }
            ("keys", _) => Some(v.to_string()),
            _ => checked(section, key, v).and_then(|c| c.0),
        };
        let Some(value) = value else { continue };
        if last != section {
            out += &format!("\n[{section}]\n");
            last = section;
        }
        out += &format!("{key} = {value}\n");
    }
    // Also when none differs: they go back to the ones that come with Hull.
    if !look && !out.contains("\n[keys]\n") {
        out += "\n[keys]\n";
    }
    out
}

/// Reads a copy. Err: it is not one, and why. Pure.
pub fn parse(text: &str) -> Result<Copy, String> {
    parse_for(text, &home())
}

fn parse_for(text: &str, home: &str) -> Result<Copy, String> {
    let known = known();
    let mut out = Copy::default();
    let (mut section, mut found) = ("", false);
    let mut seen = HashSet::new();
    for (i, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let wrong = |why: &str| Err(format!("Line {}: {why}.", i + 1));
        let line = strip_comment(line).trim();
        if line.is_empty() {
            continue;
        }
        if let Some(s) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')).filter(|_| !line.contains('=')) {
            section = s.trim();
            if section == SCREEN {
                // There is one for each screen, and the next ones have their own.
                seen.retain(|x: &(&str, &str)| x.0 != SCREEN);
                if !out.stays.iter().any(|x| x == "[screen]") {
                    out.stays.push(SCREEN.into());
                }
                continue;
            }
            if !is_name(section) || !seen.insert((section, "")) {
                return wrong("a section that is not one, or is there twice");
            }
            out.settings += &format!("[{section}]\n");
            if section == "keys" {
                out.keys = Some(Vec::new());
            }
            continue;
        }
        let Some((key, v)) = line.split_once('=').map(|(k, v)| (k.trim(), v.trim())) else { return wrong("this is not a setting") };
        if section.is_empty() || !is_name(key) || !seen.insert((section, key)) {
            return wrong("a setting without a section or a proper name, or there twice");
        }
        if v.chars().any(|c| c.is_control()) || !is_value(v) {
            return wrong("the value is not a word in quotes, a list, a number, true or false");
        }
        if section == SCREEN {
            continue;
        }
        let name = format!("{section}.{key}");
        match (section, key) {
            ("dock" | "search", "pinned") => {
                let Some(pins) = list(v) else { return wrong("the pinned apps are not a list") };
                let pins = pins.into_iter().map(|p| with_home(&p.replace(r"\\", r"\"), home)).take(200).collect();
                *(if section == "dock" { &mut out.dock } else { &mut out.search }) = Some(pins);
                found = true;
            }
            ("keys", id) => {
                let chords: Option<Vec<u32>> = list(v).and_then(|l| l.iter().take(8).map(|k| commands::parse_chord(k).filter(|c| commands::refuse(*c).is_none())).collect());
                match (COMMANDS.iter().find(|c| c.id == id), chords, &mut out.keys) {
                    (Some(cmd), Some(chords), Some(keys)) => keys.push((cmd.id, chords)),
                    _ => out.unknown.push(name),
                }
                found = true;
            }
            _ => match checked(section, key, v) {
                Some((value, all)) => {
                    if let Some(mut value) = value {
                        if v.starts_with('[') && matches!(section, "dock" | "topbar") {
                            // An item is in one place: the first.
                            let once: Vec<&str> = list(&value).unwrap_or_default().into_iter().filter(|s| !out.placed.iter().any(|p| p == item_id(s))).collect();
                            out.placed.extend(once.iter().map(|s| item_id(s).to_string()));
                            value = format!("[{}]", once.iter().map(|s| format!("\"{s}\"")).collect::<Vec<_>>().join(", "));
                        }
                        out.settings += &format!("{key} = {value}\n");
                    }
                    if !all {
                        out.unknown.push(if v.starts_with('[') { format!("all of {name}") } else { format!("{name} = {}", v.chars().take(40).collect::<String>()) });
                    }
                    found = true;
                }
                None if known.contains(&name) => out.stays.push(name),
                None => out.unknown.push(name),
            },
        }
    }
    // What says nothing stays nothing to say: as it comes, it is not missed.
    let plain = Config::default().to_toml();
    let same: HashSet<String> = lines(&plain).map(|(_, s, k, v)| format!("{s}.{k} = {v}")).collect();
    let values: std::collections::HashMap<String, &str> = lines(text).map(|(_, s, k, v)| (format!("{s}.{k}"), v)).collect();
    out.stays.retain(|n| !n.starts_with("state.") && !values.get(n).is_some_and(|v| same.contains(&format!("{n} = {v}"))));
    if !found {
        return Err("There are no settings of Hull in it.".into());
    }
    Ok(out)
}

/// Reads and checks a copy. Waits: on a worker thread.
pub fn read(path: &Path) -> Result<Copy, String> {
    let mut b = Vec::new();
    std::fs::File::open(path).and_then(|f| f.take(MOST as u64 + 1).read_to_end(&mut b)).map_err(|e| format!("It cannot be read ({e})."))?;
    if b.len() > MOST {
        return Err("It is too big to be Hull's settings.".into());
    }
    let mut copy = parse(std::str::from_utf8(&b).map_err(|_| "It is not a text.")?)?;
    if copy.pins() > 0 {
        copy.look_up(&crate::sys::apps::list_apps(), is_here);
    }
    Ok(copy)
}

/// Writes a copy, whole or not at all; never over the settings that are in use. Waits: on a worker thread.
pub fn save(to: &Path, text: &str) -> Result<(), String> {
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_owned()).to_string_lossy().to_lowercase();
    if real(to) == real(&super::path()) {
        return Err("That is the file Hull works with. Choose another.".into());
    }
    write_whole(to, text).map_err(|e| format!("It cannot be written there ({e})."))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn private() -> Config {
        let mut c = Config::default();
        (c.weather_place, c.weather_at) = ("Ana's town".into(), "1.0000,2.0000".into());
        c.calendars = vec!["https://calendar.example/secret/basic.ics".into()];
        (c.limit_folders, c.limits_off) = (vec![r"C:\Users\ana\.claude-work".into()], vec!["claude-0123abcd.json".into()]);
        (c.tray_show, c.tray_hide, c.tray_order) = (vec!["secretapp.exe".into()], vec!["other.exe".into()], vec!["secretapp.exe".into()]);
        (c.start_button, c.start_image) = ("image".into(), r"C:\Users\ana\Pictures\me.png".into());
        (c.airplane_off, c.updates, c.clipboard_days) = (vec!["wifi".into()], "install".into(), 0);
        (c.quiet, c.search_remember, c.clipboard_skip_keys) = (vec!["secretapp|Ana's app".into()], false, false);
        (c.disk_volume, c.network_adapter, c.gpu_card) = ("secret-disk".into(), "secret-adapter".into(), "secret-card".into());
        for path in [r"\\?\display#secret#1", r"\\?\display#secret#2"] {
            c.screens.insert(path.into(), Screen { dock: Some(false), omit: ["bell".to_string()].into(), ..Screen::default() });
        }
        c
    }

    #[test]
    fn what_is_private_stays_behind() {
        let mut c = private();
        c.dock_pinned = vec![r"C:\Users\ana\AppData\Local\App\app.exe".into(), r"\\nas\ana\x.exe".into()];
        let text = export_of(&c, false, r"C:\users\Ana");
        for no in ["Ana's", "1.0000", "calendar.example", "secret", "ana", "claude", "other.exe", "me.png", "wifi\"]", "install", "image", "nas", "[state]", "[updates]", "[clipboard]"] {
            assert!(!text.contains(no), "{no}\n{text}");
        }
        assert!(text.contains(r#"pinned = ["%USERPROFILE%\\AppData\\Local\\App\\app.exe"]"#), "{text}");
        let look = export_of(&c, true, "");
        assert!(look.contains("accent") && !look.contains("[dock]") && !look.contains("keys") && !look.contains("text_size"), "{look}");
    }

    #[test]
    fn a_copy_makes_the_other_pc_the_same() {
        let mut c = Config::default();
        (c.accent, c.glass, c.dock_edge, c.bar_edge) = (0x123456, 40, Edge::Left, Edge::Bottom);
        (c.font, c.corners, c.search_web) = ("Cascadia Mono".into(), "round".into(), "off".into());
        c.place_item("status", Some((5, 0)));
        c.set_item_size("cpu", Size::Large);
        c.controls = vec!["wifi".into(), "|".into(), "mixer:xl".into()];
        c.dock_pinned = vec![r"C:\Program Files\A b\a.exe".into(), "Some.App_x!App".into()];
        c.keys = vec![("calendar".into(), vec!["Win+C".into()])];
        c.takeover = false;
        (c.follow_windows, c.look_dark, c.glass_wallpaper) = (true, true, true);
        (c.other_look.background, c.other_look.glass, c.other_look.corners) = (0xfafafa, 20, "sharp".into());
        (c.note_seconds, c.popup_screen, c.note_pos, c.keyboard_hints) = (12, "pointer".into(), "bottom-left".into(), true);
        (c.network_bits, c.limit_notes, c.dock_middle_click, c.dock_wheel, c.dock_progress) = (true, true, "close".into(), true, true);
        (c.touch, c.touch_size, c.controller, c.controller_open) = (false, "always".into(), false, "view-down".into());
        // What the other one has of its own stays, and its changes to the rest go.
        let mut there = private();
        there.start_button = "windows".into();
        there.dnd = true;
        there.keys = vec![("search".into(), vec![])];
        there.place_item("status", Some((0, 0)));
        let copy = parse(&export(&c, false)).unwrap();
        assert_eq!(copy.left_out(), "");
        let got = copy.apply(&there);
        assert_eq!((&got.calendars, &got.weather_place, &got.updates, &got.tray_show, got.clipboard_days), (&there.calendars, &there.weather_place, &there.updates, &there.tray_show, 0));
        let p = private();
        let same = Config {
            weather_place: p.weather_place, weather_at: p.weather_at, calendars: p.calendars, limit_folders: p.limit_folders, limits_off: p.limits_off, tray_show: p.tray_show, tray_hide: p.tray_hide,
            tray_order: p.tray_order, start_image: p.start_image, airplane_off: p.airplane_off, updates: p.updates, clipboard_days: p.clipboard_days, quiet: p.quiet, search_remember: false, clipboard_skip_keys: false, disk_volume: p.disk_volume,
            network_adapter: p.network_adapter, gpu_card: p.gpu_card, screens: p.screens, ..c
        };
        assert_eq!(got, same);
        // Undo.
        assert_eq!(got.take_back(&there, &got), there);
    }

    #[test]
    fn a_whole_settings_file_loads_too() {
        let copy = parse(&private().to_toml()).unwrap();
        let said = copy.left_out();
        assert!(said.starts_with("Left as they are here: ") && copy.stays.iter().any(|x| x == "weather.place") && copy.stays.iter().filter(|x| *x == "[screen]").count() == 1 && !said.contains("calendar.example") && !said.contains("state"), "{said}");
        let got = copy.apply(&Config::default());
        assert_eq!((got.start_button.as_str(), got.start_image.as_str(), got.calendars.len()), ("hull", "", 0), "no empty picture");
    }

    #[test]
    fn from_an_older_and_a_newer_hull() {
        let now = Config { dnd: true, ..Config::default() };
        let old = parse("[look]\naccent = \"#112233\"\n[topbar]\nleft = [\"bell\"]\n").unwrap();
        let c = old.apply(&now);
        assert_eq!((c.accent, c.dnd, c.zone_of("bell")), (0x112233, true, Some(0)), "the rest stays");
        assert_eq!(c.right, ["tray", "awake", "status"], "in one place");
        // The one for the other mode waits as it did.
        let mut two = now.clone();
        (two.follow_windows, two.look_dark, two.other_look.background) = (true, false, 0x101010);
        let c = old.apply(&two);
        assert_eq!((c.look_dark, c.accent, c.other_look), (false, 0x112233, two.other_look));
        let new = parse("[look]\naccent = \"#112233\"\ncorners = \"wavy\"\nglow = 0.5\n[topbar]\nleft = [\"app\", \"teapot\"]\n[keys]\nsearch = [\"Win+S\"]\nfly = [\"Win+F\"]\n[moon]\nphase = [\"full\"]\n").unwrap();
        let c = new.apply(&now);
        assert_eq!((c.accent, c.corners.as_str(), &c.left[..]), (0x112233, "soft", &["app".to_string()][..]));
        assert_eq!(new.left_out(), "This Hull does not know look.corners = \"wavy\", look.glow, all of topbar.left, keys.fly, moon.phase.");
    }

    #[test]
    fn a_broken_file_says_what_is_wrong() {
        for (text, why) in [
            ("", "no settings"),
            ("hello", "Line 1"),
            ("[look]\naccent = \"#112233", "Line 2"),
            ("[look]\naccent = #112233", "Line 2"),
            ("accent = \"#112233\"", "Line 1"),
            ("[look]\nglass = 1\nglass = 2", "Line 3"),
            ("[look]\n\n[look]", "Line 3"),
            ("[look]\nfont = [\"a\", b]", "Line 2"),
            ("[moon]\nphase = 1", "no settings"),
            ("{\"look\": 1}", "Line 1"),
        ] {
            let e = parse(text).unwrap_err();
            assert!(e.contains(why), "{text}: {e}");
        }
        let dir = std::env::temp_dir().join(format!("hull-copy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a copy.toml");
        save(&p, &export(&Config::default(), false)).unwrap();
        assert!(read(&p).is_ok_and(|c| c.left_out().is_empty() && c.apply(&Config::default()) == Config::default()));
        std::fs::write(&p, [0xFF, 0xFE, 0, 1]).unwrap();
        assert_eq!(read(&p).unwrap_err(), "It is not a text.");
        std::fs::write(&p, "#".repeat(MOST + 1)).unwrap();
        assert!(read(&p).unwrap_err().contains("too big") && read(&dir.join("none")).is_err());
        assert!(save(&super::super::path(), "").is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn values_are_checked() {
        for (s, k, v) in [("look", "font", r#""..\x""#), ("look", "font", r#""https://a""#), ("look", "glass", "101"), ("look", "accent", "\"red\""), ("dock", "hide_delay", "99999999999"), ("dock", "size", "\"huge\""), ("topbar", "tray", "\"x\""), ("dock", "apps", "\"true\""), ("search", "web", "\"https://evil.example/?q=\"")] {
            assert_eq!(checked(s, k, v), Some((None, false)), "{s}.{k} = {v}");
        }
        assert!(sized("wifi", true) && sized("wifi:m", true) && !sized("wifi:", true) && !sized("wifi:zz", true) && sized("cpu:l", false) && !sized("cpu", false) && !sized("nothing:s", true));
        // Every setting of the file is either taken along or named as left.
        let left = ["weather.place", "weather.at", "calendar.calendars", "limits.emails", "limits.folders", "limits.off", "dock.start_image", "dock.pinned", "search.pinned", "topbar.tray_show", "topbar.tray_hide", "topbar.tray_order", "clipboard.history", "clipboard.max_entries", "clipboard.keep_days", "clipboard.skip_keys", "search.remember", "popups.quiet", "items.disk_volume", "items.network_adapter", "items.gpu_card", "updates.automatic"];
        for (_, s, k, v) in lines(&Config::default().to_toml()) {
            let name = format!("{s}.{k}");
            assert!(checked(s, k, v).is_some_and(|c| c.1) != (left.contains(&name.as_str()) || s == "state"), "{name}");
        }
    }

    #[test]
    fn only_apps_that_are_here_are_pinned() {
        let text = r#"[dock]
pinned = ["Some.App_x!App", "Not.Here_x!App", "C:\\here.exe", "C:\\gone.exe", "\\\\evil\\share\\x.exe", "%USERPROFILE%\\mine.exe"]
[search]
pinned = ["C:\\here.exe", "some.app_X!App"]
"#;
        let app = |id: &str| Entry { name: "x".into(), target: crate::sys::apps::classify(id), is_app: true, link: None };
        let mut copy = parse_for(text, r"D:\bea").unwrap();
        copy.look_up(&[app("Some.App_x!App")], |p| matches!(p, r"C:\here.exe" | r"D:\bea\mine.exe"));
        let c = copy.apply(&Config { dock_pinned: vec!["old.exe".into()], ..Config::default() });
        assert_eq!(c.dock_pinned, ["Some.App_x!App", r"C:\here.exe", r"D:\bea\mine.exe"]);
        assert_eq!(c.search_pinned, ["some.app_X!App"]);
        assert_eq!(copy.left_out(), "4 pinned apps are not on this PC.");
        copy.look_up(&[], |_| false);
        assert_eq!(copy.apply(&Config { dock_pinned: vec!["old.exe".into()], ..Config::default() }).dock_pinned, ["old.exe"], "not an empty dock");
        let me = std::env::current_exe().unwrap().to_string_lossy().into_owned();
        assert!(is_here(&me) && !is_here(r"\\server\share\a.exe") && !is_here("C:\\") && !is_here(r"C:\x\..\a.exe") && !is_here(r"C:\no such.exe"));
    }

    #[test]
    fn everything_goes_back_but_what_is_the_users() {
        let mut c = private();
        (c.dock_pinned, c.search_pinned, c.keep_awake, c.accent) = (vec!["a.exe".into()], vec!["b".into()], true, 1);
        c.keys = vec![("search".into(), vec![])];
        let was = c.clone();
        reset(&mut c, false);
        assert_eq!((&c.dock_pinned, &c.search_pinned, &c.calendars, &c.limit_folders, c.keep_awake), (&was.dock_pinned, &was.search_pinned, &was.calendars, &was.limit_folders, true));
        // All the pages' resets together, which leave the calendars to this one, and each screen's own to its button on Layout.
        let mut pages = was.clone();
        for (p, ..) in crate::ui::settings::PAGES {
            reset_page(&mut pages, p);
        }
        pages.calendars = was.calendars.clone();
        pages.screens.clear();
        assert_eq!(c, pages);
        assert_eq!(c.take_back(&was, &c), was);
        reset(&mut c, true);
        assert_eq!(c, Config { keep_awake: true, airplane_off: was.airplane_off, ..Config::default() });
    }
}
