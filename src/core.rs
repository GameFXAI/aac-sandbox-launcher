//! Everything the launcher does to the disk and to processes, without any window code.
//!
//! The rules this module keeps (see README.md):
//! - From the AA Classic install it only ever opens `binNext\*` (to copy it) and `game_pak` (to hardlink or copy it).
//!   `sfcl` (the AAC launcher's saved login), the AAC launcher and every other file there are never opened.
//! - It never writes outside its own folder (`%LOCALAPPDATA%\AAEmuSandbox`).
//! - The client it starts uses a sandbox user folder instead of `Documents\AAClassic`, and has the client's own
//!   crash and performance uploads to AA Classic switched off.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::SystemTime;

pub const APP_DIR: &str = "AAEmuSandbox";

/// Names our copy's folder when it is on AA Classic's drive instead of in the launcher's folder.
const CLIENT_DIR_FILE: &str = "client-dir.txt";

/// `X:\AAReplay\client` (or the same under a mount folder): the only shape a moved copy's folder can have, so a
/// damaged or edited `client-dir.txt` cannot point our writes at any other folder.
fn is_other_drive_client(d: &Path) -> bool {
    let s = d.to_string_lossy().replace('/', "\\").to_lowercase();
    d.is_absolute() && s.ends_with(&format!("\\{}\\client", crate::find::OTHER_DRIVE_DIR.to_lowercase())) && !s.contains("\\..\\")
}

/// The game's process name (compared case-insensitively). Only the live game blocks our client: an `archeage.exe`
/// started from the AA Classic install. AA Classic's own launcher does not (it only patches and starts the game; the
/// recorder keeps it open), and neither does a client run from our own copy.
pub const GAME_PROCESS: &str = "archeage.exe";

/// Whether one running process keeps our client from starting: the game run from the AA Classic install (`aac`), or,
/// with no install known, any game not run from one of `ours`. A game whose folder cannot be read blocks (it may be
/// the live one).
pub fn blocks(name: &str, image: Option<&Path>, ours: &[&Path], aac: Option<&Path>) -> bool {
    if !name.eq_ignore_ascii_case(GAME_PROCESS) {
        return false;
    }
    let Some(image) = image else { return true };
    if ours.iter().any(|d| is_inside(image, d)) {
        return false;
    }
    aac.is_none_or(|root| is_inside(image, root))
}

/// Environment variables removed from the client's environment.
const ENV_REMOVE: [&str; 4] = ["SteamAppId", "SteamGameId", "AAC_PERF_SESSION", "AAC_PERF_SESSION_SAMPLER"];

// ---------------------------------------------------------------------------------------------------------------
// Paths and config
// ---------------------------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Paths {
    pub root: PathBuf,
    /// Our copy of the game: `root\client`, or `<AA Classic's drive>\AAReplay\client` when AA Classic is on another
    /// drive (find.rs), as `client-dir.txt` in the root says.
    client: PathBuf,
}

impl Paths {
    /// `%LOCALAPPDATA%\AAEmuSandbox`, or `AAEMU_SANDBOX_ROOT` when set (tests).
    pub fn new() -> Paths {
        let root = match std::env::var("AAEMU_SANDBOX_ROOT").ok().filter(|r| !r.trim().is_empty()) {
            Some(r) => PathBuf::from(r),
            None => PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into())).join(APP_DIR),
        };
        let client = fs::read_to_string(root.join(CLIENT_DIR_FILE)).ok().map(|t| PathBuf::from(t.trim())).filter(|d| is_other_drive_client(d)).unwrap_or_else(|| root.join("client"));
        Paths { root, client }
    }
    #[allow(dead_code)] // tests
    pub fn at(root: impl Into<PathBuf>) -> Paths {
        let root = root.into();
        Paths { client: root.join("client"), root }
    }
    pub fn client(&self) -> PathBuf {
        self.client.clone()
    }
    /// Is our copy somewhere else than in the launcher's own folder?
    #[allow(dead_code)] // tests
    pub fn client_moved(&self) -> bool {
        self.client != self.root.join("client")
    }
    /// Puts our copy at `dir` from now on (`None`: back in the launcher's folder). Only a folder named
    /// `AAReplay\client` is taken as a place outside the launcher's folder.
    pub fn set_client(&mut self, dir: Option<PathBuf>) -> Result<(), String> {
        fs::create_dir_all(&self.root).map_err(|e| e.to_string())?;
        match dir {
            Some(d) if is_other_drive_client(&d) => {
                fs::write(self.root.join(CLIENT_DIR_FILE), d.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
                self.client = d;
            }
            Some(d) => return Err(format!("not a place for the copy: {}", d.display())),
            None => {
                let _ = fs::remove_file(self.root.join(CLIENT_DIR_FILE));
                self.client = self.root.join("client");
            }
        }
        Ok(())
    }
    pub fn bin(&self) -> PathBuf {
        self.client().join("binNext")
    }
    pub fn exe(&self) -> PathBuf {
        self.bin().join("archeage.exe")
    }
    pub fn pak(&self) -> PathBuf {
        self.client().join("game_pak")
    }
    /// What the client sees as the user's profile folder.
    pub fn profile(&self) -> PathBuf {
        self.root.join("profile")
    }
    /// The client's user folder: logs, settings, addons, crash dumps.
    pub fn docs(&self) -> PathBuf {
        self.profile().join("Documents").join("AAClassic")
    }
    pub fn config_file(&self) -> PathBuf {
        self.root.join("launcher.json")
    }
    pub fn log_file(&self) -> PathBuf {
        self.root.join("launcher.log")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    /// Copy `binNext` (65 MB), hardlink `game_pak` (same drive only, no extra space).
    Standard,
    /// Copy `binNext` and `game_pak` (about 45 GB): nothing shared with AA Classic.
    Full,
    /// Game data downloaded by the launcher itself (install.rs), `binNext` from the build vault: no AA Classic folder.
    Own,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub aac_dir: Option<PathBuf>,
    pub mode: Mode,
    pub login_ip: String,
    pub game_ip: String,
    pub username: String,
    pub lang: String,
    /// The login server's port when it is not the usual 1237 (0 = the usual one).
    pub login_port: u16,
    /// Where the launcher's signed update manifest is; empty = the address built into the launcher, if any.
    pub manifest_url: String,
    /// The first start's "bring your AA Classic settings" offer was answered (it is made once).
    pub transfer_offered: bool,
    /// The first-run setup (AA Classic's folder, what to bring over) was finished (firstrun.rs).
    pub setup_done: bool,
    /// The side chosen last after signing in, opened at the next start (firstrun.rs); None: the chooser comes up.
    pub side: Option<crate::firstrun::Side>,
}

impl Config {
    pub fn update_manifest(&self) -> &str {
        if self.manifest_url.trim().is_empty() { crate::update::MANIFEST_URL } else { self.manifest_url.trim() }
    }
}

/// The hosted arena every launcher plays on (account API over HTTPS; the game ports are on the same box). The box
/// answers under its sslip name too (hosted::FALLBACK), which every request goes over to when the domain can't be
/// reached.
pub const DEFAULT_SERVER: &str = crate::hosted::DOMAIN;

/// The server this launcher talks to. Players never choose it: always the arena box. For development only, the
/// environment variable AAEMU_SANDBOX_SERVER points it elsewhere (a link, or a bare address like 127.0.0.1); there is
/// nothing for it in the window, and the address saved in launcher.json by older launchers is ignored.
pub fn server_address() -> String {
    server_from(std::env::var("AAEMU_SANDBOX_SERVER").ok())
}

fn server_from(env: Option<String>) -> String {
    env.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| DEFAULT_SERVER.to_string())
}

