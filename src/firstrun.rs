//! The two choices around signing in, as plain state the window draws (gui/screens/setup.rs and chooser.rs):
//!
//! - **First-run setup**, before the first sign-in: the AA Classic folder (found by find.rs on its own, or picked),
//!   what to bring over from AA Classic (transfer.rs does the moving), then done, which leads to sign-in or sign-up.
//!   The "bring over" step is skipped when this PC has no AA Classic profile to bring anything from.
//! - **PTS or Replay**, after signing in: two sides of the launcher. PTS starts the game on the arena server (the box
//!   at `core::DEFAULT_SERVER` runs the `pts` game package); Replay is the Library, Community and Guild. The last
//!   choice is kept in launcher.json, so the next start opens that side; either side can switch to the other.

use crate::core::Config;
use crate::find;
use serde::{Deserialize, Serialize};

/// The launcher's two sides.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Side {
    Pts,
    Replay,
}

impl Side {
    pub fn name(self) -> &'static str {
        match self {
            Side::Pts => "PTS",
            Side::Replay => "Replay",
        }
    }
}

/// What the window shows once signed in: the chooser, or the side chosen last time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Chooser,
    Side(Side),
}

/// The chooser comes up while no side was ever chosen, or when the player asks for it; otherwise the remembered side.
pub fn view(cfg: &Config, choosing: bool) -> View {
    match (cfg.side, choosing) {
        (Some(s), false) => View::Side(s),
        _ => View::Chooser,
    }
}

/// Picks a side and keeps it (the caller saves the config).
pub fn choose(cfg: &mut Config, side: Side) {
    cfg.side = Some(side);
}

/// The steps of the first-run setup, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// where AA Classic is: found by itself, or picked by hand
    Folder,
    /// what to bring over from AA Classic
    Carry,
    /// done: on to sign-in or sign-up
    Done,
}

impl Step {
    pub const ALL: [Step; 3] = [Step::Folder, Step::Carry, Step::Done];

    pub fn title(self) -> &'static str {
        match self {
            Step::Folder => "AA Classic",
            Step::Carry => "Bring over",
            Step::Done => "Done",
        }
    }
}

/// The search for AA Classic, as the folder step shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Search {
    /// found (or picked): the folder and how it was found, in words
    Found(find::Hit),
    /// looked in Windows' list of programs, AA Classic's own setting and the usual folders on every drive
    NotFound,
}

impl Search {
    /// The saved folder when it still holds AA Classic, else what find.rs finds now.
    pub fn run(saved: Option<&std::path::Path>) -> Search {
        Search::from(saved.filter(|d| find::is_aac(d)).map(|d| find::Hit { dir: d.to_path_buf(), how: "the folder you chose" }).or_else(find::aac))
    }

    pub fn from(hit: Option<find::Hit>) -> Search {
        hit.map(Search::Found).unwrap_or(Search::NotFound)
    }

    pub fn found(&self) -> Option<&find::Hit> {
        match self {
            Search::Found(h) => Some(h),
            Search::NotFound => None,
        }
    }
}

/// The first-run setup's place.
#[derive(Clone, Debug)]
pub struct Setup {
    pub step: Step,
    pub search: Search,
    /// this PC has an AA Classic profile (Documents\AAClassic) to bring things from; without one "Bring over" is skipped
    pub has_profile: bool,
}

impl Setup {
    pub fn new(search: Search, has_profile: bool) -> Setup {
        Setup { step: Step::Folder, search, has_profile }
    }

    /// The steps this setup goes through (the stepper's dots): "Bring over" only with something to bring from.
    pub fn steps(&self) -> Vec<Step> {
        Step::ALL.into_iter().filter(|s| !self.skips(*s)).collect()
    }

    pub fn skips(&self, s: Step) -> bool {
        s == Step::Carry && !self.has_profile
    }

    /// On to the next step that is not skipped (Done stays Done).
    pub fn next(&mut self) {
        let steps = self.steps();
        let at = steps.iter().position(|s| *s == self.step).unwrap_or(0);
        self.step = steps[(at + 1).min(steps.len() - 1)];
    }

    /// Back to the step before (the folder step stays).
    pub fn back(&mut self) {
        let steps = self.steps();
        let at = steps.iter().position(|s| *s == self.step).unwrap_or(0);
        self.step = steps[at.saturating_sub(1)];
    }

    /// Where the stepper's current dot is, and how many there are.
    pub fn place(&self) -> (usize, usize) {
        let steps = self.steps();
        (steps.iter().position(|s| *s == self.step).unwrap_or(0), steps.len())
    }
}

