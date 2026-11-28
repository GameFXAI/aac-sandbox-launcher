//! The launcher updating itself from a signed manifest.
//!
//! The manifest is a small JSON file on a static file host, with its ed25519 signature next to it
//! (`<manifest url>.sig`, 128 hex characters). The public key is part of this program (`UPDATE_KEY`), so only who
//! holds the private key can offer an update, whatever host the files are on:
//!
//!   { "launcher": { "version": "0.2.0", "url": "https://.../aac-sandbox-launcher.exe", "size": 9285632,
//!                   "sha256": "..." } }
//!
//! Rules: the signature is checked before the manifest is read; only a higher version is taken (an old, validly
//! signed manifest cannot bring an old launcher back); the new exe is checked by size and SHA-256 before it replaces
//! this one; downloads are HTTPS only (plain HTTP to this PC alone, for tests) and redirects are not followed.
//!
//! Self-update is off until a manifest address is set: `MANIFEST_URL` below once the files have a home, or
//! `manifest_url` in launcher.json. Signing is done with `aac-sandbox-launcher manifest keygen|sign` (cli.rs).
//!
//! The swap. Windows will not overwrite a running exe but will rename it: the new bytes go to `<exe>.new`, the running
//! exe becomes `<exe>.old`, `.new` becomes the exe. A rename an antivirus scan holds up is tried again for a few
//! seconds; a `.old` that cannot go (the launcher before this one still closing) is moved aside under another name.
//! Any failure puts the running exe back. The window starts the new exe and hides; when the new one dies in its first
//! seconds (`settle`), the old exe is put back (`roll_back`) and the window shows again, so a release that cannot start
//! never locks a tester out of the updates that fix it. Leftovers (`.new`, `.old*`) go at the next start.
//! Docs: Docs/Launcher/auto-updates.md in the server repo.

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The public key updates must be signed with (hex). The private key is the owner's and is in no repository.
pub const UPDATE_KEY: &str = "fef8a3544a2b38be22877cf633804ed61c614aacd6d9ea32bd5dd0ca317b70cc";
/// Where the manifest is (static files on the arena box, served by Caddy without redirects).
/// The same file is served under the sslip name (hosted::FALLBACK), which is asked when the domain can't be reached.
pub const MANIFEST_URL: &str = "https://aa-replay.com/launcher/manifest.json";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

const MAX_MANIFEST: u64 = 1 << 20;
const MAX_EXE: u64 = 256 << 20;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Deserialize)]
struct Manifest {
    launcher: Release,
}

/// "1.2.3" as numbers; None for anything else. The recorder pack's versions are compared the same way.
pub(crate) fn version(v: &str) -> Option<[u32; 3]> {
    let mut parts = v.trim().split('.');
    let out = [parts.next()?.parse().ok()?, parts.next()?.parse().ok()?, parts.next()?.parse().ok()?];
    parts.next().is_none().then_some(out)
}

fn key_from_hex(key: &str) -> Result<VerifyingKey, String> {
    let bytes: [u8; 32] = hex::decode(key).ok().and_then(|b| b.try_into().ok()).ok_or("this launcher has no update key")?;
    VerifyingKey::from_bytes(&bytes).map_err(|_| "this launcher's update key is not valid".to_string())
}

/// Checks that `bytes` carry the maker's ed25519 signature (`signature_hex`, 128 hex characters) under `key`.
/// The art pack's manifest (art.rs) is signed with the same key as the launcher's own updates.
pub fn verify(bytes: &[u8], signature_hex: &str, key: &str) -> Result<(), String> {
    let sig: [u8; 64] = hex::decode(signature_hex.trim()).ok().and_then(|b| b.try_into().ok()).ok_or("the update's signature is not in the expected form")?;
    key_from_hex(key)?.verify(bytes, &Signature::from_bytes(&sig)).map_err(|_| "the update is not signed by this launcher's maker: ignored".to_string())
}

