//! What plays, as an item on the bar and the dock: the song's cover, its title and who plays it, and the cover's rule that it
//! is never the one of the song before.

use std::cell::Cell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

use super::draw::{self, Canvas, R, Text, icon, theme};
use super::{App, anim, gdi};
use crate::sys::{image::Image, media};

/// What plays, for an item.
#[derive(Clone)]
pub struct Song {
    now: media::Now,
    cover: Option<Arc<Image>>,
    /// For how long it has been the one that plays, in seconds.
    since: f64,
    /// Each view draws its own item. A view that draws only the cover has no title to move.
    next: Cell<anim::Run>,
}

pub fn song(a: &App) -> Option<Song> {
    let now = a.quick.media.clone().filter(|m| !m.title.is_empty())?;
    // Nothing runs for somebody who wants nothing to move, nor while pictures are taken.
    let still = super::shots::active() || anim::reduced();
    let since = if still { f64::MAX } else { anim::clock() - a.quick.media_since };
    Some(Song { now, cover: a.quick.cover(), since, next: Cell::new(anim::Run::Over) })
}

/// From this height on the artist stands under the title; on a thinner bar beside it.
const TWO_LINES: f32 = 30.0;
/// Between the cover and the words.
const BESIDE: f32 = 8.0;
/// After the words.
const END: f32 = 10.0;
/// A button of the large size.
const BUTTON: f32 = 26.0;
const BUTTONS: f32 = BUTTON * 3.0 + 4.0;

fn title_t() -> Text {
    Text::new(12.0, theme::text_2()).w(500)
}

fn artist_t(high: f32) -> Text {
    Text::new(if high >= TWO_LINES { 10.5 } else { 12.0 }, theme::muted())
}

/// The cover's side in an item so high.
fn side(high: f32) -> f32 {
    high - if high >= TWO_LINES { 8.0 } else { 6.0 }
}

/// How long the title and the artist are, each no longer than it may be.
fn words(m: &media::Now, large: bool, high: f32) -> (f32, f32) {
    let most = if large { 220.0 } else { 180.0 };
    let title = (draw::measure(&m.title, &title_t()).ceil() + 1.0).min(most);
    // Beside a short title there is more room for who plays it.
    let left = if high >= TWO_LINES { most } else { most + 90.0 - title };
    let artist = if m.artist.is_empty() { 0.0 } else { (draw::measure(&m.artist, &artist_t(high)).ceil() + 1.0).min(left) };
    (title, artist)
}

/// The length of the item in its medium or large size, `high` across.
pub fn width(s: &Song, large: bool, high: f32) -> f32 {
    let (title, artist) = words(&s.now, large, high);
    let words = if high >= TWO_LINES {
        title.max(artist)
    } else if artist > 0.0 {
        title + BESIDE + artist
    } else {
        title
    };
    (high - side(high)) / 2.0 + side(high) + BESIDE + words + END + if large { BUTTONS } else { 0.0 }
}

/// Where the large size has the song before, pause, and the one after. Pure.
pub fn buttons(slot: R) -> [R; 3] {
    [0.0, 1.0, 2.0].map(|i| R::new(slot.right() - BUTTONS + i * BUTTON, slot.y, BUTTON, slot.h))
}

fn sign(m: &media::Now) -> &'static str {
    if m.playing { icon::PAUSE } else { icon::PLAY }
}

/// The cover, or a plain picture for a song without one; `veil`: the sign for what a press does lies over it.
fn draw_cover(c: &mut Canvas, s: &Song, r: R, round: f32, veil: bool) {
    match &s.cover {
        Some(img) => c.image(img, r, round, 1.0),
        None => {
            c.rrect(r.x, r.y, r.w, r.h, round, theme::fill_sel().alpha(1.3));
            if !veil {
                c.icon(icon::MUSIC, r.cx(), r.cy(), r.h * 0.56, theme::muted(), 1.8);
            }
        }
    }
    if veil {
        if s.cover.is_some() {
            c.rrect(r.x, r.y, r.w, r.h, round, theme::solid().alpha(0.62));
        }
        c.icon(sign(&s.now), r.cx(), r.cy(), (r.h * 0.5).clamp(11.0, 16.0), theme::text(), 1.9);
    }
}