/// Is the first-run setup shown at this start? Not after it was finished once, and not for a player already signed
/// in on this PC (a launcher from before the setup existed). `forced`: AAEMU_SANDBOX_SETUP, for screenshots.
pub fn needs_setup(cfg: &Config, signed_in: bool, forced: bool) -> bool {
    forced || (!cfg.setup_done && !signed_in)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn hit() -> find::Hit {
        find::Hit { dir: PathBuf::from(r"D:\Games\AAClassic"), how: "the Windows list of installed programs" }
    }

    #[test]
    fn chooser_until_a_side_is_chosen_then_that_side() {
        let mut cfg = Config::default();
        assert_eq!(cfg.side, None);
        assert_eq!(view(&cfg, false), View::Chooser);
        choose(&mut cfg, Side::Pts);
        assert_eq!(view(&cfg, false), View::Side(Side::Pts));
        // switching back from a side shows the chooser again, with the last choice still kept
        assert_eq!(view(&cfg, true), View::Chooser);
        assert_eq!(cfg.side, Some(Side::Pts));
        choose(&mut cfg, Side::Replay);
        assert_eq!(view(&cfg, false), View::Side(Side::Replay));
    }

    #[test]
    fn the_chosen_side_and_finished_setup_survive_a_restart() {
        let dir = std::env::temp_dir().join(format!("aac-firstrun-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let paths = crate::core::Paths::at(&dir);
        let mut cfg = Config::load(&paths);
        assert_eq!(cfg.side, None);
        assert!(!cfg.setup_done);
        choose(&mut cfg, Side::Pts);
        cfg.setup_done = true;
        cfg.save(&paths).unwrap();
        let again = Config::load(&paths);
        assert_eq!(again.side, Some(Side::Pts));
        assert!(again.setup_done);
        assert_eq!(view(&again, false), View::Side(Side::Pts));
        // a launcher.json from before either existed reads as no side and setup not done
        std::fs::write(paths.config_file(), r#"{"username":"old","mode":"Standard"}"#).unwrap();
        let old = Config::load(&paths);
        assert_eq!((old.side, old.setup_done), (None, false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn steps_go_folder_carry_done_and_back() {
        let mut s = Setup::new(Search::Found(hit()), true);
        assert_eq!(s.steps(), vec![Step::Folder, Step::Carry, Step::Done]);
        assert_eq!(s.step, Step::Folder);
        assert_eq!(s.place(), (0, 3));
        s.next();
        assert_eq!(s.step, Step::Carry);
        assert_eq!(s.place(), (1, 3));
        s.next();
        assert_eq!(s.step, Step::Done);
        s.next();
        assert_eq!(s.step, Step::Done, "Done is the last step");
        s.back();
        assert_eq!(s.step, Step::Carry);
        s.back();
        s.back();
        assert_eq!(s.step, Step::Folder, "the folder step is the first");
    }

    #[test]
    fn nothing_to_bring_over_skips_that_step_both_ways() {
        let mut s = Setup::new(Search::Found(hit()), false);
        assert_eq!(s.steps(), vec![Step::Folder, Step::Done]);
        assert!(s.skips(Step::Carry));
        s.next();
        assert_eq!(s.step, Step::Done);
        assert_eq!(s.place(), (1, 2));
        s.back();
        assert_eq!(s.step, Step::Folder);
    }

    #[test]
    fn the_search_result_says_found_or_not() {
        assert_eq!(Search::from(Some(hit())).found(), Some(&hit()));
        assert_eq!(Search::from(None), Search::NotFound);
        assert_eq!(Search::NotFound.found(), None);
        // a saved folder that no longer holds AA Classic is not taken as found
        let dir = std::env::temp_dir().join(format!("aac-firstrun-search-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("binNext")).unwrap();
        std::fs::write(dir.join("game_pak"), b"x").unwrap();
        std::fs::write(dir.join("binNext").join("archeage.exe"), b"x").unwrap();
        assert_eq!(Search::run(Some(&dir)), Search::Found(find::Hit { dir: dir.clone(), how: "the folder you chose" }));
        // not found is still a step you can go on from: the folder can be picked later in Settings
        let mut s = Setup::new(Search::NotFound, true);
        s.next();
        assert_eq!(s.step, Step::Carry);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn setup_shows_on_a_first_start_only() {
        let mut cfg = Config::default();
        assert!(needs_setup(&cfg, false, false));
        // already signed in on this PC (an older launcher): straight on
        assert!(!needs_setup(&cfg, true, false));
        cfg.setup_done = true;
        assert!(!needs_setup(&cfg, false, false));
        assert!(needs_setup(&cfg, true, true), "forced for screenshots");
    }
}
