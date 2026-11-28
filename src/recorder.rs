//! Recording AA Classic: the player's own live fights, made into replays on our server.
//!
//! The recorder is the capture stack from the server's repo (Tools/AACCapture: recorder.py, the relay, the watcher
//! and the "AA Replay.exe" admin helper) with its own Python, as one signed pack. Nothing else is installed: no
//! Python, no admin rights, nothing outside the launcher's folder except one entry in the user's own Run key so it
//! starts at Windows sign-in.
//!
//! Where it comes from. `recorder.json` on the launcher's host (next to the self-update manifest), signed with the
//! same ed25519 key as the launcher's updates (`recorder.json.sig`), names the pack by size and SHA-256. The pack
//! (made by Tools/AACCapture/recorder_pack.py, zstd-compressed) is the bytes `AAREC01\n`, the header length (u32 LE),
//! the header JSON `{ format: 1, version, python, files: [{ path, size, sha256 }] }`, then each file's bytes in
//! order. Every file is checked by its own SHA-256 and its path must stay inside the folder.
//!
//! On this PC:
//! - `<data>\recorder\<id>\`     the unpacked pack: `python\pythonw.exe`, `app\recorder.py`, ...
//! - `<data>\recorder\current.txt`  the id in use
//! - `<data>\recordings\`        what the recorder writes: captures, `fights\*.fight`, `status.json`, logs
//! - `<data>\recordings\sent.json`  the fights already sent to the server
//! - HKCU\...\Run "AA Replay Recorder" = `"<pythonw>" "<recorder.py>" run --data "<recordings>"`
//!
//! The recorder writes `status.json` every second or two: its state, one line for the player, and a problem said
//! with its fix. A file that is not rewritten any more, or names a process that is gone, reads as "off".

use crate::core::Paths;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Where the signed recorder manifest is (static files on the arena box, like the self-update manifest).
pub const RECORDER_MANIFEST: &str = "https://77-42-46-123.sslip.io/launcher/recorder/recorder.json";
const MAGIC: &[u8; 8] = b"AAREC01\n";
const MAX_PACK: u64 = 128 << 20;
const MAX_UNPACKED: u64 = 512 << 20;
const MAX_HEADER: usize = 4 << 20;
const MAX_FILES: usize = 20_000;
/// The name of the Windows sign-in entry.
pub const RUN_VALUE: &str = "AA Replay Recorder";
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// A status not rewritten for this long is a recorder that is not running.
const STALE_S: f64 = 30.0;
/// The server keeps the newest ten per account: older unsent ones are not sent.
const SEND_AT_MOST: usize = 10;
/// The server's limit on one fight.
const MAX_FIGHT: u64 = 1 << 20;
/// How long a running recorder gets to stop before a new pack replaces it (tests make it short).
static STOP_WAIT_S: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(15);

fn manifest_url() -> String {
    std::env::var("AAREPLAY_RECORDER_MANIFEST").ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| RECORDER_MANIFEST.to_string())
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Release {
    pub id: String,
    pub version: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
    #[serde(default)]
    pub unpacked_size: u64,
    #[serde(default)]
    pub python: String,
}

#[derive(Deserialize)]
struct Manifest {
    recorder: Release,
}

fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit())
}

fn sha_hex(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
}

/// Checks the signature, then reads the manifest.
pub fn read_manifest(manifest: &[u8], signature_hex: &str, key: &str) -> Result<Release, String> {
    crate::update::verify(manifest, signature_hex, key).map_err(|_| "the recorder's manifest is not signed by the launcher's maker: ignored".to_string())?;
    let r = serde_json::from_slice::<Manifest>(manifest).map_err(|e| format!("the recorder's manifest was not understood: {e}"))?.recorder;
    if !is_hex64(&r.id) || !is_hex64(&r.sha256) || r.size == 0 || r.size > MAX_PACK || r.unpacked_size > MAX_UNPACKED || !crate::update::allowed_url(&r.url) {
        return Err("the recorder's manifest names a download this launcher will not take".into());
    }
    Ok(r)
}

fn dir(paths: &Paths) -> PathBuf {
    paths.root.join("recorder")
}

/// The recorder's own folder: captures, fights, status.
pub fn data_dir(paths: &Paths) -> PathBuf {
    paths.root.join("recordings")
}

/// The unpacked recorder in use, when it is complete.
pub fn installed(paths: &Paths) -> Option<PathBuf> {
    let id = fs::read_to_string(dir(paths).join("current.txt")).ok()?;
    let id = id.trim();
    if !is_hex64(id) {
        return None;
    }
    let d = dir(paths).join(id);
    (pythonw(&d).is_file() && script(&d).is_file()).then_some(d)
}

fn pythonw(d: &Path) -> PathBuf {
    d.join("python").join("pythonw.exe")
}

fn script(d: &Path) -> PathBuf {
    d.join("app").join("recorder.py")
}

/// A pack path that stays inside the folder: forward slashes, no root, no drive, no `..`, no empty parts.
fn safe_path(p: &str) -> bool {
    !p.is_empty()
        && p.len() < 400
        && !p.contains('\\')
        && !p.contains(':')
        && !p.starts_with('/')
        && p.split('/').all(|part| !part.is_empty() && part != "." && part != ".." && !part.ends_with('.') && !part.ends_with(' '))
}

#[derive(Deserialize)]
struct PackFile {
    path: String,
    size: u64,
    sha256: String,
}

#[derive(Deserialize)]
struct Header {
    format: u32,
    files: Vec<PackFile>,
}