impl Default for Config {
    fn default() -> Self {
        Config {
            aac_dir: None,
            mode: Mode::Standard,
            login_ip: DEFAULT_SERVER.into(),
            game_ip: DEFAULT_SERVER.into(),
            username: String::new(),
            lang: "en_us".into(),
            login_port: 0,
            manifest_url: String::new(),
            transfer_offered: false,
            setup_done: false,
            side: None,
        }
    }
}

impl Config {
    pub fn load(paths: &Paths) -> Config {
        let mut c: Config = fs::read_to_string(paths.config_file())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        // never the saved address (0.2.0 and older let players type one, e.g. 127.0.0.1)
        c.login_ip = server_address();
        c.game_ip = c.login_ip.clone();
        c
    }
    pub fn save(&self, paths: &Paths) -> io::Result<()> {
        fs::create_dir_all(&paths.root)?;
        fs::write(paths.config_file(), serde_json::to_string_pretty(self).unwrap())
    }
}

pub fn log_line(paths: &Paths, line: &str) {
    use std::io::Write;
    let _ = fs::create_dir_all(&paths.root);
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(paths.log_file()) {
        let t = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let _ = writeln!(f, "{t} {line}");
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The AA Classic install (read only)
// ---------------------------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct AacInstall {
    root: PathBuf,
}

impl AacInstall {
    /// Checks that `dir` looks like an AA Classic install. Only `binNext\archeage.exe` and `game_pak` are looked at.
    pub fn open(dir: &Path, paths: &Paths) -> Result<AacInstall, String> {
        let root = dir.to_path_buf();
        if !root.join("binNext").join("archeage.exe").is_file() {
            return Err(format!("{} has no binNext\\archeage.exe: not an AA Classic folder", root.display()));
        }
        if !root.join("game_pak").is_file() {
            return Err(format!("{} has no game_pak file", root.display()));
        }
        if is_inside(&root, &paths.root) || is_inside(&paths.root, &root) || is_inside(&root, &paths.client) || is_inside(&paths.client, &root) {
            return Err("the AA Classic folder and the launcher's folder must not contain each other".into());
        }
        Ok(AacInstall { root })
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    /// The only two paths of the install the launcher ever opens.
    pub fn bin(&self) -> PathBuf {
        self.root.join("binNext")
    }
    pub fn pak(&self) -> PathBuf {
        self.root.join("game_pak")
    }
}

/// Lexical check (no file access): is `p` equal to or inside `dir`?
pub fn is_inside(p: &Path, dir: &Path) -> bool {
    let norm = |x: &Path| x.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase();
    let (p, d) = (norm(p), norm(dir));
    p == d || p.starts_with(&(d + "\\"))
}

/// Refuses any write that would land outside the launcher's own folder (or our copy's folder on another drive).
fn ensure_ours(paths: &Paths, target: &Path) -> Result<(), String> {
    if (is_inside(target, &paths.root) && target != paths.root) || is_inside(target, &paths.client) {
        Ok(())
    } else {
        Err(format!("refusing to write outside {}: {}", paths.root.display(), target.display()))
    }
}

// ---------------------------------------------------------------------------------------------------------------
// State of our copy
// ---------------------------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    NotSetUp,
    /// AA Classic's `binNext` changed (an AAC update): our copy needs refreshing.
    BinOutdated,
    /// Our `game_pak` is missing or no longer the same data as AA Classic's.
    PakOutdated,
    Ready,
}

impl State {
    pub fn describe(&self) -> &'static str {
        match self {
            State::NotSetUp => "not set up yet",
            State::BinOutdated => "AA Classic was updated: refresh the copy",
            State::PakOutdated => "the game data changed: refresh the copy",
            State::Ready => "ready",
        }
    }
}

