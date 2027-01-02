//! Notifications: a panel listing other apps' notifications (from Windows' own list), and new ones shown in a pop-up (see `popup`).
//!
//! The list is polled every 3 s on a worker, because the change event needs package identity (RustyFiles measured it).
//! Pop-ups: off beside Explorer unless `--banners` (Windows shows its own toasts there), always on in Shell mode, and
//! held back while Do not disturb is on. Tray balloons that programs send to Hull's tray host become notes too.
//!
//! Privacy: texts live in memory only, never in the log.

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::anim::{self, Cascade, Curve, Presence, Tween};
use super::draw::{self, R, Surface, Text, icon, round, theme};
use super::menu::{self, Entry, Mark};
use super::steps::{self, Step};
use super::{App, Mail, gdi, post_mail, with_app};
use crate::sys::notify::{self, Access, Toast};
use crate::sys::tray::Balloon;
use crate::util;

/// Notes shown so far, and the title of the last one (memory only; read by the self-test).
pub static BANNERS_SHOWN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
pub static LAST_BANNER: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

const W: f32 = 380.0;
const M: f32 = 28.0;
const PAD: f32 = 14.0;
const HEAD: f32 = 52.0;
const CARD: f32 = 52.0;
/// How far a notch of the wheel scrolls.
const WHEEL: f32 = 72.0;
const GAP: f32 = 8.0;
/// The buttons in the head.
const BUTTON: f32 = 28.0;
/// The picture on a card here.
const PIC: f32 = 32.0;
/// An app's icon on a notification, here and on the pop-up (DIPs).
pub const ICON: f32 = 42.0;

#[derive(Clone, Debug, Default)]
pub struct Item {
    /// Windows' id for it (0 for tray balloons and samples).
    pub id: u32,
    pub app: String,
    pub title: String,
    pub body: String,
    pub logo: Option<std::sync::Arc<crate::sys::image::Image>>,
    /// The app's ID, to find its tile on the dock ("" when not known).
    pub app_id: String,
    /// When it arrived, as Windows' 100-ns ticks since 1601 (0: not from Windows' list).
    pub when: i64,
    /// The program of a tray balloon, which has no app ID.
    pub exe: String,
    /// The one next step it offers (Hull's own only).
    pub step: Option<Step>,
}

impl Item {
    fn from_toast(t: &Toast) -> Item {
        Item { id: t.id, app: t.app.clone(), title: t.title.clone(), body: t.body.clone(), logo: t.logo.clone(), app_id: t.app_id.clone(), when: t.when, ..Default::default() }
    }

    /// What its app is silenced by: its ID, else its program. None for Hull's own, which were asked for (a timer, an
    /// appointment), and for one that does not say where it is from. Pure.
    pub fn sender(&self) -> Option<&str> {
        let id = if self.app_id.is_empty() { self.exe.as_str() } else { self.app_id.as_str() };
        (!id.is_empty() && !id.starts_with("Hull.")).then_some(id)
    }

    /// Its app was told to be quiet.
    fn is_quiet(&self) -> bool {
        self.sender().is_some_and(|s| super::quiet::is(&super::config::get(), s))
    }
}

/// Hull's own icon for the parts of Windows that send notifications without any.
fn own_icon(app_id: &str) -> Option<&'static str> {
    Some(match app_id {
        "Windows.SystemToast.AutoPlay" => icon::PLAY,
        "Windows.SystemToast.Bthprops" => icon::BLUETOOTH,
        "Windows.SystemToast.Usb.Notification" => icon::USB,
        "Windows.SystemToast.HelloFace" => icon::FACE,
        "Hull.timer" => icon::TIMER,
        "Hull.event" => icon::CALENDAR,
        "Hull.agent" => icon::AGENT,
        "Hull.limits" => icon::GAUGE,
        _ => return None,
    })
}

/// The picture on a notification: its app's logo, else an icon of ours, else the first letter of the app's name.
pub fn tile(c: &mut draw::Canvas, it: &Item, r: R) {
    const CORNER: f32 = 10.0;
    match (&it.logo, own_icon(&it.app_id)) {
        (Some(img), _) => c.logo_tile(img, r, CORNER),
        (None, Some(ic)) => c.icon_tile(ic, r, CORNER),
        (None, None) => c.letter_tile(&it.app, r, CORNER),
    }
}

/// A card in the list: where it is, its cross and its button (empty when it has none), and whose it is.
#[derive(Clone, Copy)]
struct Card {
    r: R,
    cross: R,
    step: R,
    id: u32,
}

pub struct Notif {
    pub panel: HWND,
    pub items: Vec<Item>,
    pub seen: Vec<u32>,
    pub first_poll: bool,
    pub access: Option<Access>,
    pub pres: Presence,
    /// The cards, one after the other as it opens.
    arrive: Cascade,
    /// Dismissed here: kept out of the list even when Windows refuses to remove them.
    dismissed: std::collections::HashSet<u32>,
    pub surf: Surface,
    clear: R,
    clear_hover: bool,
    /// The Do not disturb button.
    dnd: R,
    dnd_hover: bool,
    cards: Vec<Card>,
    hover_card: Option<u32>,
    /// The pointer is on that card's button.
    hover_step: bool,
    scroll: f32,
    origin: (i32, i32),
    anchor: super::screens::Anchor,
    /// The list's height and what of it shows (DIPs), for the scroll bar and dragging.
    list: (f32, f32),
    bar: R,
    /// A press on the list: where (pixels y), the scroll then, on the bar's thumb, and whether it has moved enough to scroll.
    drag: Option<(i32, f32, bool, bool)>,
    /// A card a finger pushes aside: which, how far (DIPs), and whether it has let go of it on its way off.
    carried: Option<(u32, Tween, bool)>,
}

impl Notif {
    pub fn create() -> Notif {
        let pc = gdi::register_class("HullNotifPanel", Some(panel_proc));
        let panel = draw::layered_popup(pc, WS_EX_TOPMOST);
        Notif {
            panel,
            items: Vec::new(),
            seen: Vec::new(),
            first_poll: true,
            access: None,
            pres: Presence::new(),
            arrive: Cascade::over(),
            dismissed: Default::default(),
            surf: Surface::new(panel),
            clear: R::default(),
            clear_hover: false,
            dnd: R::default(),
            dnd_hover: false,
            cards: Vec::new(),
            hover_card: None,
            hover_step: false,
            scroll: 0.0,
            origin: (0, 0),
            anchor: Default::default(),
            list: (0.0, 0.0),
            bar: R::default(),
            drag: None,
            carried: None,
        }
    }
}