/// Checks the signature, then reads the manifest. Returns the release when it is newer than `current`.
pub fn read_manifest(manifest: &[u8], signature_hex: &str, key: &str, current: &str) -> Result<Option<Release>, String> {
    verify(manifest, signature_hex, key)?;
    let m: Manifest = serde_json::from_slice(manifest).map_err(|e| format!("the update manifest was not understood: {e}"))?;
    let r = m.launcher;
    let (new, now) = (version(&r.version).ok_or("the update manifest has no usable version")?, version(current).ok_or("this launcher has no usable version")?);
    if new <= now {
        return Ok(None);
    }
    let sha_ok = r.sha256.len() == 64 && r.sha256.chars().all(|c| c.is_ascii_hexdigit());
    if !sha_ok || r.size == 0 || r.size > MAX_EXE || !allowed_url(&r.url) {
        return Err("the update manifest names a download this launcher will not take".into());
    }
    Ok(Some(r))
}

/// HTTPS, or plain HTTP to this PC.
pub(crate) fn allowed_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("https://") || ["http://127.0.0.1:", "http://127.0.0.1/", "http://localhost:", "http://localhost/"].iter().any(|p| lower.starts_with(p))
}

pub(crate) fn fetch(url: &str, limit: u64) -> Result<Vec<u8>, String> {
    if !allowed_url(url) {
        return Err("updates are only fetched over https".into());
    }
    let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(15)).timeout_read(Duration::from_secs(60)).redirects(0).user_agent("aaemu-sandbox-launcher").build();
    // the hosted server's other name when this one can't be reached (hosted.rs); the signature checks are the same
    let r = crate::hosted::call(url, |u| agent.get(u).call()).map_err(|e| match e {
        ureq::Error::Status(code, _) => format!("the update host answered {code}"),
        e => format!("the update host could not be reached: {e}"),
    })?;
    let mut out = Vec::new();
    r.into_reader().take(limit + 1).read_to_end(&mut out).map_err(|e| format!("the download broke off: {e}"))?;
    if out.len() as u64 > limit {
        return Err("the download is larger than it can be".into());
    }
    Ok(out)
}

/// Asks the manifest whether there is a newer launcher. `Ok(None)`: up to date, or self-update is off.
pub fn check(manifest_url: &str) -> Result<Option<Release>, String> {
    check_at(manifest_url, UPDATE_KEY, VERSION)
}

/// `check` with the key and the running version given (tests sign with their own key).
pub(crate) fn check_at(manifest_url: &str, key: &str, current: &str) -> Result<Option<Release>, String> {
    if manifest_url.is_empty() {
        return Ok(None);
    }
    let manifest = fetch(manifest_url, MAX_MANIFEST)?;
    let sig = fetch(&format!("{manifest_url}.sig"), 1024)?;
    read_manifest(&manifest, &String::from_utf8_lossy(&sig), key, current)
}

/// A rename, tried again for about three seconds: an antivirus scanning a file it just saw written holds it open.
fn rename_patiently(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut last = None;
    for i in 0..13 {
        if i > 0 {
            std::thread::sleep(Duration::from_millis(250));
        }
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(e),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap())
}

/// Where the running exe goes: `<exe>.old`, or `<exe>.old.<n>` when `.old` is still held (the launcher before this one
/// has not finished closing; its exe cannot be deleted while it runs).
fn free_old_name(exe: &Path) -> PathBuf {
    let old = with_suffix(exe, "old");
    let _ = fs::remove_file(&old);
    if !old.exists() {
        return old;
    }
    (1..100).map(|n| with_suffix(exe, &format!("old.{n}"))).find(|p| {
        let _ = fs::remove_file(p);
        !p.exists()
    }).unwrap_or(old)
}