/// Unpacks a pack's compressed bytes into `to` (which must not exist yet). Returns the number of files and the
/// header's bytes (the admin task checks the files it copies against them: admin.rs).
pub fn unpack(packed: &[u8], unpacked_size: u64, to: &Path) -> Result<(usize, Vec<u8>), String> {
    let bad = |what: &str| format!("the recorder pack is damaged ({what})");
    let dec = ruzstd::decoding::StreamingDecoder::new(packed).map_err(|e| format!("cannot unpack the recorder: {e}"))?;
    let limit = if unpacked_size > 0 { unpacked_size } else { MAX_UNPACKED };
    let mut dec = dec.take(limit + 1);
    let mut read = 0u64;
    let mut exact = |n: usize, dec: &mut dyn Read| -> Result<Vec<u8>, String> {
        let mut b = vec![0u8; n];
        dec.read_exact(&mut b).map_err(|_| bad("cut short"))?;
        read += n as u64;
        Ok(b)
    };
    if exact(8, &mut dec)? != MAGIC {
        return Err("this is not a recorder pack".into());
    }
    let n = u32::from_le_bytes(exact(4, &mut dec)?.try_into().unwrap()) as usize;
    if n == 0 || n > MAX_HEADER {
        return Err(bad("header"));
    }
    let head_bytes = exact(n, &mut dec)?;
    let head: Header = serde_json::from_slice(&head_bytes).map_err(|_| bad("header"))?;
    if head.format != 1 || head.files.is_empty() || head.files.len() > MAX_FILES {
        return Err(bad("header"));
    }
    let total: u64 = head.files.iter().map(|f| f.size).sum();
    if total > MAX_UNPACKED {
        return Err(bad("too large"));
    }
    let mut seen = std::collections::HashSet::new();
    for f in &head.files {
        if !safe_path(&f.path) || !is_hex64(&f.sha256) || !seen.insert(f.path.to_lowercase()) {
            return Err(format!("the recorder pack names a file this launcher will not write: {}", f.path));
        }
    }
    fs::create_dir_all(to).map_err(|e| format!("cannot make {}: {e}", to.display()))?;
    for f in &head.files {
        let b = exact(f.size as usize, &mut dec)?;
        if sha_hex(&b) != f.sha256.to_lowercase() {
            return Err(bad(&f.path));
        }
        let dst = to.join(f.path.replace('/', "\\"));
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("cannot make {}: {e}", parent.display()))?;
        }
        fs::write(&dst, &b).map_err(|e| format!("cannot write {}: {e}", dst.display()))?;
        crate::update::strip_mark_of_the_web(&dst);
    }
    let mut rest = [0u8; 1];
    if dec.read(&mut rest).map_err(|_| bad("end"))? != 0 {
        return Err(bad("bytes after the last file"));
    }
    if unpacked_size > 0 && read != unpacked_size {
        return Err(bad("size"));
    }
    Ok((head.files.len(), head_bytes))
}

/// What `install_from` did.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    /// the recorder in use now
    pub dir: PathBuf,
    /// its version (the signed manifest's)
    pub version: String,
    /// a new pack was put in place
    pub replaced: bool,
    /// the recorder was running before (and was stopped to be replaced)
    pub was_running: bool,
}

/// Puts the newest signed recorder in place (once; again only when a newer one is published). Returns its folder.
/// A running recorder is stopped first when it is replaced, and started again by the caller (`turn_on`, `refresh`).
pub fn install(paths: &Paths, say: &dyn Fn(String)) -> Result<PathBuf, String> {
    install_from(paths, say, &manifest_url(), crate::update::UPDATE_KEY).map(|o| o.dir)
}

/// The version of the recorder in use, from the signed manifest kept next to it.
pub fn installed_version(paths: &Paths) -> Option<String> {
    let d = installed(paths)?;
    let id = d.file_name()?.to_string_lossy().into_owned();
    let m: serde_json::Value = serde_json::from_slice(&fs::read(dir(paths).join(format!("{id}.json"))).ok()?).ok()?;
    m["recorder"]["version"].as_str().map(str::to_string)
}

/// Whether a pack of `offered` may replace the one of `current`: never an older one (an old manifest, validly signed,
/// served again must not bring an old recorder back), the same version again yes (a rebuilt pack of one version).
fn may_replace(offered: &str, current: Option<&str>) -> bool {
    match (crate::update::version(offered), current.and_then(crate::update::version)) {
        (Some(o), Some(c)) => o >= c,
        _ => true, // nothing to compare with: the signature is the check
    }
}

/// Writes a small file whole or not at all (a crash in the middle never leaves `current.txt` empty).
fn write_whole(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes)?;
    fs::rename(&tmp, path)
}

/// `install` from a given manifest address and key (tests serve their own, signed with their own key).
pub fn install_from(paths: &Paths, say: &dyn Fn(String), url: &str, key: &str) -> Result<Outcome, String> {
    let fresh = crate::update::fetch(url, 1 << 20).and_then(|m| {
        let sig = crate::update::fetch(&format!("{url}.sig"), 1024)?;
        let sig = String::from_utf8_lossy(&sig).trim().to_string();
        read_manifest(&m, &sig, key).map(|r| (r, m, sig))
    });
    let current = installed(paths);
    let current_version = installed_version(paths);
    let kept = |d: PathBuf| Outcome { dir: d, version: current_version.clone().unwrap_or_default(), replaced: false, was_running: false };
    let (r, manifest, sig) = match fresh {
        Ok(r) => r,
        Err(e) => {
            if let Some(d) = current {
                return Ok(kept(d)); // offline: the one in place
            }
            return Err(if e.contains("answered 404") { "the recorder is not published on the update host yet".into() } else { format!("cannot get the recorder: {e}") });
        }
    };
    let root = dir(paths);
    let target = root.join(&r.id);
    // the signed manifest stays next to the recorder: the admin task checks the recorder against it
    let keep = |root: &Path| fs::write(root.join(format!("{}.json", r.id)), &manifest).and_then(|()| fs::write(root.join(format!("{}.json.sig", r.id)), &sig));
    if current.as_deref() == Some(target.as_path()) {
        let _ = keep(&root);
        crate::admin::bring_up_to_date(paths);
        return Ok(Outcome { dir: target, version: r.version, replaced: false, was_running: false });
    }
    if let Some(d) = current.clone().filter(|_| !may_replace(&r.version, current_version.as_deref())) {
        say(format!("The update host offers recorder {}, older than {}: kept", r.version, current_version.clone().unwrap_or_default()));
        return Ok(kept(d));
    }
    say(format!("Downloading the recorder {} ({} MB)…", r.version, r.size.div_ceil(1 << 20)));
    let packed = crate::update::fetch(&r.url, r.size)?;
    if packed.len() as u64 != r.size || sha_hex(&packed) != r.sha256.to_lowercase() {
        return Err("the recorder download is damaged or is not the one the manifest names".into());
    }
    say("Unpacking the recorder…".into());
    let tmp = root.join(format!("{}.part", r.id));
    let _ = fs::remove_dir_all(&tmp);
    let header = match unpack(&packed, r.unpacked_size, &tmp) {
        Ok((_, h)) => h,
        Err(e) => {
            let _ = fs::remove_dir_all(&tmp);
            return Err(e);
        }
    };
    let was_running = status(paths).running();
    if was_running {
        say("Stopping the recorder to put the new one in place…".into());
        stop(paths);
        wait_stopped(paths, STOP_WAIT_S.load(std::sync::atomic::Ordering::Relaxed));
        if status(paths).running() {
            // still writing: its files stay as they are, and the next start of the launcher tries again
            let _ = fs::remove_file(data_dir(paths).join("stop.request"));
            let _ = fs::remove_dir_all(&tmp);
            return Err(format!("the recorder did not stop in time: recorder {} is put in place the next time", r.version));
        }
    }
    // from here a failure starts the recorder from before again
    let put_back = |e: String| -> String {
        let _ = fs::remove_dir_all(&tmp);
        if was_running && start(paths).is_err() {
            return format!("{e} (and the recorder from before could not be started again)");
        }
        e
    };
    let _ = fs::remove_dir_all(&target);
    if let Err(e) = fs::rename(&tmp, &target) {
        return Err(put_back(format!("cannot put the recorder in place: {e}")));
    }
    let written = keep(&root).and_then(|()| fs::write(root.join(format!("{}.header.json", r.id)), &header)).and_then(|()| write_whole(&root.join("current.txt"), r.id.as_bytes()));
    if let Err(e) = written {
        let _ = fs::remove_dir_all(&target);
        return Err(put_back(format!("cannot put the recorder in place: {e}")));
    }
    // older recorders are not needed any more (the one from before has stopped, or was not running)
    if let Ok(rd) = fs::read_dir(&root) {
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if p.is_dir() && p != target {
                let _ = fs::remove_dir_all(p);
            } else if p.is_file() && name.len() > 64 && is_hex64(&name[..64]) && !name.starts_with(&r.id) {
                let _ = fs::remove_file(p);
            }
        }
    }
    // the admin task, when set up, takes the new recorder too (no prompt)
    crate::admin::bring_up_to_date(paths);
    if was_running || run_entry(paths).is_some() {
        let _ = set_run_entry(paths, true);
    }
    Ok(Outcome { dir: target, version: r.version, replaced: true, was_running })
}