static LOOK: crate::util::Bell = crate::util::Bell::new();

/// Windows' list may have changed (its own banner showed, the screen came on, the panel opens): it is read now.
pub fn look_now() {
    LOOK.ring();
}

/// Who says that there is a new notification.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Word {
    /// Windows itself (`notify::follow`).
    Windows,
    /// Its banner was heard to come with one.
    Banner,
    Nobody,
}

/// How long until the list is looked at again, unless something is heard before. Where Windows says when it changes, that is
/// only for whether Hull may still read it; else the look is what finds the notifications that come without a banner. While
/// the screen is off nobody sees one, and without access there is only that to look for. Pure.
fn pause(access: Access, screen_off: bool, word: Word) -> std::time::Duration {
    std::time::Duration::from_secs(match (access, screen_off, word) {
        (_, true, _) => 600,
        (Access::Allowed, _, Word::Banner) => 10,
        (Access::Allowed, _, Word::Nobody) => 3,
        _ => 30,
    })
}

/// How long Windows' word that no notification came is taken for it (seconds), once it was seen to tell of one, and before.
const SURE: [u64; 2] = [600, 120];

/// Follows Windows' notification list, and whether Hull may read it (the user can say so in Windows' settings at any time).
pub fn start_watcher() {
    super::spawn("hull-notify", || {
        // In the dark nobody waits for it: it is read when the screen comes on.
        let follows = notify::follow(|| {
            if !super::idle::screen_off() {
                look_now();
            }
        });
        post_mail(Mail::Log(format!("notifications: {}", if follows { "Windows tells of them" } else { "looked for" })));
        let mut access = None;
        let (mut newest, mut rung, mut heard) = (0, false, false);
        // The list as it was read last, and when that was; whether its texts may have changed since.
        let mut last: Option<(Vec<Toast>, std::time::Instant)> = None;
        let mut stale = false;
        // Windows' stamp before the look before this one, and how often there was a new notification that it had not told of.
        let (mut stamp, mut untold) = (notify::stamp(), 0);
        // It was seen to tell of one; and when the list itself was looked at last.
        let (mut proven, mut looked) = (false, std::time::Instant::now());
        loop {
            let now = notify::access();
            if access != Some(now) {
                access = Some(now);
                last = None;
                post_mail(Mail::Log(format!("notifications: access {now:?}")));
                post_mail(Mail::Access(now));
                if now != Access::Allowed {
                    post_mail(Mail::Toasts(Vec::new()));
                }
            }
            let mut news = false;
            if now == Access::Allowed {
                let before = notify::stamp();
                // Windows unpacks every notification for a look at them: one that nobody rang for is left out while the stamp is
                // the same, but for now and then.
                let word_kept = follows && untold == 0 && before == stamp && looked.elapsed().as_secs() < SURE[!proven as usize];
                if rung || stale || last.is_none() || !word_kept {
                    looked = std::time::Instant::now();
                    if let Ok(ids) = notify::ids() {
                        let latest = ids.iter().map(|i| i.1).max().unwrap_or(0);
                        news = latest > newest;
                        heard |= rung && newest > 0 && news;
                        if news && newest > 0 {
                            let told = notify::stamp() != stamp;
                            proven |= told;
                            untold += !told as u32;
                        }
                        newest = newest.max(latest);
                        stale |= rung;
                        let same = last.as_ref().is_some_and(|l| same_ones(&l.0, &ids));
                        // One that changes its text many times a second is not read as often.
                        let again = stale && last.as_ref().is_none_or(|l| !rung || l.1.elapsed().as_secs() >= 3);
                        let mut tell = rung;
                        if !same || again {
                            if let Ok(list) = notify::list() {
                                last = Some((list, std::time::Instant::now()));
                                stale = false;
                                tell = true;
                            }
                        }
                        // Whoever rang waits for it, also when nothing is new.
                        if let Some((list, _)) = last.as_ref().filter(|_| tell) {
                            post_mail(Mail::Toasts(list.clone()));
                        }
                    }
                }
                stamp = before;
            }
            let word = match (follows && untold < 2, heard) {
                (true, _) => Word::Windows,
                (_, true) => Word::Banner,
                _ => Word::Nobody,
            };
            // The banner can be a moment ahead of the list.
            let soon = now == Access::Allowed && (stale || rung && !news);
            rung = LOOK.wait(if soon { std::time::Duration::from_secs(1) } else { pause(now, super::idle::screen_off(), word) });
        }
    });
}

/// Whether these are the notifications of the list that was read. Pure.
fn same_ones(list: &[Toast], ids: &[(u32, i64)]) -> bool {
    list.len() == ids.len() && ids.iter().all(|i| list.iter().any(|t| (t.id, t.when) == *i))
}

pub fn on_access(a: Access) {
    with_app(|x| {
        // What was there before Hull could read it is not news.
        if a == Access::Allowed {
            x.notif.first_poll = true;
        }
        x.notif.access = Some(a);
        gdi::invalidate(x.notif.panel);
    });
}

fn notes_on(a: &App) -> bool {
    (a.opts.banners || a.mode == crate::sys::mode::Mode::Shell) && !a.quick.focus
}

/// Wheel turns the panel received, how far it is scrolled (DIPs), how many items it lists, and where "Clear all" is on
/// screen (pixels): read by the self-test.
pub static SCROLLED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
pub static SCROLL_Y: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
pub static ITEM_COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
pub static CLEAR_AT: std::sync::Mutex<(i32, i32)> = std::sync::Mutex::new((0, 0));

/// Fills the panel with `n` sample notifications (self-tests and screenshots: real ones never appear there).
pub fn load_samples(n: usize) {
    SAMPLES.store(true, std::sync::atomic::Ordering::SeqCst);
    with_app(|a| {
        a.notif.items = (0..n)
            .map(|i| Item { id: 9000 + i as u32, app: ["Calendar", "Mail", "Hull"][i % 3].into(), title: format!("Sample notification {}", i + 1), body: "Shown by a self-test.".into(), ..Default::default() })
            .collect();
        gdi::invalidate(a.notif.panel);
    });
}

