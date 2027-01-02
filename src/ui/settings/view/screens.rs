//! The choice above Layout's picture, and what can be changed for one screen.
use super::*;
use crate::ui::screens::layout;

pub(super) fn label(id: &str) -> &'static str {
    if id == "apps" { "Your apps" } else { model::item_label(id) }
}

impl Page<'_> {
    pub(super) fn screen_layout(&self) -> Option<layout::Layout> {
        let path = self.s.screen.as_ref()?;
        let d = layout::choices().into_iter().find(|d| d.path == *path)?;
        Some(layout::on(&d.rect))
    }

    pub(super) fn displays(&mut self, c: &mut Canvas, mut y: f32) -> f32 {
        let choices = layout::choices();
        let all = self.wide(y, 0.0);
        let mut x = all.x;
        let buttons = std::iter::once(("All screens", None)).chain(choices.iter().map(|d| (d.name.as_str(), Some(&d.path))));
        for (i, (name, path)) in buttons.enumerate() {
            let w = button_width(name).min(all.w);
            if x > all.x && x + w > all.right() {
                y += 36.0;
                x = all.x;
            }
            self.button(c, R::new(x, y, w, 30.0), name, Ctl::Display(i), path == self.s.screen.as_ref());
            x += w + 6.0;
        }
        y + 42.0
    }

    pub(super) fn one_screen(&mut self, c: &mut Canvas, mut y: f32) -> f32 {
        let Some(l) = self.screen_layout() else { return y };
        let options = ["Off", "Always", "At the edge", "For windows"];
        let width = seg_width(&options);
        let under = width + 90.0 > self.cw;
        let h = ROW + if under { UNDER } else { 0.0 };
        y += 8.0;
        c.card(self.wide(y, 2.0 * (h + LIP)), round::CARD, false, 0.0);
        y += LIP;
        for (dock, name, strip) in [(true, "Dock", l.dock), (false, "Top bar", l.bar)] {
            c.text(name, self.cx, y, self.cw, ROW, &name_text());
            let x = if under { self.cx } else { self.cx + self.cw - width };
            self.segmented(c, x, y + h - ROW / 2.0, &options, strip.choice(), |i| Ctl::Show(dock, i));
            y += h;
        }
        y += LIP + 10.0;
        let note = "At the edge hides it until you touch that edge. For windows hides it only while a window is in the way. Choose All screens to move items or change their size.";
        let f = Text::new(12.5, theme::muted()).wrap();
        let h = height(note, &f, self.cw);
        c.text(note, self.cx, y, self.cw, h + 2.0, &f);
        y += h + 14.0;
        // Beside the apps, the shelf can appear only during a drag. It has no tile in the picture.
        if l.dock.present && self.cfg.dock_shelf != "off" && self.cfg.zone_of("shelf").is_none() {
            let name = "Leave out the shelf";
            self.button(c, R::new(self.cx, y, button_width(name), 30.0), name, Ctl::Omit("shelf"), false);
            y += 40.0;
        }
        if !l.omit.is_empty() {
            c.text("Left out here · Click to put back", self.cx, y, self.cw, 24.0, &head_text());
            let ids = BAR_ITEMS.iter().map(|b| b.0).chain(["apps"]);
            let items: Vec<_> = ids.filter(|id| l.omit.contains(*id)).map(|id| (label(id).into(), icon::PLUS, Ctl::Omit(id))).collect();
            y = self.chips(c, &items, y + 30.0, None, true);
        }
        y
    }
}