/// At every launcher start, for a recorder that is set up: a newer signed pack is put in place and the recorder, when
/// it was running, is started again from the new folder. `Ok(None)`: recording is not set up on this PC.
pub fn refresh(paths: &Paths, say: &dyn Fn(String)) -> Result<Option<Outcome>, String> {
    refresh_from(paths, say, &manifest_url(), crate::update::UPDATE_KEY)
}

pub fn refresh_from(paths: &Paths, say: &dyn Fn(String), url: &str, key: &str) -> Result<Option<Outcome>, String> {
    if installed(paths).is_none() {
        return Ok(None);
    }
    let o = install_from(paths, say, url, key)?;
    if o.replaced && o.was_running {
        start(paths).map_err(|e| format!("recorder {} is in place but did not start: {e}", o.version))?;
    }
    Ok(Some(o))
}

// ---------------------------------------------------------------------------------------------------------------
// Starting, stopping, Windows sign-in
// ---------------------------------------------------------------------------------------------------------------

/// The command the Run entry holds: every path quoted (spaces, non-ASCII user names).
pub fn command_line(rec: &Path, data: &Path) -> String {
    format!("\"{}\" \"{}\" run --data \"{}\"", pythonw(rec).display(), script(rec).display(), data.display())
}

/// Starts the recorder now, hidden. It keeps running after the launcher closes.
pub fn start(paths: &Paths) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let rec = installed(paths).ok_or("the recorder is not set up yet")?;
    let data = data_dir(paths);
    fs::create_dir_all(&data).map_err(|e| format!("cannot make {}: {e}", data.display()))?;
    let _ = fs::remove_file(data.join("stop.request"));
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    std::process::Command::new(pythonw(&rec))
        .arg(script(&rec))
        .arg("run")
        .arg("--data")
        .arg(&data)
        .current_dir(rec.join("app"))
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot start the recorder: {e}"))?;
    Ok(())
}

/// Asks the recorder to stop (it closes its relay and watcher and says "stopped").
pub fn stop(paths: &Paths) {
    let data = data_dir(paths);
    let _ = fs::create_dir_all(&data);
    let _ = fs::write(data.join("stop.request"), "stop");
}

fn wait_stopped(paths: &Paths, seconds: u64) {
    for _ in 0..seconds * 4 {
        if !status(paths).running() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// The Run entry's command, when there is one.
pub fn run_entry(_paths: &Paths) -> Option<String> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::*;
    if cfg!(test) {
        return None; // tests never read or write this PC's real sign-in entry
    }
    let (k, v) = (wide(RUN_KEY), wide(RUN_VALUE));
    let mut buf = vec![0u16; 2048];
    let mut size = (buf.len() * 2) as u32;
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, k.as_ptr(), v.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut size) };
    if r != ERROR_SUCCESS {
        return None;
    }
    let n = (size as usize / 2).min(buf.len());
    Some(String::from_utf16_lossy(&buf[..n]).trim_end_matches('\0').to_string())
}

/// Starts the recorder at every Windows sign-in (this user only), or not.
pub fn set_run_entry(paths: &Paths, on: bool) -> Result<(), String> {
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::*;
    let (k, v) = (wide(RUN_KEY), wide(RUN_VALUE));
    if cfg!(test) {
        return if on && installed(paths).is_none() { Err("the recorder is not set up yet".into()) } else { Ok(()) };
    }
    if !on {
        let r = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), v.as_ptr()) };
        return if r == ERROR_SUCCESS || r == ERROR_FILE_NOT_FOUND { Ok(()) } else { Err(format!("cannot remove the Windows sign-in entry (error {r})")) };
    }
    let rec = installed(paths).ok_or("the recorder is not set up yet")?;
    let cmd = wide(&command_line(&rec, &data_dir(paths)));
    let r = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), v.as_ptr(), REG_SZ, cmd.as_ptr().cast(), (cmd.len() * 2) as u32) };
    if r != ERROR_SUCCESS {
        return Err(format!("cannot add the recorder to Windows sign-in (error {r}): it records only while it was started by hand"));
    }
    Ok(())
}

/// Set up: the recorder in place, started now and at every Windows sign-in.
pub fn turn_on(paths: &Paths, say: &dyn Fn(String)) -> Result<(), String> {
    install(paths, say)?;
    set_run_entry(paths, true)?;
    if !status(paths).running() {
        start(paths)?;
    }
    Ok(())
}

/// Off: stopped now and not started at sign-in. What was recorded stays.
pub fn turn_off(paths: &Paths) -> Result<(), String> {
    set_run_entry(paths, false)?;
    stop(paths);
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------------
// What it says
// ---------------------------------------------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Problem {
    pub code: String,
    pub text: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Last {
    pub ended: f64,
    pub fights: u32,
    pub text: String,
}

/// The recorder's status.json, as the launcher shows it.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Status {
    pub state: String,
    pub line: String,
    pub problem: Option<Problem>,
    pub last: Option<Last>,
    pub fights: u32,
    pub pid: u32,
    pub updated: f64,
}

impl Status {
    pub fn off() -> Status {
        Status { state: "stopped".into(), line: "Recording is off.".into(), ..Default::default() }
    }

    pub fn running(&self) -> bool {
        !matches!(self.state.as_str(), "stopped" | "")
    }
}

fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
    if pid == 0 {
        return false;
    }
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap == INVALID_HANDLE_VALUE {
        return true; // cannot tell: trust the file's age
    }
    let mut e: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut found = false;
    let mut ok = unsafe { Process32FirstW(snap, &mut e) };
    while ok != 0 {
        if e.th32ProcessID == pid {
            found = true;
            break;
        }
        ok = unsafe { Process32NextW(snap, &mut e) };
    }
    unsafe { CloseHandle(snap) };
    found
}