/// The small size: the cover alone. Paused it says so; playing, the sign comes under the pointer.
pub fn draw_small(c: &mut Canvas, s: &Song, slot: R, round: f32, hover: bool) {
    let a = side(slot.w.min(slot.h));
    draw_cover(c, s, R::new(slot.cx() - a / 2.0, slot.cy() - a / 2.0, a, a), (round - 2.0).max(0.0), hover || !s.now.playing);
}

/// The medium and the large size. `hover`: the item, and one of the buttons for another song (true: the one after).
pub fn draw(c: &mut Canvas, s: &Song, slot: R, round: f32, large: bool, hover: (bool, Option<bool>)) {
    let m = &s.now;
    let a = side(slot.h);
    let pad = (slot.h - a) / 2.0;
    let cover = R::new(slot.x + pad, slot.y + pad, a, a);
    // The large one has the sign on a button of its own.
    draw_cover(c, s, cover, (round - 2.0).max(0.0), !large && (hover.0 || !m.playing));
    let x = cover.right() + BESIDE;
    let (title, artist) = words(m, large, slot.h);
    let quiet = artist_t(slot.h);
    if slot.h >= TWO_LINES && artist > 0.0 {
        let y = slot.cy() - 15.5;
        draw_title(c, s, R::new(x, y, title, 16.5));
        c.text(&m.artist, x, y + 16.0, artist, 14.5, &quiet);
    } else {
        draw_title(c, s, R::new(x, slot.y, title, slot.h));
        c.text(&m.artist, x + title + BESIDE, slot.y, artist, slot.h, &quiet);
    }
    if large {
        let [before, toggle, after] = buttons(slot);
        for (r, ic, size, hot, rest) in [(before, icon::PREV, 11.0, hover.1 == Some(false), theme::muted()), (toggle, sign(m), 13.0, hover.0, theme::text_2()), (after, icon::NEXT, 11.0, hover.1 == Some(true), theme::muted())] {
            c.icon(ic, r.cx(), r.cy(), size, if hot { theme::text() } else { rest }, 1.8);
        }
    }
}

/// A title too long for its room runs to its end once, and rests.
fn draw_title(c: &mut Canvas, s: &Song, r: R) {
    let t = title_t();
    let (by, next) = anim::run(draw::measure(&s.now.title, &t).ceil() + 1.0 - r.w, s.since);
    match next {
        anim::Run::Over => c.text(&s.now.title, r.x, r.y, r.w, r.h, &t),
        _ => c.text_run(&s.now.title, r.x, r.y, r.w, r.h, &t, by),
    }
    s.next.set(next);
}

const TIMER_RUN: usize = 0x504C;

/// After the items in `hwnd` were drawn: whether a title among them is running, and the window is to be drawn again at the next
/// frame. One that stands before it runs on gets a timer.
pub fn runs_on(song: &Song, hwnd: HWND) -> bool {
    match song.next.replace(anim::Run::Over) {
        anim::Run::Moves => true,
        anim::Run::Waits(s) => {
            unsafe { SetTimer(Some(hwnd), TIMER_RUN, (s * 1000.0) as u32 + 1, Some(run_on)) };
            false
        }
        anim::Run::Over => false,
    }
}

unsafe extern "system" fn run_on(hwnd: HWND, _: u32, id: usize, _: u32) {
    unsafe {
        let _ = KillTimer(Some(hwnd), id);
    }
    gdi::invalidate(hwnd);
}

// ------------------------------------------------------------------------------------------------------------- the cover

/// A picture that was given for a song.
#[derive(Clone, Debug, PartialEq)]
struct Seen {
    song: String,
    album: String,
    /// What tells this picture from others (None: there was none).
    print: Option<u64>,
}

/// Whether a picture is the song's own. Players tell of a new song first and of its cover a moment later: until then they give
/// the one of the song before. So the same picture for another song counts only if both are of one album, or when it is still
/// the same at a second look. Pure.
fn is_its_own(last: Option<&Seen>, new: &Seen, second_look: bool) -> bool {
    match last {
        Some(l) if l.song != new.song && l.print.is_some() && l.print == new.print => second_look || !new.album.is_empty() && l.album == new.album,
        _ => true,
    }
}