/// Checks the downloaded exe against the release and puts it in the place of `exe`. The running exe cannot be
/// overwritten but can be renamed: it becomes `<exe>.old` and is removed at the next start (`clean_up`).
pub fn install(r: &Release, bytes: &[u8], exe: &Path) -> Result<(), String> {
    if bytes.len() as u64 != r.size || hex::encode(Sha256::digest(bytes)) != r.sha256.to_lowercase() {
        return Err("the downloaded update is damaged or is not the one the manifest names".into());
    }
    let new = with_suffix(exe, "new");
    let io = |e: std::io::Error| format!("cannot replace the launcher: {e}");
    let _ = fs::remove_file(&new);
    if let Err(e) = fs::write(&new, bytes) {
        let _ = fs::remove_file(&new); // a full disk leaves part of a file
        return Err(io(e));
    }
    // what is on disk is what was checked (a disk that lies, or a scanner that changed it, is caught here)
    if fs::read(&new).map(|b| b != bytes).unwrap_or(true) {
        let _ = fs::remove_file(&new);
        return Err("the update could not be written as it was downloaded".into());
    }
    strip_mark_of_the_web(&new);
    let old = free_old_name(exe);
    if let Err(e) = rename_patiently(exe, &old) {
        let _ = fs::remove_file(&new);
        return Err(io(e));
    }
    if let Err(e) = rename_patiently(&new, exe) {
        let _ = rename_patiently(&old, exe); // put the running one back
        let _ = fs::remove_file(&new);
        return Err(io(e));
    }
    // the next start's clean_up removes it; roll_back finds it under this name
    let _ = fs::write(with_suffix(exe, "previous"), old.file_name().unwrap_or_default().to_string_lossy().as_bytes());
    Ok(())
}

/// Puts the launcher from before the last update back at `exe` (the new one, `version`, did not start). The new exe
/// is kept as `<exe>.bad` until the next start, and `<exe>.skip` remembers the version so it is not taken by itself
/// again (only with the "Update to" button; a higher version is taken as usual).
pub fn roll_back(exe: &Path, version: &str) -> Result<(), String> {
    let name = fs::read_to_string(with_suffix(exe, "previous")).map_err(|_| "there is no launcher from before the update to put back".to_string())?;
    let old = exe.with_file_name(name.trim());
    if !old.is_file() {
        return Err("the launcher from before the update is gone".into());
    }
    let bad = with_suffix(exe, "bad");
    let _ = fs::remove_file(&bad);
    let io = |e: std::io::Error| format!("cannot put the launcher from before back: {e}");
    rename_patiently(exe, &bad).map_err(io)?;
    if let Err(e) = rename_patiently(&old, exe) {
        let _ = rename_patiently(&bad, exe);
        return Err(io(e));
    }
    let _ = fs::remove_file(with_suffix(exe, "previous"));
    let _ = fs::write(with_suffix(exe, "skip"), version);
    Ok(())
}

/// The version that was put back once (`roll_back`), if any.
pub fn skipped(exe: &Path) -> Option<String> {
    fs::read_to_string(with_suffix(exe, "skip")).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// How long a freshly installed launcher must stay up before the old one closes for good.
pub const SETTLE: Duration = Duration::from_secs(8);

/// Watches the new launcher for `wait`: `Ok` when it is still running then, or ended on its own with success (the
/// player closed it); `Err` when it died (a crash at start, a missing DLL) or cannot be watched.
pub fn settle(child: &mut std::process::Child, wait: Duration) -> Result<(), String> {
    let until = std::time::Instant::now() + wait;
    loop {
        match child.try_wait() {
            Ok(Some(st)) if st.success() => return Ok(()),
            Ok(Some(st)) => return Err(format!("the new launcher stopped at once ({st})")),
            Ok(None) if std::time::Instant::now() >= until => return Ok(()),
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(format!("the new launcher cannot be watched: {e}")),
        }
    }
}

/// Downloads and installs a release over the running launcher. The caller starts the new exe and exits.
pub fn apply(r: &Release) -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    apply_to(r, &exe)?;
    Ok(exe)
}

/// `apply` over any exe path (tests). A download cut off, or longer than the release says, leaves `exe` as it was.
pub(crate) fn apply_to(r: &Release, exe: &Path) -> Result<(), String> {
    install(r, &fetch(&r.url, r.size)?, exe)
}

fn with_suffix(exe: &Path, suffix: &str) -> PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{suffix}"));
    exe.with_file_name(name)
}

/// Takes the "downloaded from the internet" mark (the `Zone.Identifier` stream) off a file this launcher put in
/// place, so Windows SmartScreen never asks about it. The launcher's own downloads never get one (only browsers and
/// Explorer add it), but a launcher taken out of a downloaded zip carries it, and so would what it installs.
pub fn strip_mark_of_the_web(file: &Path) {
    let mut stream = file.as_os_str().to_os_string();
    stream.push(":Zone.Identifier");
    let w: Vec<u16> = std::os::windows::ffi::OsStrExt::encode_wide(stream.as_os_str()).chain(Some(0)).collect();
    unsafe { windows_sys::Win32::Storage::FileSystem::DeleteFileW(w.as_ptr()) };
}

