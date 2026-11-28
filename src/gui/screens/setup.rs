//! The first-run setup (firstrun.rs), before the first sign-in: a stepper over the welcome picture.
//!
//! 1. **AA Classic**: the folder find.rs found by itself (Windows' list of programs, AA Classic's own setting, the usual
//!    folders on every drive), or one picked by hand. Going on without it is allowed: Settings can pick it later.
//! 2. **Bring over**: transfer.rs's checklist, as the "From AA Classic" page has it: graphics and sound, interface
//!    options, the characters' window layout, and from a recording the keybinds, game options and action bars. What is
//!    kept on this PC moves at once (with a backup Settings can put back); what is kept for the account goes right
//!    after signing in. Skipped when this PC has no AA Classic profile.
//! 3. **Done**: what was set, then Sign in or Create an account.

use crate::firstrun::{Search, Setup, Step};
use crate::gui::theme::*;
use crate::gui::widgets::{EDGE, outline_button, primary_button};
use crate::gui::{Action, App};
use crate::net::Server;
use crate::transfer;
use eframe::egui::{self, Align, Color32, Layout, Painter, Rect, RichText, Sense, Stroke, UiBuilder, pos2, vec2};

/// What the setup keeps between frames beyond its place (firstrun::Setup).
pub struct SetupUi {
    pub flow: Setup,
    /// "Bring over": the ticked lines (every line that can move, until the player unticks one)
    pub carry: Vec<&'static str>,
    /// `carry` was filled from the first look at AA Classic's files
    pub carry_set: bool,
    /// the last problem (a picked folder that is not AA Classic)
    pub note: Option<String>,
}

impl SetupUi {
    pub fn new(flow: Setup) -> SetupUi {
        SetupUi { flow, carry: vec![], carry_set: false, note: None }
    }
}

