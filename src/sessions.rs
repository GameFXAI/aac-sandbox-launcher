//! Whole play sessions: the recorder writes each AA Classic play session as one file, and the launcher sends it to
//! the account on the server, part by part, so a slow or broken connection loses at most one part.
//!
//! On this PC (beside the fights, recorder.rs):
//! - `<data>\sessions\<name>.session`  the sessions (8 to 60 MB, at most 256 MiB)
//! - `<data>\sessions\index.json`      `[ { file, sha256 (lower hex), size, started_unix_ms, duration_ms, built } ]`,
//!                                     newest last
//! - `<data>\sessions-sent.json`       per file: the accounts it went to, the upload under way (account and the
//!                                     server's token), why it is never sent (the server refused it), its own hash
//!
//! The upload (the login server's contract): start with the file's hash and size (and the token of an earlier
//! start, which resumes it); PUT each part not `done` as raw bytes to the address start gave (a presigned storage
//! address, or a path on the account API), reading only that part from disk; then finish. The newest five not sent
//! to this account go, oldest first, each checked against its index hash before anything is sent.

use crate::core::Paths;
use crate::net::{Cred, Server, SessionErr, SessionStart};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// The server's limit on one session.
pub const MAX_SESSION: u64 = 256 << 20;
/// The free plan keeps five: older unsent ones are not sent, unless the plan keeps more (`State::at_most`).
const SEND_AT_MOST: usize = 5;
/// A part larger than this is not read into memory (the server's parts are 8 MiB).
const MAX_PART: u64 = 64 << 20;

/// One session as the recorder's index lists it.
#[derive(Clone, Debug, Deserialize, Serialize, Default, PartialEq)]
#[serde(default)]
pub struct Entry {
    pub file: String,
    pub sha256: String,
    pub size: u64,
    pub started_unix_ms: i64,
    pub duration_ms: i64,
    pub built: i64,
}

/// The sessions folder the recorder writes.
pub fn dir(paths: &Paths) -> PathBuf {
    crate::recorder::data_dir(paths).join("sessions")
}

fn state_file(paths: &Paths) -> PathBuf {
    crate::recorder::data_dir(paths).join("sessions-sent.json")
}

/// A file name in the sessions folder: no folder in it, ends in .session.
fn safe_name(f: &str) -> bool {
    !f.is_empty()
        && f.len() < 200
        && !f.contains(['/', '\\', ':'])
        && !f.starts_with('.')
        && f.to_ascii_lowercase().ends_with(".session")
        && !f.chars().any(char::is_control)
}

fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit())
}

