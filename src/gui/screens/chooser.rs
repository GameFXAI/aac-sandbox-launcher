//! After signing in: the full-window choice between the launcher's two sides (firstrun.rs), and the PTS side's page.
//!
//! - The chooser: two big pictures side by side (tools/make_mode_art.py: the AA REPLAY art kit's arena and open-world
//!   loading screens), in greyscale; the one under the mouse comes to
//!   colour. A click picks that side and keeps it for the next start.
//! - PTS: the arena server. Its Play starts the game the way the status bar's Play does (the arena box at
//!   `core::DEFAULT_SERVER` runs the `pts` game package and puts every account straight into the arena), never with a
//!   replay or session the Library had lined up.
//! - Replay is the shell the launcher always had (Library, Community, Guild).

use crate::firstrun::Side;
use crate::gui::pictures::{self, Pair};
use crate::gui::theme::*;
use crate::gui::widgets::primary_button;
use crate::gui::{Action, App};
use eframe::egui::{self, Align2, Color32, CursorIcon, Painter, Rect, Sense, Shape, Stroke, pos2, vec2};

/// A rectangle filled left to right.
fn hgrad(p: &Painter, r: Rect, left: Color32, right: Color32) {
    let mut m = egui::Mesh::default();
    m.colored_vertex(r.left_top(), left);
    m.colored_vertex(r.right_top(), right);
    m.colored_vertex(r.left_bottom(), left);
    m.colored_vertex(r.right_bottom(), right);
    m.add_triangle(0, 1, 2);
    m.add_triangle(1, 2, 3);
    p.add(Shape::mesh(m));
}

/// The picture of a side: grey, with its colour brought in by `t` (0 grey .. 1 colour) and a slow push in.
fn side_picture(p: &Painter, pair: &Pair, r: Rect, t: f32, dim: f32) {
    let uv = pictures::cover(&pair.grey, r);
    let uv = Rect::from_center_size(uv.center(), uv.size() * (1.0 - 0.035 * t));
    let g = (255.0 * dim) as u8;
    p.add(egui::epaint::RectShape::filled(r, 0, Color32::from_gray(g)).with_texture(pair.grey.id(), uv));
    if t > 0.0 {
        let a = (255.0 * t * dim) as u8;
        p.add(egui::epaint::RectShape::filled(r, 0, Color32::from_rgba_premultiplied(a, a, a, (255.0 * t) as u8)).with_texture(pair.colour.id(), uv));
    }
}

/// Words on the chooser for a side: the small heading, the name and what is there.
fn words(side: Side) -> (&'static str, &'static str) {
    match side {
        Side::Pts => (
            "Public test arena",
            "Fight on the PTS server: every class at the level cap, any gear in one click, training dummies with damage numbers, and a coach for your combos.",
        ),
        Side::Replay => (
            "Your fights, again",
            "Your captures, what friends and your guild share, and every moment to jump back into, in the world itself.",
        ),
    }
}

/// The host of a server link, for saying where PTS is ("77-42-46-123.sslip.io").
pub fn host_of(link: &str) -> &str {
    let t = link.trim();
    let t = t.strip_prefix("https://").or_else(|| t.strip_prefix("http://")).unwrap_or(t);
    t.split('/').next().unwrap_or(t)
}