/// Screenshot mode shows sample notifications: the watcher's real list must not replace them.
pub static SAMPLES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn on_list(list: Vec<Toast>) {
    if SAMPLES.load(std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let (new, on) = with_app(|a| {
        let new = if a.notif.first_poll { Vec::new() } else { notify::new_since(&a.notif.seen, &list) };
        a.notif.first_poll = false;
        let ids: Vec<u32> = list.iter().map(|t| t.id).collect();
        // Polled every few seconds: nothing to draw when the list is the same.
        let ours = steps::ours(&a.notif.items);
        let changed = a.notif.seen != ids || (a.notif.items.len() == ours.len()) != list.is_empty();
        a.notif.seen = ids;
        // Newest first, as Windows gives them; minus the ones dismissed here. Hull's own before them.
        let gone = &a.notif.dismissed;
        a.notif.items = ours.into_iter().chain(list.iter().filter(|t| !gone.contains(&t.id)).map(Item::from_toast)).collect();
        a.taskbar.toast_count = a.notif.items.len();
        if changed {
            super::taskbar::refresh_badges(a);
            gdi::invalidate(a.topbar.hwnd);
            gdi::invalidate(a.notif.panel);
        }
        (new, notes_on(a))
    })
    .unwrap_or_default();
    // A code to type in waits in the island, also while banners are off or held back.
    for t in &new {
        super::extras::on_note(&t.title, &t.body, &t.app);
    }
    if on {
        // A screenshot that waits on its card needs no words beside it.
        let shown = super::capture::just_shown();
        for t in new.into_iter().filter(|t| !(shown && t.app_id.starts_with(SNIPPING_TOOL))) {
            pop_up(Item::from_toast(&t));
        }
    }
}

pub fn banner_from_balloon(b: Balloon) {
    super::extras::on_note(&b.title, &b.text, &b.app);
    if with_app(|a| notes_on(a)).unwrap_or(false) {
        pop_up(Item { app: b.app, title: b.title, body: b.text, exe: b.exe, ..Default::default() });
    }
}

/// Shows another app's notification, unless that app is to be quiet.
fn pop_up(item: Item) {
    if !item.is_quiet() {
        super::popup::note(item);
    }
}

pub fn toggle_panel() {
    super::autohide::wake();
    let Some(open) = with_app(|a| a.notif.pres.open) else { return };
    if open {
        close(true);
        return;
    }
    look_now();
    let hwnd = with_app(|a| a.notif.panel).unwrap_or_default();
    super::close_popups_except(hwnd);
    let at = super::screens::panel_anchor(&["bell"]);
    with_app(|a| {
        let n = &mut a.notif;
        n.scroll = 0.0;
        n.drag = None;
        n.pres.show(true);
        n.arrive = Cascade::begin(40);
        // At the bell (top right, where it sits by default), else where it was opened from.
        n.anchor = at;
        render(a);
    });
    draw::show(hwnd, true, true);
    crate::sys::tasks::activate(hwnd);
    with_app(|a| gdi::invalidate(a.topbar.hwnd));
}

/// Draws it once, unseen (see `warm`).
pub fn warm(a: &mut App) {
    if a.notif.pres.open || !a.notif.pres.gone() {
        return;
    }
    a.notif.pres.show(false);
    render(a);
    a.notif.pres.hide(false);
    render(a);
}

pub fn close(animate: bool) {
    with_app(|a| {
        if !a.notif.pres.open {
            return;
        }
        a.notif.pres.hide(animate);
        gdi::invalidate(a.notif.panel);
        gdi::invalidate(a.topbar.hwnd);
    });
}

/// The list's full height for `n` notifications (DIPs).
fn list_h(n: usize) -> f32 {
    if n == 0 { 118.0 } else { n as f32 * (CARD + GAP) - GAP }
}

/// The panel's height (DIPs): the whole list, up to about two thirds of the screen; beyond that it scrolls.
fn panel_h(n: usize, s: &windows::Win32::Foundation::RECT, scale: f32) -> f32 {
    let max_h = ((s.bottom - s.top) as f32 / scale * 0.68).max(260.0);
    (HEAD + list_h(n) + PAD).min(max_h)
}

fn render(a: &mut App) {
    let quiet = a.quick.focus;
    let n = &mut a.notif;
    let hwnd = n.panel;
    if n.pres.gone() {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        if n.surf.w > 0 {
            n.surf.rest();
        }
        return;
    }
    n.surf.go_to(&n.anchor.screen);
    let items = n.items.clone();
    let list_h = list_h(items.len());
    let h = panel_h(items.len(), &n.anchor.screen, n.surf.scale);
    let view = h - HEAD - PAD;
    n.scroll = n.scroll.clamp(0.0, (list_h - view).max(0.0));
    n.list = (list_h, view);
    let dragging_bar = n.drag.is_some_and(|d| d.2);
    let mut bar = R::default();
    let scroll = n.scroll;
    let access = n.access;
    let arrive = n.arrive;
    let k = n.pres.t.value();
    let hover = n.clear_hover;
    let hover_card = n.hover_card;
    // A finger rests on nothing, so what a pointer would find by that shows.
    let touched = super::touch::used();
    let carried = n.carried.as_ref().map(|c| (c.0, c.1.value()));
    let hover_step = n.hover_step;
    let mut cards = Vec::new();
    let mut clear = R::default();
    let mut dnd = R::default();
    let dnd_hover = n.dnd_hover;
    // Placed each time: shorter or taller as notifications come and go, it keeps its distance from its bar.
    let (px, py) = n.anchor.place(n.surf.px(W), n.surf.px(h), n.surf.px(super::screens::GAP));
    n.origin = (px - n.surf.px(M), py - n.surf.px(M));
    let (ox, oy) = n.anchor.origin(W, h, M);
    let (tx, ty) = n.anchor.toward(anim::SLIDE * (1.0 - k));
    n.surf.draw(W + M * 2.0, h + M * 2.0, |c| {
        let sc = anim::grow(k);
        c.with_transform(sc, ox, oy, tx, ty, |c| {
            c.panel(M, M, W, h, draw::round::PANEL);
            let x0 = M + PAD;
            let inner = W - PAD * 2.0;
            let by = M + (HEAD - BUTTON) / 2.0;
            if !items.is_empty() {
                let t = Text::label().color(if hover { theme::text() } else { theme::muted() }).center();
                let cw = draw::measure("Clear all", &t) + 20.0;
                clear = R::new(M + W - PAD - cw, by, cw, BUTTON);
                c.card(clear, round::ROW, hover, 0.0);
                c.text("Clear all", clear.x, clear.y, clear.w, clear.h, &t);
            }
            // Do not disturb, beside it: nothing pops up while it is on, and everything still lands here.
            {
                let col = if quiet { theme::on_accent() } else if dnd_hover { theme::text() } else { theme::muted() };
                let t = Text::label().color(col);
                let tw = draw::measure("Do not disturb", &t);
                let right = if items.is_empty() { M + W - PAD } else { clear.x - 6.0 };
                dnd = R::new(right - tw - 36.0, by, tw + 36.0, BUTTON);
                if quiet {
                    c.rrect(dnd.x, dnd.y, dnd.w, dnd.h, round::ROW, theme::accent().alpha(if dnd_hover { 0.88 } else { 1.0 }));
                } else {
                    c.card(dnd, round::ROW, dnd_hover, 0.0);
                }
                c.icon(if quiet { icon::DND_F } else { icon::DND }, dnd.x + 15.0, dnd.cy(), 13.0, col, 1.8);
                c.text("Do not disturb", dnd.x + 26.0, dnd.y, tw + 4.0, dnd.h, &t);
            }
            let room = dnd.x - x0 - 12.0;
            let title = if draw::measure("Notifications", &Text::title()) <= room { Text::title() } else { Text::strong() };
            c.text("Notifications", x0 + 4.0, M, room, HEAD, &title);
            let top = M + HEAD;
            if items.is_empty() {
                let cy = top + 30.0;
                c.knob(M + W / 2.0, cy, 22.0, theme::fill(), None);
                c.icon(icon::BELL, M + W / 2.0, cy, 20.0, theme::muted(), 1.7);
                c.text("No notifications", M, cy + 30.0, W, 20.0, &Text::body().center());
                let sub = match access {
                    Some(Access::Allowed) | None => "You're all caught up.",
                    _ => "Hull can't read notifications: allow it under Settings › Privacy › Notifications.",
                };
                c.text(sub, M + 24.0, cy + 50.0, W - 48.0, 34.0, &Text::caption().center().wrap());
                return;
            }
            c.scrolled(R::new(M, top, W, view), scroll, list_h - view - scroll, |c| {
                let mut y = top - scroll;
                for (i, it) in items.iter().enumerate() {
                    // Only what is in view takes its turn.
                    let come = arrive.of(i.saturating_sub((scroll / (CARD + GAP)) as usize));
                    if y + CARD >= top && y <= top + view {
                        let r = R::new(x0, y, inner, CARD);
                        let over = hover_card == Some(it.id);
                        // Pushed aside by a finger, it fades as it goes.
                        let aside = carried.filter(|x| x.0 == it.id).map_or(0.0, |x| x.1);
                        let step = it.step.as_ref().map(|s| (s, steps::place(s, r, BUTTON)));
                        let right = step.as_ref().map_or(r.right(), |s| s.1.x);
                        let x = R::new(right - 30.0, r.cy() - 11.0, 22.0, 22.0);
                        c.with_transform(1.0, 0.0, 0.0, aside, (1.0 - come) * 14.0, |c| c.veiled(come * (1.0 - aside.abs() / W).clamp(0.0, 1.0), |c| {
                            c.card(r, round::CARD, over, 0.0);
                            let pic = R::new(r.x + 10.0, r.cy() - PIC / 2.0, PIC, PIC);
                            tile(c, it, pic);
                            // Dismiss (on hover).
                            if over || touched {
                                c.knob(x.cx(), x.cy(), 11.0, theme::fill_hover().alpha(1.6), None);
                                c.icon(icon::CLOSE, x.cx(), x.cy(), 11.0, theme::text_2(), 1.8);
                            }
                            if let Some((s, b)) = &step {
                                steps::draw(c, s, *b, over && hover_step);
                            }
                            // Its title with the app's name at the end of that line, and under them one line of the rest.
                            let tx = pic.right() + 11.0;
                            let end = if over || touched { x.x - 6.0 } else { right - 12.0 };
                            let at = Text::caption();
                            let aw = if over || touched || step.is_some() || it.app.is_empty() { 0.0 } else { (draw::measure(&it.app, &at) + 1.0).min(110.0) };
                            let (ty, tall) = if it.body.is_empty() { (r.y, r.h) } else { (r.y + 6.0, 22.0) };
                            c.text(&it.title, tx, ty, end - tx - aw - if aw > 0.0 { 10.0 } else { 0.0 }, tall, &Text::strong());
                            if aw > 0.0 {
                                c.text(&it.app, end - aw, ty, aw, tall, &at.right());
                            }
                            c.text(it.body.lines().next().unwrap_or(""), tx, r.y + 24.5, end - tx, 22.0, &Text::detail());
                        }));
                        if y >= top - 1.0 {
                            cards.push(Card { r, cross: super::touch::roomy(x), step: step.map(|s| s.1).unwrap_or_default(), id: it.id });
                        }
                    }
                    y += CARD + GAP;
                }
            });
            // A scroll bar when the list is longer than the panel: a thin thumb at the right, wider while held.
            if list_h > view + 0.5 {
                let th = (view * view / list_h).max(28.0);
                let ty = top + (view - th) * (scroll / (list_h - view));
                let w = if dragging_bar { 5.0 } else { 3.0 };
                bar = R::new(M + W - 9.0, ty, 8.0, th);
                c.rrect(M + W - 4.5 - w / 2.0, ty + 2.0, w, th - 4.0, w / 2.0, if dragging_bar { theme::muted() } else { theme::pale() });
            }
        });
    });
    n.clear = clear;
    n.dnd = dnd;
    n.cards = cards;
    n.bar = bar;
    SCROLL_Y.store(n.scroll as u32, std::sync::atomic::Ordering::SeqCst);
    ITEM_COUNT.store(n.items.len(), std::sync::atomic::Ordering::SeqCst);
    if let Ok(mut at) = CLEAR_AT.lock() {
        // `clear` was laid out inside the opening transform; once open that transform is the identity.
        *at = (n.origin.0 + (clear.cx() * n.surf.scale) as i32, n.origin.1 + (clear.cy() * n.surf.scale) as i32);
    }
    n.surf.present(n.origin.0, n.origin.1, k);
    if n.pres.moving() || n.arrive.moving() || n.carried.as_ref().is_some_and(|c| !c.1.done()) {
        anim::frame(hwnd);
    }
    // It is where it was let go of to: off the list, or back in it.
    if let Some((id, _, off)) = n.carried.take_if(|c| c.1.done() && (c.2 || c.1.value() == 0.0)) {
        if off {
            super::ui_call(move || dismiss(Some(id)));
        }
    }
}

fn card_at(x: i32, y: i32) -> Option<u32> {
    with_app(|a| {
        let (dx, dy) = a.notif.surf.dip(x, y);
        a.notif.cards.iter().find(|c| c.r.contains(dx, dy)).map(|c| c.id)
    })
    .flatten()
}

/// What there is to press, for the controller: the buttons, and the cards that show whole.
pub fn spots(a: &App) -> Vec<super::pad::Spot> {
    let n = &a.notif;
    let spot = |r: R, what: &str| super::pad::Spot::new(n.panel, n.origin, n.surf.scale, r, &what);
    let end = M + HEAD + n.list.1 + 1.0;
    // It begins on the newest one.
    let cards = n.cards.iter().filter(|c| c.r.bottom() <= end).map(|c| spot(c.r, &format!("card {}", c.id)));
    cards.chain([(n.dnd, "dnd"), (n.clear, "clear")].into_iter().filter(|b| b.0.w > 0.0).map(|b| spot(b.0, b.1))).collect()
}

/// Whether the list goes on past what shows, up or down, and that is what comes next: from the card at `was` there is none
/// at `to` (places in the window, pixels).
pub fn goes_on(a: &App, was: Option<(i32, i32)>, to: Option<(i32, i32)>, down: bool) -> bool {
    let n = &a.notif;
    let card = |p: Option<(i32, i32)>| p.is_some_and(|p| n.cards.iter().any(|c| { let (x, y) = n.surf.dip(p.0, p.1); c.r.contains(x, y) }));
    let more = if down { n.scroll < n.list.0 - n.list.1 - 0.5 } else { n.scroll > 0.5 };
    more && card(was) && !card(to)
}

/// The one there goes off the list.
pub fn dismiss_at(at: (i32, i32)) {
    if let Some(id) = card_at(at.0, at.1) {
        dismiss(Some(id));
    }
}

/// What a finger does at a place of the panel.
pub fn feel(x: i32, y: i32) -> super::touch::Feel {
    use super::touch::{Does, Feel, Hold};
    let list = Feel::list(WHEEL);
    if card_at(x, y).is_some() { Feel { across: Does::Card, ..list }.held(Hold::Menu) } else { list }
}

/// A finger that landed at (`x`, `y`) has pushed the card there this far aside (DIPs).
pub fn carry((x, y): (i32, i32), by: f32) {
    let id = card_at(x, y);
    with_app(|a| {
        let n = &mut a.notif;
        if n.carried.as_ref().is_none_or(|c| c.2 || !c.1.done()) {
            n.carried = id.map(|id| (id, Tween::new(0.0), false));
        }
        if let Some(c) = &mut n.carried {
            c.1.set(by);
        }
        gdi::invalidate(n.panel);
    });
}

/// Whether a card let go of `by` DIPs aside at `v` DIPs a second goes: far enough, or thrown the same way. Pure.
fn goes(by: f32, v: f32) -> bool {
    by.abs() > W * 0.35 || by.abs() > 24.0 && v.abs() > 500.0 && v.signum() == by.signum()
}

/// The finger lifted, that fast (DIPs a second).
pub fn let_go(v: f32) {
    with_app(|a| {
        let n = &mut a.notif;
        let Some(c) = &mut n.carried else { return };
        let by = c.1.value();
        c.2 = goes(by, v);
        if c.2 { c.1.to(W.copysign(by), 160, Curve::Out) } else { c.1.to(0.0, 260, Curve::Settle) }
        gdi::invalidate(n.panel);
    });
}

/// What a click on a notification brings up. Pure.
#[derive(Debug, PartialEq)]
pub enum Opens {
    /// A window of the app (index into the windows given).
    Window(usize),
    /// An "All apps" entry (index into the index given).
    Entry(usize),
    /// The app by its ID alone, through the shell.
    Id(String),
    Nothing,
}

/// Which window, else which app, a notification from `app_id` / `app` (its display name) belongs to. `windows` gives
/// each open window's program, app ID and the name its app goes by. Pure.
pub fn what_opens(app_id: &str, app: &str, windows: &[(Option<String>, Option<String>, String)], index: &[crate::sys::apps::Entry]) -> Opens {
    use crate::sys::apps::Target;
    if app_id.is_empty() && app.is_empty() {
        return Opens::Nothing;
    }
    if let Some(i) = windows.iter().position(|(exe, id, name)| super::pins::note_is_from(app_id, app, exe.as_deref(), id.as_deref(), name)) {
        return Opens::Window(i);
    }
    let by_id = (!app_id.is_empty())
        .then(|| {
            index.iter().position(|e| {
                e.is_app
                    && match &e.target {
                        Target::Packaged(id) | Target::Shell(id) => id.eq_ignore_ascii_case(app_id),
                        Target::Path(p) => p.eq_ignore_ascii_case(app_id),
                    }
            })
        })
        .flatten();
    if let Some(i) = by_id.or_else(|| (!app.is_empty()).then(|| index.iter().position(|e| e.is_app && e.name.eq_ignore_ascii_case(app))).flatten()) {
        return Opens::Entry(i);
    }
    if !app_id.is_empty() {
        return Opens::Id(app_id.to_string());
    }
    Opens::Nothing
}

/// A notification clicked (a banner, a corner card or the panel's card): its app comes forward (a window of it, else
/// it starts) and the notification is dismissed. For one that no app can be found for, Hull says so and leaves it: returns
/// false.
pub fn open(item: &Item) -> bool {
    // Hull's own.
    match item.app_id.as_str() {
        // Seen: that is all there is to it.
        "Hull.timer" | "Hull.agent" => {
            take_out(item.id);
            return true;
        }
        // Its call is still to be joined: it stays in the panel.
        "Hull.event" => {
            close(false);
            super::calendar::open();
            return true;
        }
        "Hull.limits" => {
            super::quick::toggle_detail("limits");
            return true;
        }
        _ => {}
    }
    let own = super::pins::own_exe();
    let found = with_app(|a| {
        let windows: Vec<(Option<String>, Option<String>, String)> = a
            .taskbar
            .tasks
            .iter()
            .map(|t| {
                // A window says whose it is only some time after it opens: asked again when it had not.
                let id = a.taskbar.app_ids.get(&(t.hwnd.0 as isize)).cloned().flatten().or_else(|| crate::sys::tasks::app_id(t.hwnd));
                let key = super::pins::key_of(t.exe.as_deref(), id.as_deref(), &own);
                let name = key.as_deref().map(|k| super::pins::name(k, &a.index)).unwrap_or_default();
                (t.exe.clone(), id, name)
            })
            .collect();
        match what_opens(&item.app_id, &item.app, &windows, &a.index) {
            Opens::Window(i) => Some(Ok(a.taskbar.tasks[i].hwnd)),
            Opens::Entry(i) => Some(Err(Some(a.index[i].clone()))),
            Opens::Id(_) => Some(Err(None)),
            Opens::Nothing => None,
        }
    })
    .flatten();
    let ok = match found {
        None => false,
        Some(Ok(h)) => {
            // Of several, the one used last.
            crate::sys::tasks::activate(super::taskbar::latest_of_app(h));
            true
        }
        Some(Err(Some(entry))) => {
            super::opening::entry(entry);
            true
        }
        Some(Err(None)) => {
            super::opening::target(crate::sys::apps::classify(&item.app_id));
            true
        }
    };
    if ok {
        done(item);
    } else {
        super::island::hint(icon::WARN, "This notification does not say which app it is from");
    }
    ok
}

/// What a notification was about has opened: the panel closes and the notification goes.
fn done(item: &Item) {
    close(false);
    if item.id != 0 {
        dismiss(Some(item.id));
    }
}

/// Windows' Snipping Tool: its notifications are about the screenshot just taken.
const SNIPPING_TOOL: &str = "Microsoft.ScreenSketch_";

const OPEN_PICTURE: u32 = 1;
const KEEP_QUIET: u32 = 2;
const SPEAK_AGAIN: u32 = 3;

/// What a right click on a notification offers. `quiet`: its app is silenced already. Pure.
fn choices(item: &Item, quiet: bool) -> Vec<Entry> {
    let mut v = Vec::new();
    if item.app_id.starts_with(SNIPPING_TOOL) {
        v.push(Entry::item(OPEN_PICTURE, icon::PENCIL, "Open the picture"));
    }
    if item.sender().is_some() {
        v.push(if quiet { Entry::item(SPEAK_AGAIN, icon::BELL, "Show its pop-ups again") } else { Entry::item(KEEP_QUIET, icon::DND, "Keep this app quiet") });
    }
    v
}

/// A right click on a notification, in its pop-up or in the panel: its menu, at the pointer. `opened` runs when what it is
/// about has come up, `closed` however the menu closes (before that). False: there is nothing to offer.
pub fn menu(item: Item, opened: impl FnOnce() + 'static, closed: impl FnOnce() + 'static) -> bool {
    let rows = choices(&item, item.is_quiet());
    if rows.is_empty() {
        return false;
    }
    let mark = item.logo.clone().map(Mark::Logo).or_else(|| own_icon(&item.app_id).map(Mark::Icon));
    let name = if item.app.is_empty() { util::file_name(item.sender().unwrap_or_default()).to_string() } else { item.app.clone() };
    let (x, y) = gdi::pointer();
    let pick = {
        let name = name.clone();
        move |what| match what {
            OPEN_PICTURE => {
                if edit(&item) {
                    opened();
                }
            }
            _ => keep_quiet(&item, &name, what == KEEP_QUIET),
        }
    };
    menu::open((name, String::new(), mark), rows, menu::At::Point(x, y), pick, closed);
    true
}

/// From now on this notification's app only reaches the panel, or its pop-ups show again.
fn keep_quiet(item: &Item, name: &str, on: bool) {
    let Some(id) = item.sender() else { return };
    super::config::update(|c| super::quiet::set(c, id, name, on));
    super::settings::refresh();
    if on {
        super::popup::drop_those(Item::is_quiet);
    }
    super::island::hint(if on { icon::DND } else { icon::BELL }, if on { format!("{name} is quiet now") } else { format!("{name} shows its pop-ups again") });
}

/// Opens a screenshot's picture in Snipping Tool's editor (Snipping Tool alone when the picture was not saved). False:
/// nothing came up.
fn edit(item: &Item) -> bool {
    let Some(file) = screenshot_of(item.when) else { return open(item) };
    match crate::sys::apps::open_uri(&editor_address(&file.to_string_lossy())) {
        Ok(()) => {
            done(item);
            true
        }
        Err(e) => {
            crate::log!("notifications: {e}");
            open(item)
        }
    }
}

/// What opens a saved picture in Snipping Tool's editor: the address its own notifications carry, which Windows does not
/// hand on with them. (Opening the file with the app shows an empty window.) Pure.
fn editor_address(file: &str) -> String {
    let path: String = file.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    format!("ms-screensketch:edit?&filePath={path}&isTemporary=false&saved=true&source=Toast")
}

/// The saved screenshots, and when each was taken.
fn screenshots() -> Vec<(std::path::PathBuf, i64)> {
    let dir = crate::sys::apps::known_folder(&windows::Win32::UI::Shell::FOLDERID_Screenshots);
    dir.and_then(|d| std::fs::read_dir(d).ok())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| ["png", "jpg", "jpeg"].iter().any(|k| x.eq_ignore_ascii_case(k))))
        .filter_map(|e| Some((e.path(), ticks(e.metadata().ok()?.created().ok()?))))
        .collect()
}

