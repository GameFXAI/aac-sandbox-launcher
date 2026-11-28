//! Library > My captures: the account's own recordings, kept on the server, as a grid or a list with search, a
//! visibility filter and a sort; the inspector shows the picked one with Jump into ArcheAge, Delete, its sharing and
//! the plan. Everything shown is what the server last said (net.rs `list_replays`); nothing about the plan or the
//! cap is worked out here.
//!
//! Jump into ArcheAge starts the game as Play does and leaves the recording for the game's own replay player
//! (library.rs `set_pending_watch`), which opens it once the game is in the world. The app never handles a fight's
//! packets.

use crate::gui::events::Event;
use crate::gui::theme::*;
use crate::gui::screens::shares::{Do, Op};
use crate::gui::widgets::{EDGE, dropdown, empty_state, input_box, link_button, outline_button, primary_button, search_box, thumb_badge, view_toggle};
use crate::shares::Audience;
use crate::gui::{Action, App};
use crate::library;
use crate::net::{self, Library, Replay, Server};
use eframe::egui::{self, Align, Align2, Color32, Layout, Rect, RichText, Sense, Stroke, UiBuilder, pos2, vec2};
use std::time::{Duration, Instant};

/// How long a Jump into ArcheAge waits for the game to start before it is dropped (setup or sign-in failed meanwhile).
pub(in crate::gui) const WATCH_FOR: Duration = Duration::from_secs(300);

const VISIBILITY: [&str; 3] = ["All visibility", "Private", "Shared"];
const SORTS: [&str; 3] = ["Newest first", "Oldest first", "Longest first"];

/// My captures' state between frames.
#[derive(Default)]
pub struct Lib {
    /// the last list: the server's answer, or the cached one until it comes
    pub data: Option<Library>,
    /// a fetch was made since the app started (or since something changed the list)
    pub fresh: bool,
    pub loading: bool,
    /// the last fetch failed: why
    pub error: Option<String>,
    /// the inspector asking "Delete this capture?"
    pub confirm: Option<i32>,
    /// the delete on its way to the server
    pub deleting: Option<i32>,
    /// the recording Jump into ArcheAge asked for, until the game starts
    pub pending: Option<(i32, Instant)>,
    /// the recording the game was started for (the inspector says it opens once in the world)
    pub launched: Option<i32>,
    /// the recording the server agreed to start as the character enters the world (POST /api/replays/watch): no
    /// file is left for the game's replay player then, or it would start the fight a second time
    pub at_login: Option<i32>,
    /// a Jump into ArcheAge that did not get the game started: which recording, and why
    pub failed: Option<(i32, String)>,
    /// the last thing pressed came to this: Ok(what to say) or Err(what went wrong)
    pub note: Option<Result<String, String>>,
    /// the picked recording
    pub selected: Option<i32>,
    pub query: String,
    pub visibility: usize,
    pub sort: usize,
    /// list instead of grid
    pub list: bool,
    /// open Share clip on the first capture once the list comes (AAEMU_SANDBOX_TAB=share, for screenshots)
    pub share_on_load: bool,
    /// whole sessions: the one Jump into ArcheAge asked for, until the game starts (the server starts it at the
    /// world entry; nothing is left for the game)
    pub session_pending: Option<(i32, Instant)>,
    /// the session the game was started for
    pub session_launched: Option<i32>,
    /// a session's Jump into ArcheAge that did not get the game started: which, and why
    pub session_failed: Option<(i32, String)>,
    /// asking "Delete this session?"
    pub session_confirm: Option<i32>,
    /// the session delete on its way to the server
    pub session_deleting: Option<i32>,
}

impl Lib {
    /// The recording to leave for the game, taken once (a watch older than `WATCH_FOR` is dropped).
    pub fn take_pending(&mut self) -> Option<i32> {
        self.pending.take().filter(|(_, at)| at.elapsed() < WATCH_FOR).map(|(n, _)| n)
    }

    /// The session the game was started for, taken once (like `take_pending`).
    pub fn take_pending_session(&mut self) -> Option<i32> {
        self.session_pending.take().filter(|(_, at)| at.elapsed() < WATCH_FOR).map(|(n, _)| n)
    }
}

/// "1h 02m  ·  58 MB  ·  23 days left": a session's length, size and how long the server keeps it.
fn session_facts(s: &net::Session, now: i64) -> String {
    let mut v = vec![];
    if s.duration_ms > 0 {
        v.push(length_words((s.duration_ms / 1000) as u32));
    }
    v.push(format!("{} MB", (s.bytes as f64 / 1_048_576.0).round().max(1.0) as u64));
    if s.expires_at > 0 {
        v.push(match library::days_left(s.expires_at / 1000, now) {
            0 => "goes today".to_string(),
            1 => "1 day left".to_string(),
            d if d > KEPT_FOR_GOOD_DAYS => "kept".to_string(),
            d => format!("{d} days left"),
        });
    }
    v.join("  ·  ")
}

/// Beyond this many days a session is kept for good (a tester's plan keeps them about 179 years).
const KEPT_FOR_GOOD_DAYS: i64 = 3650;

/// "3 of 5 kept · each kept 30 days": the plan's sessions, as the server says them.
fn sessions_kept(l: &Library) -> String {
    let n = l.sessions.len();
    if l.is_tester() {
        return format!("{n} kept  ·  no limits");
    }
    match (l.session_cap, l.session_days) {
        (0, _) => format!("{n} kept"),
        (c, 0) => format!("{n} of {c} kept"),
        (c, d) => format!("{n} of {c} kept  ·  each kept {d} days"),
    }
}

/// What a fight's title says it came to: won, lost, or neither (left).
fn outcome(title: &str) -> &'static str {
    if title.starts_with("beat ") {
        "Won"
    } else if title.starts_with("lost to ") {
        "Lost"
    } else {
        "Fight"
    }
}

/// "beat Opponent 0:42" -> ("beat Opponent", Some("0:42")).
fn split_length(title: &str) -> (&str, Option<&str>) {
    match title.rsplit_once(' ') {
        Some((head, tail)) if tail.contains(':') && tail.chars().all(|c| c.is_ascii_digit() || c == ':') => (head, Some(tail)),
        _ => (title, None),
    }
}

/// "0:42" -> 42, "2:18" -> 138, "1:02:03" -> 3723.
fn seconds(len: &str) -> Option<u32> {
    len.split(':').try_fold(0u32, |acc, part| part.parse::<u32>().ok().map(|v| acc * 60 + v))
}

/// 138 -> "2m 18s", 42 -> "42s".
pub(in crate::gui) fn length_words(secs: u32) -> String {
    match (secs / 3600, secs % 3600 / 60, secs % 60) {
        (0, 0, s) => format!("{s}s"),
        (0, m, s) => format!("{m}m {s:02}s"),
        (h, m, _) => format!("{h}h {m:02}m"),
    }
}

/// The capture's name as shown: the title without its length, starting with a capital.
pub(in crate::gui) fn display_title(title: &str) -> String {
    let head = split_length(title).0.trim();
    let mut c = head.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => "Untitled capture".into(),
    }
}

/// The capture's name as shown: the one the player gave it, else its fight's title with the one fought by name when
/// this PC knows it ("Lost to Qfqwf" rather than "Lost to Opponent").
pub(in crate::gui) fn name_of(r: &Replay) -> String {
    r.name.as_deref().map(str::trim).filter(|n| !n.is_empty()).map(String::from).unwrap_or_else(|| {
        if r.live_other.is_empty() {
            display_title(&r.title)
        } else {
            display_title(&r.title.replacen("Opponent", &r.live_other, 1))
        }
    })
}

/// The one fought as shown: the real name this PC knows, else the server's ("Opponent"); empty when none.
pub(in crate::gui) fn other_of(r: &Replay) -> String {
    if r.live_other.is_empty() { r.other.trim().to_string() } else { r.live_other.clone() }
}

/// "Qfqwf (Abolisher)": a fighter with what it played, when known.
fn with_class(name: &str, class: &str) -> String {
    if class.trim().is_empty() { name.to_string() } else { format!("{name} ({})", class.trim()) }
}

fn length_of(r: &Replay) -> Option<u32> {
    split_length(&r.title).1.and_then(seconds)
}