/// Whether a file carries the mark.
#[cfg(test)]
pub fn has_mark_of_the_web(file: &Path) -> bool {
    let mut stream = file.as_os_str().to_os_string();
    stream.push(":Zone.Identifier");
    fs::metadata(PathBuf::from(stream)).is_ok()
}

/// Removes what an earlier update left behind, and the download mark from this exe.
pub fn clean_up() {
    if let Ok(exe) = std::env::current_exe() {
        strip_mark_of_the_web(&exe);
        clean_up_at(&exe);
    }
}

/// `<exe>.new`, `<exe>.bad` and every `<exe>.old*` that can go (one still running stays until the next start).
/// `<exe>.previous` goes with the last of them.
fn clean_up_at(exe: &Path) {
    let _ = fs::remove_file(with_suffix(exe, "new"));
    let _ = fs::remove_file(with_suffix(exe, "bad"));
    let Some(name) = exe.file_name().map(|n| n.to_string_lossy().to_lowercase()) else { return };
    let (old, mut left) = (format!("{name}.old"), false);
    if let Some(Ok(rd)) = exe.parent().map(fs::read_dir) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_lowercase();
            if n == old || n.starts_with(&format!("{old}.")) {
                left |= fs::remove_file(e.path()).is_err();
            }
        }
    }
    if !left {
        let _ = fs::remove_file(with_suffix(exe, "previous"));
    }
}

/// The version an exe of this launcher says it is (`<exe> version`), for `manifest make`: a manifest whose version
/// is not the exe's own would offer the same update again at every start.
pub fn exe_version(exe: &Path) -> Result<String, String> {
    let out = std::process::Command::new(exe).arg("version").output().map_err(|e| format!("cannot run {}: {e}", exe.display()))?;
    let text = String::from_utf8_lossy(&out.stdout);
    let v = text.trim().rsplit(' ').next().unwrap_or("").to_string();
    if !out.status.success() || version(&v).is_none() {
        return Err(format!("{} did not say its version (an exe older than 0.3.6 cannot: check it by hand)", exe.display()));
    }
    Ok(v)
}

// --- for the owner: making keys and signing a manifest -------------------------------------------------------

/// A new key pair as (private hex, public hex).
pub fn keygen() -> Result<(String, String), String> {
    let mut seed = [0u8; 32];
    getrandom::getrandom(&mut seed).map_err(|e| format!("no random numbers: {e}"))?;
    let key = SigningKey::from_bytes(&seed);
    Ok((hex::encode(seed), hex::encode(key.verifying_key().to_bytes())))
}

/// The signature of `manifest` (hex) with a private key from `keygen`.
pub fn sign(manifest: &[u8], private_hex: &str) -> Result<String, String> {
    let seed: [u8; 32] = hex::decode(private_hex.trim()).ok().and_then(|b| b.try_into().ok()).ok_or("that is not a private key made by keygen")?;
    Ok(hex::encode(SigningKey::from_bytes(&seed).sign(manifest).to_bytes()))
}

/// The manifest text for an exe file.
pub fn manifest_for(exe: &Path, version: &str, url: &str) -> Result<String, String> {
    let bytes = fs::read(exe).map_err(|e| format!("cannot read {}: {e}", exe.display()))?;
    if self::version(version).is_none() {
        return Err("the version is three numbers, like 0.2.0".into());
    }
    let m = serde_json::json!({ "launcher": { "version": version, "url": url, "size": bytes.len(), "sha256": hex::encode(Sha256::digest(&bytes)) } });
    Ok(serde_json::to_string_pretty(&m).unwrap())
}

/// A small HTTP server on 127.0.0.1 for tests: each path answers with its route; anything else is a 404.
#[cfg(test)]
pub(crate) mod serve {
    use std::collections::HashMap;
    use std::io::{Read, Write};
    use std::sync::{Arc, Mutex};