/// The recorder's index, oldest first; entries that name no file of the folder are left out.
pub fn index(paths: &Paths) -> Vec<Entry> {
    let all: Vec<Entry> = fs::read(dir(paths).join("index.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    all.into_iter().filter(|e| safe_name(&e.file) && is_hex64(&e.sha256)).collect()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
struct Upload {
    account: String,
    token: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
struct Hashed {
    size: u64,
    modified_ms: i64,
    sha256: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
struct FileState {
    /// the accounts it went to
    sent_to: Vec<String>,
    /// the upload under way
    upload: Option<Upload>,
    /// never accepted, not tried again: why
    never: Option<String>,
    /// the file's own hash, worked out for this size and time of change (not worked out again while they hold)
    hashed: Option<Hashed>,
    /// the parts sent in the upload under way (what the server lists as done is what counts)
    parts_sent: Vec<u32>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct State {
    files: BTreeMap<String, FileState>,
    /// how many sessions the account's plan keeps, as the server said at the last send (a tester's: all of them);
    /// never fewer than `SEND_AT_MOST`
    at_most: Option<usize>,
}

fn load(paths: &Paths) -> State {
    fs::read(state_file(paths)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Written whole to a side file, then put in place: a crash leaves the old state or the new, never half of one.
fn save(paths: &Paths, st: &State) -> Result<(), String> {
    let f = state_file(paths);
    let tmp = f.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(st).unwrap_or_default())
        .and_then(|()| fs::rename(&tmp, &f))
        .map_err(|e| format!("cannot write down what was sent: {e}"))
}

impl State {
    fn of(&mut self, file: &str) -> &mut FileState {
        self.files.entry(file.to_string()).or_default()
    }

    fn sent(&self, file: &str, account: Option<&str>) -> bool {
        self.files.get(file).is_some_and(|f| match account {
            Some(a) => f.sent_to.iter().any(|s| s == a),
            None => !f.sent_to.is_empty(),
        })
    }

    fn never(&self, file: &str) -> bool {
        self.files.get(file).is_some_and(|f| f.never.is_some())
    }

    fn at_most(&self) -> usize {
        self.at_most.unwrap_or(SEND_AT_MOST).max(SEND_AT_MOST)
    }
}

/// Writes down how many sessions the plan keeps (the Library's `session_cap`; 0: not stated, nothing changes), so
/// that many of the newest are sent: a tester's plan keeps them all, and every one goes.
pub fn remember_cap(paths: &Paths, cap: u32) -> Result<(), String> {
    if cap == 0 {
        return Ok(());
    }
    let mut st = load(paths);
    let n = (cap as usize).max(SEND_AT_MOST);
    if st.at_most == Some(n) {
        return Ok(());
    }
    st.at_most = Some(n);
    save(paths, &st)
}

fn unsent_in(st: &State, all: &[Entry], account: Option<&str>) -> Vec<Entry> {
    let skip = all.len().saturating_sub(st.at_most());
    all.iter().skip(skip).filter(|e| !st.sent(&e.file, account) && !st.never(&e.file)).cloned().collect()
}

/// The newest sessions the plan keeps (five unless the server said more) not sent to this account (None: to any),
/// oldest first.
#[cfg(test)]
pub fn unsent(paths: &Paths, account: Option<&str>) -> Vec<Entry> {
    unsent_in(&load(paths), &index(paths), account)
}

/// Sessions sent (to this account; None: to any) and waiting to be sent, for the recorder card.
pub fn counts(paths: &Paths, account: Option<&str>) -> (usize, usize) {
    let (st, all) = (load(paths), index(paths));
    (all.iter().filter(|e| st.sent(&e.file, account)).count(), unsent_in(&st, &all, account).len())
}

/// The file's SHA-256 (lower hex), read a MiB at a time.
fn hash_file(p: &Path) -> Result<String, String> {
    let mut f = fs::File::open(p).map_err(|e| format!("cannot read {}: {e}", p.display()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).map_err(|e| format!("cannot read {}: {e}", p.display()))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}

/// Bytes [from, from + len) of the file, and nothing else of it.
fn read_range(p: &Path, from: u64, len: u64) -> Result<Vec<u8>, String> {
    let mut f = fs::File::open(p).map_err(|e| format!("cannot read {}: {e}", p.display()))?;
    f.seek(SeekFrom::Start(from)).map_err(|e| format!("cannot read {}: {e}", p.display()))?;
    let mut b = vec![0u8; len as usize];
    f.read_exact(&mut b).map_err(|e| format!("cannot read {}: {e}", p.display()))?;
    Ok(b)
}

/// The server side of an upload (net.rs against a real server; a stand-in in the tests).
pub trait Store {
    fn start(&self, sha256: &str, size: u64, upload: Option<&str>) -> Result<SessionStart, SessionErr>;
    fn put(&self, url: &str, bytes: &[u8]) -> Result<(), SessionErr>;
    fn finish(&self, upload: &str) -> Result<u64, SessionErr>;
}

/// The account API of a server, signed in.
pub struct Net<'a> {
    pub server: &'a Server,
    pub username: &'a str,
    pub cred: Cred<'a>,
}

impl Store for Net<'_> {
    fn start(&self, sha256: &str, size: u64, upload: Option<&str>) -> Result<SessionStart, SessionErr> {
        crate::net::session_start(self.server, self.username, self.cred, sha256, size, upload)
    }
    fn put(&self, url: &str, bytes: &[u8]) -> Result<(), SessionErr> {
        crate::net::session_put_part(self.server, url, bytes)
    }
    fn finish(&self, upload: &str) -> Result<u64, SessionErr> {
        crate::net::session_finish(self.server, self.username, self.cred, upload)
    }
}

/// What one session came to.
enum Done {
    /// on the server now (sent, or it was there already)
    Sent,
    /// not sent and not tried again (too large, refused by the server)
    Never,
    /// not sent this time (the file is gone, or not the one its index names)
    Skipped,
}

fn mark_sent(paths: &Paths, st: &mut State, file: &str, account: &str) -> Result<Done, String> {
    let f = st.of(file);
    if !f.sent_to.iter().any(|a| a == account) {
        f.sent_to.push(account.to_string());
    }
    f.upload = None;
    f.parts_sent.clear();
    save(paths, st)?;
    Ok(Done::Sent)
}

fn mark_never(paths: &Paths, st: &mut State, file: &str, why: String) -> Result<Done, String> {
    let f = st.of(file);
    f.never = Some(why);
    f.upload = None;
    f.parts_sent.clear();
    save(paths, st)?;
    Ok(Done::Never)
}

fn drop_upload(paths: &Paths, st: &mut State, file: &str) -> Result<(), String> {
    let f = st.of(file);
    f.upload = None;
    f.parts_sent.clear();
    save(paths, st)
}

/// The parts start listed, checked against the file: part n covers [(n-1)*partBytes, min(n*partBytes, size)), every
/// part from 1 to the last is listed once. Returns the parts in order.
fn check_parts(a: &SessionStart, size: u64) -> Result<Vec<crate::net::SessionPart>, String> {
    let bad = || "the server's answer was not understood: its parts do not fit the file".to_string();
    if a.part_bytes == 0 || a.part_bytes > MAX_PART {
        return Err(bad());
    }
    let count = size.div_ceil(a.part_bytes).max(1);
    let mut parts = a.parts.clone();
    parts.sort_by_key(|p| p.n);
    if parts.len() as u64 != count || parts.iter().enumerate().any(|(i, p)| p.n as u64 != i as u64 + 1) {
        return Err(bad());
    }
    Ok(parts)
}

/// Sends one session: resumes the upload under way for this account, or starts one.
fn upload_one(paths: &Paths, st: &mut State, e: &Entry, account: &str, store: &dyn Store, say: &dyn Fn(String)) -> Result<Done, String> {
    let path = dir(paths).join(&e.file);
    let Ok(meta) = fs::metadata(&path) else {
        say(format!("session {}: the file is not there any more: not sent", e.file));
        return Ok(Done::Skipped);
    };
    if e.size > MAX_SESSION || meta.len() > MAX_SESSION {
        say(format!("session {}: larger than the server takes ({} MB): not sent", e.file, meta.len() >> 20));
        return mark_never(paths, st, &e.file, "too large".into());
    }
    if meta.len() != e.size {
        say(format!("session {}: the file is not the size its index names: not sent", e.file));
        return Ok(Done::Skipped);
    }
    // the hash, read through once per version of the file
    let modified_ms = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64).unwrap_or(0);
    let known = st.files.get(&e.file).and_then(|f| f.hashed.clone()).filter(|h| h.size == meta.len() && h.modified_ms == modified_ms);
    let sha = match known {
        Some(h) => h.sha256,
        None => {
            let sha = hash_file(&path)?;
            st.of(&e.file).hashed = Some(Hashed { size: meta.len(), modified_ms, sha256: sha.clone() });
            save(paths, st)?;
            sha
        }
    };
    if sha != e.sha256.to_ascii_lowercase() {
        say(format!("session {}: the file is not the one its index names (damaged?): not sent", e.file));
        return Ok(Done::Skipped);
    }

    let mut token = st.files.get(&e.file).and_then(|f| f.upload.clone()).filter(|u| u.account == account).map(|u| u.token);
    // one more round when parts are missing, one fresh start when the upload is gone
    let (mut missing_round, mut restarted) = (false, false);
    loop {
        let a = match store.start(&sha, e.size, token.as_deref()) {
            Ok(a) => a,
            Err(SessionErr::BadRecording(d)) => {
                say(format!("session {}: {}: not tried again", e.file, SessionErr::BadRecording(d.clone())));
                return mark_never(paths, st, &e.file, if d.is_empty() { "BadRecording".into() } else { d });
            }
            Err(SessionErr::NoSuchUpload) if !restarted => {
                restarted = true;
                token = None;
                drop_upload(paths, st, &e.file)?;
                continue;
            }
            Err(err) => return Err(err.to_string()),
        };
        if a.already {
            say(format!("session {}: already on the server", e.file));
            return mark_sent(paths, st, &e.file, account);
        }
        let parts = check_parts(&a, e.size)?;
        if token.as_deref() != Some(a.upload.as_str()) {
            st.of(&e.file).parts_sent.clear();
        }
        token = Some(a.upload.clone());
        st.of(&e.file).upload = Some(Upload { account: account.to_string(), token: a.upload.clone() });
        save(paths, st)?;
        let count = parts.len();
        let todo: Vec<_> = parts.iter().filter(|p| !p.done).collect();
        if todo.len() < count {
            say(format!("session {}: {} of {count} parts are on the server already", e.file, count - todo.len()));
        }
        for p in todo {
            let from = (p.n as u64 - 1) * a.part_bytes;
            let len = a.part_bytes.min(e.size - from);
            let bytes = read_range(&path, from, len)?;
            store.put(&p.url, &bytes).map_err(|err| err.to_string())?;
            let f = st.of(&e.file);
            if !f.parts_sent.contains(&p.n) {
                f.parts_sent.push(p.n);
            }
            save(paths, st)?;
            say(format!("session {}: part {} of {count} sent", e.file, p.n));
        }
        match store.finish(&a.upload) {
            Ok(_) => {
                say(format!("session {}: sent ({} MB)", e.file, e.size.div_ceil(1 << 20)));
                return mark_sent(paths, st, &e.file, account);
            }
            Err(SessionErr::PartsMissing(m)) if !missing_round => {
                missing_round = true;
                say(format!("session {}: the server misses {} part{}: sending again", e.file, m.len(), if m.len() == 1 { "" } else { "s" }));
            }
            Err(SessionErr::NoSuchUpload) if !restarted => {
                restarted = true;
                token = None;
                say(format!("session {}: {}", e.file, SessionErr::NoSuchUpload));
                drop_upload(paths, st, &e.file)?;
            }
            Err(SessionErr::BadRecording(d)) => {
                say(format!("session {}: {}: not tried again", e.file, SessionErr::BadRecording(d.clone())));
                return mark_never(paths, st, &e.file, if d.is_empty() { "BadRecording".into() } else { d });
            }
            Err(err) => return Err(err.to_string()),
        }
    }
}

/// Sends the newest sessions not sent to `account` yet, oldest first. Returns how many are on the server now. Stops
/// at the first that cannot go now (no network, the server busy): its upload is kept and goes on next time.
pub fn send_sessions(paths: &Paths, account: &str, store: &dyn Store, say: &dyn Fn(String)) -> Result<usize, String> {
    let mut st = load(paths);
    let mut n = 0;
    for e in unsent_in(&st, &index(paths), Some(account)) {
        if let Done::Sent = upload_one(paths, &mut st, &e, account, store, say)? {
            n += 1;
        }
    }
    Ok(n)
}

/// Sends the new sessions to the account on `server`: first asks the Library how many the plan keeps (a tester's:
/// all), then sends that many of the newest.
pub fn send(paths: &Paths, server: &Server, username: &str, cred: Cred, say: &dyn Fn(String)) -> Result<usize, String> {
    if let Ok(l) = crate::net::list_replays(server, username, cred) {
        remember_cap(paths, l.session_cap)?;
    }
    send_sessions(paths, username, &Net { server, username, cred }, say)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::SessionPart;
    use std::cell::RefCell;

    fn tmp(name: &str) -> Paths {
        let d = std::env::temp_dir().join(format!("aa replay sessions Zoë {name} {}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        Paths::at(&d)
    }

    fn sha(b: &[u8]) -> String {
        hex::encode(Sha256::digest(b))
    }

    /// Writes sessions with these bytes and their index, oldest first.
    fn write(paths: &Paths, files: &[(&str, Vec<u8>)]) {
        let d = dir(paths);
        fs::create_dir_all(&d).unwrap();
        let mut idx = vec![];
        for (i, (name, b)) in files.iter().enumerate() {
            fs::write(d.join(name), b).unwrap();
            idx.push(Entry { file: name.to_string(), sha256: sha(b), size: b.len() as u64, started_unix_ms: 1_764_000_000_000 + i as i64, duration_ms: 60_000, built: 1_764_000_100 });
        }
        fs::write(d.join("index.json"), serde_json::to_vec(&idx).unwrap()).unwrap();
    }

    /// A server: its parts hold what came; it can answer finish with what the test asks for.
    #[derive(Default)]
    struct Fake {
        part_bytes: u64,
        /// token -> (sha, size, parts it holds by number)
        uploads: RefCell<BTreeMap<String, (String, u64, BTreeMap<u32, Vec<u8>>)>>,
        /// files the account has, by sha
        kept: RefCell<Vec<(String, Vec<u8>)>>,
        log: RefCell<Vec<String>>,
        /// the answers finish gives first, in order (then it checks the parts)
        finish_says: RefCell<Vec<SessionErr>>,
        start_says: RefCell<Vec<SessionErr>>,
        /// the PUT that fails (number of PUTs made before it), once
        put_fails_after: RefCell<Option<usize>>,
        puts: RefCell<usize>,
        next: RefCell<u32>,
    }

    impl Fake {
        fn new(part_bytes: u64) -> Fake {
            Fake { part_bytes, ..Default::default() }
        }
    }

    impl Store for Fake {
        fn start(&self, sha256: &str, size: u64, upload: Option<&str>) -> Result<SessionStart, SessionErr> {
            self.log.borrow_mut().push(format!("start {} {}", &sha256[..8], upload.unwrap_or("-")));
            if !self.start_says.borrow().is_empty() {
                return Err(self.start_says.borrow_mut().remove(0));
            }
            if self.kept.borrow().iter().any(|(s, _)| s == sha256) {
                return Ok(SessionStart { already: true, ..Default::default() });
            }
            let mut ups = self.uploads.borrow_mut();
            let token = match upload {
                Some(t) if ups.get(t).is_some_and(|u| u.0 == sha256) => t.to_string(),
                _ => {
                    *self.next.borrow_mut() += 1;
                    let t = format!("tok{}", self.next.borrow());
                    ups.insert(t.clone(), (sha256.to_string(), size, BTreeMap::new()));
                    t
                }
            };
            let count = size.div_ceil(self.part_bytes).max(1) as u32;
            let held = &ups[&token].2;
            let parts = (1..=count).map(|n| SessionPart { n, url: format!("/api/sessions/part/{token}/{n}"), done: held.contains_key(&n) }).collect();
            Ok(SessionStart { already: false, upload: token, part_bytes: self.part_bytes, expires_in: 3600, parts })
        }

        fn put(&self, url: &str, bytes: &[u8]) -> Result<(), SessionErr> {
            let k = *self.puts.borrow();
            if *self.put_fails_after.borrow() == Some(k) {
                *self.put_fails_after.borrow_mut() = None;
                return Err(SessionErr::Later("cannot reach the session store: timed out".into()));
            }
            *self.puts.borrow_mut() += 1;
            let mut it = url.trim_start_matches("/api/sessions/part/").split('/');
            let (t, n) = (it.next().unwrap().to_string(), it.next().unwrap().parse::<u32>().unwrap());
            self.log.borrow_mut().push(format!("put {t} {n} {}", bytes.len()));
            self.uploads.borrow_mut().get_mut(&t).unwrap().2.insert(n, bytes.to_vec());
            Ok(())
        }

        fn finish(&self, upload: &str) -> Result<u64, SessionErr> {
            self.log.borrow_mut().push(format!("finish {upload}"));
            if !self.finish_says.borrow().is_empty() {
                let e = self.finish_says.borrow_mut().remove(0);
                if e == SessionErr::NoSuchUpload {
                    self.uploads.borrow_mut().remove(upload);
                }
                return Err(e);
            }
            let (sha, size, parts) = self.uploads.borrow_mut().remove(upload).ok_or(SessionErr::NoSuchUpload)?;
            let whole: Vec<u8> = parts.into_values().flatten().collect();
            assert_eq!(whole.len() as u64, size);
            assert_eq!(super::tests::sha(&whole), sha);
            self.kept.borrow_mut().push((sha, whole));
            Ok(size)
        }
    }

    fn quiet(_: String) {}

    fn bytes(n: usize, seed: u8) -> Vec<u8> {
        (0..n).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect()
    }

    #[test]
    fn parts_go_in_order_with_their_byte_ranges_and_each_session_once() {
        let p = tmp("order");
        let a = bytes(35, 1);
        write(&p, &[("c-1.session", a.clone()), ("c-2.session", bytes(10, 2))]);
        let f = Fake::new(10);
        assert_eq!(send_sessions(&p, "tester", &f, &quiet).unwrap(), 2);
        let log = f.log.borrow().clone();
        assert_eq!(log[..6], ["start ".to_string() + &sha(&a)[..8] + " -", "put tok1 1 10".into(), "put tok1 2 10".into(), "put tok1 3 10".into(), "put tok1 4 5".into(), "finish tok1".into()]);
        assert_eq!(log[7..], ["put tok2 1 10".to_string(), "finish tok2".into()]);
        assert_eq!(f.kept.borrow()[0].1, a); // the bytes put together are the file
        assert_eq!(counts(&p, Some("tester")), (2, 0));
        assert_eq!(send_sessions(&p, "tester", &Fake::new(10), &|_| panic!("nothing new")).unwrap(), 0);
        // another account on this PC has not got them
        assert_eq!(counts(&p, Some("someone else")), (0, 2));
    }

    #[test]
    fn a_broken_upload_resumes_with_its_token_and_skips_the_parts_the_server_has() {
        let p = tmp("resume");
        let a = bytes(35, 3);
        write(&p, &[("c-1.session", a.clone())]);
        let f = Fake::new(10);
        *f.put_fails_after.borrow_mut() = Some(2); // the third part does not get through
        let said = RefCell::new(vec![]);
        assert!(send_sessions(&p, "tester", &f, &|l| said.borrow_mut().push(l)).unwrap_err().contains("timed out"));
        assert!(said.borrow().iter().any(|l| l.contains("part 2 of 4 sent")));
        // the token is kept on disk for this account; nothing is marked sent
        let st = load(&p);
        assert_eq!(st.files["c-1.session"].upload, Some(Upload { account: "tester".into(), token: "tok1".into() }));
        assert_eq!(st.files["c-1.session"].parts_sent, vec![1, 2]);
        assert_eq!(counts(&p, Some("tester")), (0, 1));
        // next run (a new process: only the file on disk carries the token)
        f.log.borrow_mut().clear();
        assert_eq!(send_sessions(&p, "tester", &f, &quiet).unwrap(), 1);
        assert_eq!(*f.log.borrow(), vec!["start ".to_string() + &sha(&a)[..8] + " tok1", "put tok1 3 10".into(), "put tok1 4 5".into(), "finish tok1".into()]);
        assert_eq!(f.kept.borrow()[0].1, a);
        assert_eq!(load(&p).files["c-1.session"].upload, None);
    }

    #[test]
    fn another_accounts_token_is_not_used() {
        let p = tmp("account");
        write(&p, &[("c-1.session", bytes(15, 4))]);
        let f = Fake::new(10);
        *f.put_fails_after.borrow_mut() = Some(1);
        assert!(send_sessions(&p, "first", &f, &quiet).is_err());
        f.log.borrow_mut().clear();
        assert_eq!(send_sessions(&p, "second", &f, &quiet).unwrap(), 1);
        assert!(f.log.borrow()[0].ends_with(" -"), "{:?}", f.log.borrow());
    }

    #[test]
    fn missing_parts_get_one_more_round() {
        let p = tmp("missing");
        let a = bytes(25, 5);
        write(&p, &[("c-1.session", a.clone())]);
        let f = Fake::new(10);
        // the store lost part 2 after it was sent: finish says so, start lists it as not done
        f.finish_says.borrow_mut().push(SessionErr::PartsMissing(vec![2]));
        struct Losing<'a>(&'a Fake);
        impl Store for Losing<'_> {
            fn start(&self, s: &str, z: u64, u: Option<&str>) -> Result<SessionStart, SessionErr> {
                if u.is_some() {
                    self.0.uploads.borrow_mut().get_mut(u.unwrap()).unwrap().2.remove(&2);
                }
                self.0.start(s, z, u)
            }
            fn put(&self, u: &str, b: &[u8]) -> Result<(), SessionErr> {
                self.0.put(u, b)
            }
            fn finish(&self, u: &str) -> Result<u64, SessionErr> {
                self.0.finish(u)
            }
        }
        assert_eq!(send_sessions(&p, "tester", &Losing(&f), &quiet).unwrap(), 1);
        let log = f.log.borrow();
        assert_eq!(log[4..], ["finish tok1".to_string(), "start ".to_string() + &sha(&a)[..8] + " tok1", "put tok1 2 10".into(), "finish tok1".into()]);
        drop(log);
        // missing twice: kept for next time, not a loop
        let p = tmp("missing twice");
        write(&p, &[("c-1.session", bytes(25, 6))]);
        let f = Fake::new(10);
        f.finish_says.borrow_mut().extend([SessionErr::PartsMissing(vec![1]), SessionErr::PartsMissing(vec![1])]);
        assert!(send_sessions(&p, "tester", &f, &quiet).is_err());
        assert_eq!(load(&p).files["c-1.session"].upload.as_ref().map(|u| u.token.as_str()), Some("tok1"));
    }

    #[test]
    fn a_gone_upload_starts_again_without_its_token() {
        let p = tmp("gone");
        let a = bytes(15, 7);
        write(&p, &[("c-1.session", a.clone())]);
        let f = Fake::new(10);
        f.finish_says.borrow_mut().push(SessionErr::NoSuchUpload);
        assert_eq!(send_sessions(&p, "tester", &f, &quiet).unwrap(), 1);
        let s8 = &sha(&a)[..8];
        assert_eq!(*f.log.borrow(), vec![format!("start {s8} -"), "put tok1 1 10".into(), "put tok1 2 5".into(), "finish tok1".into(), format!("start {s8} -"), "put tok2 1 10".into(), "put tok2 2 5".into(), "finish tok2".into()]);
        assert_eq!(f.kept.borrow()[0].1, a);
    }

    #[test]
    fn a_refused_recording_is_never_tried_again_and_the_next_one_still_goes() {
        let p = tmp("refused");
        write(&p, &[("c-1.session", bytes(15, 8)), ("c-2.session", bytes(5, 9))]);
        let f = Fake::new(10);
        f.finish_says.borrow_mut().push(SessionErr::BadRecording("not an AASR file".into()));
        assert_eq!(send_sessions(&p, "tester", &f, &quiet).unwrap(), 1);
        assert_eq!(load(&p).files["c-1.session"].never.as_deref(), Some("not an AASR file"));
        assert_eq!(counts(&p, Some("tester")), (1, 0));
        assert_eq!(send_sessions(&p, "tester", &Fake::new(10), &|_| panic!("never again")).unwrap(), 0);
        // refused at start too
        let p = tmp("refused at start");
        write(&p, &[("c-1.session", bytes(15, 8))]);
        let f = Fake::new(10);
        f.start_says.borrow_mut().push(SessionErr::BadRecording(String::new()));
        assert_eq!(send_sessions(&p, "tester", &f, &quiet).unwrap(), 0);
        assert_eq!(unsent(&p, Some("tester")), vec![]);
    }

    #[test]
    fn a_file_that_is_not_the_one_its_index_names_is_not_sent() {
        let p = tmp("damaged");
        write(&p, &[("c-1.session", bytes(15, 10))]);
        // the same size, other bytes
        fs::write(dir(&p).join("c-1.session"), bytes(15, 11)).unwrap();
        let said = RefCell::new(vec![]);
        assert_eq!(send_sessions(&p, "tester", &Fake::new(10), &|l| said.borrow_mut().push(l)).unwrap(), 0);
        assert!(said.borrow()[0].contains("not the one its index names"));
        // still waiting (the recorder may write it again), never sent as it is
        assert_eq!(counts(&p, Some("tester")), (0, 1));
        let f = Fake::new(10);
        send_sessions(&p, "tester", &f, &quiet).unwrap();
        assert!(f.log.borrow().is_empty());
    }

    #[test]
    fn a_server_that_cannot_now_keeps_the_rest_for_next_time() {
        let p = tmp("later");
        write(&p, &[("c-1.session", bytes(5, 12)), ("c-2.session", bytes(5, 13))]);
        let f = Fake::new(10);
        f.start_says.borrow_mut().push(SessionErr::Later("this server does not keep whole sessions yet".into()));
        assert_eq!(send_sessions(&p, "tester", &f, &quiet).unwrap_err(), "this server does not keep whole sessions yet");
        assert_eq!(f.log.borrow().len(), 1); // the second was not tried this time
        assert_eq!(send_sessions(&p, "tester", &f, &quiet).unwrap(), 2);
    }

    #[test]
    fn the_newest_five_go_oldest_first_and_bad_entries_are_left_out() {
        let p = tmp("newest");
        let files: Vec<(String, Vec<u8>)> = (0..7).map(|i| (format!("c-{i}.session"), bytes(5, 20 + i as u8))).collect();
        let refs: Vec<(&str, Vec<u8>)> = files.iter().map(|(n, b)| (n.as_str(), b.clone())).collect();
        write(&p, &refs);
        // an entry that names a file outside the folder is not read
        let mut idx: Vec<serde_json::Value> = serde_json::from_slice(&fs::read(dir(&p).join("index.json")).unwrap()).unwrap();
        idx.insert(0, serde_json::json!({ "file": "..\\sent.json", "sha256": "a".repeat(64), "size": 5 }));
        fs::write(dir(&p).join("index.json"), serde_json::to_vec(&idx).unwrap()).unwrap();
        assert_eq!(unsent(&p, Some("t")).iter().map(|e| e.file.as_str()).collect::<Vec<_>>(), ["c-2.session", "c-3.session", "c-4.session", "c-5.session", "c-6.session"]);
        let f = Fake::new(10);
        assert_eq!(send_sessions(&p, "t", &f, &quiet).unwrap(), 5);
        assert_eq!(f.kept.borrow().iter().map(|(_, b)| b[0]).collect::<Vec<_>>(), (2..7).map(|i| bytes(5, 20 + i)[0]).collect::<Vec<_>>());
    }

    #[test]
    fn a_tester_s_plan_keeps_them_all_so_every_session_goes() {
        let p = tmp("tester-all");
        let files: Vec<(String, Vec<u8>)> = (0..7).map(|i| (format!("c-{i}.session"), bytes(5, 40 + i as u8))).collect();
        let refs: Vec<(&str, Vec<u8>)> = files.iter().map(|(n, b)| (n.as_str(), b.clone())).collect();
        write(&p, &refs);
        // a cap the server did not state, or one below five, changes nothing
        remember_cap(&p, 0).unwrap();
        remember_cap(&p, 3).unwrap();
        assert_eq!(unsent(&p, Some("t")).len(), 5);
        // the tester plan's cap (65,535): all seven, oldest first
        remember_cap(&p, 65_535).unwrap();
        assert_eq!(unsent(&p, Some("t")).len(), 7);
        assert_eq!(counts(&p, Some("t")), (0, 7));
        let f = Fake::new(10);
        assert_eq!(send_sessions(&p, "t", &f, &quiet).unwrap(), 7);
        assert_eq!(f.kept.borrow().iter().map(|(_, b)| b[0]).collect::<Vec<_>>(), (0..7).map(|i| bytes(5, 40 + i)[0]).collect::<Vec<_>>());
        assert_eq!(counts(&p, Some("t")), (7, 0));
    }

    #[test]
    fn parts_that_do_not_fit_the_file_are_refused() {
        let a = SessionStart { upload: "t".into(), part_bytes: 10, parts: vec![SessionPart { n: 1, ..Default::default() }, SessionPart { n: 3, ..Default::default() }], ..Default::default() };
        assert!(check_parts(&a, 20).is_err());
        let a = SessionStart { parts: vec![SessionPart { n: 2, ..Default::default() }, SessionPart { n: 1, ..Default::default() }], ..a };
        assert_eq!(check_parts(&a, 20).unwrap().iter().map(|p| p.n).collect::<Vec<_>>(), [1, 2]);
        assert!(check_parts(&a, 21).is_err());
        assert!(check_parts(&SessionStart { part_bytes: 0, ..a.clone() }, 20).is_err());
        assert!(check_parts(&SessionStart { part_bytes: 1 << 30, ..a }, 20).is_err());
    }
}