/// The captures the page shows: the search over title and names, the visibility filter (private: shared with no
/// one, as the server lists it), then the sort.
fn shown(l: &Library, query: &str, visibility: usize, sort: usize) -> Vec<Replay> {
    let q = query.trim().to_lowercase();
    let mut v: Vec<Replay> = l
        .replays
        .iter()
        .filter(|r| {
            q.is_empty()
                || [&r.title, &r.other, &r.me, &r.live_me, &r.live_other, &r.self_class, &r.other_class].iter().any(|t| t.to_lowercase().contains(&q))
                || r.name.as_ref().is_some_and(|n| n.to_lowercase().contains(&q))
        })
        .filter(|r| match visibility {
            1 => r.shares.is_empty(),
            2 => !r.shares.is_empty(),
            _ => true,
        })
        .cloned()
        .collect();
    match sort {
        1 => v.sort_by_key(|r| r.when),
        2 => v.sort_by_key(|r| std::cmp::Reverse(length_of(r).unwrap_or(0))),
        _ => v.sort_by_key(|r| std::cmp::Reverse(r.when)),
    }
    v
}

/// "Replay+" / "Free" and the line under it, from the server's plan.
pub fn plan_words(l: &Library) -> (String, String) {
    if l.is_tester() {
        ("Tester".into(), "No limits: every fight and whole session is kept and sent".into())
    } else if l.is_sub() {
        let until = l.plan_expires_at.as_deref().and_then(library::parse_iso);
        let line = match until {
            Some(t) => format!("Keeping up to {} recordings · until {}", l.cap, library::date(t)),
            None => format!("Keeping up to {} recordings", l.cap),
        };
        ("Replay+".into(), line)
    } else {
        ("Free".into(), format!("Keeping your newest {} recordings", l.cap))
    }
}

/// Days left on a sub, when it ends within five days.
pub fn ending_soon(l: &Library) -> Option<i64> {
    let until = l.plan_expires_at.as_deref().and_then(library::parse_iso)?;
    let left = library::days_left(until, library::now_unix());
    (l.is_sub() && left <= 5).then_some(left)
}