impl App {
    /// The full-window choice between PTS and Replay.
    pub(in crate::gui) fn chooser(&mut self, ui: &mut egui::Ui, area: Rect, act: &mut Option<Action>) {
        let p = ui.painter().clone();
        p.rect_filled(area, 0.0, Color32::from_rgb(6, 6, 8));
        // for screenshots: AAEMU_SANDBOX_HOVER=pts|replay shows that side as if under the mouse; none: neither, wherever
        // the mouse is
        let hover_env = std::env::var("AAEMU_SANDBOX_HOVER").unwrap_or_default();
        let forced = match hover_env.as_str() {
            "pts" => Some(Side::Pts),
            "replay" => Some(Side::Replay),
            _ => None,
        };
        let mid = area.center().x;
        let halves = [
            (Side::Pts, Rect::from_min_max(area.min, pos2(mid - 1.0, area.bottom()))),
            (Side::Replay, Rect::from_min_max(pos2(mid + 1.0, area.top()), area.max)),
        ];
        let resps: Vec<egui::Response> = halves.iter().map(|(s, r)| ui.interact(*r, ui.scope_id().with(("side", *s as u8)), Sense::click())).collect();
        let hot_side = if hover_env == "none" { None } else { halves.iter().zip(&resps).find(|(_, resp)| resp.hovered()).map(|((s, _), _)| *s).or(forced) };
        for ((side, r), resp) in halves.iter().zip(&resps) {
            let (side, r) = (*side, *r);
            let hot = hot_side == Some(side);
            let t = ui.ctx().animate_bool_with_time(ui.scope_id().with(("hot", side as u8)), hot, 0.3);
            // the other side steps back a little while one is lit
            let dim = if hot_side.is_some() && !hot { 0.62 } else { 0.82 + 0.18 * t };
            let pair = match side {
                Side::Pts => &self.pics.pts,
                Side::Replay => &self.pics.replay,
            };
            let pp = p.with_clip_rect(r);
            side_picture(&pp, pair, r, t, dim);
            // dark at the foot, for the words
            let foot = Rect::from_min_max(pos2(r.left(), r.top() + r.height() * 0.42), r.max);
            vgrad(&pp, foot, bg_a(0), Color32::from_rgba_premultiplied(5, 5, 7, 236));
            let top = Rect::from_min_max(r.min, pos2(r.right(), r.top() + 120.0));
            vgrad(&pp, top, Color32::from_rgba_premultiplied(5, 5, 7, 170), bg_a(0));

            let (head, sub) = words(side);
            let x = r.left() + 48.0;
            let wrap = (r.width() - 96.0).min(520.0);
            let sub_g = pp.layout(sub.into(), text_font(15.5), rgba(226, 222, 214, (190.0 + 60.0 * t) as u8), wrap);
            let name_g = pp.layout_no_wrap(side.name().into(), title_font(72.0), INK);
            let enter_h = 40.0;
            let mut y = r.bottom() - 48.0 - enter_h - 22.0 - sub_g.size().y - 12.0 - name_g.size().y - 26.0;
            let accent = if side == Side::Pts { GOLD } else { rgba(110, 220, 235, 255) };
            caps(&pp, pos2(x, y), head, if t > 0.01 { lerp_col(MUTED, accent, t) } else { MUTED });
            y += 26.0;
            let nh = name_g.size().y;
            pp.galley(pos2(x, y), name_g, INK);
            y += nh + 12.0;
            let sh = sub_g.size().y;
            pp.galley(pos2(x, y), sub_g, INK);
            y += sh + 22.0;
            // "Enter": an outline that fills as the side lights up
            let label = format!("Enter {}", side.name());
            let lg = pp.layout_no_wrap(label, medium_font(15.0), INK);
            let er = Rect::from_min_size(pos2(x, y), vec2(lg.size().x + 64.0, enter_h));
            pp.rect_filled(er, 20.0, rgba(accent.r(), accent.g(), accent.b(), (14.0 + 40.0 * t) as u8));
            pp.rect_stroke(er, 20.0, Stroke::new(1.2, lerp_col(rgba(255, 255, 255, 60), accent, t)), egui::StrokeKind::Inside);
            pp.galley(pos2(er.left() + 22.0, er.center().y - lg.size().y / 2.0), lg, INK);
            icon(&pp, pos2(er.right() - 22.0, er.center().y), 14.0, Icon::ChevronRight, lerp_col(MUTED, accent, t));
            // the side chosen last time
            if self.cfg.side == Some(side) {
                let g = pp.layout_no_wrap("Last time".into(), medium_font(12.0), INK);
                let c = Rect::from_min_size(pos2(r.left() + 28.0, r.top() + 26.0), vec2(g.size().x + 34.0, 28.0));
                pp.rect_filled(c, 14.0, rgba(10, 10, 12, 190));
                pp.rect_stroke(c, 14.0, Stroke::new(1.0, rgba(255, 255, 255, 40)), egui::StrokeKind::Inside);
                pp.circle_filled(pos2(c.left() + 15.0, c.center().y), 3.5, accent);
                pp.galley(pos2(c.left() + 25.0, c.center().y - g.size().y / 2.0), g, INK);
            }
            if resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if resp.clicked() {
                *act = Some(Action::ChooseSide(side));
            }
            if t > 0.0 && t < 1.0 {
                ui.ctx().request_repaint();
            }
        }
        // the seam between the two, and the question over both
        p.line_segment([pos2(mid, area.top()), pos2(mid, area.bottom())], Stroke::new(2.0, Color32::from_rgb(6, 6, 8)));
        let name = self.account_name();
        let q = p.layout_no_wrap(if name.is_empty() { "Where to?".into() } else { format!("Where to, {name}?") }, medium_font(15.0), INK);
        let qr = Rect::from_center_size(pos2(mid, area.top() + 40.0), vec2(q.size().x + 40.0, 36.0));
        p.rect_filled(qr, 18.0, rgba(8, 8, 10, 220));
        p.rect_stroke(qr, 18.0, Stroke::new(1.0, rgba(255, 255, 255, 34)), egui::StrokeKind::Inside);
        p.galley(qr.center() - q.size() / 2.0, q, INK);
    }