/// Reads a status file: a recorder that is gone, or has not written for half a minute, reads as off.
pub fn read_status(file: &Path, now: f64, alive: &dyn Fn(u32) -> bool) -> Status {
    let Some(mut s) = fs::read(file).ok().and_then(|b| serde_json::from_slice::<Status>(&b).ok()) else { return Status::off() };
    if s.running() && (now - s.updated > STALE_S || !alive(s.pid)) {
        let (last, fights) = (s.last.take(), s.fights);
        s = Status { last, fights, ..Status::off() };
    }
    if !s.running() && s.problem.as_ref().is_some_and(|p| p.code != "worker_stopped") {
        s.problem = None;
    }
    s
}

pub fn status(paths: &Paths) -> Status {
    read_status(&data_dir(paths).join("status.json"), now_s(), &process_alive)
}

/// What the Play screen says about recording: the line, then what is wrong with its fix.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Readiness {
    pub set_up: bool,
    /// starts at Windows sign-in
    pub at_sign_in: bool,
    pub status: Status,
    pub sent: usize,
    pub waiting: usize,
    /// whole play sessions (sessions.rs): sent, and waiting to be sent
    pub sessions_sent: usize,
    pub sessions_waiting: usize,
    /// the one admin prompt (admin.rs)
    pub admin: crate::admin::State,
}

pub fn readiness(paths: &Paths) -> Readiness {
    let set_up = installed(paths).is_some();
    let (sent, waiting) = if set_up { sent_and_waiting(paths) } else { (0, 0) };
    let (sessions_sent, sessions_waiting) = if set_up { crate::sessions::counts(paths, None) } else { (0, 0) };
    let admin = if set_up { crate::admin::state(paths) } else { crate::admin::State::NotSetUp };
    Readiness { set_up, at_sign_in: set_up && run_entry(paths).is_some(), status: if set_up { status(paths) } else { Status::off() }, sent, waiting, sessions_sent, sessions_waiting, admin }
}

// ---------------------------------------------------------------------------------------------------------------
// Sending fights
// ---------------------------------------------------------------------------------------------------------------

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Sent {
    /// file name -> the server's account it went to
    files: std::collections::BTreeMap<String, String>,
    /// fight file name -> the account its picture went to
    pictures: std::collections::BTreeMap<String, String>,
    /// how many fights the account's plan keeps, as the server said at the last send (a tester's: all of them);
    /// never fewer than `SEND_AT_MOST`
    at_most: Option<usize>,
}

impl Sent {
    fn at_most(&self) -> usize {
        self.at_most.unwrap_or(SEND_AT_MOST).max(SEND_AT_MOST)
    }
}

/// Writes down how many fights the plan keeps (the Library's `cap`; 0: not stated, nothing changes), so that many of
/// the newest are sent: a tester's plan keeps them all, and every one goes.
pub fn remember_cap(paths: &Paths, cap: u32) {
    if cap == 0 {
        return;
    }
    let mut sent = load_sent(paths);
    let n = (cap as usize).max(SEND_AT_MOST);
    if sent.at_most != Some(n) {
        sent.at_most = Some(n);
        let _ = fs::write(sent_file(paths), serde_json::to_vec_pretty(&sent).unwrap_or_default());
    }
}

fn sent_file(paths: &Paths) -> PathBuf {
    data_dir(paths).join("sent.json")
}

fn load_sent(paths: &Paths) -> Sent {
    fs::read(sent_file(paths)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// The fights the recorder made, oldest first.
fn fights(paths: &Paths) -> Vec<PathBuf> {
    let mut v: Vec<(std::time::SystemTime, PathBuf)> = fs::read_dir(data_dir(paths).join("fights"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("fight")))
        .map(|p| (fs::metadata(&p).and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH), p))
        .collect();
    v.sort();
    v.into_iter().map(|(_, p)| p).collect()
}

fn name_of(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
}

fn sent_and_waiting(paths: &Paths) -> (usize, usize) {
    let sent = load_sent(paths);
    let done = fights(paths).iter().filter(|p| sent.files.get(&name_of(p)).is_some_and(|a| a != "too large")).count();
    (done, unsent(paths).len())
}

/// The newest fights not sent yet (ten, or as many as the plan keeps when that is more), oldest first so the newest
/// ends up on top.
pub fn unsent(paths: &Paths) -> Vec<PathBuf> {
    let sent = load_sent(paths);
    let all = fights(paths);
    let skip = all.len().saturating_sub(sent.at_most());
    all.into_iter().skip(skip).filter(|p| !sent.files.contains_key(&name_of(p))).collect()
}

/// Sends the fights not sent yet with `send`; each one sent is written down at once. Returns how many went.
/// Stops at the first that fails; the rest are tried again next time.
pub fn send_new(paths: &Paths, account: &str, send: &dyn Fn(&[u8]) -> Result<(), String>) -> Result<usize, String> {
    let mut sent = load_sent(paths);
    let mut n = 0;
    for p in unsent(paths) {
        let b = match fs::metadata(&p) {
            Ok(m) if m.len() > MAX_FIGHT => {
                sent.files.insert(name_of(&p), "too large".into()); // never accepted: not tried again
                continue;
            }
            _ => fs::read(&p).map_err(|e| format!("cannot read {}: {e}", p.display()))?,
        };
        send(&b)?;
        sent.files.insert(name_of(&p), account.to_string());
        fs::write(sent_file(paths), serde_json::to_vec_pretty(&sent).unwrap_or_default()).map_err(|e| format!("cannot write down what was sent: {e}"))?;
        n += 1;
    }
    let _ = fs::write(sent_file(paths), serde_json::to_vec_pretty(&sent).unwrap_or_default());
    Ok(n)
}

/// The biggest picture the server keeps (Thumbs.MaxBytes, MaxWidth x MaxHeight on the server).
pub const PICTURE_BYTES: usize = 64 * 1024;
pub const PICTURE_W: u32 = 640;
pub const PICTURE_H: u32 = 360;

/// A picture as the server takes it: the recorder's JPEG as it is when it fits, else scaled to 480 wide and encoded
/// again; None when it is not a picture at all.
pub fn fit_picture(jpeg: &[u8]) -> Option<Vec<u8>> {
    let img = image::load_from_memory_with_format(jpeg, image::ImageFormat::Jpeg).ok()?;
    if jpeg.len() <= PICTURE_BYTES && img.width() <= PICTURE_W && img.height() <= PICTURE_H && img.width() >= 16 && img.height() >= 16 {
        return Some(jpeg.to_vec());
    }
    let small = img.resize(480, 270, image::imageops::FilterType::Triangle).to_rgb8();
    for quality in [82u8, 70, 55, 40] {
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality).encode_image(&small).ok()?;
        if out.len() <= PICTURE_BYTES {
            return Some(out);
        }
    }
    None
}

fn sha_upper(b: &[u8]) -> String {
    sha_hex(b).to_ascii_uppercase()
}

