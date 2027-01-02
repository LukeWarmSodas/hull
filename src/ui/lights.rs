//! The light under the pointer on the items of the bar and of the dock's ends. Within an island (a pill of the bar, an end of
//! the dock) it glides from item to item; to another island it does not fly: it goes out here and comes up there. What is
//! on an item (a number, an arrow) brightens with it.
//!
//! It knows what of the picture it touched, so that a move of the pointer draws that and nothing else.

use std::collections::HashMap;

use super::anim::{COMES, Curve, GLIDES, GOES, Tween};
use super::draw::R;
use super::topbar::Hit;

/// Where the light belongs: the island, the item, and its place in the picture (DIPs).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    pub island: usize,
    pub hit: Hit,
    pub at: R,
}

#[derive(Debug)]
struct Light {
    spot: Spot,
    /// How far its four sides still are from there (left, top, right, bottom).
    off: [Tween; 4],
    lit: Tween,
}

fn sides(r: R) -> [f32; 4] {
    [r.x, r.y, r.right(), r.bottom()]
}

impl Light {
    fn new(spot: Spot) -> Light {
        Light { spot, off: [Tween::new(0.0); 4], lit: Tween::new(0.0) }
    }

    fn seen(&self) -> R {
        let s = sides(self.spot.at);
        let [l, t, r, b] = std::array::from_fn(|i| s[i] + self.off[i].value());
        R::new(l, t, r - l, b - t)
    }

    fn go(&mut self, to: Spot) {
        // An item that moves takes its light along.
        if self.spot.hit != to.hit {
            let (was, is) = (sides(self.seen()), sides(to.at));
            for (i, off) in self.off.iter_mut().enumerate() {
                off.shift(was[i] - is[i]);
                off.to(0.0, GLIDES, Curve::Out);
            }
        }
        self.spot = to;
    }

    fn moving(&self) -> bool {
        !self.lit.done() || self.off.iter().any(|t| !t.done())
    }
}

#[derive(Default)]
pub struct Lights {
    all: Vec<Light>,
    /// How much what the pointer is on, and what it just was on, is brighter for it.
    warm: HashMap<Hit, Tween>,
    /// What of the picture had to do with them when it was drawn last.
    touched: Vec<R>,
}

impl Lights {
    /// The pointer is on `hover`, and the light belongs on `to` (none: what it is on has no light, or one of its own).
    pub fn follow(&mut self, hover: Option<Hit>, to: Option<Spot>) {
        if let Some(to) = to {
            match self.all.iter_mut().find(|l| l.spot.island == to.island) {
                // One that is going out turns back.
                Some(l) if l.lit.value() > 0.01 => l.go(to),
                // From nowhere it does not come flying in.
                Some(l) => *l = Light::new(to),
                None => self.all.push(Light::new(to)),
            }
        }
        for l in &mut self.all {
            let on = to.is_some_and(|t| t.island == l.spot.island);
            l.lit.to(if on { 1.0 } else { 0.0 }, if on { COMES } else { GOES }, Curve::Out);
        }
        self.all.retain(|l| l.lit.target() > 0.0 || !l.lit.done());
        if let Some(h) = hover {
            self.warm.entry(h).or_insert_with(|| Tween::new(0.0));
        }
        for (h, t) in &mut self.warm {
            let on = hover == Some(*h);
            t.to(if on { 1.0 } else { 0.0 }, if on { COMES } else { GOES }, Curve::Out);
        }
        self.warm.retain(|_, t| t.target() > 0.0 || !t.done());
    }

    /// The lights in an island, and how bright each is (0 to 1).
    pub fn of(&self, island: usize) -> impl Iterator<Item = (R, f32)> {
        self.all.iter().filter(move |l| l.spot.island == island).map(|l| (l.seen(), l.lit.value()))
    }

    /// How much brighter things are (0 to 1); what is not among them is not.
    pub fn warmth(&self) -> Vec<(Hit, f32)> {
        self.warm.iter().map(|(h, t)| (*h, t.value())).collect()
    }

    pub fn moving(&self) -> bool {
        self.all.iter().any(Light::moving) || self.warm.values().any(|t| !t.done())
    }

    /// The parts of the picture that are another than when it was drawn last, if nothing but the pointer moved. `hits`: where
    /// everything is.
    pub fn changed(&mut self, hits: impl Iterator<Item = (R, Hit)>) -> Vec<R> {
        // What was lit from side to side reaches into the next pixel.
        let lights = self.all.iter().map(|l| l.seen().inset(-1.0));
        let now: Vec<R> = lights.chain(hits.filter(|(_, h)| self.warm.contains_key(h)).map(|(r, _)| r)).collect();
        let was = std::mem::replace(&mut self.touched, now);
        apart(was.into_iter().chain(self.touched.iter().copied()))
    }
}