    #[derive(Clone)]
    pub enum Route {
        Ok(Vec<u8>),
        Status(u16),
        /// says it sends the whole body, sends only the first `n` bytes and hangs up (a connection cut off)
        Cut(Vec<u8>, usize),
        /// one answer per request, in order; the last one stays
        Seq(Vec<Route>),
    }

    pub type Routes = Arc<Mutex<HashMap<String, Route>>>;

    /// Starts the server; returns its base address ("http://127.0.0.1:port") and the routes, which a test may change.
    pub fn start(routes: Vec<(&str, Route)>) -> (String, Routes) {
        let routes: Routes = Arc::new(Mutex::new(routes.into_iter().map(|(p, r)| (p.to_string(), r)).collect()));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let shared = routes.clone();
        std::thread::spawn(move || {
            for c in listener.incoming().flatten() {
                let routes = shared.clone();
                std::thread::spawn(move || answer(c, &routes));
            }
        });
        (base, routes)
    }

    fn answer(mut c: std::net::TcpStream, routes: &Routes) {
        let mut buf = Vec::new();
        let mut b = [0u8; 1024];
        while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
            match c.read(&mut b) {
                Ok(0) | Err(_) => return,
                Ok(n) => buf.extend_from_slice(&b[..n]),
            }
        }
        let line = String::from_utf8_lossy(&buf).lines().next().unwrap_or("").to_string();
        let path = line.split(' ').nth(1).unwrap_or("").to_string();
        let route = {
            let mut r = routes.lock().unwrap();
            match r.get_mut(&path) {
                Some(Route::Seq(v)) if v.len() > 1 => v.remove(0),
                Some(Route::Seq(v)) => v[0].clone(),
                Some(x) => x.clone(),
                None => Route::Status(404),
            }
        };
        let _ = match route {
            Route::Ok(body) => c.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes()).and_then(|()| c.write_all(&body)),
            Route::Status(code) => c.write_all(format!("HTTP/1.1 {code} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()),
            Route::Cut(body, n) => c.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes()).and_then(|()| c.write_all(&body[..n])),
            Route::Seq(_) => Ok(()),
        };
        let _ = c.flush();
    }

    /// An address where nothing listens (the host is offline).
    pub fn offline() -> String {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        format!("http://127.0.0.1:{port}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serve::Route;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("aar-upd-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn locked(path: &Path) -> fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        fs::OpenOptions::new().read(true).share_mode(0).open(path).unwrap()
    }

    #[test]
    fn check_asks_the_signed_manifest_over_http_and_says_what_went_wrong() {
        let (private, public) = keys();
        let body = b"launcher 0.4.0".to_vec();
        let m = manifest("0.4.0", "http://127.0.0.1:1/l.exe", &body);
        let sig = sign(&m, &private).unwrap();
        let (base, routes) = serve::start(vec![("/m.json", Route::Ok(m.clone())), ("/m.json.sig", Route::Ok(format!("{sig}\n").into_bytes()))]);
        let url = format!("{base}/m.json");
        assert_eq!(check_at(&url, &public, "0.3.5").unwrap().unwrap().version, "0.4.0");
        assert_eq!(check_at(&url, &public, "0.4.0").unwrap(), None, "the same version is no update");
        assert_eq!(check_at("", &public, "0.3.5").unwrap(), None, "no address: self-update is off");
        // signed with another key, a signature missing, the manifest missing, the host offline
        routes.lock().unwrap().insert("/m.json.sig".into(), Route::Ok(sign(&m, &hex::encode([3u8; 32])).unwrap().into_bytes()));
        assert!(check_at(&url, &public, "0.3.5").is_err_and(|e| e.contains("not signed")));
        routes.lock().unwrap().insert("/m.json.sig".into(), Route::Status(404));
        assert!(check_at(&url, &public, "0.3.5").is_err_and(|e| e.contains("404")));
        routes.lock().unwrap().insert("/m.json".into(), Route::Status(500));
        assert!(check_at(&url, &public, "0.3.5").is_err_and(|e| e.contains("500")));
        assert!(check_at(&format!("{}/m.json", serve::offline()), &public, "0.3.5").is_err_and(|e| e.contains("could not be reached")));
    }

    #[test]
    fn a_cut_off_or_wrong_download_leaves_the_launcher_as_it_was() {
        let d = scratch("cut");
        let exe = d.join("launcher.exe");
        fs::write(&exe, b"old launcher").unwrap();
        let body = vec![7u8; 50_000];
        let (base, routes) = serve::start(vec![("/l.exe", Route::Cut(body.clone(), 20_000))]);
        let r = Release { version: "0.4.0".into(), url: format!("{base}/l.exe"), size: body.len() as u64, sha256: hex::encode(Sha256::digest(&body)) };
        assert!(apply_to(&r, &exe).is_err(), "cut off");
        // longer than the manifest says, and other bytes of the right length
        routes.lock().unwrap().insert("/l.exe".into(), Route::Ok([body.clone(), vec![1]].concat()));
        assert!(apply_to(&r, &exe).is_err_and(|e| e.contains("larger")));
        routes.lock().unwrap().insert("/l.exe".into(), Route::Ok(vec![8u8; 50_000]));
        assert!(apply_to(&r, &exe).is_err_and(|e| e.contains("damaged")));
        routes.lock().unwrap().insert("/l.exe".into(), Route::Status(404));
        assert!(apply_to(&r, &exe).is_err_and(|e| e.contains("404")));
        assert_eq!(fs::read(&exe).unwrap(), b"old launcher");
        assert!(!d.join("launcher.exe.new").exists() && !d.join("launcher.exe.old").exists());
        // then the whole download: in place
        routes.lock().unwrap().insert("/l.exe".into(), Route::Ok(body.clone()));
        apply_to(&r, &exe).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), body);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn an_old_exe_still_held_is_moved_aside_and_roll_back_finds_it() {
        let d = scratch("held");
        let exe = d.join("launcher.exe");
        fs::write(&exe, b"v2").unwrap();
        // the launcher before this one is still closing: its exe (.old) can be neither deleted nor replaced
        fs::write(d.join("launcher.exe.old"), b"v1").unwrap();
        let hold = locked(&d.join("launcher.exe.old"));
        let r = Release { version: "0.0.3".into(), url: "https://e.org/l.exe".into(), size: 2, sha256: hex::encode(Sha256::digest(b"v3")) };
        install(&r, b"v3", &exe).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"v3");
        assert_eq!(fs::read(d.join("launcher.exe.old.1")).unwrap(), b"v2");
        assert_eq!(fs::read_to_string(d.join("launcher.exe.previous")).unwrap(), "launcher.exe.old.1");
        // the new one did not start: v2 comes back, v3 waits as .bad, and its version is remembered
        roll_back(&exe, "0.0.3").unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"v2");
        assert_eq!(fs::read(d.join("launcher.exe.bad")).unwrap(), b"v3");
        assert_eq!(skipped(&exe).as_deref(), Some("0.0.3"));
        assert!(roll_back(&exe, "0.0.3").is_err(), "nothing more to put back");
        // the next start: everything that can go goes; the held .old stays until it is let go
        clean_up_at(&exe);
        assert!(!d.join("launcher.exe.bad").exists());
        assert!(d.join("launcher.exe.old").exists());
        drop(hold);
        clean_up_at(&exe);
        assert!(!d.join("launcher.exe.old").exists());
        assert_eq!(fs::read(&exe).unwrap(), b"v2");
        assert_eq!(skipped(&exe).as_deref(), Some("0.0.3"), "the skip outlives the clean-up");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_launcher_exe_that_cannot_be_moved_stays_and_nothing_is_left_behind() {
        let d = scratch("stuck");
        let exe = d.join("launcher.exe");
        fs::write(&exe, b"v1").unwrap();
        let hold = locked(&exe);
        let r = Release { version: "0.0.2".into(), url: "https://e.org/l.exe".into(), size: 2, sha256: hex::encode(Sha256::digest(b"v2")) };
        assert!(install(&r, b"v2", &exe).is_err_and(|e| e.contains("cannot replace")));
        drop(hold);
        assert_eq!(fs::read(&exe).unwrap(), b"v1");
        assert!(!d.join("launcher.exe.new").exists());
        assert!(!d.join("launcher.exe.previous").exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_new_launcher_that_dies_at_once_is_told_apart_from_one_that_stays_up() {
        let run = |args: &[&str]| std::process::Command::new("cmd").args(args).stdout(std::process::Stdio::null()).spawn().unwrap();
        assert!(settle(&mut run(&["/c", "exit 3"]), Duration::from_secs(5)).is_err_and(|e| e.contains("stopped at once")));
        assert!(settle(&mut run(&["/c", "exit 0"]), Duration::from_secs(5)).is_ok(), "closed by the player");
        let mut up = run(&["/c", "ping -n 20 127.0.0.1"]);
        let t = std::time::Instant::now();
        assert!(settle(&mut up, Duration::from_millis(800)).is_ok());
        assert!(t.elapsed() < Duration::from_secs(5));
        let _ = up.kill();
    }

    #[test]
    fn manifest_make_reads_the_version_from_the_exe_itself() {
        // an exe that is no launcher (here where.exe; never this test binary, which takes "version" as a test name and
        // starts itself again) does not say a version, and manifest make refuses it
        let other = PathBuf::from(std::env::var("SystemRoot").unwrap()).join("System32").join("where.exe");
        assert!(exe_version(&other).is_err());
    }

    fn keys() -> (String, String) {
        let key = SigningKey::from_bytes(&[7u8; 32]);
        (hex::encode([7u8; 32]), hex::encode(key.verifying_key().to_bytes()))
    }

    fn manifest(version: &str, url: &str, body: &[u8]) -> Vec<u8> {
        serde_json::json!({ "launcher": { "version": version, "url": url, "size": body.len(), "sha256": hex::encode(Sha256::digest(body)) } }).to_string().into_bytes()
    }

    #[test]
    fn a_signed_newer_release_is_taken() {
        let (private, public) = keys();
        let m = manifest("0.2.0", "https://example.org/l.exe", b"new exe");
        let sig = sign(&m, &private).unwrap();
        let r = read_manifest(&m, &sig, &public, "0.1.9").unwrap().unwrap();
        assert_eq!((r.version.as_str(), r.size), ("0.2.0", 7));
        // with a line break after the signature, as a text file has
        assert!(read_manifest(&m, &format!("{sig}\r\n"), &public, "0.1.9").unwrap().is_some());
    }

    #[test]
    fn same_or_older_versions_are_not_updates() {
        let (private, public) = keys();
        for (offered, current) in [("0.2.0", "0.2.0"), ("0.1.9", "0.2.0"), ("0.9.9", "1.0.0"), ("0.2.0", "0.10.0")] {
            let m = manifest(offered, "https://example.org/l.exe", b"x");
            assert_eq!(read_manifest(&m, &sign(&m, &private).unwrap(), &public, current).unwrap(), None, "{offered} over {current}");
        }
    }

    #[test]
    fn an_unsigned_or_changed_manifest_is_ignored() {
        let (private, public) = keys();
        let m = manifest("9.0.0", "https://example.org/l.exe", b"x");
        let sig = sign(&m, &private).unwrap();
        // one byte of the manifest changed after signing
        let mut changed = m.clone();
        let at = changed.iter().position(|&b| b == b'9').unwrap();
        changed[at] = b'8';
        assert!(read_manifest(&changed, &sig, &public, "0.1.0").is_err_and(|e| e.contains("not signed")));
        // signed with another key
        let other = hex::encode([9u8; 32]);
        assert!(read_manifest(&m, &sign(&m, &other).unwrap(), &public, "0.1.0").is_err_and(|e| e.contains("not signed")));
        // no signature, a short one, and a launcher without a key
        assert!(read_manifest(&m, "", &public, "0.1.0").is_err());
        assert!(read_manifest(&m, &sig[..100], &public, "0.1.0").is_err());
        assert!(read_manifest(&m, &sig, "PUBLIC-KEY-GOES-HERE", "0.1.0").is_err_and(|e| e.contains("no update key")));
    }

    #[test]
    fn a_signed_manifest_with_a_bad_download_is_refused() {
        let (private, public) = keys();
        for url in ["http://example.org/l.exe", "ftp://example.org/l.exe", "file:///c:/x.exe", ""] {
            let m = manifest("9.0.0", url, b"x");
            assert!(read_manifest(&m, &sign(&m, &private).unwrap(), &public, "0.1.0").is_err(), "{url}");
        }
        let m = manifest("9.0.0", "http://127.0.0.1:8080/l.exe", b"x");
        assert!(read_manifest(&m, &sign(&m, &private).unwrap(), &public, "0.1.0").unwrap().is_some());
        let m = br#"{"launcher":{"version":"nine","url":"https://e.org/l.exe","size":1,"sha256":"00"}}"#;
        assert!(read_manifest(m, &sign(m, &private).unwrap(), &public, "0.1.0").is_err());
    }

    #[test]
    fn install_swaps_the_exe_only_for_the_right_bytes() {
        let d = std::env::temp_dir().join(format!("aaemu-update-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let exe = d.join("launcher.exe");
        fs::write(&exe, b"old").unwrap();
        let r = Release { version: "0.2.0".into(), url: "https://e.org/l.exe".into(), size: 3, sha256: hex::encode(Sha256::digest(b"new")) };
        assert!(install(&r, b"bad", &exe).is_err());
        assert!(install(&r, b"new!", &exe).is_err());
        assert_eq!(fs::read(&exe).unwrap(), b"old");
        install(&r, b"new", &exe).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"new");
        assert_eq!(fs::read(d.join("launcher.exe.old")).unwrap(), b"old");
        assert!(!d.join("launcher.exe.new").exists());
    }

    #[test]
    fn what_the_launcher_installs_never_carries_the_download_mark() {
        let d = std::env::temp_dir().join(format!("aar-motw-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let exe = d.join("launcher.exe");
        // a launcher taken out of a downloaded zip: Explorer gave it the mark
        fs::write(&exe, b"old").unwrap();
        let mut ads = exe.as_os_str().to_os_string();
        ads.push(":Zone.Identifier");
        fs::write(PathBuf::from(&ads), "[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
        assert!(has_mark_of_the_web(&exe));
        strip_mark_of_the_web(&exe);
        assert!(!has_mark_of_the_web(&exe));
        assert_eq!(fs::read(&exe).unwrap(), b"old", "only the mark goes, not the file");
        // an update over a marked exe: the new exe has none
        fs::write(PathBuf::from(&ads), "[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
        let body = b"new launcher";
        let r = Release { version: "9.9.9".into(), url: "https://h/x.exe".into(), size: body.len() as u64, sha256: hex::encode(Sha256::digest(body)) };
        install(&r, body, &exe).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), body);
        assert!(!has_mark_of_the_web(&exe));
        // a file with no mark: nothing happens
        strip_mark_of_the_web(&exe);
        assert!(exe.is_file());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_real_download_carries_no_mark() {
        // the launcher's own HTTP client (a local server: no network needed)
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let t = std::thread::spawn(move || {
            use std::io::Write;
            let (mut c, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = std::io::Read::read(&mut c, &mut buf);
            c.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello").unwrap();
        });
        let bytes = fetch(&format!("http://127.0.0.1:{port}/x.exe"), 100).unwrap();
        t.join().unwrap();
        let d = std::env::temp_dir().join(format!("aar-motw-dl-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let exe = d.join("launcher.exe");
        fs::write(&exe, b"old").unwrap();
        let r = Release { version: "9.9.9".into(), url: "https://h/x.exe".into(), size: 5, sha256: hex::encode(Sha256::digest(&bytes)) };
        install(&r, &bytes, &exe).unwrap();
        assert!(!has_mark_of_the_web(&exe));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn keygen_sign_and_manifest_for_work_together() {
        let (private, public) = keygen().unwrap();
        assert_eq!((private.len(), public.len()), (64, 64));
        let d = std::env::temp_dir().join(format!("aaemu-update-test2-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("l.exe"), b"exe bytes").unwrap();
        let m = manifest_for(&d.join("l.exe"), "1.2.3", "https://example.org/l.exe").unwrap();
        let r = read_manifest(m.as_bytes(), &sign(m.as_bytes(), &private).unwrap(), &public, "1.2.2").unwrap().unwrap();
        assert_eq!(r.size, 9);
        assert!(manifest_for(&d.join("l.exe"), "1.2", "https://example.org/l.exe").is_err());
    }
}