/// Sends the picture of every fight already sent to this account that has one (`<fight>.jpg` beside it, from the
/// recorder) and whose picture did not go yet. `put(sha, jpeg)`: Ok(true) kept, Ok(false) the server has not listed
/// that fight yet (tried again next time). Returns how many went; a picture is never worth failing the send for, so an
/// error only stops this round.
pub fn send_pictures(paths: &Paths, account: &str, put: &dyn Fn(&str, &[u8]) -> Result<bool, String>) -> usize {
    let mut sent = load_sent(paths);
    let mut n = 0;
    let all = fights(paths);
    let skip = all.len().saturating_sub(sent.at_most());
    for p in all.into_iter().skip(skip) {
        let name = name_of(&p);
        if sent.files.get(&name).map(String::as_str) != Some(account) || sent.pictures.get(&name).map(String::as_str) == Some(account) {
            continue;
        }
        let Ok(jpeg) = fs::read(p.with_extension("jpg")) else { continue };
        let Ok(fight) = fs::read(&p) else { continue };
        let Some(picture) = fit_picture(&jpeg) else {
            sent.pictures.insert(name, account.to_string()); // not a picture: never tried again
            continue;
        };
        match put(&sha_upper(&fight), &picture) {
            Ok(true) => {
                sent.pictures.insert(name, account.to_string());
                n += 1;
            }
            Ok(false) => continue,
            Err(_) => break,
        }
    }
    let _ = fs::write(sent_file(paths), serde_json::to_vec_pretty(&sent).unwrap_or_default());
    n
}

/// Sends the new fights to the account's replays on `server`, then their pictures. First asks the Library how many the
/// plan keeps (a tester's: all), so that many of the newest go.
pub fn send(paths: &Paths, server: &crate::net::Server, username: &str, cred: crate::net::Cred) -> Result<usize, String> {
    if let Ok(l) = crate::net::list_replays(server, username, cred) {
        remember_cap(paths, l.cap);
    }
    let n = send_new(paths, username, &|b| crate::net::upload_replay(server, username, cred, b))?;
    let put = |sha: &str, jpeg: &[u8]| crate::net::upload_picture(server, username, cred, sha, jpeg);
    send_pictures(paths, username, &put);
    if n > 0 {
        // the game server lists a fight a moment after it came in: its picture is taken then
        std::thread::sleep(std::time::Duration::from_secs(3));
        send_pictures(paths, username, &put);
    }
    Ok(n)
}