/// Name, size and modified time of every file under `dir`, sorted (copies keep the modified time).
fn fingerprint(dir: &Path) -> io::Result<Vec<(String, u64, u128)>> {
    let mut out = Vec::new();
    walk(dir, dir, &mut |rel, meta| {
        if crate::art::touched(rel) {
            return; // the AA REPLAY art changes these in our copy (art.rs)
        }
        let t = meta.modified().ok().and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).map(|d| d.as_nanos());
        out.push((rel.to_lowercase(), meta.len(), t.unwrap_or(0) / 1_000_000));
    })?;
    out.sort();
    Ok(out)
}

fn walk(base: &Path, dir: &Path, f: &mut dyn FnMut(&str, &fs::Metadata)) -> io::Result<()> {
    for e in fs::read_dir(dir)? {
        let e = e?;
        let ft = e.file_type()?;
        let p = e.path();
        if ft.is_symlink() {
            continue; // never follow links
        }
        if ft.is_dir() {
            walk(base, &p, f)?;
        } else if ft.is_file() {
            let rel = p.strip_prefix(base).unwrap().to_string_lossy().to_string();
            f(&rel, &e.metadata()?)
        }
    }
    Ok(())
}

pub fn status(paths: &Paths, aac: Option<&AacInstall>, mode: Mode) -> State {
    if !paths.exe().is_file() {
        return State::NotSetUp;
    }
    if mode == Mode::Own {
        // our own download: ready once the install was finished; nothing of AA Classic is looked at
        let done = crate::install::load_state(paths).is_some_and(|s| s.finished) && paths.pak().is_file();
        return if done { State::Ready } else { State::NotSetUp };
    }
    let Some(aac) = aac else { return State::NotSetUp };
    // AA Classic's launcher keeps a SHA-256 of every binNext file; our copy carries the list it was made from
    match (crate::vault::recorded_hashes(&aac.bin()), crate::vault::recorded_hashes(&paths.bin())) {
        (Some(a), Some(b)) => {
            if a != b {
                return State::BinOutdated;
            }
        }
        // no such list (an old or hand-made install): names, sizes and modified times
        _ => match (fingerprint(&aac.bin()), fingerprint(&paths.bin())) {
            (Ok(a), Ok(b)) if a == b => {}
            _ => return State::BinOutdated,
        },
    }
    let pak_ok = match mode {
        Mode::Standard => same_file(&paths.pak(), &aac.pak()).unwrap_or(false),
        Mode::Own => false,
        Mode::Full => match (fs::metadata(paths.pak()), fs::metadata(aac.pak())) {
            (Ok(a), Ok(b)) => a.len() == b.len() && a.modified().ok() == b.modified().ok() && !same_file(&paths.pak(), &aac.pak()).unwrap_or(false),
            _ => false,
        },
    };
    if pak_ok { State::Ready } else { State::PakOutdated }
}

// ---------------------------------------------------------------------------------------------------------------
// Set up / refresh / remove
// ---------------------------------------------------------------------------------------------------------------

/// Before a Standard set-up: when AA Classic is on another drive than our copy, the copy moves to AA Classic's drive
/// (`<drive>\AAReplay\client`), since game_pak can only be linked within one drive. Returns what was decided, in words.
pub fn place_client(paths: &mut Paths, aac: &AacInstall, mode: Mode) -> Result<Option<String>, String> {
    if mode != Mode::Standard {
        return Ok(None);
    }
    let Some(to) = crate::find::client_place(&paths.client(), aac.root()) else { return Ok(None) };
    fs::create_dir_all(&to).map_err(|e| {
        format!("AA Classic is on {}, and the launcher cannot make its folder there ({}: {e}). Choose Full separation in Settings to copy the game data to this drive instead.", crate::find::drive_name(aac.root()), to.display())
    })?;
    paths.set_client(Some(to.clone()))?;
    Ok(Some(format!("AA Classic is on {}: your copy goes to {} so it can link the game data (AA Classic is not changed)", crate::find::drive_name(aac.root()), to.display())))
}