/// Which ticked lines move now (kept on this PC) and which wait for the sign-in (kept for the account).
pub fn split_carry(items: &[transfer::Item], ticked: &[&'static str]) -> (Vec<&'static str>, Vec<&'static str>) {
    let ready: Vec<&transfer::Item> = items.iter().filter(|i| i.ready && ticked.contains(&i.id)).collect();
    let now = ready.iter().filter(|i| !i.server).map(|i| i.id).collect();
    let later = ready.iter().filter(|i| i.server).map(|i| i.id).collect();
    (now, later)
}

/// The tag on a line: where it goes, or why it cannot move.
fn tag(it: &transfer::Item) -> (&'static str, Color32) {
    match (it.ready, it.server, it.id) {
        (true, false, _) => ("THIS PC", GREEN),
        (true, true, _) => ("AFTER SIGN-IN", AMBER),
        (false, _, "layout") => ("AFTER FIRST GAME", MUTED),
        (false, _, _) => ("NOT FOUND", FAINT),
    }
}

fn check_box(p: &Painter, r: Rect, on: bool, enabled: bool, hover: bool) {
    let edge = if !enabled { rgba(96, 88, 76, 160) } else if on || hover { GOLD } else { gold_a(110) };
    let fill = if on && enabled { GOLD } else { rgba(12, 9, 7, 220) };
    p.rect(r, 4.0, fill, Stroke::new(1.3, edge), egui::StrokeKind::Inside);
    if on && enabled {
        let c = r.center();
        let s = Stroke::new(2.0, DARK_TEXT);
        p.line_segment([c + vec2(-4.5, 0.5), c + vec2(-1.2, 3.8)], s);
        p.line_segment([c + vec2(-1.2, 3.8), c + vec2(5.0, -3.6)], s);
    }
}

impl App {
    /// The first-run setup, over the whole window below the title bar.
    pub(in crate::gui) fn setup_screen(&mut self, ui: &mut egui::Ui, area: Rect, act: &mut Option<Action>) {
        let Some(mut s) = self.setup.take() else { return };
        let p = ui.painter().clone();
        crate::gui::pictures::draw(&p, self.pics.welcome(), area, 0, Color32::from_gray(90));
        vgrad(&p, area, bg_a(120), bg_a(235));

        // the "bring over" ticks start as everything that can move
        if !s.carry_set {
            if let Some(scan) = &self.xfer.scan {
                s.carry = scan.items().into_iter().filter(|i| i.ready).map(|i| i.id).collect();
                s.carry_set = true;
            }
        }

        let w = 760.0_f32.min(area.width() - 80.0);
        let h = (area.height() - 60.0).min(660.0);
        let cardr = Rect::from_center_size(area.center(), vec2(w, h));
        p.rect_filled(cardr, 18.0, Color32::from_rgba_premultiplied(15, 15, 18, 246));
        p.rect_stroke(cardr, 18.0, Stroke::new(1.0, LINE), egui::StrokeKind::Inside);

        // the stepper: a dot per step, the skipped one left out
        let steps = s.flow.steps();
        let (at, n) = s.flow.place();
        let sy = cardr.top() + 44.0;
        let x0 = cardr.left() + 70.0;
        let x1 = cardr.right() - 70.0;
        let gap = if n > 1 { (x1 - x0) / (n as f32 - 1.0) } else { 0.0 };
        for i in 0..n.saturating_sub(1) {
            let a = pos2(x0 + gap * i as f32 + 20.0, sy);
            let b = pos2(x0 + gap * (i + 1) as f32 - 20.0, sy);
            p.line_segment([a, b], Stroke::new(2.0, if i < at { GOLD } else { EDGE }));
        }
        for (i, st) in steps.iter().enumerate() {
            let c = pos2(x0 + gap * i as f32, sy);
            if i < at {
                p.circle_filled(c, 15.0, GOLD);
                icon(&p, c, 15.0, Icon::Check, DARK_TEXT);
            } else if i == at {
                glow(&p, Rect::from_center_size(c, vec2(30.0, 30.0)), 15.0, 1.0);
                p.circle_filled(c, 15.0, rgba(60, 38, 18, 255));
                p.circle_stroke(c, 15.0, Stroke::new(1.6, GOLD));
                p.text(c, egui::Align2::CENTER_CENTER, (i + 1).to_string(), bold_font(14.0), GOLD_HI);
            } else {
                p.circle_stroke(c, 15.0, Stroke::new(1.2, EDGE));
                p.text(c, egui::Align2::CENTER_CENTER, (i + 1).to_string(), bold_font(14.0), FAINT);
            }
            p.text(c + vec2(0.0, 26.0), egui::Align2::CENTER_TOP, st.title(), medium_font(13.0), if i <= at { INK } else { FAINT });
        }
        if s.flow.skips(Step::Carry) {
            p.text(pos2(cardr.center().x, sy + 50.0), egui::Align2::CENTER_TOP, "No AA Classic profile on this PC: nothing to bring over", text_font(12.0), FAINT);
        }

        let inner = Rect::from_min_max(pos2(cardr.left() + 44.0, sy + 80.0), pos2(cardr.right() - 44.0, cardr.bottom() - 30.0));
        ui.scope_builder(UiBuilder::new().max_rect(inner).layout(Layout::top_down(Align::Min)), |ui| match s.flow.step {
            Step::Folder => self.setup_folder(ui, &s, act),
            Step::Carry => self.setup_carry(ui, &mut s, act),
            Step::Done => self.setup_done(ui, &s, act),
        });
        self.setup = Some(s);
    }

    fn setup_folder(&mut self, ui: &mut egui::Ui, s: &SetupUi, act: &mut Option<Action>) {
        ui.label(RichText::new("Where is AA Classic?").font(title_font(28.0)).color(INK));
        ui.add(egui::Label::new(RichText::new("AA Replay plays with your own AA Classic's game files. It only reads them: AA Classic stays exactly as it is.").font(text_font(14.0)).color(MUTED)).wrap());
        ui.add_space(22.0);
        let w = ui.available_width();
        let (r, _) = ui.allocate_exact_size(vec2(w, 96.0), Sense::hover());
        let p = ui.painter();
        p.rect_filled(r, 12.0, rgba(255, 255, 255, 6));
        let found = s.flow.search.found();
        let (col, ic, title, line) = match found {
            Some(h) => (GREEN, Icon::CheckCircle, "AA Classic was found".to_string(), format!("{}  ·  found in {}", h.dir.display(), h.how)),
            None => (AMBER, Icon::Warning, "AA Classic was not found".to_string(), "Looked in Windows' list of programs, AA Classic's own setting and the usual folders on every drive.".to_string()),
        };
        p.rect_stroke(r, 12.0, Stroke::new(1.0, rgba(col.r(), col.g(), col.b(), 90)), egui::StrokeKind::Inside);
        icon(p, pos2(r.left() + 36.0, r.center().y), 26.0, ic, col);
        p.text(pos2(r.left() + 70.0, r.top() + 24.0), egui::Align2::LEFT_TOP, title, bold_font(17.0), INK);
        let g = p.layout(line, text_font(13.0), MUTED, r.width() - 96.0);
        p.galley(pos2(r.left() + 70.0, r.top() + 50.0), g, MUTED);
        ui.add_space(12.0);
        if let Some(n) = &s.note {
            ui.add(egui::Label::new(RichText::new(n.as_str()).font(text_font(13.0)).color(RED)).wrap());
        } else if found.is_none() {
            ui.add(egui::Label::new(RichText::new("Show it the folder AA Classic is installed in (the one with binNext and game_pak), or go on and pick it later in Settings.").font(text_font(13.0)).color(MUTED)).wrap());
        }
        ui.add_space(ui.available_height() - 46.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            let go = if found.is_some() { "Continue" } else { "Continue without it" };
            if found.is_some() {
                if primary_button(ui, go, None, false, 170.0, 42.0, true).clicked() {
                    *act = Some(Action::SetupNext);
                }
            } else if outline_button(ui, go, None, false, 0.0, 42.0, false).clicked() {
                *act = Some(Action::SetupNext);
            }
            let pick = if found.is_some() { "Choose another folder" } else { "Choose folder…" };
            let r = if found.is_some() { outline_button(ui, pick, Some(Icon::Folder), false, 0.0, 42.0, false) } else { primary_button(ui, pick, Some(Icon::Folder), false, 0.0, 42.0, true) };
            if r.clicked() {
                *act = Some(Action::SetupPickFolder);
            }
            if found.is_none() && outline_button(ui, "Search again", Some(Icon::Refresh), false, 0.0, 42.0, false).clicked() {
                *act = Some(Action::SetupSearch);
            }
        });
    }

    fn setup_carry(&mut self, ui: &mut egui::Ui, s: &mut SetupUi, act: &mut Option<Action>) {
        ui.label(RichText::new("Bring your AA Classic setup").font(title_font(28.0)).color(INK));
        ui.add(egui::Label::new(RichText::new("Tick what to carry over. AA Classic's files are only read, and Settings › From AA Classic can undo it.").font(text_font(14.0)).color(MUTED)).wrap());
        ui.add_space(14.0);
        let items = self.xfer.items();
        if self.xfer.scan.is_none() {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(16.0).color(GOLD));
                ui.label(RichText::new("Looking at AA Classic's settings…").font(text_font(14.0)).color(MUTED));
            });
        }
        let w = ui.available_width();
        let list_h = (ui.available_height() - 62.0).max(120.0);
        egui::ScrollArea::vertical().max_height(list_h).auto_shrink([false, true]).show(ui, |ui| {
        for it in &items {
            let (rect, resp) = ui.allocate_exact_size(vec2(w - 8.0, 42.0), if it.ready { Sense::click() } else { Sense::hover() });
            let p = ui.painter();
            let on = it.ready && s.carry.contains(&it.id);
            if resp.hovered() && it.ready {
                p.rect_filled(rect, 6.0, rgba(255, 255, 255, 8));
            }
            check_box(p, Rect::from_center_size(pos2(rect.left() + 16.0, rect.center().y), vec2(18.0, 18.0)), on, it.ready, resp.hovered());
            let (t, c) = tag(it);
            let tg = p.layout_no_wrap(t.into(), bold_font(10.5), c);
            let tr = Rect::from_min_size(pos2(rect.right() - tg.size().x - 20.0, rect.center().y - 10.0), vec2(tg.size().x + 16.0, 20.0));
            p.rect(tr, 10.0, rgba(c.r(), c.g(), c.b(), 20), Stroke::new(1.0, rgba(c.r(), c.g(), c.b(), 100)), egui::StrokeKind::Inside);
            p.galley(tr.center() - tg.size() / 2.0, tg, c);
            p.text(pos2(rect.left() + 38.0, rect.top() + 4.0), egui::Align2::LEFT_TOP, it.title, bold_font(14.5), if it.ready { INK } else { MUTED });
            let room = tr.left() - rect.left() - 52.0;
            let mut sum = it.summary.clone();
            while !sum.is_empty() && p.layout_no_wrap(sum.clone(), text_font(12.5), MUTED).size().x > room {
                sum.pop();
                if p.layout_no_wrap(format!("{sum}…"), text_font(12.5), MUTED).size().x <= room {
                    sum.push('…');
                    break;
                }
            }
            p.text(pos2(rect.left() + 38.0, rect.top() + 23.0), egui::Align2::LEFT_TOP, sum, text_font(12.5), if it.ready { MUTED } else { FAINT });
            if resp.clicked() {
                if on {
                    s.carry.retain(|x| *x != it.id);
                } else {
                    s.carry.push(it.id);
                }
            }
        }
        });
        let (now, later) = split_carry(&items, &s.carry);
        ui.add_space(ui.available_height() - 46.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            if outline_button(ui, "Back", None, false, 90.0, 42.0, false).clicked() {
                *act = Some(Action::SetupBack);
            }
            let n = now.len() + later.len();
            let label = if n == 0 { "Bring nothing".to_string() } else { format!("Bring {n} {}", if n == 1 { "thing" } else { "things" }) };
            if primary_button(ui, &label, None, false, 0.0, 42.0, !self.xfer.working && self.xfer.scan.is_some()).clicked() {
                *act = Some(Action::SetupCarry);
            }
            if n > 0 && outline_button(ui, "Skip", None, false, 0.0, 42.0, false).clicked() {
                *act = Some(Action::SetupSkipCarry);
            }
        });
    }

    fn setup_done(&mut self, ui: &mut egui::Ui, s: &SetupUi, act: &mut Option<Action>) {
        ui.label(RichText::new("You're set").font(title_font(28.0)).color(INK));
        ui.add(egui::Label::new(RichText::new("Sign in with your AA Replay account (not your AA Classic one), or create one with the invite code you were given.").font(text_font(14.0)).color(MUTED)).wrap());
        ui.add_space(18.0);
        let mut rows: Vec<(Icon, Color32, String)> = Vec::new();
        match s.flow.search.found() {
            Some(h) => rows.push((Icon::CheckCircle, GREEN, format!("AA Classic: {}", h.dir.display()))),
            None => rows.push((Icon::Warning, AMBER, "AA Classic: not chosen yet (Settings can pick it)".into())),
        }
        if !s.flow.skips(Step::Carry) {
            if self.xfer.working {
                rows.push((Icon::Refresh, GOLD, "Bringing your settings…".into()));
            } else {
                match &self.xfer.result {
                    Some((true, _, lines)) if !lines.is_empty() => rows.push((Icon::CheckCircle, GREEN, format!("Brought from AA Classic: {}", lines.join(", ")))),
                    Some((false, _, lines)) => rows.push((Icon::Warning, RED, format!("Not brought: {}", lines.join("; ")))),
                    _ if self.carry_after_signin.is_empty() => rows.push((Icon::Check, MUTED, "Nothing brought from AA Classic (From AA Classic in the account menu can, any time)".into())),
                    _ => {}
                }
            }
        }
        if !self.carry_after_signin.is_empty() {
            let names: Vec<&str> = self.xfer.items().into_iter().filter(|i| self.carry_after_signin.contains(&i.id)).map(|i| i.title).collect();
            rows.push((Icon::Clock, AMBER, format!("Right after you sign in: {}", names.join(", ").to_lowercase())));
        }
        rows.push((Icon::Monitor, MUTED, "After signing in, choose PTS (the arena server) or Replay (your fights and your guild's).".into()));
        for (ic, c, t) in rows {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::hover());
                icon(ui.painter(), r.center(), 18.0, ic, c);
                ui.add(egui::Label::new(RichText::new(t).font(text_font(14.0)).color(INK)).wrap());
            });
            ui.add_space(6.0);
        }
        ui.add_space(ui.available_height() - 46.0);
        let api = matches!(Server::parse(&self.cfg.login_ip), Ok(Server::Api { .. }));
        let invite = self.baked_invite.is_some();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            if !s.flow.steps().is_empty() && outline_button(ui, "Back", None, false, 90.0, 42.0, false).clicked() {
                *act = Some(Action::SetupBack);
            }
            // with the invite from the download, making the account comes first
            if invite && api {
                if primary_button(ui, "Create your account", None, false, 0.0, 42.0, true).clicked() {
                    *act = Some(Action::SetupFinish(true));
                }
                if outline_button(ui, "I already have one", None, false, 0.0, 42.0, false).clicked() {
                    *act = Some(Action::SetupFinish(false));
                }
            } else {
                if primary_button(ui, "Sign in", None, false, 150.0, 42.0, true).clicked() {
                    *act = Some(Action::SetupFinish(false));
                }
                if api && outline_button(ui, "Create an account", None, false, 0.0, 42.0, false).clicked() {
                    *act = Some(Action::SetupFinish(true));
                }
            }
        });
    }

    /// The setup's buttons, from `App::run`.
    pub(in crate::gui) fn setup_do(&mut self, a: Action) {
        let Some(mut s) = self.setup.take() else { return };
        s.note = None;
        match a {
            Action::SetupNext => {
                if let Some(h) = s.flow.search.found() {
                    self.cfg.aac_dir = Some(h.dir.clone());
                    self.aac_how = Some(h.how);
                    let _ = self.cfg.save(&self.paths);
                    self.refresh();
                }
                s.flow.next();
            }
            Action::SetupBack => s.flow.back(),
            Action::SetupSearch => {
                s.flow.search = Search::run(None);
                if let Some(h) = s.flow.search.found() {
                    self.cfg.aac_dir = Some(h.dir.clone());
                    self.aac_how = Some(h.how);
                    let _ = self.cfg.save(&self.paths);
                    self.refresh();
                }
            }
            Action::SetupPickFolder => {
                if let Some(d) = rfd::FileDialog::new().set_title("Your AA Classic folder (the one with binNext and game_pak)").pick_folder() {
                    if crate::find::is_aac(&d) {
                        s.flow.search = Search::Found(crate::find::Hit { dir: d.clone(), how: "the folder you chose" });
                        self.cfg.aac_dir = Some(d);
                        self.aac_how = Some("the folder you chose");
                        let _ = self.cfg.save(&self.paths);
                        self.refresh();
                    } else {
                        s.note = Some(format!("{} is not AA Classic's folder: it has no binNext\\archeage.exe and game_pak.", d.display()));
                    }
                }
            }
            Action::SetupCarry => {
                let (now, later) = split_carry(&self.xfer.items(), &s.carry);
                self.carry_after_signin = later;
                if !now.is_empty() {
                    self.xfer.ticks = now;
                    self.xfer.touched.clear();
                    self.start_transfer();
                }
                self.cfg.transfer_offered = true;
                let _ = self.cfg.save(&self.paths);
                s.flow.next();
            }
            Action::SetupSkipCarry => {
                self.carry_after_signin.clear();
                self.cfg.transfer_offered = true;
                let _ = self.cfg.save(&self.paths);
                s.flow.next();
            }
            Action::SetupFinish(signup) => {
                self.cfg.setup_done = true;
                let _ = self.cfg.save(&self.paths);
                self.signup = signup && matches!(Server::parse(&self.cfg.login_ip), Ok(Server::Api { .. }));
                self.hint = None;
                return; // the setup is over: the welcome page's sign-in card
            }
            _ => {}
        }
        self.setup = Some(s);
    }

    /// Signed in: what the setup left for the account (keybinds, game options, bars from a recording) goes now.
    pub(in crate::gui) fn carry_now_signed_in(&mut self) {
        if self.carry_after_signin.is_empty() || self.xfer.working {
            return;
        }
        let want = std::mem::take(&mut self.carry_after_signin);
        let ready: Vec<&'static str> = self.xfer.items().into_iter().filter(|i| i.ready && want.contains(&i.id)).map(|i| i.id).collect();
        if ready.is_empty() {
            return;
        }
        self.say(format!("bringing what the setup kept for the account: {}", ready.join(", ")));
        self.xfer.ticks = ready;
        self.start_transfer();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &'static str, ready: bool, server: bool) -> transfer::Item {
        transfer::Item { id, title: id, summary: String::new(), lines: vec![], ready, server }
    }

    #[test]
    fn this_pc_parts_move_now_and_account_parts_after_the_sign_in() {
        let items = vec![item("graphics", true, false), item("interface", true, false), item("layout", false, false), item("keybinds", true, true), item("gear", false, true)];
        let (now, later) = split_carry(&items, &["graphics", "layout", "keybinds", "gear"]);
        assert_eq!(now, vec!["graphics"], "unticked interface stays; layout cannot move yet");
        assert_eq!(later, vec!["keybinds"], "gear has no link: nothing to send");
        assert_eq!(split_carry(&items, &[]), (vec![], vec![]));
    }

    #[test]
    fn each_line_says_where_it_goes() {
        assert_eq!(tag(&item("graphics", true, false)).0, "THIS PC");
        assert_eq!(tag(&item("bars", true, true)).0, "AFTER SIGN-IN");
        assert_eq!(tag(&item("layout", false, false)).0, "AFTER FIRST GAME");
        assert_eq!(tag(&item("keybinds", false, true)).0, "NOT FOUND");
    }
}
