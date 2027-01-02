//! The screens in use now, main first. Only device paths survive a change of screens.
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;
use windows::Win32::Foundation::RECT;

use crate::ui::config::{self, Config, Hide, Screen};
use crate::ui::{App, autohide, gdi, place_bars, settings, shelf, taskbar, with_app};

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub rect: RECT,
    pub path: String,
    pub name: String,
    pub main: bool,
}

impl Device {
    pub fn defaults(&self, c: &Config, dock: bool) -> bool {
        self.main || if dock { c.dock_all_monitors } else { c.bar_all_monitors }
    }

    /// Off, always out, until the edge is touched, or only for windows.
    pub fn choose(&self, c: &mut Config, dock: bool, choice: usize) {
        let default = self.defaults(c, dock);
        let shared = c.hiding(dock);
        let s = c.screens.entry(self.path.clone()).or_default();
        let (present, hide) = if dock { (&mut s.dock, &mut s.dock_hide) } else { (&mut s.bar, &mut s.bar_hide) };
        *present = (default != (choice != 0)).then_some(choice != 0);
        if choice != 0 {
            *hide = Hide::ALL.get(choice - 1).copied().filter(|h| *h != shared);
        }
        c.tidy_screens();
    }

    pub fn settings(&self, c: &Config) -> Screen {
        c.screens.get(&self.path).cloned().unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Strip {
    pub present: bool,
    pub empty: bool,
    pub hide: Hide,
}

impl Strip {
    pub fn shows(self) -> bool {
        self.present && !self.empty
    }

    pub fn fixed(self) -> bool {
        self.shows() && self.hide == Hide::Never
    }

    pub fn choice(self) -> usize {
        if !self.present { 0 } else { 1 + self.hide as usize }
    }

    pub fn smart(self) -> bool {
        self.shows() && self.hide == Hide::Windows
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub dock: Strip,
    pub bar: Strip,
    pub omit: Rc<BTreeSet<String>>,
}

impl Layout {
    fn for_device(d: &Device, c: &Config, s: Screen, shelf: bool, windows: impl FnOnce() -> bool) -> Self {
        let filtered = (!s.omit.is_empty()).then(|| c.without(&s.omit));
        let items = filtered.as_ref().unwrap_or(c);
        let shelf = shelf && !s.omit.contains("shelf");
        let empty = !shelf && (items.dock_is_empty() || items.dock_is_apps() && items.dock_pinned.is_empty() && !windows());
        Layout {
            dock: Strip { present: s.dock.unwrap_or_else(|| d.defaults(c, true)), empty, hide: s.dock_hide.unwrap_or_else(|| c.hiding(true)) },
            bar: Strip { present: s.bar.unwrap_or_else(|| d.defaults(c, false)), empty: items.bar_is_empty(), hide: s.bar_hide.unwrap_or_else(|| c.hiding(false)) },
            omit: Rc::new(s.omit),
        }
    }
}

thread_local! {
    static DEVICES: RefCell<Vec<Device>> = const { RefCell::new(Vec::new()) };
    static LAYOUTS: RefCell<Vec<(RECT, Layout)>> = const { RefCell::new(Vec::new()) };
    static GENERATION: Cell<u64> = const { Cell::new(0) };
}

pub fn choices() -> Vec<Device> {
    DEVICES.with_borrow(|ds| ds.iter().filter(|d| !d.path.is_empty()).cloned().collect())
}

pub fn on(rect: &RECT) -> Layout {
    LAYOUTS.with_borrow(|ls| ls.iter().find(|(r, _)| r == rect).map(|(_, l)| l.clone()).unwrap_or_default())
}

pub fn matching(keep: impl Fn(&Layout) -> bool) -> Vec<RECT> {
    LAYOUTS.with_borrow(|ls| ls.iter().filter(|(_, l)| keep(l)).map(|(r, _)| *r).collect())
}

pub fn any(test: impl Fn(&Layout) -> bool) -> bool {
    LAYOUTS.with_borrow(|ls| ls.iter().any(|(_, l)| test(l)))
}

pub fn extra_dock(c: &Config) -> bool {
    c.dock_all_monitors || DEVICES.with_borrow(|ds| ds.iter().skip(1).any(|d| c.screens.get(&d.path).is_some_and(|s| s.dock == Some(true))))
}

pub fn here_only(c: &Config) -> bool {
    c.dock_windows == "here" && extra_dock(c)
}

/// The main screen, too, follows shared settings when it is alone. Unknown or ambiguous targets
/// are never assigned another screen's settings, even if their size and position match.
fn identify(rects: &[RECT], names: &[(RECT, String, String)]) -> Vec<Device> {
    rects.iter().enumerate().map(|(i, rect)| {
        let named = names.iter().find(|n| n.0 == *rect && !n.1.is_empty() && rects.len() > 1)
            .filter(|n| names.iter().filter(|p| p.1 == n.1).count() == 1);
        let path = named.map(|n| n.1.clone()).unwrap_or_default();
        let mut name = named.map(|n| n.2.clone()).unwrap_or_default();
        if name.is_empty() { name = "Screen".into() }
        if i == 0 { name.push_str(" (main)") }
        else if name == "Screen" || names.iter().filter(|n| n.2 == name).count() > 1 { name.push_str(&format!(" {}", i + 1)) }
        Device { rect: *rect, path, name, main: i == 0 }
    }).collect()
}

/// The screens there are now, each with its path: at startup and when one comes, goes or changes. Asking takes far less than a
/// millisecond. While screens change, Windows may not have them all at first: they are asked for once more a little later,
/// and an answer for a desktop that is no longer there counts for nothing.
pub fn changed() {
    let generation = GENERATION.with(|g| { g.set(g.get() + 1); g.get() });
    let rects = gdi::monitors();
    let names = if rects.len() > 1 { crate::sys::monitors::devices() } else { Vec::new() };
    let known = rects.len() < 2 || names.len() >= rects.len();
    DEVICES.replace(identify(&rects, &names));
    settings::screens_changed();
    if known {
        return;
    }
    crate::ui::spawn("screen names", move || {
        std::thread::sleep(std::time::Duration::from_millis(350));
        let names = crate::sys::monitors::devices();
        crate::ui::ui_call(move || {
            if GENERATION.get() != generation { return }
            DEVICES.replace(identify(&rects, &names));
            settings::screens_changed();
            if with_app(refresh) == Some(true) {
                place_bars();
            }
        });
    });
}

/// Whether anything that affects a strip changed, including an apps-only dock becoming empty.
pub fn refresh(a: &mut App) -> bool {
    let c = config::get();
    let shelf = shelf::stays(a);
    let here = here_only(&c);
    let layouts: Vec<_> = DEVICES.with_borrow(|ds| {
        ds.iter().map(|d| {
            let windows = || taskbar::any_window(&a.taskbar, here.then_some(d.rect));
            (d.rect, Layout::for_device(d, &c, d.settings(&c), shelf, windows))
        }).collect()
    });
    config::set_empty(!layouts.iter().any(|(_, l)| l.dock.shows()), !layouts.iter().any(|(_, l)| l.bar.shows()));
    let changed = LAYOUTS.with_borrow(|ls| *ls != layouts);
    if changed {
        LAYOUTS.replace(layouts);
        a.taskbar.views[0].monitor = gdi::screen();
        a.topbar.views[0].monitor = gdi::screen();
        autohide::configure(a);
        gdi::invalidate(a.settings.hwnd);
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: RECT = RECT { left: 0, top: 0, right: 2880, bottom: 1800 };
    const SIDE: RECT = RECT { left: -3840, top: -360, right: 0, bottom: 1800 };

    fn pair() -> Vec<Device> {
        identify(&[MAIN, SIDE], &[(SIDE, "b".into(), "Same".into()), (MAIN, "a".into(), "Same".into())])
    }

    fn layout(d: &Device, c: &Config) -> Layout {
        Layout::for_device(d, c, d.settings(c), false, || true)
    }

    #[test]
    fn unplugged_alone_then_back_in_another_place() {
        let mut c = Config::default();
        let ds = pair();
        assert_ne!(ds[0].name, ds[1].name);
        ds[0].choose(&mut c, true, 0);
        ds[1].choose(&mut c, false, 3);
        c.screens.get_mut("b").unwrap().omit.insert("tray".into());
        assert!(!layout(&ds[0], &c).dock.present);
        let alone = identify(&[MAIN], &[(MAIN, "a".into(), "Same".into())]);
        assert!(alone[0].path.is_empty() && layout(&alone[0], &c).dock.fixed());
        let again = Config::parse(&c.to_toml());
        let ds = identify(&[MAIN, SIDE], &[(MAIN, "b".into(), "New".into()), (SIDE, "a".into(), "Other".into())]);
        let b = layout(&ds[0], &again);
        assert!(b.bar.smart() && b.omit.contains("tray"));
        assert!(!layout(&ds[1], &again).bar.present);
        assert!(!layout(&ds[1], &again).omit.contains("tray"));
        let unknown = identify(&[MAIN, SIDE], &[(MAIN, "a".into(), "One".into()), (SIDE, "a".into(), "Two".into())]);
        assert!(unknown.iter().all(|d| d.path.is_empty()));
    }

    #[test]
    fn presence_and_hiding_are_independent_of_the_other_bar_and_screen() {
        let mut c = Config::default();
        let ds = pair();
        ds[1].choose(&mut c, true, 2);
        let b = layout(&ds[1], &c);
        assert!(b.dock.shows() && !b.dock.fixed() && !b.dock.smart());
        assert_eq!(b.dock.choice(), 2);
        assert!(!b.bar.shows() && !b.bar.fixed());
        assert!(layout(&ds[0], &c).dock.fixed());
        c.bar_all_monitors = true;
        c.bar_auto_hide = true;
        c.bar_hide_for_windows = true;
        assert!(layout(&ds[1], &c).bar.smart());
        ds[1].choose(&mut c, false, 1);
        assert!(layout(&ds[1], &c).bar.fixed());
        assert!(layout(&ds[0], &c).bar.smart());
        ds[1].choose(&mut c, false, 3);
        ds[1].choose(&mut c, true, 1);
        ds[1].choose(&mut c, true, 0);
        assert!(c.screens.is_empty());
    }

    #[test]
    fn the_last_item_leaves_no_strip_and_a_moved_item_stays_out() {
        let mut c = Config { left: vec!["tray".into()], center: vec![], right: vec![], ..Default::default() };
        let ds = pair();
        c.screens.entry("a".into()).or_default().omit = ["tray", "apps", "start", "shelf"].map(String::from).into();
        let l = Layout::for_device(&ds[0], &c, ds[0].settings(&c), true, || true);
        assert!(!l.dock.shows() && !l.bar.shows());
        assert!(!l.dock.fixed() && !l.bar.fixed());
        assert!(ds.iter().map(|d| layout(d, &c)).all(|l| !l.dock.shows() && !l.bar.shows()));
        c.set_zone("tray", Some(6));
        assert!(!layout(&ds[0], &c).dock.shows());
        assert_eq!(c.zone_of("tray"), Some(6));
        c.set_zone("search", Some(6));
        assert!(layout(&ds[0], &c).dock.shows());
        c.set_zone("tray", None);
        c.set_zone("search", None);
        c.screens.get_mut("a").unwrap().omit.remove("apps");
        let apps_only = |windows| Layout::for_device(&ds[0], &c, ds[0].settings(&c), false, || windows).dock;
        assert!(!apps_only(false).shows() && apps_only(true).shows());
    }
}