    /// The PTS side: the arena server, and its Play.
    pub(in crate::gui) fn pts_page(&mut self, ui: &mut egui::Ui, body: Rect, act: &mut Option<Action>) {
        let p = ui.painter().clone();
        let pad = 24.0;
        let pic = body.shrink(pad);
        pictures::draw(&p, &self.pics.pts_wide, pic, 16, Color32::from_gray(205));
        // dark from the left, where the words are, and along the foot for the tiles
        let left = Rect::from_min_max(pic.min, pos2(pic.left() + pic.width() * 0.68, pic.bottom()));
        hgrad(&p, left, Color32::from_rgba_premultiplied(7, 6, 6, 238), bg_a(0));
        let foot = Rect::from_min_max(pos2(pic.left(), pic.bottom() - 180.0), pic.max);
        vgrad(&p, foot, bg_a(0), Color32::from_rgba_premultiplied(7, 6, 6, 220));
        p.rect_stroke(pic, 16.0, Stroke::new(1.0, rgba(255, 255, 255, 22)), egui::StrokeKind::Inside);

        // the server, top left
        let (dot, text) = match &self.server_up {
            None => (MUTED, "Checking the PTS server…".to_string()),
            Some(Ok(name)) => (GREEN, format!("{name} is online")),
            Some(Err(_)) => (RED, "The PTS server does not answer".to_string()),
        };
        let chip_g = p.layout_no_wrap(text, medium_font(13.0), INK);
        let chip = Rect::from_min_size(pic.min + vec2(24.0, 24.0), vec2(chip_g.size().x + 38.0, 30.0));
        p.rect_filled(chip, 15.0, rgba(10, 10, 12, 200));
        p.rect_stroke(chip, 15.0, Stroke::new(1.0, rgba(255, 255, 255, 30)), egui::StrokeKind::Inside);
        p.circle_filled(pos2(chip.left() + 17.0, chip.center().y), 4.0, dot);
        p.galley(pos2(chip.left() + 28.0, chip.center().y - chip_g.size().y / 2.0), chip_g, INK);
        if let Some(Err(e)) = &self.server_up {
            ui.interact(chip, ui.scope_id().with("pts-server-why"), Sense::hover()).on_hover_text(e.as_str());
        }

        // what PTS is, and Play
        let x = pic.left() + 48.0;
        let wrap = (pic.width() * 0.5).clamp(360.0, 560.0);
        let head = p.layout("Step into the arena".into(), title_font(40.0), INK, wrap);
        let sub = p.layout(
            "The PTS server puts you straight into the Gladiator Arena. Pick any class at the level cap, wear a whole build in one click, test your damage on the dummies, then take on everyone else in the ring.".into(),
            text_font(15.0),
            rgba(222, 218, 210, 255),
            wrap,
        );
        let tiles_h = 92.0;
        let block = 28.0 + head.size().y + 14.0 + sub.size().y + 28.0 + 52.0 + 14.0 + 20.0;
        let mut y = (pic.top() + (pic.height() - tiles_h - 40.0 - block) / 2.0).max(chip.bottom() + 28.0);
        caps(&p, pos2(x, y), "PTS · public test arena", GOLD);
        y += 28.0;
        let hh = head.size().y;
        p.galley(pos2(x, y), head, INK);
        y += hh + 14.0;
        let sh = sub.size().y;
        p.galley(pos2(x, y), sub, INK);
        y += sh + 28.0;
        let free = self.child.is_none() && !self.asking && !self.busy && !self.installing;
        let br = Rect::from_min_size(pos2(x, y), vec2(230.0, 52.0));
        let label = if self.child.is_some() { "Playing" } else if self.asking { "Signing in…" } else { "Play PTS" };
        let mut bui = ui.new_child(egui::UiBuilder::new().max_rect(br));
        if primary_button(&mut bui, label, Some(Icon::Play), false, br.width(), br.height(), free).on_hover_text("Starts your game on the PTS server, straight into the arena").clicked() {
            *act = Some(Action::Play);
        }
        y += 52.0 + 14.0;
        let host = host_of(&self.cfg.login_ip).to_string();
        p.text(pos2(x, y), Align2::LEFT_TOP, format!("On {host}. AA Classic itself is not touched."), text_font(12.5), MUTED);

        // three tiles along the foot: what is there
        let tiles = [
            (Icon::People, "10 classes, 13 presets", "Any class at the level cap, its kit on your bars"),
            (Icon::Layers, "Setups and combos", "Guide builds in one click, combos timed live"),
            (Icon::Shield, "Dummies and the ring", "Damage and DPS on dummies, a free-for-all ring"),
        ];
        let tw = ((pic.width() - 96.0 - 2.0 * 14.0) / 3.0).min(330.0);
        for (i, (ic, t, s)) in tiles.iter().enumerate() {
            let r = Rect::from_min_size(pos2(x + i as f32 * (tw + 14.0), pic.bottom() - 40.0 - tiles_h), vec2(tw, tiles_h));
            p.rect_filled(r, 12.0, rgba(12, 11, 11, 200));
            p.rect_stroke(r, 12.0, Stroke::new(1.0, rgba(255, 255, 255, 26)), egui::StrokeKind::Inside);
            let c = pos2(r.left() + 30.0, r.top() + 30.0);
            p.circle_filled(c, 16.0, gold_a(30));
            icon(&p, c, 16.0, *ic, GOLD_HI);
            p.text(pos2(r.left() + 56.0, r.top() + 18.0), Align2::LEFT_TOP, *t, bold_font(14.5), INK);
            let g = p.layout((*s).into(), text_font(12.5), MUTED, tw - 72.0);
            p.galley(pos2(r.left() + 56.0, r.top() + 40.0), g, MUTED);
        }
    }
}

/// Between two colours, by `t` (0..1).
fn lerp_col(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_unmultiplied(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()), m(a.a(), b.a()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_pts_server_is_named_by_its_host() {
        assert_eq!(super::host_of("https://77-42-46-123.sslip.io"), "77-42-46-123.sslip.io");
        assert_eq!(super::host_of("http://127.0.0.1:1238/"), "127.0.0.1:1238");
        assert_eq!(super::host_of(crate::core::DEFAULT_SERVER), "77-42-46-123.sslip.io");
    }
}