/// Builds or refreshes our copy. `log` gets progress lines.
pub fn setup(paths: &Paths, aac: &AacInstall, mode: Mode, log: &dyn Fn(String)) -> Result<(), String> {
    if mode == Mode::Own {
        return Err("this mode is set up by Install game, not from an AA Classic folder".into());
    }
    let client = paths.client();
    ensure_ours(paths, &client)?;
    fs::create_dir_all(&client).map_err(|e| format!("cannot create {}: {e}", client.display()))?;

    // binNext: fresh copy
    let bin = paths.bin();
    ensure_ours(paths, &bin)?;
    if bin.exists() {
        fs::remove_dir_all(&bin).map_err(|e| format!("cannot remove the old copy: {e}"))?;
    }
    log(format!("copying {} ...", aac.bin().display()));
    let mut n = 0;
    copy_tree(&aac.bin(), &bin, &mut n).map_err(|e| format!("copy of binNext failed: {e}"))?;
    log(format!("copied {n} files"));
    // every build the launcher has copied stays in the vault, so it is still there after AA Classic updates
    let build = crate::vault::add(paths, &bin)?;
    log(format!("client build {}", &build.id[..12]));

    // game_pak
    let pak = paths.pak();
    ensure_ours(paths, &pak)?;
    if fs::symlink_metadata(&pak).is_ok() {
        // removes only our name for the file; with a hardlink the AA Classic file keeps its data
        fs::remove_file(&pak).map_err(|e| format!("cannot remove the old game_pak: {e}"))?;
    }
    // the file is no longer our own download
    crate::install::forget_finished(paths);
    match mode {
        Mode::Own => unreachable!(),
        Mode::Standard => {
            hardlink(&pak, &aac.pak()).map_err(|e| {
                if e.raw_os_error() == Some(17) {
                    "AA Classic is on another drive than the launcher's folder: a hardlink is not possible. Use Full mode.".to_string()
                } else {
                    format!("hardlink to game_pak failed: {e}")
                }
            })?;
            log("game_pak linked (no extra disk space)".into());
        }
        Mode::Full => {
            let size = fs::metadata(aac.pak()).map_err(|e| e.to_string())?.len();
            log(format!("copying game_pak ({:.1} GB) ...", size as f64 / 1e9));
            copy_with_progress(&aac.pak(), &pak, size, log).map_err(|e| format!("copy of game_pak failed: {e}"))?;
            log("game_pak copied".into());
        }
    }
    match status(paths, Some(aac), mode) {
        State::Ready => Ok(()),
        s => Err(format!("set up finished but the copy is not ready: {}", s.describe())),
    }
}

fn copy_tree(src: &Path, dst: &Path, n: &mut usize) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for e in fs::read_dir(src)? {
        let e = e?;
        let ft = e.file_type()?;
        if ft.is_symlink() {
            continue;
        }
        let to = dst.join(e.file_name());
        if ft.is_dir() {
            copy_tree(&e.path(), &to, n)?;
        } else if ft.is_file() {
            fs::copy(e.path(), &to)?; // keeps the modified time on Windows
            *n += 1;
        }
    }
    Ok(())
}

/// `fs::copy` on a thread, reporting the destination size every few seconds.
fn copy_with_progress(src: &Path, dst: &Path, size: u64, log: &dyn Fn(String)) -> io::Result<()> {
    let (s, d) = (src.to_path_buf(), dst.to_path_buf());
    let h = std::thread::spawn(move || fs::copy(s, d));
    let mut last = 0u64;
    while !h.is_finished() {
        std::thread::sleep(std::time::Duration::from_secs(3));
        let now = fs::metadata(dst).map(|m| m.len()).unwrap_or(0);
        if now != last && size > 0 {
            log(format!("  {:.0}%", now as f64 * 100.0 / size as f64));
            last = now;
        }
    }
    h.join().unwrap().map(|_| ())
}

/// Deletes our client copy (the AA Classic install is never touched; a hardlinked game_pak only loses our name).
pub fn remove_client(paths: &Paths) -> Result<(), String> {
    let c = paths.client();
    ensure_ours(paths, &c)?;
    if c.exists() {
        fs::remove_dir_all(&c).map_err(|e| e.to_string())?; // does not follow links
    }
    Ok(())
}

