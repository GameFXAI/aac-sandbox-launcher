//! The AA Replay server's two names, and going over to the other one when a name can't be reached.
//!
//! The hosted server is at `https://aa-replay.com` since 0.3.7. Until then every launcher had the box's sslip name
//! built in (`77-42-46-123.sslip.io`, the box's IP written as a name); Caddy serves the same site and the same files
//! under both, and the sslip name stays for good because launchers up to 0.3.6 know no other.
//!
//! A request to an address under one of the two names that fails before anything was sent (the name is not found, no
//! connection, or the TLS handshake fails: ureq's `Dns` and `ConnectionFailed`) is made again under the other name.
//! An HTTP answer, whatever its status, is the server's answer and is never retried. As nothing reached the server,
//! sign-ins, uploads and other POSTs are safe to send again. Whichever name answered goes first for the rest of this
//! run, so an unreachable domain costs one timeout, not one per request.
//!
//! Only these two built-in names are ever swapped, both HTTPS and both the same box: an address the server names
//! elsewhere (a presigned upload address, AA Classic's file host) is used as it is. Signatures are checked exactly as
//! before; the name a file came from does not change what it must be signed with.
//!
//! For checking the fallback only, the environment variable AAREPLAY_DOMAIN_AT sends what is meant for the domain to
//! another address (https, or http on this PC), e.g. `https://aa-replay.invalid` for a domain that can't be found.

use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// The hosted server under its own domain: what this launcher asks first.
pub const DOMAIN: &str = "https://aa-replay.com";
/// The same box under its sslip name: built into launchers up to 0.3.6, kept answering for good.
pub const FALLBACK: &str = "https://77-42-46-123.sslip.io";

static HOSTED: LazyLock<Names> = LazyLock::new(|| {
    let mut n = Names::new(DOMAIN, FALLBACK);
    if let Some(at) = std::env::var("AAREPLAY_DOMAIN_AT").ok().map(|s| s.trim().trim_end_matches('/').to_string()).filter(|s| crate::update::allowed_url(s)) {
        n.first_at = at;
    }
    n
});

/// Makes a request to `url`, and again under the hosted server's other name when this one can't be reached.
pub fn call<T>(url: &str, f: impl Fn(&str) -> Result<T, ureq::Error>) -> Result<T, ureq::Error> {
    HOSTED.call(url, f)
}

/// Whether a server link is the hosted server (under either name).
pub fn is_hosted(link: &str) -> bool {
    let l = link.trim().trim_end_matches('/');
    l.eq_ignore_ascii_case(DOMAIN) || l.eq_ignore_ascii_case(FALLBACK)
}

/// The hosted server's other host name ("aa-replay.com" <-> "77-42-46-123.sslip.io"), for finding the game's address
/// when one name can't be looked up.
pub fn other_host(host: &str) -> Option<&'static str> {
    let (d, f) = (host_of(DOMAIN), host_of(FALLBACK));
    if host.eq_ignore_ascii_case(d) {
        Some(f)
    } else if host.eq_ignore_ascii_case(f) {
        Some(d)
    } else {
        None
    }
}