/// The card's words, in order: what it is doing, what is wrong with its fix, the last recording, what was sent.
pub fn summary(r: &Readiness) -> Vec<String> {
    if !r.set_up {
        return vec!["Recording is not set up.".into()];
    }
    let mut v = vec![r.status.line.clone()];
    if let Some(p) = &r.status.problem {
        v.push(p.text.clone());
    } else if !r.status.running() {
        v.push(if r.at_sign_in { "It starts again with Windows, or press Turn on.".into() } else { "Press Turn on to record your AA Classic fights.".into() });
    } else if let Some(a) = crate::admin::line(r.admin) {
        v.push(a.into());
    }
    if let Some(l) = &r.status.last {
        if !l.text.is_empty() {
            v.push(l.text.clone());
        }
    }
    match (r.sent, r.waiting) {
        (0, 0) => {}
        (s, 0) => v.push(format!("{s} fight{} sent to your replays.", if s == 1 { "" } else { "s" })),
        (s, w) => v.push(format!("{s} sent, {w} waiting to be sent (they go when you are signed in).")),
    }
    let plural = |n: usize| if n == 1 { "" } else { "s" };
    match (r.sessions_sent, r.sessions_waiting) {
        (0, 0) => {}
        (s, 0) => v.push(format!("{s} whole session{} sent to your library.", plural(s))),
        (0, w) => v.push(format!("{w} whole session{} waiting to be sent (they go when you are signed in).", plural(w))),
        (s, w) => v.push(format!("Whole sessions: {s} sent, {w} waiting to be sent.")),
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    fn tmp(name: &str) -> PathBuf {
        // a space and non-ASCII letters, like a real user folder can have
        let d = std::env::temp_dir().join(format!("aa replay rec Zoë {name} {}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// A pack as recorder_pack.py makes it.
    fn pack(files: &[(&str, &[u8])]) -> (Vec<u8>, u64) {
        let head = serde_json::json!({ "format": 1, "version": "1.0.0", "python": "3.13.17",
            "files": files.iter().map(|(p, b)| serde_json::json!({ "path": p, "size": b.len(), "sha256": sha_hex(b) })).collect::<Vec<_>>() });
        let hj = serde_json::to_vec(&head).unwrap();
        let mut raw = MAGIC.to_vec();
        raw.extend_from_slice(&(hj.len() as u32).to_le_bytes());
        raw.extend_from_slice(&hj);
        for (_, b) in files {
            raw.extend_from_slice(b);
        }
        (ruzstd::encoding::compress_to_vec(&raw[..], ruzstd::encoding::CompressionLevel::Fastest), raw.len() as u64)
    }

    #[test]
    fn only_a_manifest_signed_with_the_key_is_taken() {
        let k = SigningKey::from_bytes(&[7u8; 32]);
        let public = hex::encode(k.verifying_key().to_bytes());
        let h = "a".repeat(64);
        let m = format!(r#"{{"recorder":{{"id":"{h}","version":"1.0.0","url":"https://h/r.pack.zst","size":5,"sha256":"{h}","unpacked_size":9,"python":"3.13.17"}}}}"#);
        let sig = hex::encode(k.sign(m.as_bytes()).to_bytes());
        assert_eq!(read_manifest(m.as_bytes(), &sig, &public).unwrap().size, 5);
        let other = SigningKey::from_bytes(&[8u8; 32]);
        assert!(read_manifest(m.as_bytes(), &hex::encode(other.sign(m.as_bytes()).to_bytes()), &public).is_err());
        let http = m.replace("https://h/", "http://evil/");
        assert!(read_manifest(http.as_bytes(), &hex::encode(k.sign(http.as_bytes()).to_bytes()), &public).is_err());
    }

    #[test]
    fn a_pack_unpacks_into_its_folder_and_nowhere_else() {
        let d = tmp("unpack");
        let (packed, size) = pack(&[("app/recorder.py", b"print(1)"), ("python/pythonw.exe", b"MZ"), ("NOTICE.txt", b"n")]);
        assert_eq!(unpack(&packed, size, &d.join("x")).unwrap().0, 3);
        assert_eq!(fs::read(d.join("x").join("app").join("recorder.py")).unwrap(), b"print(1)");
        for bad in ["../evil.txt", "app/../../evil.txt", "/abs.txt", "C:/x.txt", "app\\x.txt", "app/./x", "x. "] {
            let (packed, size) = pack(&[(bad, b"x")]);
            assert!(unpack(&packed, size, &d.join("y")).is_err(), "{bad}");
        }
        assert!(!d.join("evil.txt").exists() && !std::env::temp_dir().join("evil.txt").exists());
    }

    #[test]
    fn a_damaged_pack_is_refused() {
        let d = tmp("damaged");
        let (_, size) = pack(&[("app/recorder.py", b"print(1)")]);
        // the header names one hash, the bytes are other bytes
        let head = serde_json::json!({ "format": 1, "files": [{ "path": "app/recorder.py", "size": 8, "sha256": sha_hex(b"print(2)") }] });
        let hj = serde_json::to_vec(&head).unwrap();
        let mut raw = MAGIC.to_vec();
        raw.extend_from_slice(&(hj.len() as u32).to_le_bytes());
        raw.extend_from_slice(&hj);
        raw.extend_from_slice(b"print(1)");
        let packed = ruzstd::encoding::compress_to_vec(&raw[..], ruzstd::encoding::CompressionLevel::Fastest);
        assert!(unpack(&packed, raw.len() as u64, &d.join("a")).unwrap_err().contains("damaged"));
        // extra bytes after the last file
        let (mut_packed, _) = {
            let mut r = raw.clone();
            r.splice(raw.len() - 8.., b"print(2)extra".iter().copied());
            let hj2 = serde_json::to_vec(&serde_json::json!({ "format": 1, "files": [{ "path": "app/recorder.py", "size": 8, "sha256": sha_hex(b"print(2)") }] })).unwrap();
            assert_eq!(hj2.len(), hj.len());
            (ruzstd::encoding::compress_to_vec(&r[..], ruzstd::encoding::CompressionLevel::Fastest), r.len())
        };
        assert!(unpack(&mut_packed, 0, &d.join("b")).is_err());
        assert!(unpack(b"not zstd", size, &d.join("c")).is_err());
    }

    #[test]
    fn the_run_entry_quotes_paths_with_spaces() {
        let c = command_line(Path::new(r"C:\Users\Zoë A\AppData\Local\AAEmuSandbox\recorder\ab"), Path::new(r"C:\Users\Zoë A\AppData\Local\AAEmuSandbox\recordings"));
        assert_eq!(c, r#""C:\Users\Zoë A\AppData\Local\AAEmuSandbox\recorder\ab\python\pythonw.exe" "C:\Users\Zoë A\AppData\Local\AAEmuSandbox\recorder\ab\app\recorder.py" run --data "C:\Users\Zoë A\AppData\Local\AAEmuSandbox\recordings""#);
    }

    #[test]
    fn a_status_from_a_recorder_that_is_gone_reads_as_off() {
        let d = tmp("status");
        let f = d.join("status.json");
        assert_eq!(read_status(&f, 100.0, &|_| true), Status::off());
        // as recorder.py writes it, with fields the launcher does not use
        fs::write(&f, r#"{"version":1,"state":"recording","line":"Recording.","problem":null,"aac":"game","capture":null,"converting":false,"folder":"C:\\Users\\Zoë","pid":42,"updated":100.0,"fights":3,"last":{"ended":90,"fights":2,"text":"Last recording ended at 12:00: 2 fights found."}}"#).unwrap();
        let s = read_status(&f, 101.0, &|p| p == 42);
        assert_eq!((s.state.as_str(), s.fights), ("recording", 3));
        // the process is gone: off, but the last recording is still told
        let s = read_status(&f, 101.0, &|_| false);
        assert_eq!(s.state, "stopped");
        assert_eq!(s.last.unwrap().fights, 2);
        // not rewritten for a minute: off
        assert_eq!(read_status(&f, 200.0, &|_| true).state, "stopped");
        // a problem is passed on with its text
        fs::write(&f, r#"{"state":"problem","line":"Not recording right now.","problem":{"code":"admin_declined","text":"Windows asked for admin rights and the answer was No. Close AA Classic, start it again and answer Yes."},"pid":42,"updated":100.0}"#).unwrap();
        assert_eq!(read_status(&f, 101.0, &|_| true).problem.unwrap().code, "admin_declined");
        fs::write(&f, b"{ not json").unwrap();
        assert_eq!(read_status(&f, 101.0, &|_| true), Status::off());
    }

    #[test]
    fn fights_are_sent_once_newest_ten_at_most_and_a_failure_keeps_the_rest() {
        let root = tmp("send");
        let paths = Paths::at(&root);
        let fd = data_dir(&paths).join("fights");
        fs::create_dir_all(&fd).unwrap();
        for i in 0..12 {
            fs::write(fd.join(format!("c-0-{i:02}.fight")), vec![i as u8; 20]).unwrap();
            let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000 + i);
            fs::File::options().write(true).open(fd.join(format!("c-0-{i:02}.fight"))).unwrap().set_modified(t).unwrap();
        }
        fs::write(fd.join("index.json"), b"[]").unwrap();
        let got = std::cell::RefCell::new(Vec::new());
        // the third send fails: two are written down, the rest wait
        let r = send_new(&paths, "tester", &|b| {
            if got.borrow().len() == 2 {
                return Err("the game server is not running right now: try again in a minute".into());
            }
            got.borrow_mut().push(b[0]);
            Ok(())
        });
        assert!(r.is_err());
        assert_eq!(*got.borrow(), vec![2, 3]); // the oldest two are past the newest ten
        assert_eq!(send_new(&paths, "tester", &|b| { got.borrow_mut().push(b[0]); Ok(()) }).unwrap(), 8);
        assert_eq!(*got.borrow(), (2..12).collect::<Vec<u8>>());
        assert_eq!(send_new(&paths, "tester", &|_| panic!("nothing new")).unwrap(), 0);
        assert_eq!(sent_and_waiting(&paths), (10, 0)); // the two oldest are never sent
        // the account turns out to be a tester's (cap 65,535): the two oldest go too, nothing twice
        remember_cap(&paths, 65_535);
        assert_eq!(sent_and_waiting(&paths), (10, 2));
        assert_eq!(send_new(&paths, "tester", &|b| { got.borrow_mut().push(b[0]); Ok(()) }).unwrap(), 2);
        assert_eq!(&got.borrow()[10..], &[0, 1]);
        assert_eq!(sent_and_waiting(&paths), (12, 0));
    }

    #[test]
    fn the_card_counts_whole_sessions_apart_from_fights() {
        let r = Readiness { set_up: true, status: Status { state: "recording".into(), line: "Recording.".into(), ..Default::default() }, sent: 3, sessions_sent: 2, sessions_waiting: 1, ..Default::default() };
        let v = summary(&r);
        assert!(v.contains(&"3 fights sent to your replays.".to_string()), "{v:?}");
        assert!(v.contains(&"Whole sessions: 2 sent, 1 waiting to be sent.".to_string()), "{v:?}");
        let v = summary(&Readiness { sessions_sent: 1, ..r });
        assert!(v.iter().any(|l| l.starts_with("Whole sessions: 1 sent")));
        let v = summary(&Readiness { set_up: true, sessions_sent: 1, ..Default::default() });
        assert!(v.contains(&"1 whole session sent to your library.".to_string()), "{v:?}");
    }

    /// A JPEG of w x h with some detail (so it does not shrink to nothing), at this quality.
    fn jpeg(w: u32, h: u32, quality: u8) -> Vec<u8> {
        let img = image::RgbImage::from_fn(w, h, |x, y| image::Rgb([(x * 7 % 251) as u8, (y * 13 % 241) as u8, ((x ^ y) % 256) as u8]));
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality).encode_image(&img).unwrap();
        out
    }

    #[test]
    fn a_picture_that_fits_goes_as_it_is_and_a_big_one_is_made_small() {
        let small = jpeg(480, 270, 82);
        assert!(small.len() <= PICTURE_BYTES);
        assert_eq!(fit_picture(&small).unwrap(), small);
        let big = jpeg(1920, 1080, 95);
        let fitted = fit_picture(&big).unwrap();
        assert!(fitted.len() <= PICTURE_BYTES);
        let img = image::load_from_memory(&fitted).unwrap();
        assert_eq!((img.width(), img.height()), (480, 270));
        assert!(fit_picture(b"not a picture").is_none());
    }

    #[test]
    fn pictures_go_once_after_their_fight_and_wait_while_the_server_has_not_listed_it() {
        let root = tmp("pictures");
        let paths = Paths::at(&root);
        let fd = data_dir(&paths).join("fights");
        fs::create_dir_all(&fd).unwrap();
        let pic = jpeg(480, 270, 82);
        for i in 0..3u8 {
            fs::write(fd.join(format!("c-0-{i}.fight")), vec![i; 20]).unwrap();
        }
        fs::write(fd.join("c-0-0.jpg"), &pic).unwrap();
        fs::write(fd.join("c-0-1.jpg"), &pic).unwrap();
        // c-0-2 has no picture
        send_new(&paths, "tester", &|_| Ok(())).unwrap();
        let got = std::cell::RefCell::new(Vec::new());
        let listed = std::cell::Cell::new(false);
        let put = |sha: &str, jpeg: &[u8]| -> Result<bool, String> {
            assert_eq!(jpeg, &pic[..]);
            if !listed.get() && sha == sha_upper(&[1u8; 20]) {
                return Ok(false); // the game server has not listed c-0-1 yet
            }
            got.borrow_mut().push(sha.to_string());
            Ok(true)
        };
        assert_eq!(send_pictures(&paths, "tester", &put), 1);
        assert_eq!(*got.borrow(), vec![sha_upper(&[0u8; 20])]);
        listed.set(true);
        assert_eq!(send_pictures(&paths, "tester", &put), 1);
        assert_eq!(send_pictures(&paths, "tester", &|_, _| panic!("each picture goes once")), 0);
        // another account on this PC: its fights were not sent there, so neither are their pictures
        assert_eq!(send_pictures(&paths, "someone else", &|_, _| panic!("not this account's fights")), 0);
        assert_eq!(got.borrow().len(), 2);
        assert!(got.borrow().iter().all(|s| s.len() == 64 && s.chars().all(|c| c.is_ascii_digit() || c.is_ascii_uppercase())));
    }
    // --- updates: a new signed pack reaches the PC --------------------------------------------------------------

    fn key() -> (SigningKey, String) {
        let k = SigningKey::from_bytes(&[11u8; 32]);
        let public = hex::encode(k.verifying_key().to_bytes());
        (k, public)
    }

    /// A pack of `version` with a pythonw.exe that really starts (a copy of where.exe: it ends at once, quietly) and
    /// its signed manifest, served at `<base>/recorder.json` (+ .sig) and `<base>/<id>.pack.zst`.
    fn publish(routes: &crate::update::serve::Routes, base: &str, k: &SigningKey, version: &str, script: &[u8]) -> String {
        let pythonw = fs::read(std::env::var("SystemRoot").unwrap() + "\\System32\\where.exe").unwrap();
        let files: Vec<(&str, &[u8])> = vec![("app/recorder.py", script), ("python/pythonw.exe", &pythonw)];
        let head = serde_json::json!({ "format": 1, "version": version, "python": "3.13.17",
            "files": files.iter().map(|(p, b)| serde_json::json!({ "path": p, "size": b.len(), "sha256": sha_hex(b) })).collect::<Vec<_>>() });
        let hj = serde_json::to_vec(&head).unwrap();
        let mut raw = MAGIC.to_vec();
        raw.extend_from_slice(&(hj.len() as u32).to_le_bytes());
        raw.extend_from_slice(&hj);
        for (_, b) in &files {
            raw.extend_from_slice(b);
        }
        let packed = ruzstd::encoding::compress_to_vec(&raw[..], ruzstd::encoding::CompressionLevel::Fastest);
        let id = sha_hex(&raw);
        let m = serde_json::json!({ "recorder": { "id": id, "version": version, "url": format!("{base}/{id}.pack.zst"), "size": packed.len(),
            "sha256": sha_hex(&packed), "unpacked_size": raw.len(), "python": "3.13.17" } }).to_string();
        let mut r = routes.lock().unwrap();
        r.insert(format!("/{id}.pack.zst"), crate::update::serve::Route::Ok(packed));
        r.insert("/recorder.json.sig".into(), crate::update::serve::Route::Ok(hex::encode(k.sign(m.as_bytes()).to_bytes()).into_bytes()));
        r.insert("/recorder.json".into(), crate::update::serve::Route::Ok(m.into_bytes()));
        id
    }

    fn quiet() -> impl Fn(String) {
        |_| {}
    }

    #[test]
    fn a_new_pack_version_replaces_the_one_in_place_and_an_older_one_never_does() {
        let (k, public) = key();
        let p = Paths::at(tmp("upd-versions"));
        let (base, routes) = crate::update::serve::start(vec![]);
        let url = format!("{base}/recorder.json");
        // nothing set up: refresh does nothing, the first install puts 1.4.0 in place
        assert_eq!(refresh_from(&p, &quiet(), &url, &public).unwrap(), None);
        let v140 = publish(&routes, &base, &k, "1.4.0", b"# 1.4.0");
        let o = install_from(&p, &quiet(), &url, &public).unwrap();
        assert!(o.replaced && !o.was_running);
        assert_eq!((o.dir.clone(), installed_version(&p).as_deref()), (dir(&p).join(&v140), Some("1.4.0")));
        // asked again: up to date, nothing downloaded
        let again = refresh_from(&p, &quiet(), &url, &public).unwrap().unwrap();
        assert!(!again.replaced);
        // 1.4.1 is published: the next launcher start takes it, the 1.4.0 folder and its files go
        let v141 = publish(&routes, &base, &k, "1.4.1", b"# 1.4.1");
        let o = refresh_from(&p, &quiet(), &url, &public).unwrap().unwrap();
        assert!(o.replaced);
        assert_eq!(o.version, "1.4.1");
        assert_eq!(fs::read(installed(&p).unwrap().join("app").join("recorder.py")).unwrap(), b"# 1.4.1");
        assert!(!dir(&p).join(&v140).exists() && !dir(&p).join(format!("{v140}.json")).exists());
        assert_eq!(fs::read_to_string(dir(&p).join("current.txt")).unwrap(), v141);
        // an old manifest, validly signed, served again: kept at 1.4.1
        publish(&routes, &base, &k, "1.3.1", b"# 1.3.1");
        let o = refresh_from(&p, &quiet(), &url, &public).unwrap().unwrap();
        assert!(!o.replaced);
        assert_eq!((installed_version(&p).as_deref(), installed(&p).unwrap()), (Some("1.4.1"), dir(&p).join(&v141)));
        // a rebuilt pack of the same version (another id) is taken
        let rebuilt = publish(&routes, &base, &k, "1.4.1", b"# 1.4.1 rebuilt");
        assert!(refresh_from(&p, &quiet(), &url, &public).unwrap().unwrap().replaced);
        assert_eq!(installed(&p).unwrap(), dir(&p).join(&rebuilt));
        let _ = fs::remove_dir_all(&p.root);
    }

    #[test]
    fn a_bad_download_or_an_offline_host_leaves_the_recorder_in_place() {
        let (k, public) = key();
        let p = Paths::at(tmp("upd-bad"));
        let (base, routes) = crate::update::serve::start(vec![]);
        let url = format!("{base}/recorder.json");
        // the first install with the host offline: said, nothing half made
        assert!(install_from(&p, &quiet(), &format!("{}/recorder.json", crate::update::serve::offline()), &public).is_err_and(|e| e.contains("cannot get the recorder")));
        assert!(install_from(&p, &quiet(), &url, &public).is_err_and(|e| e.contains("not published")));
        let first = publish(&routes, &base, &k, "1.4.0", b"# 1.4.0");
        install_from(&p, &quiet(), &url, &public).unwrap();
        // 1.4.1: cut off half way, then other bytes, then a manifest signed with another key
        let next = publish(&routes, &base, &k, "1.4.1", b"# 1.4.1");
        let pack_path = format!("/{next}.pack.zst");
        let whole = match routes.lock().unwrap().get(&pack_path).cloned() {
            Some(crate::update::serve::Route::Ok(b)) => b,
            _ => unreachable!(),
        };
        routes.lock().unwrap().insert(pack_path.clone(), crate::update::serve::Route::Cut(whole.clone(), whole.len() / 2));
        assert!(refresh_from(&p, &quiet(), &url, &public).is_err());
        let mut other = whole.clone();
        *other.last_mut().unwrap() ^= 1;
        routes.lock().unwrap().insert(pack_path.clone(), crate::update::serve::Route::Ok(other));
        assert!(refresh_from(&p, &quiet(), &url, &public).is_err_and(|e| e.contains("damaged")));
        routes.lock().unwrap().insert("/recorder.json.sig".into(), crate::update::serve::Route::Ok(b"00".repeat(64)));
        assert!(!refresh_from(&p, &quiet(), &url, &public).unwrap().unwrap().replaced, "an unsigned manifest is the host being wrong: the recorder in place stays");
        assert_eq!(installed(&p).unwrap(), dir(&p).join(&first));
        assert!(fs::read_dir(dir(&p)).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().ends_with(".part")));
        // the host offline: the one in place, and no error at a launcher start
        let o = refresh_from(&p, &quiet(), &format!("{}/recorder.json", crate::update::serve::offline()), &public).unwrap().unwrap();
        assert!(!o.replaced);
        assert_eq!((o.dir, o.version.as_str()), (dir(&p).join(&first), "1.4.0"));
        let _ = fs::remove_dir_all(&p.root);
    }

    /// A recorder that is "running": status.json names this test's own process, and a thread plays the recorder's
    /// part (it sees stop.request and says "stopped"), unless `stops` is false.
    fn fake_running(p: &Paths, stops: bool) -> std::thread::JoinHandle<bool> {
        let data = data_dir(p);
        fs::create_dir_all(&data).unwrap();
        let write = |state: &str| fs::write(data.join("status.json"), serde_json::json!({ "state": state, "line": "", "pid": std::process::id(), "updated": now_s() }).to_string()).unwrap();
        write("watching");
        let data2 = data.clone();
        std::thread::spawn(move || {
            for _ in 0..200 {
                if data2.join("stop.request").exists() {
                    if stops {
                        fs::write(data2.join("status.json"), serde_json::json!({ "state": "stopped", "line": "", "pid": 0, "updated": now_s() }).to_string()).unwrap();
                    }
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            false
        })
    }

    #[test]
    fn a_running_recorder_is_stopped_replaced_and_started_again_and_one_that_will_not_stop_is_left_alone() {
        STOP_WAIT_S.store(1, std::sync::atomic::Ordering::Relaxed);
        let (k, public) = key();
        let p = Paths::at(tmp("upd-running"));
        let (base, routes) = crate::update::serve::start(vec![]);
        let url = format!("{base}/recorder.json");
        let first = publish(&routes, &base, &k, "1.4.0", b"# 1.4.0");
        install_from(&p, &quiet(), &url, &public).unwrap();

        // 1.4.1 while the recorder runs: asked to stop, replaced, started again (start() takes stop.request away)
        let recorder = fake_running(&p, true);
        let next = publish(&routes, &base, &k, "1.4.1", b"# 1.4.1");
        let o = refresh_from(&p, &quiet(), &url, &public).unwrap().unwrap();
        assert!(recorder.join().unwrap(), "the recorder was asked to stop");
        assert!(o.replaced && o.was_running);
        assert_eq!(installed(&p).unwrap(), dir(&p).join(&next));
        assert!(!data_dir(&p).join("stop.request").exists(), "started again from the new folder");
        assert!(!dir(&p).join(&first).exists());

        // 1.4.2 while a recorder runs that does not stop: nothing is touched, said, and tried at the next start
        let stuck = fake_running(&p, false);
        let newest = publish(&routes, &base, &k, "1.4.2", b"# 1.4.2");
        assert!(refresh_from(&p, &quiet(), &url, &public).is_err_and(|e| e.contains("did not stop")));
        assert!(stuck.join().unwrap());
        assert_eq!(installed(&p).unwrap(), dir(&p).join(&next), "the running recorder's folder stays whole");
        assert!(dir(&p).join(&next).join("app").join("recorder.py").is_file());
        assert!(!dir(&p).join(&newest).exists() && !dir(&p).join(format!("{newest}.part")).exists());
        assert!(!data_dir(&p).join("stop.request").exists(), "the stop request is taken back");
        // it has stopped by the next launcher start: 1.4.2 goes in
        fs::write(data_dir(&p).join("status.json"), r#"{"state":"stopped"}"#).unwrap();
        let o = refresh_from(&p, &quiet(), &url, &public).unwrap().unwrap();
        assert!(o.replaced && !o.was_running);
        assert_eq!(installed(&p).unwrap(), dir(&p).join(&newest));
        let _ = fs::remove_dir_all(&p.root);
    }
}