/// These places, with those that lie over each other put together. Pure.
fn apart(all: impl Iterator<Item = R>) -> Vec<R> {
    let mut out: Vec<R> = Vec::new();
    for mut r in all.filter(|r| r.w > 0.0 && r.h > 0.0) {
        while let Some(i) = out.iter().position(|o| o.x < r.right() && r.x < o.right() && o.y < r.bottom() && r.y < o.bottom()) {
            let o = out.swap_remove(i);
            let (x, y) = (o.x.min(r.x), o.y.min(r.y));
            r = R::new(x, y, o.right().max(r.right()) - x, o.bottom().max(r.bottom()) - y);
        }
        out.push(r);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::anim;
    use super::*;

    fn spot(island: usize, hit: Hit, x: f32, w: f32) -> Spot {
        Spot { island, hit, at: R::new(x, 4.0, w, 20.0) }
    }

    fn settle() {
        anim::later(150);
    }

    #[test]
    fn it_glides_within_an_island_and_not_to_another() {
        anim::later(0);
        let mut l = Lights::default();
        let (bell, search, sound) = (spot(1, Hit::Bell, 10.0, 30.0), spot(1, Hit::Search, 50.0, 60.0), spot(2, Hit::Sound, 400.0, 30.0));
        l.follow(Some(bell.hit), Some(bell));
        assert_eq!(l.of(1).next().unwrap().0, bell.at, "it comes up in its place");
        if anim::reduced() {
            // At once, as where nothing moves.
            assert!(!l.moving() && l.of(1).next().unwrap().1 == 1.0);
            l.follow(Some(search.hit), Some(search));
            assert!(!l.moving() && l.of(1).eq([(search.at, 1.0)]));
            l.follow(None, None);
            return assert!(l.all.is_empty() && l.warm.is_empty());
        }
        settle();
        assert!(!l.moving() && l.of(1).eq([(bell.at, 1.0)]), "nothing more to draw");
        l.follow(Some(search.hit), Some(search));
        let (at, lit) = l.of(1).next().unwrap();
        assert!(l.of(1).count() == 1 && (at.x - bell.at.x).abs() < 0.01 && lit == 1.0 && l.moving(), "from where it was: {at:?}");
        anim::later(40);
        assert!(l.of(1).next().is_some_and(|(r, _)| r.x > bell.at.x && r.x < search.at.x), "on its way");
        settle();
        assert!(l.of(1).eq([(search.at, 1.0)]) && !l.moving());
        // To another island: one goes out in its place, one comes up in its own.
        l.follow(Some(sound.hit), Some(sound));
        assert!(l.of(1).next().unwrap().0 == search.at && l.of(2).next().unwrap().0 == sound.at);
        settle();
        l.follow(Some(sound.hit), Some(sound));
        assert!(l.of(1).next().is_none() && l.of(2).eq([(sound.at, 1.0)]));
        // The item moves on the bar: its light with it, at once.
        let moved = Spot { at: R::new(420.0, 4.0, 30.0, 20.0), ..sound };
        l.follow(Some(moved.hit), Some(moved));
        assert!(l.of(2).eq([(moved.at, 1.0)]) && !l.moving());
        // The pointer leaves, and is back before it is dark.
        l.follow(None, None);
        assert!(l.moving() && l.all.len() == 1);
        l.follow(Some(moved.hit), Some(moved));
        settle();
        assert!(l.of(2).eq([(moved.at, 1.0)]));
        l.follow(None, None);
        settle();
        l.follow(None, None);
        assert!(l.all.is_empty() && l.warm.is_empty() && !l.moving());
    }

    #[test]
    fn a_move_draws_only_what_it_touches() {
        anim::later(0);
        let mut l = Lights::default();
        let (bell, sound) = (spot(1, Hit::Bell, 10.0, 30.0), spot(2, Hit::Sound, 400.0, 30.0));
        let hits = || [bell, sound].into_iter().map(|s| (s.at, s.hit)).chain([(R::new(600.0, 4.0, 30.0, 20.0), Hit::Search)]);
        let covers = |v: &[R], s: Spot| v.iter().any(|r| r.x <= s.at.x && r.right() >= s.at.right() && r.w < 40.0);
        l.follow(Some(bell.hit), Some(bell));
        let one = l.changed(hits());
        assert!(one.len() == 1 && covers(&one, bell), "{one:?}");
        l.follow(Some(sound.hit), Some(sound));
        let two = l.changed(hits());
        assert!(two.len() == 2 && covers(&two, bell) && covers(&two, sound), "where it was too: {two:?}");
        settle();
        l.follow(None, None);
        // (Where nothing moves it is gone at once.)
        if !anim::reduced() {
            l.changed(hits());
            settle();
            l.follow(None, None);
        }
        assert!(covers(&l.changed(hits()), sound), "the last of it is taken away");
        assert!(l.changed(hits()).is_empty());
    }

    #[test]
    fn places_over_each_other_are_one() {
        let r = |x: f32, w: f32| R::new(x, 0.0, w, 10.0);
        assert_eq!(apart([r(0.0, 10.0), r(20.0, 10.0), r(8.0, 14.0), r(50.0, 0.0)].into_iter()), [r(0.0, 30.0)]);
        assert_eq!(apart([r(0.0, 10.0), r(10.0, 10.0)].into_iter()).len(), 2);
    }
}