/// When the latest one was taken (read by the self-test).
pub fn latest_screenshot() -> Option<i64> {
    screenshots().iter().map(|f| f.1).max()
}

/// The saved screenshot a notification that arrived at `when` is about.
fn screenshot_of(when: i64) -> Option<std::path::PathBuf> {
    let files = screenshots();
    nearest(&files.iter().map(|f| f.1).collect::<Vec<_>>(), when).map(|i| files[i].0.clone())
}

/// A time as Windows' 100-ns ticks since 1601.
fn ticks(t: std::time::SystemTime) -> i64 {
    const TO_1970: i64 = 116_444_736_000_000_000;
    t.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| TO_1970 + (d.as_nanos() / 100) as i64)
}

/// Which of the files made at these times a notification that arrived at `when` is about: the closest, at most ten seconds
/// apart (None: none of them is). Pure.
fn nearest(made: &[i64], when: i64) -> Option<usize> {
    const APART: u64 = 10 * 10_000_000;
    made.iter().map(|m| m.abs_diff(when)).enumerate().filter(|(_, d)| *d <= APART).min_by_key(|(_, d)| *d).map(|(i, _)| i)
}

/// Clears them all (the command line).
pub fn clear_all() {
    dismiss(None);
}

/// Takes one of Hull's own out of the panel (0: it is not in there).
pub fn take_out(id: u32) {
    if id != 0 {
        dismiss(Some(id));
    }
}

