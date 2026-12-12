//! Blocking HTTPS (ureq + rustls, statically linked: nothing from the TV's old OpenSSL).

use std::io::Read;
use std::time::Duration;

pub type Agent = ureq::Agent;

const MAX_BYTES: u64 = 16 * 1024 * 1024;
/// Cap for text fetches (playlists, GQL): live/VOD playlists are KB-scale;
/// anything past this is truncated garbage or a hostile response.
const MAX_TEXT_BYTES: u64 = 1024 * 1024;

#[derive(Debug)]
struct StatusError(u16, String);

impl std::fmt::Display for StatusError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "HTTP {}", self.0)?;
        if !self.1.is_empty() {
            write!(f, ": {}", self.1)?;
        }
        Ok(())
    }
}

impl std::error::Error for StatusError {}

pub(crate) fn unauthorized(e: &anyhow::Error) -> bool {
    status(e) == Some(401)
}

pub(crate) fn status(e: &anyhow::Error) -> Option<u16> {
    e.downcast_ref::<StatusError>().map(|e| e.0)
}

pub fn strip_query(url: &str) -> &str {
    url.split('?').next().unwrap_or(url)
}

/// Error body, capped: usher refusal bodies can echo the signed URL, so
/// read at most 64 KiB and keep only a validated error_code.
pub fn error_body_pub(r: ureq::Response) -> String {
    error_body(r)
}