/// Deletes the sandbox user folder (logs, settings, addons, crash dumps of our client).
pub fn remove_profile(paths: &Paths) -> Result<(), String> {
    let p = paths.profile();
    ensure_ours(paths, &p)?;
    if p.exists() {
        fs::remove_dir_all(&p).map_err(|e| e.to_string())?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------------
// Login and start
// ---------------------------------------------------------------------------------------------------------------

/// The login server's rule for account names: letters and digits of any script, plus `_ . - @`, 1 to 32 chars.
pub fn valid_username(u: &str) -> bool {
    let n = u.chars().count();
    (1..=32).contains(&n) && u.chars().all(|c| c.is_alphanumeric() || "_.-@".contains(c))
}

/// What provider 4 expects as the token: the password as hex SHA-256.
pub fn token_from_password(password: &str) -> String {
    hex::encode(Sha256::digest(password.as_bytes()))
}

pub fn valid_token(t: &str) -> bool {
    t.len() == 64 && t.chars().all(|c| c.is_ascii_hexdigit())
}

#[derive(Default)]
pub struct Launch {
    pub username: String,
    pub token: String,
    pub login_ip: String,
    pub game_ip: String,
    pub lang: String,
    /// 0 = the client's own default (1237)
    pub login_port: u16,
    /// the server's straight-in login: the client enters the world with no server select
    pub quick: Option<crate::net::QuickLaunch>,
    /// Jump into ArcheAge: Start Game is pressed for the last played character by itself, straight on into the fight
    /// (see `JUMP_IN_ENV`)
    pub jump_in: bool,
}

/// Set on the client's process for a Jump into ArcheAge, to the start's unix time. The art pack's character-select
/// script (aaemu35 Tools/branding/login_jump_in.lua) presses Start Game when it sees it, within five minutes of that
/// time and once per game. (The client's own `+character_auto_select` never fires without the login movie.)
pub const JUMP_IN_ENV: &str = "AA_REPLAY_JUMP_IN";

/// The environment for this start beyond `client_env`: the Jump into ArcheAge mark.
pub fn launch_env(l: &Launch, now: SystemTime) -> Vec<(String, String)> {
    if !l.jump_in {
        return Vec::new();
    }
    let secs = now.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    vec![(JUMP_IN_ENV.to_string(), secs.to_string())]
}

/// The command line the client gets (the token or the code is in it: never log this). With the server's quick code
/// the client logs in with `-l <id> <code> <world>` (its own straight-in login: no server select); otherwise with the
/// account name and the ticket.
pub fn client_args(l: &Launch) -> Vec<String> {
    let world;
    let login: Vec<&str> = match &l.quick {
        Some(q) => {
            world = q.world.to_string();
            vec!["-r", "-l", &q.id, &q.code, &world, "+auth_ip", &l.login_ip]
        }
        None => vec!["-r", "+auth_ip", &l.login_ip, "-uid", &l.username, "-token", &l.token],
    };
    let mut a: Vec<String> = login.into_iter().chain(["--lang", &l.lang, "+cl_serveraddr", &l.game_ip]).map(|s| s.to_string()).collect();
    if l.login_port != 0 {
        a.push("+auth_port".into());
        a.push(l.login_port.to_string());
    }
    a
}

/// The environment changes for the client: sandbox profile, no uploads to AA Classic.
pub fn client_env(paths: &Paths) -> (Vec<(String, String)>, Vec<String>) {
    let p = paths.profile().to_string_lossy().to_string();
    let (drive, rest) = if p.len() > 2 && p.as_bytes()[1] == b':' { (p[..2].to_string(), p[2..].to_string()) } else { (String::new(), p.clone()) };
    let set = vec![
        ("USERPROFILE".to_string(), p.clone()),
        ("HOMEDRIVE".to_string(), drive),
        ("HOMEPATH".to_string(), rest),
        ("AAC_NO_CRASH_UPLOAD".to_string(), "1".to_string()),
        ("AAC_NO_PERF_UPLOAD".to_string(), "1".to_string()),
    ];
    (set, ENV_REMOVE.iter().map(|s| s.to_string()).collect())
}

/// What the player is told when the live game blocks our client.
pub fn blocked_message(running: &[String]) -> String {
    format!("Close the AA Classic game first ({}). Both games can't run at once; AA Classic's launcher can stay open.", running.join(", "))
}

/// The longest client folder (the one holding binNext) AA Classic's own exe starts from: one character more and it
/// stops at once with 0xc0000417 (an invalid CRT parameter), the stock exe and ours alike (measured 2026-11-28 on
/// build 58e29a18d1cb: 132 starts, 133 does not). The usual folder, `%LOCALAPPDATA%\AAEmuSandbox\client`, is about 43
/// characters plus the Windows user name.
pub const MAX_CLIENT_DIR: usize = 132;

/// Why the client cannot start from this folder, when it is too deep.
pub fn too_deep(client: &Path) -> Option<String> {
    use std::os::windows::ffi::OsStrExt;
    let n = client.as_os_str().encode_wide().count();
    (n > MAX_CLIENT_DIR).then(|| {
        format!(
            "The game cannot start from {} ({n} characters: AA Classic stops at once past {MAX_CLIENT_DIR}). Give AA Replay a shorter data folder.",
            client.display()
        )
    })
}

/// Starts our client. Refuses when the live AA Classic game is running, or the copy is not ready.
pub fn play(paths: &Paths, aac: Option<&AacInstall>, mode: Mode, l: &Launch) -> Result<Child, String> {
    let running = blocking_processes(paths, aac.map(AacInstall::root));
    if !running.is_empty() {
        return Err(blocked_message(&running));
    }
    if let Some(why) = too_deep(&paths.client()) {
        return Err(why);
    }
    let st = status(paths, aac, mode);
    if st != State::Ready {
        return Err(format!("the copy is {}", st.describe()));
    }
    if !valid_username(&l.username) {
        return Err("account name: 1-32 letters, digits or _ . - @".into());
    }
    if !valid_token(&l.token) {
        return Err("internal: the token is not 64 hex characters".into());
    }
    fs::create_dir_all(paths.profile().join("Documents")).map_err(|e| e.to_string())?;
    crate::settings::set_language(paths, &l.lang)?;
    no_crash_dialogs();
    let (set, remove) = client_env(paths);
    let mut cmd = Command::new(paths.exe());
    cmd.current_dir(paths.bin()).args(client_args(l));
    for k in &remove {
        cmd.env_remove(k);
    }
    for (k, v) in set.iter().chain(launch_env(l, SystemTime::now()).iter()) {
        cmd.env(k, v);
    }
    cmd.spawn().map_err(|e| format!("cannot start the client: {e}"))
}

/// Crash files our client left in its sandbox folder since `since`.
pub fn crash_files(paths: &Paths, since: SystemTime) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir(paths.docs()) {
        for e in rd.flatten() {
            let p = e.path();
            let name = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
            let newer = e.metadata().and_then(|m| m.modified()).map(|t| t > since).unwrap_or(false);
            if newer && (name.ends_with(".dmp") || name == "archeage.crash") {
                out.push(p);
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------------------------
// Win32
// ---------------------------------------------------------------------------------------------------------------

fn wide(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str().encode_wide().chain(Some(0)).collect()
}

fn hardlink(new: &Path, existing: &Path) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::CreateHardLinkW;
    let (n, e) = (wide(new), wide(existing));
    let ok = unsafe { CreateHardLinkW(n.as_ptr(), e.as_ptr(), std::ptr::null()) };
    if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

/// Volume serial + file index of a file (opened for reading attributes only).
fn file_id(p: &Path) -> io::Result<(u32, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
    let f = fs::OpenOptions::new().access_mode(0x80 /* FILE_READ_ATTRIBUTES */).open(p)?;
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetFileInformationByHandle(f.as_raw_handle() as _, &mut info) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((info.dwVolumeSerialNumber, ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64))
}

use std::os::windows::fs::OpenOptionsExt;

/// How many names the file has on disk; more than one means it is hard-linked somewhere else.
pub fn link_count(p: &Path) -> io::Result<u32> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
    let f = fs::OpenOptions::new().access_mode(0x80 /* FILE_READ_ATTRIBUTES */).open(p)?;
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetFileInformationByHandle(f.as_raw_handle() as _, &mut info) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info.nNumberOfLinks)
}

/// Are the two names the same file on disk (a hardlink)?
pub fn same_file(a: &Path, b: &Path) -> io::Result<bool> {
    Ok(file_id(a)? == file_id(b)?)
}

/// The full path of a running process's program, or None when Windows does not tell (another user's, or elevated).
fn image_of(pid: u32) -> Option<PathBuf> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(h);
        (ok != 0).then(|| PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])))
    }
}