/// Dismisses one notification (`Some(id)`) or all: gone from the panel at once, and removed from Windows' list where it
/// allows that.
fn dismiss(one: Option<u32>) {
    let ids: Vec<u32> = with_app(|a| {
        let n = &mut a.notif;
        let ids: Vec<u32> = match one {
            Some(id) => vec![id],
            None => n.items.iter().map(|i| i.id).collect(),
        };
        n.dismissed.extend(ids.iter().copied().filter(|id| !steps::is_ours(*id)));
        n.items.retain(|i| !ids.contains(&i.id));
        a.taskbar.toast_count = n.items.len();
        gdi::invalidate(n.panel);
        gdi::invalidate(a.topbar.hwnd);
        super::taskbar::refresh_badges(a);
        ids
    })
    .unwrap_or_default();
    // Hull's own are nowhere else.
    let ids: Vec<u32> = ids.into_iter().filter(|id| !steps::is_ours(*id)).collect();
    if ids.is_empty() || SAMPLES.load(std::sync::atomic::Ordering::SeqCst) {
        return; // sample notifications: Windows' real list is never touched
    }
    super::spawn("hull-notify-clear", move || {
        let r = notify::clear_all(&ids);
        post_mail(Mail::Log(format!("notifications: removed {:?} of {} from Windows' list", r.map_err(|e| e.message()), ids.len())));
    });
}