fn error_body(r: ureq::Response) -> String {
    let mut body = String::new();
    let _ = r.into_reader().take(64 * 1024).read_to_string(&mut body);
    let code = crate::gate::usher_code(&body);
    let code = (code.len() <= 64 && code.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')).then_some(code).unwrap_or_default();
    if code.is_empty() { String::new() } else { format!("{{\"error_code\":\"{code}\"}}") }
}

pub fn sanitize_error(e: ureq::Error) -> anyhow::Error {
    match e {
        ureq::Error::Status(code, r) => StatusError(code, error_body(r)).into(),
        ureq::Error::Transport(t) => {
            let mut msg = String::new();
            if let Some(url) = t.url() {
                msg.push_str(strip_query(&url.to_string()));
                msg.push_str(": ");
            }
            msg.push_str(&t.kind().to_string());
            if let Some(m) = t.message() {
                msg.push_str(": ");
                msg.push_str(m);
            }
            if let Some(src) = std::error::Error::source(&t) {
                msg.push_str(": ");
                msg.push_str(&src.to_string());
            }
            anyhow::anyhow!("{msg}")
        }
    }
}

pub fn agent(user_agent: &str) -> Agent {
    ureq::AgentBuilder::new()
        .user_agent(user_agent)
        .timeout_connect(Duration::from_secs(8))
        .timeout_read(Duration::from_secs(10))
        .timeout_write(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .max_idle_connections_per_host(4)
        .redirects(3)
        .build()
}

/// Short-budget agent for backup fetches: a slow backup resolve must never
/// gate main-playlist publication (Neon #6 / DS-latency F5).
pub fn agent_fast(user_agent: &str) -> Agent {
    ureq::AgentBuilder::new()
        .user_agent(user_agent)
        .timeout_connect(Duration::from_millis(900))
        .timeout_read(Duration::from_millis(1500))
        .timeout_write(Duration::from_millis(900))
        .timeout(Duration::from_secs(3))
        // Room for every concurrent backup way on one host (polls up to 4 ways): an idle limit
        // below the poll count discards half the connections to a TLS handshake every refresh.
        .max_idle_connections_per_host(8)
        .redirects(3)
        .build()
}

/// A capped read of a response body (Status errors included): returns at
/// most cap+1 bytes and rejects anything larger.
pub fn capped_text(r: ureq::Response, cap: u64) -> anyhow::Result<String> {
    let mut v = Vec::new();
    r.into_reader().take(cap + 1).read_to_end(&mut v)?;
    anyhow::ensure!(v.len() as u64 <= cap, "response exceeds {cap} bytes");
    // Valid UTF-8 (the playlist/GQL norm) moves the buffer with no second copy.
    Ok(match String::from_utf8(v) {
        Ok(s) => s,
        Err(e) => String::from_utf8_lossy(&e.into_bytes()).into_owned(),
    })
}

// The four artwork workers and emoji loader can each start a fetch. Keep
// common thumbnails parallel, but never retain five 16 MiB inputs at once.
const SMALL_IMAGE: usize = 512 * 1024;
static LARGE_IMAGE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn read_image<T>(mut reader: impl Read, length: Option<u64>, consume: impl FnOnce(Vec<u8>) -> T) -> anyhow::Result<T> {
    anyhow::ensure!(length.is_none_or(|n| n <= MAX_BYTES), "response exceeds {MAX_BYTES} bytes");
    let mut body = Vec::with_capacity(length.unwrap_or(8192).min(SMALL_IMAGE as u64) as usize);
    let mut block = [0u8; 16 * 1024];
    let mut permit = None;
    loop {
        let n = match reader.read(&mut block) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        };
        let need = body.len() + n;
        anyhow::ensure!(need <= MAX_BYTES as usize, "response exceeds {MAX_BYTES} bytes");
        if need > SMALL_IMAGE && permit.is_none() {
            permit = Some(LARGE_IMAGE.lock().unwrap_or_else(|e| e.into_inner()));
        }
        // Clamp geometric growth even for chunked transfers with no length.
        if need > body.capacity() {
            let ceiling = if permit.is_some() { MAX_BYTES as usize } else { SMALL_IMAGE };
            let target = need.max(body.capacity() * 2).min(ceiling);
            body.try_reserve_exact(target - body.len())?;
        }
        body.extend_from_slice(&block[..n]);
    }
    // Keep the permit through decoding, but release it before the worker
    // can block sending the result to the UI.
    Ok(consume(body))
}

pub fn with_image_bytes<T>(a: &Agent, url: &str, consume: impl FnOnce(Vec<u8>) -> T) -> anyhow::Result<T> {
    match a.get(url).call() {
        Ok(r) => {
            let length = r.header("Content-Length").and_then(|s| s.parse().ok());
            read_image(r.into_reader(), length, consume)
        }
        Err(ureq::Error::Status(code, _)) => anyhow::bail!("HTTP {code}"),
        Err(e) => Err(sanitize_error(e)),
    }
}

pub fn get_bytes(a: &Agent, url: &str) -> anyhow::Result<Vec<u8>> {
    with_image_bytes(a, url, std::convert::identity)
}

pub fn get_text(a: &Agent, url: &str) -> anyhow::Result<String> {
    match a.get(url).call() {
        Ok(r) => capped_text(r, MAX_TEXT_BYTES),
        Err(e) => Err(sanitize_error(e)),
    }
}

/// Fetch a signed HLS playlist. Usher's error body can echo the signed URL
/// before the error code, so retain the code alone for classification and logs.
pub fn get_hls(a: &Agent, url: &str) -> anyhow::Result<String> {
    get_text(a, url)
}

/// Growing recordings can be hours long. A 304 saves both the transfer and
/// the scan of the EVENT playlist. Only send bounded, quoted entity tags.
pub(crate) fn recording_hls(a: &Agent, url: &str, previous: Option<&str>) -> anyhow::Result<Option<(String, Option<String>)>> {
    let mut req = a.get(url);
    if let Some(tag) = previous {
        req = req.set("If-None-Match", tag);
    }
    let r = req.call().map_err(sanitize_error)?;
    if r.status() == 304 {
        anyhow::ensure!(previous.is_some(), "unexpected recording 304");
        return Ok(None);
    }
    anyhow::ensure!(r.status() == 200, "unexpected recording status {}", r.status());
    let tag = r.header("ETag").filter(|s| {
        let tag = s.strip_prefix("W/").unwrap_or(s);
        (2..=256).contains(&tag.len()) && tag.starts_with('"') && tag.ends_with('"')
            && tag[1..tag.len()-1].bytes().all(|b| b.is_ascii_graphic() && b != b'"')
    }).map(str::to_owned);
    Ok(Some((capped_text(r, MAX_TEXT_BYTES)?, tag)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_limit_holds_for_declared_and_streamed_sizes_and_releases_after_decode() {
        let streamed = |len: u64| std::io::repeat(7).take(len);
        assert!(read_image(std::io::empty(), Some(MAX_BYTES + 1), |_| panic!("oversize")).is_err());
        assert!(read_image(streamed(MAX_BYTES + 1), None, |_| panic!("oversize")).is_err());
        for n in [0, SMALL_IMAGE, SMALL_IMAGE + 1, MAX_BYTES as usize] {
            read_image(streamed(n as u64), Some(1), |bytes| {
                assert_eq!(bytes.len(), n);
                assert!(bytes.capacity() <= MAX_BYTES as usize);
                assert_eq!(LARGE_IMAGE.try_lock().is_err(), n > SMALL_IMAGE);
            }).unwrap();
            assert!(LARGE_IMAGE.try_lock().is_ok());
        }
    }

    #[test]
    fn recording_revalidates_without_downloading_an_unchanged_body() {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/event", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for (i, response) in [
                "200 OK\r\nETag: W/\"one\"\r\nContent-Length: 3\r\n\r\nabc",
                "304 Not Modified\r\n\r\n",
                "200 OK\r\nETag: *\r\nContent-Length: 3\r\n\r\ndef",
            ].into_iter().enumerate() {
                let (mut stream, _) = listener.accept().unwrap();
                let sent = BufReader::new(&stream).lines().map(Result::unwrap)
                    .take_while(|l| !l.is_empty()).filter(|l| l.eq_ignore_ascii_case("if-none-match: W/\"one\"")).count() == 1;
                assert_eq!(sent, i == 1);
                write!(stream, "HTTP/1.0 {response}").unwrap();
            }
        });
        let a = agent_fast("test");
        let (body, tag) = recording_hls(&a, &url, None).unwrap().unwrap();
        assert_eq!(body, "abc");
        assert!(recording_hls(&a, &url, tag.as_deref()).unwrap().is_none());
        assert_eq!(recording_hls(&a, &url, None).unwrap(), Some(("def".into(), None)));
        server.join().unwrap();
    }

    #[test]
    fn strip_query_removes_signed_params() {
        assert_eq!(strip_query("https://usher.ttvnw.net/vod/1.m3u8?nauth=SECRET&nauthsig=SIG"), "https://usher.ttvnw.net/vod/1.m3u8");
        assert_eq!(strip_query("https://usher.ttvnw.net/api/channel/hls/x.m3u8?token=SECRET&sig=SIG"), "https://usher.ttvnw.net/api/channel/hls/x.m3u8");
        assert_eq!(strip_query("https://example.com/a.m3u8"), "https://example.com/a.m3u8");
    }

    #[test]
    fn sanitize_error_hides_query_in_transport_errors() {
        let a = agent("test");
        let err = get_text(&a, "bad://usher.ttvnw.net/vod/1.m3u8?nauth=SECRET_TOK&nauthsig=SECRET_SIG").unwrap_err();
        let msg = format!("{err:#}");
        assert!(!msg.contains("SECRET_TOK"), "leaked token in: {msg}");
        assert!(!msg.contains("SECRET_SIG"), "leaked sig in: {msg}");
        assert!(!msg.contains("nauth="), "leaked query key in: {msg}");
        assert!(msg.contains("usher.ttvnw.net/vod/1.m3u8") || msg.contains("Unknown Scheme"), "unexpected msg: {msg}");
    }

    #[test]
    fn signed_hls_refusal_preserves_the_code_without_echoing_the_url() {
        use std::io::Write;
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let mut request = [0; 8192];
            assert!(stream.read(&mut request).unwrap() > 0);
            let body = serde_json::json!([{
                "url": format!("/vod/1.m3u8?nauth={}", "fixture_token".repeat(80)),
                "error_code": "vod_manifest_restricted",
            }]).to_string();
            write!(stream, "HTTP/1.1 403 Forbidden\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        });
        let url = format!("http://{address}/vod/1.m3u8?nauth=fixture_token");
        let error = get_hls(&agent("test"), &url).unwrap_err();
        server.join().unwrap();
        assert_eq!(crate::gate::classify_error(&error, false), crate::gate::Failure::SubOnly);
        assert!(!error.to_string().contains("fixture_token"));
        assert!(!error.to_string().contains("nauth"));
    }
}