/// Reads the cover of what plays and has `post` called with the song and its cover, or with none while it is not sure. A worker.
pub fn look_for_cover(post: impl Fn(String, Option<Arc<Image>>)) {
    /// The newest look: an older one that still waits gives way to it.
    static LOOK: AtomicU32 = AtomicU32::new(0);
    static LAST: Mutex<Option<(Seen, Option<Arc<Image>>)>> = Mutex::new(None);
    let me = LOOK.fetch_add(1, Ordering::SeqCst) + 1;
    for second in [false, true] {
        if second {
            std::thread::sleep(std::time::Duration::from_millis(1500));
        }
        if LOOK.load(Ordering::SeqCst) != me {
            return;
        }
        let Some(c) = media::cover() else { return };
        let print = (!c.bytes.is_empty()).then(|| {
            let mut h = DefaultHasher::new();
            c.bytes.hash(&mut h);
            h.finish()
        });
        let new = Seen { song: c.song, album: c.album, print };
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if LOOK.load(Ordering::SeqCst) != me {
            return;
        }
        if !is_its_own(last.as_ref().map(|l| &l.0), &new, second) {
            post(new.song, None);
            continue;
        }
        // The one there is already is not decoded again.
        let img = match last.take() {
            Some((l, img)) if l.print == new.print => img,
            _ => crate::sys::image::decode(&c.bytes, 160),
        };
        post(new.song.clone(), img.clone());
        *last = Some((new, img));
        return;
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    fn seen(song: &str, album: &str, print: Option<u64>) -> Seen {
        Seen { song: song.into(), album: album.into(), print }
    }

    #[test]
    fn a_cover_is_never_the_one_of_the_song_before() {
        let last = seen("a", "one", Some(1));
        let own = |new: &Seen, second| is_its_own(Some(&last), new, second);
        // The next song with a cover of its own, without one, and with the old one still.
        assert!(own(&seen("b", "two", Some(2)), false));
        assert!(own(&seen("b", "two", None), false));
        assert!(!own(&seen("b", "two", Some(1)), false));
        assert!(!own(&seen("b", "", Some(1)), false));
        // It stays the same: then it is the same.
        assert!(own(&seen("b", "two", Some(1)), true));
        // One album has one cover. The same song again is no question.
        assert!(own(&seen("b", "one", Some(1)), false));
        assert!(own(&seen("a", "one", Some(1)), false));
        assert!(is_its_own(None, &seen("a", "", Some(1)), false));
        // Programs that say no album are not all of one.
        let none = seen("a", "", Some(1));
        assert!(!is_its_own(Some(&none), &seen("b", "", Some(1)), false));
        // Two songs without a cover.
        assert!(is_its_own(Some(&seen("a", "", None)), &seen("b", "", None), false));
    }

    pub(in crate::ui) fn playing(title: &str, artist: &str) -> Song {
        let now = media::Now { title: title.into(), artist: artist.into(), playing: true, at: None };
        Song { now, cover: None, since: f64::MAX, next: Cell::new(anim::Run::Over) }
    }

    #[test]
    fn a_title_moves_only_on_the_screen_that_drew_it() {
        let _held = draw::tests::LOOK.lock();
        let mut wide = playing("A long title that needs more room than it has", "");
        wide.since = 1.5;
        let narrow = wide.clone();
        draw::tests::pixels(1.0, |c| {
            draw_title(c, &wide, R::new(0.0, 0.0, 60.0, 20.0));
            draw_small(c, &narrow, R::new(0.0, 24.0, 32.0, 32.0), 4.0, false);
        });
        assert_eq!(narrow.next.get(), anim::Run::Over);
        assert_eq!(wide.next.get(), anim::Run::Moves);
    }

    #[test]
    fn the_item_is_as_long_as_what_it_says_and_no_longer_than_it_may() {
        let _held = draw::tests::LOOK.lock();
        let long = "A title that goes on and on and will not fit into any bar there is, whatever its size";
        draw::tests::pixels(1.0, |_| {
            for high in [24.0, 26.0, 38.0, 46.0] {
                for large in [false, true] {
                    let w = |t: &str, a: &str| width(&playing(t, a), large, high);
                    assert!(w("Song", "") < w("Evening song", ""));
                    assert!(w("Evening song", "Studio") >= w("Evening song", ""));
                    assert!(w(long, long) < 480.0, "{high} {large}: {}", w(long, long));
                    // Everything lies inside the slot, the buttons clear of the words.
                    let s = playing(long, long);
                    let slot = R::new(10.0, 0.0, width(&s, large, high), high);
                    let words = slot.right() - END - if large { BUTTONS } else { 0.0 };
                    assert!(!large || buttons(slot)[0].x >= words);
                    assert!(buttons(slot)[2].right() <= slot.right());
                }
            }
        });
    }
}