/// Opens the server's upgrade page: only a web address, never anything else the answer might hold.
pub fn open_upgrade(url: &str) -> Result<(), String> {
    let u = url.trim();
    if !(u.starts_with("https://") || u.starts_with("http://")) || u.contains(['"', ' ', '\n']) {
        return Err("the server's upgrade link is not a web address".into());
    }
    std::process::Command::new("explorer").arg(u).spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// Where a Jump into ArcheAge stands for one capture.
enum Launch {
    None,
    Opening,
    Running,
    Failed(String),
}

impl App {
    /// Asks the server for the list, off the window's thread. Quiet when there is no sign-in or no account API.
    pub(in crate::gui) fn fetch_library(&mut self) {
        if self.lib.loading {
            return;
        }
        let Ok(server @ Server::Api { .. }) = Server::parse(&self.cfg.login_ip) else { return };
        let Some((user, secret)) = self.secret() else { return };
        self.lib.loading = true;
        self.lib.fresh = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Event::Library(net::list_replays(&server, &user, secret.cred())));
        });
    }

    pub(in crate::gui) fn delete_replay(&mut self, n: i32) {
        self.lib.confirm = None;
        let Ok(server @ Server::Api { .. }) = Server::parse(&self.cfg.login_ip) else { return };
        let Some((user, secret)) = self.secret() else {
            return self.lib.note = Some(Err("Sign in first.".into()));
        };
        self.lib.deleting = Some(n);
        self.lib.note = None;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Event::ReplayDeleted(n, net::delete_replay(&server, &user, secret.cred(), n)));
        });
    }

    /// Jump into ArcheAge: the game starts as with Play, and opens the recording once it is in the world.
    pub(in crate::gui) fn watch_replay(&mut self, n: i32) {
        if self.child.is_some() {
            return self.lib.note = Some(Err("ArcheAge is already running: open Replays in the game to watch it.".into()));
        }
        self.lib.failed = None;
        self.lib.launched = None;
        self.lib.session_pending = None;
        self.lib.pending = Some((n, Instant::now()));
        self.lib.note = None;
        self.press_play();
        if let Some(h) = self.hint.clone() {
            // Play could not even start (no game folder, AA Classic open): nothing waits for the game
            self.lib.pending = None;
            self.lib.failed = Some((n, h));
        }
    }

    /// Jump into ArcheAge on a whole session: the game starts as with Play, and the server (asked right after the
    /// sign-in) starts the session as the character enters the world.
    pub(in crate::gui) fn watch_session(&mut self, n: i32) {
        if self.child.is_some() {
            return self.lib.note = Some(Err("ArcheAge is already running: close it first to jump into a session.".into()));
        }
        self.lib.pending = None;
        self.lib.session_failed = None;
        self.lib.session_launched = None;
        self.lib.session_pending = Some((n, Instant::now()));
        self.lib.note = None;
        self.press_play();
        if let Some(h) = self.hint.clone() {
            self.lib.session_pending = None;
            self.lib.session_failed = Some((n, h));
        }
    }

    pub(in crate::gui) fn delete_session(&mut self, n: i32) {
        self.lib.session_confirm = None;
        let Ok(server @ Server::Api { .. }) = Server::parse(&self.cfg.login_ip) else { return };
        let Some((user, secret)) = self.secret() else {
            return self.lib.note = Some(Err("Sign in first.".into()));
        };
        self.lib.session_deleting = Some(n);
        self.lib.note = None;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Event::SessionDeleted(n, net::delete_session(&server, &user, secret.cred(), n)));
        });
    }

    pub(in crate::gui) fn session_deleted(&mut self, n: i32, r: Result<(), String>) {
        self.lib.session_deleting = None;
        match r {
            Ok(()) => {
                if let Some(l) = &mut self.lib.data {
                    l.sessions.retain(|s| s.n != n);
                }
                self.lib.note = Some(Ok("Session deleted.".into()));
                self.fetch_library();
            }
            Err(e) => {
                if e.contains("not on the server") {
                    self.fetch_library();
                }
                self.lib.note = Some(Err(e));
            }
        }
    }

    /// The server's answer to a list.
    pub(in crate::gui) fn library_came(&mut self, r: Result<Library, String>) {
        self.lib.loading = false;
        match r {
            Ok(mut l) => {
                if let Some(s) = self.secret().map(|(u, _)| u) {
                    library::save_cached(&self.paths, &self.cfg.login_ip, &s, &l);
                }
                library::name_fighters(&self.paths, &mut l);
                if self.lib.confirm.is_some_and(|n| !l.replays.iter().any(|r| r.n == n)) {
                    self.lib.confirm = None;
                }
                if std::mem::take(&mut self.lib.share_on_load) {
                    if let Some(n) = l.replays.first().map(|r| r.n) {
                        self.lib.selected = Some(n);
                        self.lib.data = Some(l.clone());
                        self.open_share(n);
                    }
                }
                self.lib.data = Some(l);
                self.lib.error = None;
            }
            Err(e) => self.lib.error = Some(e),
        }
    }

    pub(in crate::gui) fn replay_deleted(&mut self, n: i32, r: Result<(), String>) {
        self.lib.deleting = None;
        match r {
            Ok(()) => {
                if let Some(l) = &mut self.lib.data {
                    l.replays.retain(|r| r.n != n);
                }
                if self.lib.selected == Some(n) {
                    self.lib.selected = None;
                }
                self.lib.note = Some(Ok("Capture deleted.".into()));
                // the server's list again: which ones are over the cap may have changed
                self.fetch_library();
            }
            Err(e) => {
                if e.contains("not on the server") {
                    self.fetch_library();
                }
                self.lib.note = Some(Err(e));
            }
        }
    }

    fn launch_state(&self, n: i32) -> Launch {
        match (&self.lib.failed, &self.lib.pending, self.lib.launched) {
            (Some((f, why)), _, _) if *f == n => Launch::Failed(why.clone()),
            (_, Some((p, _)), _) if *p == n => Launch::Opening,
            (_, _, Some(l)) if l == n && self.child.is_some() => Launch::Running,
            _ => Launch::None,
        }
    }

    pub(in crate::gui) fn captures_page(&mut self, ui: &mut egui::Ui, centre: Rect, act: &mut Option<Action>) {
        if !self.lib.fresh && !self.lib.loading && self.secret().is_some() {
            self.fetch_library();
        }
        let p = ui.painter().clone();
        let (x0, x1) = (centre.left() + 24.0, centre.right() - 24.0);

        // heading: the name, how many, and refresh
        let t = p.text(pos2(x0 + 4.0, centre.top() + 22.0), Align2::LEFT_TOP, "My captures", title_font(27.0), INK);
        if let Some(l) = &self.lib.data {
            let n = l.replays.len();
            p.text(pos2(t.right() + 14.0, t.center().y + 2.0), Align2::LEFT_CENTER, format!("{n} capture{}", if n == 1 { "" } else { "s" }), text_font(14.5), MUTED);
        }
        let refresh = Rect::from_center_size(pos2(x1 - 16.0, t.center().y + 1.0), vec2(32.0, 32.0));
        ui.scope_builder(UiBuilder::new().max_rect(refresh), |ui| {
            if self.lib.loading {
                ui.add(egui::Spinner::new().size(18.0).color(GOLD));
            } else if icon_button(ui, Icon::Refresh, 32.0, "Ask the server for your captures again", false).clicked() {
                *act = Some(Action::RefreshLibrary);
            }
        });

        // the toolbar: search, visibility, grid or list, sort
        let bar = Rect::from_min_max(pos2(x0, t.bottom() + 18.0), pos2(x1, t.bottom() + 58.0));
        ui.scope_builder(UiBuilder::new().max_rect(bar).layout(Layout::left_to_right(Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            let fixed = 170.0 + 88.0 + 156.0 + 12.0 * 3.0 + 14.0;
            let sw = (bar.width() - fixed).max(160.0);
            search_box(ui, &mut self.lib.query, "Search captures", sw, 40.0);
            dropdown(ui, "visibility", Icon::Filter, &VISIBILITY, &mut self.lib.visibility, 170.0, 40.0, true);
            view_toggle(ui, &mut self.lib.list, 40.0);
            let (sep, _) = ui.allocate_exact_size(vec2(2.0, 24.0), Sense::hover());
            ui.painter().line_segment([sep.center_top(), sep.center_bottom()], Stroke::new(1.0, EDGE));
            dropdown(ui, "sort", Icon::Sort, &SORTS, &mut self.lib.sort, 156.0, 40.0, false);
        });

        let area = Rect::from_min_max(pos2(x0, bar.bottom() + 18.0), pos2(x1, centre.bottom()));
        let empty = Rect::from_min_max(area.min, area.max - vec2(0.0, 24.0));
        if !matches!(Server::parse(&self.cfg.login_ip), Ok(Server::Api { .. })) {
            return empty_state(ui, empty, Icon::Film, "No capture library on this server", "Captures are kept by servers with an account API (a server link).");
        }
        let Some(data) = self.lib.data.clone() else {
            if let Some(e) = self.lib.error.clone() {
                empty_state(ui, empty, Icon::Refresh, "Your captures could not be fetched", &e);
                return self.empty_button(ui, empty, "Try again", Action::RefreshLibrary, act);
            }
            ui.scope_builder(UiBuilder::new().max_rect(Rect::from_center_size(empty.center() - vec2(0.0, 40.0), vec2(300.0, 60.0))).layout(Layout::top_down(Align::Center)), |ui| {
                ui.add(egui::Spinner::new().size(26.0).color(GOLD));
                ui.label(RichText::new("Getting your captures…").font(text_font(14.0)).color(MUTED));
            });
            return;
        };
        let has_sessions = !data.sessions.is_empty();
        if data.replays.is_empty() && !has_sessions {
            if self.rec.set_up {
                return empty_state(ui, empty, Icon::Film, "No captures yet", "Your fights appear here by themselves while you play AA Classic with recording on.");
            }
            empty_state(ui, empty, Icon::Film, "No captures yet", "Your fights appear here by themselves while you play AA Classic. Turn recording on first.");
            return self.empty_button(ui, empty, "Set up recording", Action::RecOn, act);
        }
        let list = shown(&data, &self.lib.query, self.lib.visibility, self.lib.sort);
        if list.is_empty() && !has_sessions {
            let why = if self.lib.visibility == 2 { "None of your captures is shared yet." } else { "Try other words, or clear the search." };
            return empty_state(ui, empty, Icon::Search, "No captures match", why);
        }
        if !self.lib.selected.is_some_and(|n| list.iter().any(|r| r.n == n)) {
            self.lib.selected = list.first().map(|r| r.n);
        }

        let playing = self.child.is_some();
        ui.scope_builder(UiBuilder::new().max_rect(area), |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                // room for the picked card's glow
                ui.add_space(6.0);
                if list.is_empty() {
                    // only sessions to show: say why there are no fights above them
                    let why = if data.replays.is_empty() { "No fights yet: they appear here by themselves while you play with recording on." } else { "No fights match: try other words, or clear the search." };
                    ui.horizontal(|ui| {
                        ui.add_space(6.0);
                        ui.label(RichText::new(why).font(text_font(13.5)).color(MUTED));
                    });
                } else if self.lib.list {
                    ui.spacing_mut().item_spacing.y = 8.0;
                    let w = ui.available_width() - 8.0;
                    for r in &list {
                        ui.horizontal(|ui| {
                            ui.add_space(4.0);
                            self.capture_row(ui, w, r, playing, act);
                        });
                    }
                } else {
                    let gap = 16.0;
                    let avail = ui.available_width() - 10.0;
                    let cols = if avail > 900.0 { 4 } else if avail > 520.0 { 3 } else { 2 };
                    let cw = ((avail - gap * (cols - 1) as f32) / cols as f32).floor();
                    let ch = (cw * 0.56).round() + 62.0;
                    ui.spacing_mut().item_spacing = vec2(gap, gap);
                    for row in list.chunks(cols) {
                        ui.horizontal(|ui| {
                            ui.add_space(4.0);
                            for r in row {
                                self.capture_card(ui, vec2(cw, ch), r, playing, act);
                            }
                        });
                    }
                }
                if has_sessions {
                    ui.add_space(18.0);
                    self.sessions_section(ui, &data, playing, act);
                }
                ui.add_space(16.0);
            });
        });
    }

    pub(in crate::gui) fn empty_button(&mut self, ui: &mut egui::Ui, area: Rect, label: &str, a: Action, act: &mut Option<Action>) {
        let c = pos2(area.center().x, area.top() + area.height() * 0.36 + 160.0);
        ui.scope_builder(UiBuilder::new().max_rect(Rect::from_center_size(c, vec2(240.0, 40.0))).layout(Layout::top_down(Align::Center)), |ui| {
            if primary_button(ui, label, None, false, 0.0, 38.0, true).clicked() {
                *act = Some(a);
            }
        });
    }

    /// One capture in the grid: its still (private badge, a lock past the plan's limit), its name, its day and its
    /// length. A click picks it; a double click jumps into ArcheAge.
    fn capture_card(&mut self, ui: &mut egui::Ui, size: egui::Vec2, r: &Replay, playing: bool, act: &mut Option<Action>) {
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
        let picked = self.lib.selected == Some(r.n);
        let hov = resp.hovered();
        let p = ui.painter().clone();
        let dim = r.over_cap;
        if picked {
            glow(&p, rect, 11.0, 1.1);
        }
        p.rect_filled(rect, 11.0, if hov || picked { Color32::from_rgb(22, 22, 26) } else { PANEL });
        let thumb = Rect::from_min_size(rect.min, vec2(rect.width(), (rect.width() * 0.56).round()));
        let tint = if dim { Color32::from_gray(105) } else if hov { Color32::WHITE } else { Color32::from_gray(228) };
        crate::gui::pictures::draw(&p, &self.rec_pic(r), thumb, egui::CornerRadius { nw: 11, ne: 11, sw: 0, se: 0 }, tint);
        vgrad(&p, Rect::from_min_max(thumb.min, pos2(thumb.right(), thumb.top() + 44.0)), rgba(0, 0, 0, 120), rgba(0, 0, 0, 0));
        thumb_badge(&p, thumb.min + vec2(10.0, 10.0), if r.shares.is_empty() { Icon::Lock } else { Icon::People });
        let c = thumb.center();
        if dim {
            p.circle_filled(c, 20.0, rgba(0, 0, 0, 170));
            p.circle_stroke(c, 20.0, Stroke::new(1.0, AMBER));
            icon(&p, c, 18.0, Icon::Lock, AMBER);
        } else if hov {
            p.circle_filled(c, 22.0, rgba(10, 10, 12, 170));
            p.circle_stroke(c, 22.0, Stroke::new(1.2, GOLD_HI));
            icon(&p, c + vec2(1.5, 0.0), 18.0, Icon::Play, GOLD_HI);
        }
        let tx = rect.left() + 13.0;
        let title = crate::gui::status_bar::fit(&p, &name_of(r), rect.width() - 26.0, bold_font(15.0));
        p.text(pos2(tx, thumb.bottom() + 11.0), Align2::LEFT_TOP, title, bold_font(15.0), if dim { MUTED } else { INK });
        // the day, then what each side played ("Today  ·  Darkrunner vs Abolisher"), cut to the card
        let mut day = library::day(r.when, library::now_unix());
        if !r.self_class.is_empty() || !r.other_class.is_empty() {
            let side = |c: &str| if c.trim().is_empty() { "?".to_string() } else { c.trim().to_string() };
            day = format!("{day}  ·  {} vs {}", side(&r.self_class), side(&r.other_class));
        }
        let day = crate::gui::status_bar::fit(&p, &day, rect.width() - 26.0 - if length_of(r).is_some() { 58.0 } else { 0.0 }, text_font(13.0));
        p.text(pos2(tx, thumb.bottom() + 34.0), Align2::LEFT_TOP, if dim { "Past your plan's limit".to_string() } else { day }, text_font(13.0), if dim { AMBER } else { MUTED });
        if let Some(s) = length_of(r) {
            p.text(pos2(rect.right() - 13.0, thumb.bottom() + 34.0), Align2::RIGHT_TOP, length_words(s), text_font(13.0), rgba(214, 212, 208, 255));
        }
        if picked {
            p.rect_stroke(rect, 11.0, Stroke::new(1.5, GOLD), egui::StrokeKind::Inside);
        } else {
            p.rect_stroke(rect, 11.0, Stroke::new(1.0, if hov { Color32::from_rgb(70, 70, 80) } else { LINE }), egui::StrokeKind::Inside);
        }
        let tip = if playing { "ArcheAge is running: open Replays in the game to watch this one" } else { "Double-click to jump into ArcheAge" };
        let resp = resp.on_hover_text(tip);
        if resp.clicked() {
            self.lib.selected = Some(r.n);
            self.lib.confirm = None;
        }
        if resp.double_clicked() && !playing {
            *act = Some(Action::WatchReplay(r.n));
        }
    }

    /// One capture in the list: a small still, its name, the day and who else, its length and its visibility.
    fn capture_row(&mut self, ui: &mut egui::Ui, width: f32, r: &Replay, playing: bool, act: &mut Option<Action>) {
        let (rect, resp) = ui.allocate_exact_size(vec2(width, 76.0), Sense::click());
        let picked = self.lib.selected == Some(r.n);
        let hov = resp.hovered();
        let p = ui.painter().clone();
        if picked {
            bronze(&p, rect, 10.0, 1.0);
            p.rect_stroke(rect, 10.0, Stroke::new(1.5, GOLD), egui::StrokeKind::Inside);
        } else {
            p.rect_filled(rect, 10.0, if hov { Color32::from_rgb(22, 22, 26) } else { PANEL });
            p.rect_stroke(rect, 10.0, Stroke::new(1.0, LINE), egui::StrokeKind::Inside);
        }
        let thumb = Rect::from_min_size(rect.min + vec2(8.0, 8.0), vec2(107.0, 60.0));
        crate::gui::pictures::draw(&p, &self.rec_pic(r), thumb, 7, if r.over_cap { Color32::from_gray(105) } else { Color32::from_gray(230) });
        let x = thumb.right() + 16.0;
        p.text(pos2(x, rect.top() + 16.0), Align2::LEFT_TOP, name_of(r), bold_font(15.0), if r.over_cap { MUTED } else { INK });
        let mut line = library::day(r.when, library::now_unix());
        let other = other_of(r);
        if !other.is_empty() {
            let me = [r.live_me.as_str(), r.me.trim(), "You"].into_iter().find(|n| !n.is_empty()).unwrap_or("You");
            line = format!("{line}  ·  {}  vs  {}", with_class(me, &r.self_class), with_class(&other, &r.other_class));
        }
        if r.over_cap {
            line = "Past your plan's limit".into();
        }
        p.text(pos2(x, rect.top() + 40.0), Align2::LEFT_TOP, line, text_font(13.0), if r.over_cap { AMBER } else { MUTED });
        icon(&p, pos2(rect.right() - 26.0, rect.center().y), 15.0, if r.shares.is_empty() { Icon::Lock } else { Icon::People }, MUTED);
        if let Some(s) = length_of(r) {
            p.text(pos2(rect.right() - 48.0, rect.center().y), Align2::RIGHT_CENTER, length_words(s), text_font(13.5), rgba(214, 212, 208, 255));
        }
        let resp = resp.on_hover_text(if playing { "ArcheAge is running: open Replays in the game to watch this one" } else { "Double-click to jump into ArcheAge" });
        if resp.clicked() {
            self.lib.selected = Some(r.n);
            self.lib.confirm = None;
        }
        if resp.double_clicked() && !playing {
            *act = Some(Action::WatchReplay(r.n));
        }
    }

    /// Whole sessions, under the fights: a heading with what the plan keeps, then one row each, newest first.
    fn sessions_section(&mut self, ui: &mut egui::Ui, data: &Library, playing: bool, act: &mut Option<Action>) {
        let w = ui.available_width() - 8.0;
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            let (hr, _) = ui.allocate_exact_size(vec2(w, 30.0), Sense::hover());
            let p = ui.painter();
            let t = p.text(hr.left_center(), Align2::LEFT_CENTER, "Whole sessions", title_font(21.0), INK);
            p.text(pos2(t.right() + 14.0, t.center().y + 2.0), Align2::LEFT_CENTER, sessions_kept(data), text_font(14.0), MUTED);
        });
        ui.add_space(2.0);
        ui.spacing_mut().item_spacing.y = 8.0;
        for s in &data.sessions {
            ui.horizontal(|ui| {
                ui.add_space(4.0);
                self.session_row(ui, w, s, playing, act);
            });
        }
    }

    /// One session: a tile, its day and time, its length, size and days left (or why it did not open), then Jump into
    /// ArcheAge and Delete (asked on the spot), or where a jump stands.
    fn session_row(&mut self, ui: &mut egui::Ui, width: f32, s: &net::Session, playing: bool, act: &mut Option<Action>) {
        let (rect, resp) = ui.allocate_exact_size(vec2(width, 76.0), Sense::hover());
        let p = ui.painter().clone();
        let now = library::now_unix();
        let failed = self.lib.session_failed.as_ref().filter(|(f, _)| *f == s.n).map(|(_, why)| why.clone());
        let opening = self.lib.session_pending.as_ref().is_some_and(|(q, _)| *q == s.n);
        let running = playing && self.lib.session_launched == Some(s.n);
        p.rect_filled(rect, 10.0, if resp.hovered() { Color32::from_rgb(22, 22, 26) } else { PANEL });
        p.rect_stroke(rect, 10.0, Stroke::new(1.0, if running { rgba(59, 208, 127, 110) } else { LINE }), egui::StrokeKind::Inside);
        let tile = Rect::from_min_size(rect.min + vec2(8.0, 8.0), vec2(107.0, 60.0));
        p.rect_filled(tile, 7.0, gold_a(if s.over_cap { 6 } else { 16 }));
        p.rect_stroke(tile, 7.0, Stroke::new(1.0, gold_a(if s.over_cap { 30 } else { 70 })), egui::StrokeKind::Inside);
        icon(&p, tile.center(), 24.0, if s.over_cap { Icon::Lock } else { Icon::Film }, if s.over_cap { AMBER } else { GOLD });

        let bw = 300.0_f32.min(width * 0.5);
        let buttons = Rect::from_min_max(pos2(rect.right() - 14.0 - bw, rect.top()), pos2(rect.right() - 14.0, rect.bottom()));
        let x = tile.right() + 16.0;
        let tw = (buttons.left() - 12.0 - x).max(40.0);
        let title = format!("{}  ·  {}", library::day(s.when, now), library::clock(s.when));
        let fit = crate::gui::status_bar::fit;
        p.text(pos2(x, rect.top() + 16.0), Align2::LEFT_TOP, fit(&p, &title, tw, bold_font(15.0)), bold_font(15.0), if s.over_cap { MUTED } else { INK });
        let (line, colour) = match &failed {
            Some(why) => (why.clone(), RED),
            None if s.over_cap => ("Past your plan's limit: it goes with your next session".to_string(), AMBER),
            None => (session_facts(s, now), MUTED),
        };
        p.text(pos2(x, rect.top() + 40.0), Align2::LEFT_TOP, fit(&p, &line, tw, text_font(13.0)), text_font(13.0), colour);

        let n = s.n;
        ui.scope_builder(UiBuilder::new().max_rect(buttons).layout(Layout::right_to_left(Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            if self.lib.session_deleting == Some(n) {
                ui.label(RichText::new("Deleting…").font(text_font(13.5)).color(MUTED));
                ui.add(egui::Spinner::new().size(16.0).color(RED));
            } else if self.lib.session_confirm == Some(n) {
                if outline_button(ui, "Keep", None, false, 70.0, 34.0, false).clicked() {
                    self.lib.session_confirm = None;
                }
                if outline_button(ui, "Delete", Some(Icon::Trash), false, 100.0, 34.0, true).on_hover_text("It's removed from the server. This can't be undone.").clicked() {
                    *act = Some(Action::DeleteSession(n));
                }
                ui.label(RichText::new("Delete this session?").font(medium_font(13.5)).color(INK));
            } else if opening {
                ui.label(RichText::new("Opening ArcheAge…").font(medium_font(13.5)).color(INK));
                ui.add(egui::Spinner::new().size(16.0).color(GOLD));
            } else if running {
                ui.label(RichText::new("ArcheAge is running").font(medium_font(13.5)).color(INK));
                let (dot, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                ui.painter().circle_filled(dot.center(), 5.0, GREEN);
            } else {
                if link_button(ui, Icon::Trash, "Delete", true).on_hover_text("Delete this session from the server").clicked() {
                    self.lib.session_confirm = Some(n);
                    self.lib.note = None;
                }
                let can = !playing && !s.over_cap && !self.asking && !self.busy;
                let label = if failed.is_some() { "Retry launch" } else { "Jump into ArcheAge" };
                let tip = if playing {
                    "ArcheAge is running: close it first to jump into a session"
                } else if s.over_cap {
                    "Past your plan's limit: this session can't be opened"
                } else {
                    "Starts ArcheAge and plays this session from the moment you enter the world"
                };
                if outline_button(ui, label, None, true, 0.0, 36.0, false).on_hover_text(tip).clicked() && can {
                    *act = Some(Action::WatchSession(n));
                }
            }
        });
    }

    /// The inspector: the picked capture with Jump into ArcheAge and its launch state, Delete, its sharing, the plan.
    pub(in crate::gui) fn captures_inspector(&mut self, ui: &mut egui::Ui, r: Rect, act: &mut Option<Action>) {
        let p = ui.painter().clone();
        let x = r.left() + 28.0;
        let w = r.width() - 56.0;
        let data = self.lib.data.clone();
        let pick = data.as_ref().and_then(|l| l.replays.iter().find(|c| Some(c.n) == self.lib.selected).cloned());
        let Some(c) = pick else {
            caps(&p, pos2(x, r.top() + 32.0), "Nothing selected", MUTED);
            let g = p.layout("Pick a capture to see it here. Jump into ArcheAge opens it in the game, in the world itself.".into(), text_font(13.5), MUTED, w);
            p.galley(pos2(x, r.top() + 60.0), g, MUTED);
            if let Some(l) = &data {
                self.plan_box(ui, Rect::from_min_max(pos2(x, r.bottom() - 132.0), pos2(x + w, r.bottom() - 24.0)), l, act);
            }
            return;
        };

        // who, where, how long
        let mut y = r.top() + 30.0;
        let tg = p.layout(name_of(&c), title_font(25.0), INK, w);
        let th = tg.size().y;
        p.galley(pos2(x, y), tg, INK);
        y += th + 12.0;
        // each fighter: name, and under it what it played
        let me = if !c.live_me.is_empty() {
            c.live_me.clone()
        } else if c.me.trim().is_empty() {
            self.account_name()
        } else {
            c.me.trim().to_string()
        };
        let other = other_of(&c);
        avatar(&p, pos2(x + 13.0, y + 13.0), 13.0, &me);
        let mr = p.text(pos2(x + 34.0, y + 6.0), Align2::LEFT_CENTER, &me, bold_font(14.5), INK);
        let mc = p.text(pos2(x + 34.0, y + 24.0), Align2::LEFT_CENTER, if c.self_class.is_empty() { "class unknown" } else { c.self_class.trim() }, text_font(12.5), MUTED);
        if !other.is_empty() {
            let vx = mr.right().max(mc.right()) + 12.0;
            let vr = p.text(pos2(vx, y + 13.0), Align2::LEFT_CENTER, "vs", text_font(13.5), MUTED);
            avatar(&p, pos2(vr.right() + 22.0, y + 13.0), 13.0, &other);
            p.text(pos2(vr.right() + 43.0, y + 6.0), Align2::LEFT_CENTER, &other, bold_font(14.5), INK);
            p.text(pos2(vr.right() + 43.0, y + 24.0), Align2::LEFT_CENTER, if c.other_class.is_empty() { "class unknown" } else { c.other_class.trim() }, text_font(12.5), MUTED);
        }
        y += 44.0;
        let day = library::day(c.when, library::now_unix());
        p.text(pos2(x, y), Align2::LEFT_TOP, format!("Captured {}", if day == "Today" || day == "Yesterday" { day.to_lowercase() } else { format!("on {day}") }), text_font(14.5), rgba(214, 212, 208, 255));
        y += 24.0;
        let mut facts = vec![outcome(&c.title).to_string(), "2 players".to_string()];
        if other.is_empty() {
            facts.pop();
        }
        if let Some(s) = length_of(&c) {
            facts.push(length_words(s));
        }
        p.text(pos2(x, y), Align2::LEFT_TOP, facts.join("  ·  "), text_font(14.5), rgba(214, 212, 208, 255));
        y += 40.0;

        // Jump into ArcheAge, or where that stands
        let state = self.launch_state(c.n);
        let playing = self.child.is_some();
        match state {
            Launch::Opening => {
                let b = Rect::from_min_size(pos2(x, y), vec2(w, 92.0));
                p.rect_filled(b, 10.0, gold_a(14));
                p.rect_stroke(b, 10.0, Stroke::new(1.0, gold_a(90)), egui::StrokeKind::Inside);
                ui.scope_builder(UiBuilder::new().max_rect(Rect::from_min_size(b.min + vec2(16.0, 15.0), vec2(22.0, 22.0))), |ui| {
                    ui.add(egui::Spinner::new().size(18.0).color(GOLD));
                });
                p.text(b.min + vec2(46.0, 16.0), Align2::LEFT_TOP, "Opening ArcheAge…", bold_font(15.5), INK);
                let g = p.layout("The moment opens once you're in the world. You can keep browsing.".into(), text_font(13.0), MUTED, w - 62.0);
                p.galley(b.min + vec2(46.0, 42.0), g, MUTED);
                y = b.bottom() + 14.0;
            }
            Launch::Running => {
                let b = Rect::from_min_size(pos2(x, y), vec2(w, 74.0));
                p.rect_filled(b, 10.0, rgba(59, 208, 127, 14));
                p.rect_stroke(b, 10.0, Stroke::new(1.0, rgba(59, 208, 127, 90)), egui::StrokeKind::Inside);
                p.circle_filled(b.min + vec2(24.0, 25.0), 5.0, GREEN);
                p.text(b.min + vec2(42.0, 15.0), Align2::LEFT_TOP, "ArcheAge is running", bold_font(15.5), INK);
                p.text(b.min + vec2(42.0, 41.0), Align2::LEFT_TOP, "The moment opens once you're in the world.", text_font(13.0), MUTED);
                y = b.bottom() + 14.0;
            }
            Launch::Failed(why) => {
                let g = p.layout(why, text_font(13.0), MUTED, w - 62.0);
                let b = Rect::from_min_size(pos2(x, y), vec2(w, 52.0 + g.size().y + 54.0));
                p.rect_filled(b, 10.0, rgba(224, 118, 90, 16));
                p.rect_stroke(b, 10.0, Stroke::new(1.0, rgba(224, 118, 90, 110)), egui::StrokeKind::Inside);
                icon(&p, b.min + vec2(26.0, 26.0), 19.0, Icon::Warning, RED);
                p.text(b.min + vec2(46.0, 16.0), Align2::LEFT_TOP, "ArcheAge didn't start", bold_font(15.5), INK);
                let gh = g.size().y;
                p.galley(b.min + vec2(46.0, 42.0), g, MUTED);
                ui.scope_builder(UiBuilder::new().max_rect(Rect::from_min_size(b.min + vec2(46.0, 50.0 + gh), vec2(w - 62.0, 38.0))).layout(Layout::left_to_right(Align::Center)), |ui| {
                    if primary_button(ui, "Retry launch", Some(Icon::Refresh), false, 0.0, 36.0, !playing).clicked() {
                        *act = Some(Action::WatchReplay(c.n));
                    }
                });
                y = b.bottom() + 14.0;
            }
            Launch::None => {
                let can = !playing && !c.over_cap && !self.asking && !self.busy;
                let sb = Rect::from_min_size(pos2(x, y), vec2(w, 46.0));
                let share = ui.scope_builder(UiBuilder::new().max_rect(sb), |ui| primary_button(ui, "Share clip", Some(Icon::Share), false, w, 46.0, !c.over_cap)).inner;
                let stip = if c.over_cap { "Past your plan's limit: this capture can't be shared" } else { "Share this moment with your friends, your guild or the community" };
                if share.on_hover_text(stip).clicked() {
                    *act = Some(Action::OpenShare(Some(c.n)));
                }
                let b = Rect::from_min_size(pos2(x, sb.bottom() + 12.0), vec2(w, 46.0));
                let resp = ui.scope_builder(UiBuilder::new().max_rect(b), |ui| outline_button(ui, "Jump into ArcheAge", None, true, w, 46.0, false)).inner;
                let tip = if playing {
                    "ArcheAge is running: open Replays in the game to watch this one"
                } else if c.over_cap {
                    "Past your plan's limit: this capture can't be opened"
                } else {
                    "Starts ArcheAge and opens this moment once you're in the world"
                };
                if resp.on_hover_text(tip).clicked() && can {
                    *act = Some(Action::WatchReplay(c.n));
                }
                y = b.bottom() + 14.0;
                if playing {
                    let g = p.layout("ArcheAge is running: open Replays in the game to watch this one.".into(), text_font(13.0), MUTED, w);
                    let gh = g.size().y;
                    p.galley(pos2(x, y), g, MUTED);
                    y += gh + 10.0;
                }
            }
        }

        // past the plan's limit
        if c.over_cap {
            let line = if data.as_ref().is_some_and(|l| !l.upgrade_url.is_empty()) { "Your plan keeps fewer captures than you have: this one goes with your next recording. Upgrade to keep it." } else { "Your plan keeps fewer captures than you have: this one goes with your next recording." };
            let g = p.layout(line.into(), text_font(13.0), AMBER, w - 28.0);
            let gh = g.size().y;
            icon(&p, pos2(x + 8.0, y + 9.0), 15.0, Icon::Lock, AMBER);
            p.galley(pos2(x + 28.0, y), g, AMBER);
            y += gh + 12.0;
        }

        // Delete, asked on the spot
        if self.lib.deleting == Some(c.n) {
            ui.scope_builder(UiBuilder::new().max_rect(Rect::from_min_size(pos2(x, y), vec2(w, 32.0))).layout(Layout::left_to_right(Align::Center)), |ui| {
                ui.add(egui::Spinner::new().size(16.0).color(RED));
                ui.label(RichText::new("Deleting…").font(text_font(13.5)).color(MUTED));
            });
            y += 40.0;
        } else if self.lib.confirm == Some(c.n) {
            let b = Rect::from_min_size(pos2(x, y), vec2(w, 112.0));
            p.rect_filled(b, 10.0, rgba(224, 118, 90, 14));
            p.rect_stroke(b, 10.0, Stroke::new(1.0, rgba(224, 118, 90, 110)), egui::StrokeKind::Inside);
            p.text(b.min + vec2(16.0, 14.0), Align2::LEFT_TOP, "Delete this capture?", bold_font(15.5), INK);
            p.text(b.min + vec2(16.0, 38.0), Align2::LEFT_TOP, "It's removed from the server. This can't be undone.", text_font(13.0), MUTED);
            ui.scope_builder(UiBuilder::new().max_rect(Rect::from_min_max(b.min + vec2(16.0, 64.0), b.max - vec2(16.0, 12.0))).layout(Layout::left_to_right(Align::Center)), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if outline_button(ui, "Delete", Some(Icon::Trash), false, 110.0, 34.0, true).clicked() {
                    *act = Some(Action::DeleteReplay(c.n));
                }
                if outline_button(ui, "Keep", None, false, 84.0, 34.0, false).clicked() {
                    self.lib.confirm = None;
                }
            });
            y = b.bottom() + 12.0;
        } else if let Some((_, text)) = self.hub.rename.as_mut().filter(|(rn, _)| *rn == c.n) {
            let busy = self.hub.busy.contains(&Op::Rename(c.n));
            let (mut save, mut cancel) = (None, false);
            ui.scope_builder(UiBuilder::new().max_rect(Rect::from_min_size(pos2(x, y), vec2(w, 40.0))).layout(Layout::left_to_right(Align::Center)), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let f = input_box(ui, text, Icon::Pencil, "A name for this capture", w - 114.0, 40.0);
                let enter = f.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (primary_button(ui, "Save", None, false, 66.0, 38.0, !busy).clicked() || enter) && !busy {
                    save = Some(text.clone());
                }
                if icon_button(ui, Icon::Close, 32.0, "Keep the name it has", false).clicked() {
                    cancel = true;
                }
            });
            y += 46.0;
            p.text(pos2(x, y), Align2::LEFT_TOP, "Empty: the fight's own title. Up to 64 characters.", text_font(12.0), FAINT);
            y += 26.0;
            if let Some(t) = save {
                *act = Some(Action::Shares(Do::Rename(c.n, t)));
            }
            if cancel {
                self.hub.rename = None;
            }
        } else {
            ui.scope_builder(UiBuilder::new().max_rect(Rect::from_min_size(pos2(x - 2.0, y), vec2(w, 32.0))).layout(Layout::left_to_right(Align::Center)), |ui| {
                ui.spacing_mut().item_spacing.x = 18.0;
                if link_button(ui, Icon::Pencil, "Rename", false).on_hover_text("Give this capture a name of your own").clicked() {
                    self.hub.rename = Some((c.n, c.name.clone().unwrap_or_default()));
                }
                if link_button(ui, Icon::Trash, "Delete", true).on_hover_text("Delete this capture from the server").clicked() {
                    self.lib.confirm = Some(c.n);
                    self.lib.note = None;
                }
            });
            y += 40.0;
        }

        // sharing
        rule(&p, x, x + w, y + 6.0);
        y += 26.0;
        caps(&p, pos2(x, y), "Sharing", MUTED);
        y += 30.0;
        if c.shares.is_empty() {
            icon(&p, pos2(x + 10.0, y + 14.0), 20.0, Icon::Lock, INK);
            p.text(pos2(x + 34.0, y), Align2::LEFT_TOP, "Private", bold_font(15.0), INK);
            p.text(pos2(x + 34.0, y + 23.0), Align2::LEFT_TOP, "Only you can see this capture.", text_font(13.5), rgba(214, 212, 208, 255));
            y += 58.0;
        } else {
            let guild = self.hub.social.data.as_ref().and_then(|s| s.guild.as_ref().map(|g| g.name.clone()));
            for sh in &c.shares {
                let (ic, name, line) = match Audience::parse(&sh.audience) {
                    Some(Audience::Guild) => (Icon::Shield, "Guild", guild.as_ref().map(|g| format!("Visible to members of {g}.")).unwrap_or_else(|| "Visible to your guild's members.".into())),
                    Some(Audience::Community) => (Icon::Compass, "Community", "Anyone on this server can watch it.".to_string()),
                    _ => (Icon::People, "Friends", "Visible to your friends.".to_string()),
                };
                icon(&p, pos2(x + 10.0, y + 14.0), 20.0, ic, GOLD);
                p.text(pos2(x + 34.0, y), Align2::LEFT_TOP, name, bold_font(15.0), INK);
                let line = crate::gui::status_bar::fit(&p, &line, w - 34.0 - 70.0, text_font(13.5));
                p.text(pos2(x + 34.0, y + 23.0), Align2::LEFT_TOP, line, text_font(13.5), rgba(214, 212, 208, 255));
                let busy = self.hub.busy.contains(&Op::Unshare(sh.id));
                ui.scope_builder(UiBuilder::new().max_rect(Rect::from_min_size(pos2(x + w - 70.0, y), vec2(70.0, 26.0))).layout(Layout::right_to_left(Align::Center)), |ui| {
                    if busy {
                        ui.add(egui::Spinner::new().size(14.0).color(MUTED));
                    } else if ui.add(egui::Button::new(RichText::new("Stop").font(medium_font(13.5)).color(RED)).frame(false)).on_hover_text("Stop sharing it with them").clicked() {
                        *act = Some(Action::Shares(Do::Unshare(sh.id)));
                    }
                });
                y += 56.0;
            }
        }
        rule(&p, x, x + w, y);

        if let Some(l) = &data {
            let plan = Rect::from_min_max(pos2(x, (y + 20.0).max(r.bottom() - 132.0)), pos2(x + w, r.bottom() - 24.0));
            if plan.height() > 80.0 {
                self.plan_box(ui, plan, l, act);
            }
        }
    }

    /// The Share clip dialog: who to share with (friends, the guild, the community), a note, and Share. The server
    /// checks the choice (a guild share needs a guild) and lists the share once it took it.
    pub(in crate::gui) fn share_dialog(&mut self, ctx: &egui::Context, act: &mut Option<Action>) {
        let Some(n) = self.hub.dialog.as_ref().map(|d| d.n) else { return };
        let Some(c) = self.lib.data.as_ref().and_then(|l| l.replays.iter().find(|r| r.n == n).cloned()) else {
            self.hub.dialog = None;
            return;
        };
        // None: not known yet; Some(None): the server said there is no guild
        let guild: Option<Option<String>> = self.hub.social.data.as_ref().map(|s| s.guild.as_ref().map(|g| g.name.clone()));
        let busy = self.hub.busy.contains(&Op::Share(n));
        let mut close = false;
        let moment = self.rec_pic(&c);
        let Some(d) = self.hub.dialog.as_mut() else { return };
        egui::Area::new(egui::Id::NULL.with("share-clip")).order(egui::Order::Foreground).anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0)).show(ctx, |ui| {
            let full = ctx.content_rect();
            ui.painter().rect_filled(full, 0.0, rgba(0, 0, 0, 150));
            // the dimmed backdrop takes the clicks, so nothing behind the dialog can be pressed
            let _ = ui.interact(full, ui.scope_id().with("backdrop"), Sense::click_and_drag());
            let r = Rect::from_center_size(full.center(), vec2(620.0, 590.0));
            card(ui.painter(), r);
            let p = ui.painter().clone();
            let x = r.left() + 32.0;
            let w = r.width() - 64.0;
            p.text(pos2(x, r.top() + 28.0), Align2::LEFT_TOP, "Share clip", title_font(28.0), INK);
            ui.scope_builder(UiBuilder::new().max_rect(Rect::from_center_size(pos2(r.right() - 40.0, r.top() + 46.0), vec2(34.0, 34.0))), |ui| {
                if icon_button(ui, Icon::Close, 34.0, "Close", false).clicked() {
                    close = true;
                }
            });

            // the moment
            let thumb = Rect::from_min_size(pos2(x, r.top() + 84.0), vec2(168.0, 90.0));
            crate::gui::pictures::draw(&p, &moment, thumb, 8, Color32::WHITE);
            let tx = thumb.right() + 24.0;
            p.text(pos2(tx, thumb.top() + 20.0), Align2::LEFT_TOP, crate::gui::status_bar::fit(&p, &name_of(&c), r.right() - 32.0 - tx, bold_font(19.0)), bold_font(19.0), INK);
            let mut line = library::day(c.when, library::now_unix());
            if let Some(s) = length_of(&c) {
                line = format!("{line}  ·  {}", length_words(s));
            }
            p.text(pos2(tx, thumb.top() + 52.0), Align2::LEFT_TOP, line, text_font(14.5), rgba(214, 212, 208, 255));
            let mut y = thumb.bottom() + 18.0;
            rule(&p, x, x + w, y);
            y += 20.0;

            // who with
            p.text(pos2(x, y), Align2::LEFT_TOP, "Share with", medium_font(15.5), INK);
            y += 30.0;
            let seg = Rect::from_min_size(pos2(x, y), vec2(w, 44.0));
            p.rect_stroke(seg, 9.0, Stroke::new(1.0, EDGE), egui::StrokeKind::Inside);
            let third = w / 3.0;
            for (k, a) in Audience::ALL.into_iter().enumerate() {
                let b = Rect::from_min_size(pos2(x + third * k as f32, y), vec2(third, 44.0));
                let resp = ui.interact(b, ui.scope_id().with(("aud", k)), Sense::click());
                resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, d.audience == a, a.label()));
                let on = d.audience == a;
                if on {
                    bronze(&p, b, 9.0, 1.2);
                    p.rect_stroke(b, 9.0, Stroke::new(1.3, GOLD), egui::StrokeKind::Inside);
                } else if resp.hovered() {
                    p.rect_filled(b.shrink(1.0), 9.0, rgba(255, 255, 255, 8));
                }
                let ic = match a {
                    Audience::Friends => Icon::People,
                    Audience::Guild => Icon::Shield,
                    Audience::Community => Icon::Compass,
                };
                let g = p.layout_no_wrap(a.label().to_string(), medium_font(15.0), INK);
                let gw = g.size().x + 28.0;
                let start = b.center().x - gw / 2.0;
                icon(&p, pos2(start + 9.0, b.center().y), 17.0, ic, if on { GOLD_HI } else { INK });
                p.galley(pos2(start + 28.0, b.center().y - g.size().y / 2.0), g, INK);
                if resp.clicked() && !d.sending {
                    d.audience = a;
                }
            }
            y += 58.0;

            // what that means
            let no_guild = d.audience == Audience::Guild && matches!(guild, Some(None));
            let (ic, name, sub) = match d.audience {
                Audience::Friends => (Icon::People, "Your friends".to_string(), "Visible to your friends in ArcheAge.".to_string()),
                Audience::Guild => match &guild {
                    Some(Some(g)) => (Icon::Shield, g.clone(), "Visible to members of this guild.".to_string()),
                    Some(None) => (Icon::Shield, "No guild".to_string(), "Your character is not in a guild. Join one in ArcheAge first.".to_string()),
                    None => (Icon::Shield, "Your guild".to_string(), "Visible to members of your guild.".to_string()),
                },
                Audience::Community => (Icon::Compass, "Everyone on this server".to_string(), "Anyone signed in can watch it, save it and reply.".to_string()),
            };
            let ac = Rect::from_min_size(pos2(x, y), vec2(w, 78.0));
            if no_guild {
                p.rect_stroke(ac, 10.0, Stroke::new(1.0, EDGE), egui::StrokeKind::Inside);
            } else {
                bronze(&p, ac, 10.0, 0.8);
                p.rect_stroke(ac, 10.0, Stroke::new(1.0, gold_a(110)), egui::StrokeKind::Inside);
            }
            icon(&p, pos2(ac.left() + 44.0, ac.center().y), 30.0, ic, if no_guild { MUTED } else { INK });
            p.line_segment([pos2(ac.left() + 88.0, ac.top() + 18.0), pos2(ac.left() + 88.0, ac.bottom() - 18.0)], Stroke::new(1.0, EDGE));
            p.text(pos2(ac.left() + 112.0, ac.top() + 16.0), Align2::LEFT_TOP, crate::gui::status_bar::fit(&p, &name, w - 130.0, bold_font(18.0)), bold_font(18.0), if no_guild { MUTED } else { INK });
            p.text(pos2(ac.left() + 112.0, ac.top() + 46.0), Align2::LEFT_TOP, crate::gui::status_bar::fit(&p, &sub, w - 130.0, text_font(14.0)), text_font(14.0), rgba(214, 212, 208, 255));
            y = ac.bottom() + 20.0;

            // a note
            p.text(pos2(x, y), Align2::LEFT_TOP, "Add a note (optional)", medium_font(15.0), INK);
            y += 28.0;
            let nb = Rect::from_min_size(pos2(x, y), vec2(w, 70.0));
            ui.scope_builder(UiBuilder::new().max_rect(nb), |ui| {
                ui.add_sized(nb.size(), egui::TextEdit::multiline(&mut d.note).font(text_font(15.0)).hint_text("Watch the gangplank at 00:42.").char_limit(280).desired_width(w).interactive(!d.sending));
            });
            y = nb.bottom() + 12.0;
            if let Some(e) = &d.error {
                p.text(pos2(x, y), Align2::LEFT_TOP, crate::gui::status_bar::fit(&p, e, w, text_font(13.0)), text_font(13.0), AMBER);
            }

            // Cancel, Share
            let label = format!("Share to {}", d.audience.label().to_lowercase());
            let br = Rect::from_min_max(pos2(x, r.bottom() - 64.0), pos2(r.right() - 32.0, r.bottom() - 22.0));
            ui.scope_builder(UiBuilder::new().max_rect(br).layout(Layout::right_to_left(Align::Center)), |ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                if busy {
                    ui.add(egui::Spinner::new().size(20.0).color(GOLD));
                } else if primary_button(ui, &label, None, false, 0.0, 42.0, !no_guild).clicked() {
                    *act = Some(Action::Shares(Do::Share(c.n, d.audience, d.note.clone())));
                }
                if outline_button(ui, "Cancel", None, false, 110.0, 42.0, false).clicked() {
                    close = true;
                }
            });
        });
        if close && !busy {
            self.hub.dialog = None;
        }
    }

    /// The plan, as the server last said it, with Upgrade when the server gives a page for it.
    fn plan_box(&mut self, ui: &mut egui::Ui, r: Rect, l: &Library, act: &mut Option<Action>) {
        let p = ui.painter().clone();
        let soon = ending_soon(l);
        caps(&p, r.min, "Your plan", MUTED);
        let (name, line) = plan_words(l);
        let line = match soon {
            Some(0) => "Replay+ has ended: the server will say Free on the next refresh".to_string(),
            Some(d) => format!("{line} · {d} day{} left", if d == 1 { "" } else { "s" }),
            None => line,
        };
        let nr = p.text(r.min + vec2(0.0, 26.0), Align2::LEFT_TOP, &name, bold_font(16.0), if l.is_sub() { GOLD_HI } else { INK });
        if l.is_sub() {
            icon(&p, pos2(nr.right() + 14.0, nr.center().y), 14.0, Icon::Star, if soon.is_some() { AMBER } else { GOLD });
        }
        let g = p.layout(line, text_font(13.0), if soon.is_some() { AMBER } else { MUTED }, r.width());
        p.galley(r.min + vec2(0.0, 50.0), g, MUTED);
        if !l.is_sub() && !l.upgrade_url.is_empty() {
            ui.scope_builder(UiBuilder::new().max_rect(Rect::from_min_size(pos2(r.right() - 120.0, r.top() + 18.0), vec2(120.0, 34.0))).layout(Layout::right_to_left(Align::Center)), |ui| {
                if outline_button(ui, "Upgrade", None, true, 0.0, 32.0, false).on_hover_text("Replay+ keeps far more of your captures. Opens the server's page.").clicked() {
                    *act = Some(Action::Upgrade);
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_split_into_outcome_and_length() {
        assert_eq!(split_length("beat Opponent 0:42"), ("beat Opponent", Some("0:42")));
        assert_eq!(split_length("fought 10 min"), ("fought 10 min", None));
        assert_eq!(outcome("beat Opponent 0:42"), "Won");
        assert_eq!(outcome("lost to Opponent 1-2 1:14"), "Lost");
        assert_eq!(outcome("left the ring 0:12"), "Fight");
        assert_eq!(display_title("beat Opponent 0:42"), "Beat Opponent");
        assert_eq!(display_title(""), "Untitled capture");
    }

    #[test]
    fn lengths_read_as_people_say_them() {
        assert_eq!(seconds("0:42"), Some(42));
        assert_eq!(seconds("2:18"), Some(138));
        assert_eq!(seconds("1:02:03"), Some(3723));
        assert_eq!(seconds("x"), None);
        assert_eq!(length_words(42), "42s");
        assert_eq!(length_words(138), "2m 18s");
        assert_eq!(length_words(3723), "1h 02m");
    }

    fn rep(n: i32, title: &str, when: i64, other: &str) -> Replay {
        Replay { n, title: title.into(), when, me: "Me".into(), other: other.into(), ..Default::default() }
    }

    #[test]
    fn the_page_searches_filters_and_sorts() {
        let l = Library { replays: vec![rep(1, "beat Ren 0:42", 100, "Ren"), rep(2, "lost to Ivy 2:18", 300, "Ivy"), rep(3, "beat Ivy 1:05", 200, "Ivy")], ..Default::default() };
        let ns = |v: Vec<Replay>| v.iter().map(|r| r.n).collect::<Vec<_>>();
        assert_eq!(ns(shown(&l, "", 0, 0)), vec![2, 3, 1]);
        assert_eq!(ns(shown(&l, "", 0, 1)), vec![1, 3, 2]);
        assert_eq!(ns(shown(&l, "", 0, 2)), vec![2, 3, 1]);
        assert_eq!(ns(shown(&l, "ivy", 0, 0)), vec![2, 3]);
        assert_eq!(ns(shown(&l, "", 1, 0)), vec![2, 3, 1]);
        assert!(shown(&l, "", 2, 0).is_empty());
        // shared ones, as the server lists their shares; a name of the player's own is searched too
        let mut l = l;
        l.replays[2].shares = vec![net::ReplayShare { id: 9, audience: "guild".into() }];
        l.replays[0].name = Some("Gangplank hold".into());
        assert_eq!(ns(shown(&l, "", 1, 0)), vec![2, 1]);
        assert_eq!(ns(shown(&l, "", 2, 0)), vec![3]);
        assert_eq!(ns(shown(&l, "gangplank", 0, 0)), vec![1]);
        assert_eq!(name_of(&l.replays[0]), "Gangplank hold");
        assert_eq!(name_of(&l.replays[1]), "Lost to Ivy");
    }

    #[test]
    fn the_plan_is_said_as_the_server_gave_it() {
        let free = Library { plan: "free".into(), cap: 3, ..Default::default() };
        assert_eq!(plan_words(&free).0, "Free");
        assert!(plan_words(&free).1.contains("newest 3"));
        let sub = Library { plan: "sub".into(), cap: 50, plan_expires_at: Some("2027-01-01T00:00:00Z".into()), ..Default::default() };
        assert_eq!(plan_words(&sub), ("Replay+".into(), "Keeping up to 50 recordings · until 1 Jan 2027".into()));
        let tester = Library { plan: "tester".into(), cap: 65_535, session_cap: 65_535, session_days: 65_535, ..Default::default() };
        assert!(tester.is_sub() && tester.is_tester());
        assert_eq!(plan_words(&tester).0, "Tester");
        assert_eq!(sessions_kept(&tester), "0 kept  ·  no limits");
        assert_eq!(ending_soon(&tester), None);
        let kept = net::Session { bytes: 1 << 20, expires_at: (library::now_unix() + 65_535 * 86_400) * 1000, ..Default::default() };
        assert_eq!(session_facts(&kept, library::now_unix()), "1 MB  ·  kept");
        let soon = Library { plan: "sub".into(), plan_expires_at: Some(iso(library::now_unix() + 2 * 86_400)), ..Default::default() };
        assert_eq!(ending_soon(&soon), Some(2));
        assert_eq!(ending_soon(&sub), None);
        assert_eq!(ending_soon(&free), None);
    }

    fn iso(t: i64) -> String {
        let d = t.div_euclid(86_400);
        let s = t.rem_euclid(86_400);
        // the inverse of library::date for the test only, through the same day counting
        let day = library::date(d * 86_400);
        let mut it = day.split(' ');
        let (dd, mon, y) = (it.next().unwrap(), it.next().unwrap(), it.next().unwrap());
        let m = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"].iter().position(|x| *x == mon).unwrap() + 1;
        format!("{y}-{m:02}-{:02}T{:02}:{:02}:{:02}Z", dd.parse::<u32>().unwrap(), s / 3600, s % 3600 / 60, s % 60)
    }

    #[test]
    fn only_a_web_address_is_opened() {
        assert!(open_upgrade("file:///C:/Windows/System32/calc.exe").is_err());
        assert!(open_upgrade("C:\\evil.exe").is_err());
        assert!(open_upgrade("https://x.invalid/a b").is_err());
    }

    #[test]
    fn a_watch_is_taken_once() {
        let mut l = Lib { pending: Some((5, Instant::now())), ..Default::default() };
        assert_eq!(l.take_pending(), Some(5));
        assert_eq!(l.take_pending(), None);
    }
}