/// The running games that keep our client from starting (see `blocks`), each as its program's path.
pub fn blocking_processes(paths: &Paths, aac: Option<&Path>) -> Vec<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
    let mut found = Vec::new();
    let ours = [paths.root.as_path(), paths.client.as_path()];
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return found;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut e);
        while ok != 0 {
            let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            let name = String::from_utf16_lossy(&e.szExeFile[..len]);
            if name.eq_ignore_ascii_case(GAME_PROCESS) {
                let image = image_of(e.th32ProcessID);
                if blocks(&name, image.as_deref(), &ours, aac) {
                    let said = image.map_or(format!("{name}, folder unknown"), |p| p.display().to_string());
                    if !found.contains(&said) {
                        found.push(said);
                    }
                }
            }
            ok = Process32NextW(snap, &mut e);
        }
        CloseHandle(snap);
    }
    found
}

/// No Windows crash dialog and no Windows Error Reporting for our process and the client (inherited).
fn no_crash_dialogs() {
    use windows_sys::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode};
    unsafe {
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    #[test]
    fn a_client_folder_too_deep_for_aa_classic_is_said_before_the_start() {
        use super::{too_deep, MAX_CLIENT_DIR};
        use std::path::PathBuf;
        // the usual place, even for a long Windows user name
        assert_eq!(too_deep(&PathBuf::from(r"C:\Users\Christopher-Vanderbilt\AppData\Local\AAEmuSandbox\client")), None);
        let at = |n: usize| PathBuf::from(format!(r"D:\{}\client", "ë".repeat(n - r"D:\\client".len())));
        assert_eq!(at(MAX_CLIENT_DIR).as_os_str().len() > MAX_CLIENT_DIR, true, "ë is two bytes: the count is Windows' own, in UTF-16 characters");
        assert_eq!(too_deep(&at(MAX_CLIENT_DIR)), None);
        let why = too_deep(&at(MAX_CLIENT_DIR + 1)).unwrap();
        assert!(why.contains("133 characters") && why.contains("shorter data folder"), "{why}");
    }

    #[test]
    fn only_the_live_game_blocks_our_client() {
        use super::blocks;
        use std::path::Path;
        let ours = [Path::new(r"C:\Users\p\AppData\Local\AAReplay"), Path::new(r"D:\AAReplay\client")];
        let aac = Some(Path::new(r"C:\Games\AAClassic"));
        let live = Path::new(r"C:\Games\AAClassic\binNext\archeage.exe");
        // AA Classic's own launcher, open beside us (the recorder keeps it open): not a game
        assert!(!blocks("ArcheAge Classic Launcher.exe", Some(Path::new(r"C:\Games\AAClassic\ArcheAge Classic Launcher.exe")), &ours, aac));
        // the live game blocks, whatever the case of its name
        assert!(blocks("ArcheAge.exe", Some(live), &ours, aac));
        // our own client (in the data folder or a moved copy) and another copy outside the install do not
        assert!(!blocks("archeage.exe", Some(Path::new(r"C:\Users\p\AppData\Local\AAReplay\client\binNext\archeage.exe")), &ours, aac));
        assert!(!blocks("archeage.exe", Some(Path::new(r"D:\AAReplay\client\binNext\archeage.exe")), &ours, aac));
        assert!(!blocks("archeage.exe", Some(Path::new(r"D:\research\aac-client-2\binNext\archeage.exe")), &ours, aac));
        // a game whose folder Windows hides may be the live one; with no install known, any game not ours blocks
        assert!(blocks("archeage.exe", None, &ours, aac));
        assert!(blocks("archeage.exe", Some(Path::new(r"D:\research\aac-client-2\binNext\archeage.exe")), &ours, None));
        assert!(super::blocked_message(&["C:\\x\\archeage.exe".into()]).contains("launcher can stay open"));
    }

    #[test]
    fn a_new_launcher_points_at_the_hosted_arena() {
        let cfg = super::Config::default();
        let s = crate::net::Server::parse(&cfg.login_ip).unwrap();
        assert!(matches!(s, crate::net::Server::Api { ref host, .. } if host == "aa-replay.com"));
    }

    #[test]
    fn players_never_choose_the_server() {
        // only the developers' environment variable moves it; empty means unset
        assert_eq!(super::server_from(None), super::DEFAULT_SERVER);
        assert_eq!(super::server_from(Some("  ".into())), super::DEFAULT_SERVER);
        assert_eq!(super::server_from(Some(" 127.0.0.1 ".into())), "127.0.0.1");
        // an address saved by an older launcher (it let players type one) is not used
        let dir = std::env::temp_dir().join(format!("aac-launcher-server-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let paths = super::Paths { root: dir.clone(), ..super::Paths::new() };
        std::fs::write(paths.config_file(), r#"{"login_ip":"127.0.0.1","game_ip":"127.0.0.1","username":"kim"}"#).unwrap();
        let cfg = super::Config::load(&paths);
        assert_eq!(cfg.login_ip, super::server_address());
        assert_eq!(cfg.game_ip, cfg.login_ip);
        assert_eq!(cfg.username, "kim");
        let _ = std::fs::remove_dir_all(&dir);
    }

    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("aacsbx-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// A fake AA Classic install with the files the launcher must never open.
    fn fake_aac(dir: &Path) {
        fs::create_dir_all(dir.join("binNext").join("locales")).unwrap();
        fs::write(dir.join("binNext").join("archeage.exe"), b"exe").unwrap();
        fs::write(dir.join("binNext").join("x2game.dll"), b"dll").unwrap();
        fs::write(dir.join("binNext").join(".state.json"), b"{}").unwrap();
        fs::write(dir.join("binNext").join("locales").join("en.txt"), b"en").unwrap();
        fs::write(dir.join("game_pak"), vec![7u8; 4096]).unwrap();
        fs::write(dir.join("sfcl"), b"{\"token\":\"SECRET\"}").unwrap();
        fs::write(dir.join("ArcheAge Classic Launcher.exe"), b"launcher").unwrap();
        fs::write(dir.join("features.json"), b"{}").unwrap();
    }

    #[test]
    fn standard_setup_links_pak_and_never_opens_sfcl() {
        let t = tmp("std");
        let aac_dir = t.join("AAClassic");
        fake_aac(&aac_dir);
        // hold sfcl open with no sharing: any attempt to open it during setup would fail
        let _lock = fs::OpenOptions::new().read(true).share_mode(0).open(aac_dir.join("sfcl")).unwrap();
        let paths = Paths::at(t.join("sandbox"));
        let aac = AacInstall::open(&aac_dir, &paths).unwrap();
        assert_eq!(status(&paths, Some(&aac), Mode::Standard), State::NotSetUp);
        setup(&paths, &aac, Mode::Standard, &|_| {}).unwrap();
        assert_eq!(status(&paths, Some(&aac), Mode::Standard), State::Ready);
        assert!(same_file(&paths.pak(), &aac.pak()).unwrap());
        assert!(paths.bin().join("locales").join("en.txt").is_file());
        for bad in ["sfcl", "ArcheAge Classic Launcher.exe", "features.json"] {
            assert!(!paths.client().join(bad).exists(), "{bad} was copied");
        }
        // removing our copy leaves the AA Classic file and its data
        remove_client(&paths).unwrap();
        assert_eq!(fs::read(aac.pak()).unwrap(), vec![7u8; 4096]);
        assert!(aac.bin().join("archeage.exe").is_file());
    }

    #[test]
    fn full_setup_copies_pak() {
        let t = tmp("full");
        let aac_dir = t.join("AAClassic");
        fake_aac(&aac_dir);
        let paths = Paths::at(t.join("sandbox"));
        let aac = AacInstall::open(&aac_dir, &paths).unwrap();
        setup(&paths, &aac, Mode::Full, &|_| {}).unwrap();
        assert_eq!(status(&paths, Some(&aac), Mode::Full), State::Ready);
        assert!(!same_file(&paths.pak(), &aac.pak()).unwrap());
        // a hardlinked copy is not a Full copy
        assert_eq!(status(&paths, Some(&aac), Mode::Standard), State::PakOutdated);
    }

    #[test]
    fn aac_update_is_noticed_by_its_hash_list() {
        let d = tmp("hashlist");
        let aac_dir = d.join("aac");
        fake_aac(&aac_dir);
        let state = |sha: &str| format!(r#"{{"build":"b","complete":true,"files":{{"archeage.exe":{{"size":1,"sha256":"{sha}"}}}}}}"#);
        fs::write(aac_dir.join("binNext").join(".state.json"), state("aa")).unwrap();
        let paths = Paths::at(d.join("ours"));
        let aac = AacInstall::open(&aac_dir, &paths).unwrap();
        setup(&paths, &aac, Mode::Standard, &|_| {}).unwrap();
        assert_eq!(status(&paths, Some(&aac), Mode::Standard), State::Ready);
        assert_eq!(crate::vault::builds(&paths).len(), 1);
        // the same files with a newer list: AA Classic says a file changed
        fs::write(aac_dir.join("binNext").join(".state.json"), state("bb")).unwrap();
        assert_eq!(status(&paths, Some(&aac), Mode::Standard), State::BinOutdated);
    }

    #[test]
    fn aac_update_is_noticed() {
        let t = tmp("upd");
        let aac_dir = t.join("AAClassic");
        fake_aac(&aac_dir);
        let paths = Paths::at(t.join("sandbox"));
        let aac = AacInstall::open(&aac_dir, &paths).unwrap();
        setup(&paths, &aac, Mode::Standard, &|_| {}).unwrap();
        fs::write(aac_dir.join("binNext").join("x2game.dll"), b"dll v2").unwrap();
        assert_eq!(status(&paths, Some(&aac), Mode::Standard), State::BinOutdated);
        setup(&paths, &aac, Mode::Standard, &|_| {}).unwrap();
        assert_eq!(status(&paths, Some(&aac), Mode::Standard), State::Ready);
    }

    #[test]
    fn rejects_non_aac_and_nested_folders() {
        let t = tmp("rej");
        let paths = Paths::at(t.join("sandbox"));
        assert!(AacInstall::open(&t, &paths).is_err());
        let inside = t.join("sandbox").join("AAClassic");
        fake_aac(&inside);
        assert!(AacInstall::open(&inside, &paths).is_err());
    }

    #[test]
    fn never_writes_outside_own_folder() {
        let paths = Paths::at(r"C:\x\AAEmuSandbox");
        assert!(ensure_ours(&paths, Path::new(r"C:\x\AAEmuSandbox\client")).is_ok());
        assert!(ensure_ours(&paths, Path::new(r"C:\x\AAEmuSandbox")).is_err());
        assert!(ensure_ours(&paths, Path::new(r"C:\x\AAEmuSandboxEvil\client")).is_err());
        assert!(ensure_ours(&paths, Path::new(r"C:\Games\AAClassic\game_pak")).is_err());
        // a copy on AA Classic's drive: only that folder is added
        let mut moved = Paths::at(r"C:\x\AAEmuSandbox");
        moved.client = PathBuf::from(r"D:\AAReplay\client");
        assert!(ensure_ours(&moved, Path::new(r"D:\AAReplay\client\binNext")).is_ok());
        assert!(ensure_ours(&moved, Path::new(r"D:\AAReplay")).is_err());
        assert!(ensure_ours(&moved, Path::new(r"D:\Games\AAClassic\game_pak")).is_err());
    }

    #[test]
    fn a_moved_copy_folder_has_one_shape_only() {
        assert!(is_other_drive_client(Path::new(r"D:\AAReplay\client")));
        assert!(is_other_drive_client(Path::new(r"E:\Mounts\Games\AAReplay\client")));
        assert!(!is_other_drive_client(Path::new(r"D:\Games\AAClassic")));
        assert!(!is_other_drive_client(Path::new(r"D:\")));
        assert!(!is_other_drive_client(Path::new(r"AAReplay\client")));
        assert!(!is_other_drive_client(Path::new(r"D:\AAReplay\..\Games\AAReplay\client")));
        let d = std::env::temp_dir().join(format!("aareplay-clientdir-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let mut p = Paths::at(&d);
        assert!(p.set_client(Some(PathBuf::from(r"D:\Games"))).is_err());
        p.set_client(Some(PathBuf::from(r"D:\AAReplay\client"))).unwrap();
        assert!(p.client_moved());
        assert_eq!(fs::read_to_string(d.join(CLIENT_DIR_FILE)).unwrap(), r"D:\AAReplay\client");
        p.set_client(None).unwrap();
        assert!(!p.client_moved() && !d.join(CLIENT_DIR_FILE).exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn login_rules() {
        assert!(valid_username("tester_1"));
        assert!(valid_username("Ünïcode.name@x"));
        assert!(!valid_username(""));
        assert!(!valid_username("has space"));
        assert!(!valid_username(&"a".repeat(33)));
        let t = token_from_password("secret");
        assert!(valid_token(&t));
        assert_eq!(t, "2bb80d537b1da3e38bd30361aa855686bde0eacd7162fef6a25fe97bf527a25b");
    }

    #[test]
    fn client_environment_is_sandboxed_without_uploads() {
        let paths = Paths::at(r"C:\Users\x\AppData\Local\AAEmuSandbox");
        let (set, remove) = client_env(&paths);
        let get = |k: &str| set.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone()).unwrap();
        assert_eq!(get("USERPROFILE"), r"C:\Users\x\AppData\Local\AAEmuSandbox\profile");
        assert_eq!(get("HOMEDRIVE"), "C:");
        assert_eq!(get("HOMEPATH"), r"\Users\x\AppData\Local\AAEmuSandbox\profile");
        assert_eq!(get("AAC_NO_CRASH_UPLOAD"), "1");
        assert_eq!(get("AAC_NO_PERF_UPLOAD"), "1");
        assert!(remove.contains(&"SteamAppId".to_string()));
        let args = client_args(&Launch { username: "u".into(), token: "t".into(), login_ip: "1.2.3.4".into(), game_ip: "5.6.7.8".into(), lang: "en_us".into(), ..Default::default() });
        assert_eq!(args.join(" "), "-r +auth_ip 1.2.3.4 -uid u -token t --lang en_us +cl_serveraddr 5.6.7.8");
        let args = client_args(&Launch { username: "u".into(), token: "t".into(), login_ip: "1.2.3.4".into(), game_ip: "1.2.3.4".into(), lang: "en_us".into(), login_port: 2237, ..Default::default() });
        assert!(args.join(" ").ends_with("+cl_serveraddr 1.2.3.4 +auth_port 2237"));
        // the server's quick code: the client's straight-in login
        let quick = crate::net::QuickLaunch { id: "81269".into(), code: "abcDEF1234".into(), world: 1 };
        let jump = Launch { username: "u".into(), token: "t".into(), login_ip: "1.2.3.4".into(), game_ip: "1.2.3.4".into(), lang: "en_us".into(), quick: Some(quick), jump_in: true, ..Default::default() };
        assert_eq!(client_args(&jump).join(" "), "-r -l 81269 abcDEF1234 1 +auth_ip 1.2.3.4 --lang en_us +cl_serveraddr 1.2.3.4");
        // Jump into ArcheAge: the start's unix time for the character-select script; nothing on a plain Play
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000);
        assert_eq!(launch_env(&jump, at), vec![(JUMP_IN_ENV.to_string(), "1800000000".to_string())]);
        assert!(launch_env(&Launch { jump_in: false, ..Default::default() }, at).is_empty());
    }
}