unsafe extern "system" fn panel_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        super::WM_HULL_REDRAW => {
            gdi::redraw_taken(hwnd);
            with_app(render);
            LRESULT(0)
        }
        WM_NCHITTEST => draw::panel_hit(hwnd, lparam, M),
        WM_MOUSEMOVE => {
            let (x, y) = util::lparam_point(lparam);
            // Held: the list follows the pointer (the thumb, the other way round).
            let dragged = with_app(|a| {
                let n = &mut a.notif;
                let (y0, s0, thumb, moved) = n.drag?;
                let d = (y - y0) as f32 / n.surf.scale;
                if !moved && d.abs() < 5.0 {
                    return Some(false);
                }
                let (list, view) = n.list;
                n.scroll = if thumb { s0 + d * list / view.max(1.0) } else { s0 - d };
                n.drag = Some((y0, s0, thumb, true));
                Some(true)
            })
            .flatten();
            if dragged.is_some() {
                if dragged == Some(true) {
                    gdi::invalidate(hwnd);
                }
                return LRESULT(0);
            }
            let changed = with_app(|a| {
                let (dx, dy) = a.notif.surf.dip(x, y);
                let h = a.notif.clear.contains(dx, dy);
                let on = a.notif.cards.iter().find(|c| c.r.contains(dx, dy)).copied();
                let (card, step) = (on.map(|c| c.id), on.is_some_and(|c| c.step.contains(dx, dy)));
                let d = a.notif.dnd.contains(dx, dy);
                let c = h != a.notif.clear_hover || d != a.notif.dnd_hover || (card, step) != (a.notif.hover_card, a.notif.hover_step);
                a.notif.dnd_hover = d;
                a.notif.clear_hover = h;
                (a.notif.hover_card, a.notif.hover_step) = (card, step);
                c
            });
            if changed == Some(true) {
                gdi::invalidate(hwnd);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = util::lparam_point(lparam);
            with_app(|a| {
                let n = &mut a.notif;
                let (dx, dy) = n.surf.dip(x, y);
                let on_bar = n.bar.w > 0.0 && n.bar.x - 4.0 <= dx && dy >= n.bar.y && dy <= n.bar.bottom();
                n.drag = Some((y, n.scroll, on_bar, on_bar));
            });
            unsafe {
                windows::Win32::UI::Input::KeyboardAndMouse::SetCapture(hwnd);
            }
            gdi::invalidate(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = util::lparam_point(lparam);
            unsafe {
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture();
            }
            // A press that scrolled the list is not a click.
            let scrolled = with_app(|a| a.notif.drag.take().is_some_and(|d| d.3)).unwrap_or(false);
            gdi::invalidate(hwnd);
            if scrolled {
                return LRESULT(0);
            }
            let (on_clear, on_cross, on_step, card) = with_app(|a| {
                let (dx, dy) = a.notif.surf.dip(x, y);
                let on = a.notif.cards.iter().find(|c| c.r.contains(dx, dy));
                let card = on.and_then(|c| a.notif.items.iter().find(|i| i.id == c.id).cloned());
                (a.notif.clear.contains(dx, dy), on.is_some_and(|c| c.cross.contains(dx, dy)), on.is_some_and(|c| c.step.contains(dx, dy)), card)
            })
            .unwrap_or((false, false, false, None));
            let on_dnd = with_app(|a| {
                let (dx, dy) = a.notif.surf.dip(x, y);
                a.notif.dnd.contains(dx, dy)
            });
            if on_dnd == Some(true) {
                super::quick::run("dnd");
                gdi::invalidate(hwnd);
                return LRESULT(0);
            }
            if on_clear {
                dismiss(None);
            } else if let Some(it) = card {
                if on_cross {
                    dismiss(Some(it.id));
                } else if on_step {
                    steps::take(&it);
                } else {
                    open(&it);
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let (x, y) = util::lparam_point(lparam);
            let card = with_app(|a| {
                let (dx, dy) = a.notif.surf.dip(x, y);
                let id = a.notif.cards.iter().find(|c| c.r.contains(dx, dy))?.id;
                a.notif.items.iter().find(|i| i.id == id).cloned()
            })
            .flatten();
            if let Some(it) = card {
                // Closed, the panel has the keyboard again, unless something else took it.
                menu(it, || {}, || {
                    let back = with_app(|a| (a.notif.pres.open && unsafe { GetForegroundWindow() } == a.menu.hwnd).then_some(a.notif.panel)).flatten();
                    if let Some(h) = back {
                        crate::sys::tasks::activate(h);
                    }
                });
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = util::hiword(wparam.0) as i16 as f32;
            with_app(|a| {
                a.notif.scroll -= delta / 120.0 * WHEEL;
                SCROLLED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            });
            gdi::invalidate(hwnd);
            LRESULT(0)
        }
        WM_ACTIVATE => {
            // Not for a menu opened from here.
            let to = HWND(lparam.0 as *mut _);
            if util::loword(wparam.0) as u32 == WA_INACTIVE && with_app(|a| a.menu.hwnd != to).unwrap_or(true) {
                close(true);
            }
            LRESULT(0)
        }
        WM_KEYDOWN if wparam.0 == 0x1B => {
            close(false);
            LRESULT(0)
        }
        WM_KEYDOWN if matches!(wparam.0, 0x21..=0x24 | 0x26 | 0x28) => {
            // Page up / down, End, Home, arrows.
            with_app(|a| {
                let n = &mut a.notif;
                let page = (n.list.1 - 40.0).max(40.0);
                n.scroll = match wparam.0 {
                    0x21 => n.scroll - page,
                    0x22 => n.scroll + page,
                    0x23 => f32::MAX / 4.0,
                    0x24 => 0.0,
                    0x26 => n.scroll - (CARD + GAP),
                    _ => n.scroll + (CARD + GAP),
                };
            });
            gdi::invalidate(hwnd);
            LRESULT(0)
        }
        WM_CLOSE => {
            super::request_quit();
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::apps::{Entry, Target};

    #[test]
    fn the_list_is_read_less_often_when_windows_tells() {
        let s = |a, off, word| pause(a, off, word).as_secs();
        assert!(s(Access::Allowed, false, Word::Nobody) < s(Access::Allowed, false, Word::Banner));
        assert!(s(Access::Allowed, false, Word::Banner) < s(Access::Allowed, false, Word::Windows));
        assert!(s(Access::Allowed, true, Word::Nobody) > 60 && s(Access::Denied, true, Word::Nobody) > 60, "nobody is looking");
        for a in [Access::Allowed, Access::Denied, Access::Unspecified, Access::Unavailable] {
            assert!(s(a, false, Word::Windows) <= 60, "access given or taken later is noticed");
        }
    }

    #[test]
    fn a_card_goes_when_it_is_pushed_far_or_thrown() {
        assert!(goes(W * 0.4, 0.0) && goes(-W * 0.4, 0.0));
        assert!(goes(60.0, 900.0) && goes(-60.0, -900.0));
        assert!(!goes(60.0, 100.0) && !goes(60.0, -900.0), "slowly, or thrown back");
        assert!(!goes(10.0, 2000.0), "a tap that slid");
    }

    #[test]
    fn the_same_notifications_are_not_read_again() {
        let t = |id, when| Toast { id, when, app: String::new(), title: String::new(), body: String::new(), logo: None, app_id: String::new() };
        let list = [t(2, 20), t(1, 10)];
        assert!(same_ones(&list, &[(1, 10), (2, 20)]), "in any order");
        assert!(!same_ones(&list, &[(1, 10)]), "one went");
        assert!(!same_ones(&list, &[(1, 10), (3, 30)]), "another one");
        assert!(!same_ones(&list, &[(1, 10), (2, 30)]), "the same number again, for a new one");
        assert!(same_ones(&[], &[]));
    }

    fn entry(name: &str, target: Target) -> Entry {
        Entry { name: name.into(), target, is_app: true, link: None }
    }

    #[test]
    fn what_a_right_click_offers() {
        let of = |app_id: &str, exe: &str, quiet| {
            let item = Item { app_id: app_id.into(), exe: exe.into(), ..Default::default() };
            choices(&item, quiet).into_iter().map(|e| if let menu::Entry::Item { id, .. } = e { id } else { 0 }).collect::<Vec<_>>()
        };
        assert_eq!(of("Microsoft.ScreenSketch_8wekyb3d8bbwe!App", "", false), [OPEN_PICTURE, KEEP_QUIET], "the picture first");
        assert_eq!(of("Studio.App_abc!App", "", false), [KEEP_QUIET]);
        assert_eq!(of("Studio.App_abc!App", "", true), [SPEAK_AGAIN]);
        assert_eq!(of("", r"C:\Apps\tray.exe", false), [KEEP_QUIET], "a balloon, by its program");
        for own in ["Hull.timer", "Hull.event", "Hull.agent", "Hull.code", ""] {
            assert!(of(own, "", false).is_empty(), "{own}: asked for, or nobody to silence");
        }
    }

    #[test]
    fn a_screenshot_is_found_by_when_it_was_taken() {
        const S: i64 = 10_000_000;
        assert_eq!(nearest(&[100 * S, 160 * S, 163 * S], 164 * S), Some(2), "the closest");
        assert_eq!(nearest(&[100 * S, 160 * S], 101 * S), Some(0), "an older notification: its own");
        assert_eq!(nearest(&[100 * S], 130 * S), None, "not saved");
        assert_eq!(nearest(&[], 0), None);
        assert_eq!(editor_address(r"C:\Bilder\Bild ü&1.png"), "ms-screensketch:edit?&filePath=C%3A%5CBilder%5CBild%20%C3%BC%261.png&isTemporary=false&saved=true&source=Toast");
        let day = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1);
        assert_eq!(ticks(day), 116_444_736_010_000_000);
    }

    #[test]
    fn a_click_finds_the_window_then_the_app() {
        let wins = vec![
            (Some(r"C:\Apps\Discord\Discord.exe".to_string()), Some("com.squirrel.Discord.Discord".to_string()), "Discord".to_string()),
            (Some(r"C:\Windows\notepad.exe".to_string()), None, "Notepad".to_string()),
        ];
        let index = vec![entry("Mail", Target::Packaged("microsoft.windowscommunicationsapps_8wekyb3d8bbwe!microsoft.windowslive.mail".into())), entry("Slack", Target::Shell("com.squirrel.slack.slack".into()))];
        assert_eq!(what_opens("com.squirrel.Discord.Discord", "Discord", &wins, &index), Opens::Window(0), "a window of it");
        assert_eq!(what_opens("", "Notepad", &wins, &index), Opens::Window(1), "by name");
        assert_eq!(what_opens("com.squirrel.slack.slack", "Slack", &wins, &index), Opens::Entry(1), "not running: started");
        assert_eq!(what_opens("", "Mail", &wins, &index), Opens::Entry(0));
        assert_eq!(what_opens("Some.Other.App", "Other", &wins, &index), Opens::Id("Some.Other.App".into()), "through the shell");
        assert_eq!(what_opens("", "", &wins, &index), Opens::Nothing, "no app: nothing");
        assert_eq!(what_opens("", "Unknown", &wins, &index), Opens::Nothing);
    }
}