fn host_of(base: &'static str) -> &'static str {
    base.split_once("://").map(|(_, h)| h).unwrap_or(base)
}

/// The request never reached the server: no such name, no connection, or no TLS session.
pub fn unreachable(e: &ureq::Error) -> bool {
    matches!(e, ureq::Error::Transport(t) if matches!(t.kind(), ureq::ErrorKind::Dns | ureq::ErrorKind::ConnectionFailed))
}

/// Two base addresses of one server (scheme and authority, no trailing slash), and which one answered last.
pub struct Names {
    first: String,
    /// Where requests for the first name go: the first name itself, but for AAREPLAY_DOMAIN_AT.
    first_at: String,
    second: String,
    on_second: AtomicBool,
}

impl Names {
    pub fn new(first: &str, second: &str) -> Names {
        let first = first.trim_end_matches('/').to_string();
        Names { first_at: first.clone(), first, second: second.trim_end_matches('/').into(), on_second: AtomicBool::new(false) }
    }

    /// The rest of `url` after `base` when `url` is under it ("" or "/..." or "?..."), ignoring case in the base.
    fn rest<'a>(url: &'a str, base: &str) -> Option<&'a str> {
        let head = url.get(..base.len())?;
        let rest = &url[base.len()..];
        (head.eq_ignore_ascii_case(base) && (rest.is_empty() || rest.starts_with(['/', '?']))).then_some(rest)
    }

    /// `url` under both names, (first, second); None when it is under neither.
    pub fn both(&self, url: &str) -> Option<(String, String)> {
        let rest = Self::rest(url, &self.first).or_else(|| Self::rest(url, &self.second))?;
        Some((format!("{}{rest}", self.first_at), format!("{}{rest}", self.second)))
    }

    /// Whether the second name goes first now (it answered when the first did not).
    pub fn on_second(&self) -> bool {
        self.on_second.load(Ordering::Relaxed)
    }

    pub fn call<T>(&self, url: &str, f: impl Fn(&str) -> Result<T, ureq::Error>) -> Result<T, ureq::Error> {
        let Some((a, b)) = self.both(url) else {
            return f(url);
        };
        let second_first = self.on_second();
        let (now, then) = if second_first { (b, a) } else { (a, b) };
        match f(&now) {
            Err(e) if unreachable(&e) => match f(&then) {
                // neither answers: what the preferred name said
                Err(e2) if unreachable(&e2) => Err(e),
                r => {
                    self.on_second.store(!second_first, Ordering::Relaxed);
                    r
                }
            },
            r => r,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    fn agent() -> ureq::Agent {
        ureq::AgentBuilder::new().timeout(Duration::from_secs(5)).redirects(0).build()
    }

    /// A plain HTTP server on this PC answering every request with `status` and `body`; counts the requests.
    fn http_server(status: u16, body: &'static str) -> (u16, std::sync::Arc<AtomicUsize>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let hits = std::sync::Arc::new(AtomicUsize::new(0));
        let h = hits.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { continue };
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf);
                h.fetch_add(1, Ordering::SeqCst);
                let _ = write!(s, "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        (port, hits)
    }

    /// A port nothing listens on (bound, then let go).
    fn dead_port() -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    }

    /// A server that takes the connection but speaks no TLS: an https client's handshake fails.
    fn not_tls_server() -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { continue };
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf);
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
            }
        });
        port
    }

    fn get(n: &Names, url: &str) -> Result<String, ureq::Error> {
        n.call(url, |u| agent().get(u).call().map(|r| r.into_string().unwrap()))
    }

    /// The real thing, over the network: the account API, a sign-in, the update, art and recorder manifests (their
    /// signatures checked as the launcher checks them) and the art pack. Run with AAREPLAY_CHECK_USER and
    /// AAREPLAY_CHECK_PASSWORD (a hosted test account); with AAREPLAY_DOMAIN_AT=https://aa-replay.invalid it has to
    /// get all of it under the sslip name.
    #[test]
    #[ignore = "network: needs AAREPLAY_CHECK_USER and AAREPLAY_CHECK_PASSWORD"]
    fn live_on_the_hosted_server() {
        use crate::net::{self, Cred, Server};
        let (user, password) = (std::env::var("AAREPLAY_CHECK_USER").unwrap(), std::env::var("AAREPLAY_CHECK_PASSWORD").unwrap());
        let server = Server::parse(crate::core::DEFAULT_SERVER).unwrap();
        let info = net::info(&server).unwrap();
        println!("api/info: {} (addon pack {})", info.name, if info.addon_pack.is_empty() { "-" } else { &info.addon_pack[..info.addon_pack.len().min(8)] });
        let t = net::login(&server, &user, Cred::Password(&password), false).unwrap();
        println!("signed in: ticket of {} characters", t.ticket.len());
        let lib = net::list_replays(&server, &user, Cred::Password(&password)).unwrap();
        println!("replays/list: {} recordings", lib.replays.len());
        let r = crate::update::check_at(crate::update::MANIFEST_URL, crate::update::UPDATE_KEY, "0.0.1").unwrap().unwrap();
        println!("update manifest (signature checked): launcher {} at {}", r.version, r.url);
        let m = crate::update::fetch(crate::recorder::RECORDER_MANIFEST, 1 << 20).unwrap();
        let sig = crate::update::fetch(&format!("{}.sig", crate::recorder::RECORDER_MANIFEST), 1024).unwrap();
        crate::update::verify(&m, &String::from_utf8_lossy(&sig), crate::update::UPDATE_KEY).unwrap();
        println!("recorder manifest: signature checked");
        let dir = std::env::temp_dir().join(format!("aac-launcher-live-art-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (art, bytes) = crate::art::fetch(&crate::core::Paths::at(&dir)).unwrap().unwrap();
        println!("art manifest (signature checked) and pack {}: {} bytes, sha-256 checked", &art.id[..12], bytes.len());
        let _ = std::fs::remove_dir_all(&dir);
        println!("answered under: {}", if HOSTED.on_second() { FALLBACK } else { &HOSTED.first_at });
    }

    #[test]
    fn the_built_in_names() {
        assert!(is_hosted("https://aa-replay.com"));
        assert!(is_hosted("https://AA-Replay.com/"));
        assert!(is_hosted("https://77-42-46-123.sslip.io"));
        assert!(!is_hosted("https://aa-replay.com.evil.example"));
        assert!(!is_hosted("http://127.0.0.1:1238"));
        assert_eq!(other_host("aa-replay.com"), Some("77-42-46-123.sslip.io"));
        assert_eq!(other_host("77-42-46-123.sslip.io"), Some("aa-replay.com"));
        assert_eq!(other_host("example.com"), None);
        let (a, b) = HOSTED.both("https://aa-replay.com/launcher/manifest.json").unwrap();
        assert_eq!(a, "https://aa-replay.com/launcher/manifest.json");
        assert_eq!(b, "https://77-42-46-123.sslip.io/launcher/manifest.json");
        // an address under the sslip name (an older art manifest's download) gets the domain too
        let (a, b) = HOSTED.both("https://77-42-46-123.sslip.io/launcher/art/x.zst").unwrap();
        assert_eq!((a.as_str(), b.as_str()), ("https://aa-replay.com/launcher/art/x.zst", "https://77-42-46-123.sslip.io/launcher/art/x.zst"));
        // only the exact names: a longer host or another scheme is left alone
        assert_eq!(HOSTED.both("https://aa-replay.community/x"), None);
        assert_eq!(HOSTED.both("https://aa-replay.com.evil.example/x"), None);
        assert_eq!(HOSTED.both("https://aa-replay.com@evil.example/x"), None);
        assert_eq!(HOSTED.both("http://aa-replay.com/x"), None);
        assert_eq!(HOSTED.both("https://r2.example/part?sig=1"), None);
    }

    #[test]
    fn no_connection_on_the_first_name_goes_to_the_second_and_stays_there() {
        let (port, hits) = http_server(200, "fallback");
        let n = Names::new(&format!("http://127.0.0.1:{}", dead_port()), &format!("http://127.0.0.1:{port}"));
        let first = n.first.clone();
        assert_eq!(get(&n, &format!("{first}/launcher/manifest.json")).unwrap(), "fallback");
        assert!(n.on_second());
        // the next request goes straight to the name that answered
        assert_eq!(get(&n, &format!("{first}/api/info")).unwrap(), "fallback");
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_failed_tls_handshake_goes_to_the_second_name() {
        let (port, _) = http_server(200, "fallback");
        let bad = format!("https://127.0.0.1:{}", not_tls_server());
        let n = Names::new(&bad, &format!("http://127.0.0.1:{port}"));
        let e = agent().get(&format!("{bad}/x")).call().unwrap_err();
        assert!(unreachable(&e), "a handshake failure counts as unreachable: {e}");
        assert_eq!(get(&n, &format!("{bad}/x")).unwrap(), "fallback");
    }

    #[test]
    fn a_name_that_does_not_exist_goes_to_the_second_name() {
        let (port, _) = http_server(200, "fallback");
        let n = Names::new("http://no-such-host.invalid", &format!("http://127.0.0.1:{port}"));
        assert_eq!(get(&n, "http://no-such-host.invalid/api/info").unwrap(), "fallback");
    }

    #[test]
    fn the_domain_sent_elsewhere_for_a_check_still_falls_back() {
        let (port, _) = http_server(200, "fallback");
        let mut n = Names::new("https://aa-replay.com", &format!("http://127.0.0.1:{port}"));
        n.first_at = format!("http://127.0.0.1:{}", dead_port());
        assert_eq!(get(&n, "https://aa-replay.com/launcher/manifest.json").unwrap(), "fallback");
        assert!(n.on_second());
    }

    #[test]
    fn an_http_error_is_the_answer_and_is_not_retried() {
        let (bad, bad_hits) = http_server(503, "busy");
        let (good, good_hits) = http_server(200, "fallback");
        let n = Names::new(&format!("http://127.0.0.1:{bad}"), &format!("http://127.0.0.1:{good}"));
        let e = get(&n, &format!("http://127.0.0.1:{bad}/api/login")).unwrap_err();
        assert!(matches!(e, ureq::Error::Status(503, _)));
        assert_eq!((bad_hits.load(Ordering::SeqCst), good_hits.load(Ordering::SeqCst)), (1, 0));
        assert!(!n.on_second());
    }

    #[test]
    fn when_the_preferred_name_goes_away_the_first_is_tried_again() {
        let (port, hits) = http_server(200, "first");
        let n = Names::new(&format!("http://127.0.0.1:{port}"), &format!("http://127.0.0.1:{}", dead_port()));
        n.on_second.store(true, Ordering::Relaxed);
        assert_eq!(get(&n, &format!("http://127.0.0.1:{port}/x")).unwrap(), "first");
        assert!(!n.on_second());
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn neither_name_answering_gives_the_preferred_names_error() {
        let (a, b) = (dead_port(), dead_port());
        let n = Names::new(&format!("http://127.0.0.1:{a}"), &format!("http://127.0.0.1:{b}"));
        let e = get(&n, &format!("http://127.0.0.1:{a}/x")).unwrap_err();
        assert!(unreachable(&e));
        assert!(e.to_string().contains(&a.to_string()), "{e}");
        assert!(!n.on_second());
    }

    #[test]
    fn an_address_under_neither_name_is_asked_once_as_it_is() {
        let (port, hits) = http_server(200, "other");
        let n = Names::new("http://no-such-host.invalid", &format!("http://127.0.0.1:{}", dead_port()));
        assert_eq!(get(&n, &format!("http://127.0.0.1:{port}/p")).unwrap(), "other");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let calls = AtomicUsize::new(0);
        let _ = n.call("http://127.0.0.1:1/x", |u| {
            calls.fetch_add(1, Ordering::SeqCst);
            agent().get(u).call()
        });
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}
