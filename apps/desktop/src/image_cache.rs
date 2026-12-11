//! A disk cache for every picture the app shows (store art, library art,
//! avatars, item icons, screenshots).
//!
//! It's an egui bytes loader registered in front of the normal HTTP one, so
//! all existing image code uses it without changes. A picture is downloaded
//! once, then read from disk on later starts (and offline). After a few days
//! it's revalidated in the background (ETag / Last-Modified) while the saved
//! copy keeps showing. Downloads run a few at a time, newest request first
//! (what's on screen now, not what was scrolled past), the folder is capped,
//! and the oldest pictures go first.

use egui::load::{Bytes, BytesLoadResult, BytesLoader, BytesPoll, LoadError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

/// Pictures older than this are checked again (in the background).
const FRESH_FOR: Duration = Duration::from_secs(3 * 24 * 60 * 60);
/// Cache size limit; trimmed back to 80% of it, oldest first.
const MAX_BYTES: u64 = 512 * 1024 * 1024;
/// Downloads at once. HTTP/2 carries them over a few connections, so this
/// is far below what makes Steam's CDN drop connections.
const PARALLEL: usize = 16;
const ECON_THUMBNAIL_PARALLEL: usize = 24;

#[derive(Clone)]
enum Entry {
    Pending,
    /// The bytes, their type, and when they were last asked for.
    Ready(Bytes, Option<String>, std::time::Instant),
    /// The error, and when. Errors starting with [`ui::widgets::GONE`] are
    /// final (the picture doesn't exist); others are asked again later.
    Failed(String, std::time::Instant),
}

/// Downloaded bytes nobody asked for in this long are dropped (the file is
/// on disk). A picture that finished downloading after you'd left its page
/// was otherwise kept until the app closed: a big store screenshot is 1–2 MB.
const UNCLAIMED_FOR: Duration = Duration::from_secs(20);

/// A failed download is tried again when it's asked for this long after.
const RETRY_AFTER: Duration = Duration::from_secs(5);
/// Attempts per download for a dropped connection, a timeout or a busy server.
const ATTEMPTS: u32 = 3;

/// Whether a reply means the picture isn't there (no point asking again).
fn final_status(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 400 | 401 | 403 | 404 | 410 | 451)
}

/// Whether bytes look like a picture the app can show (JPEG, PNG, GIF,
/// WebP, BMP, ICO or SVG), so a broken file is fetched again.
fn looks_like_picture(b: &[u8]) -> bool {
    b.starts_with(&[0xFF, 0xD8, 0xFF])
        || b.starts_with(b"\x89PNG")
        || b.starts_with(b"GIF8")
        || (b.len() > 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP")
        || b.starts_with(b"BM")
        || b.starts_with(&[0, 0, 1, 0])
        || std::str::from_utf8(&b[..b.len().min(512)]).is_ok_and(|s| s.contains("<svg"))
}

#[derive(Serialize, Deserialize, Default)]
struct Meta {
    mime: Option<String>,
    etag: Option<String>,
    last_modified: Option<String>,
}

pub struct ImageCache {
    dir: PathBuf,
    rt: tokio::runtime::Handle,
    http: Arc<OnceLock<reqwest::Client>>,
    slots: Arc<Gate>,
    thumbnails: Arc<Gate>,
    entries: Arc<Mutex<HashMap<String, Entry>>>,
    swept: Mutex<std::time::Instant>,
}

/// Lets `n` downloads run at once; the others wait, and a freed slot goes to
/// the one that asked most recently. Pictures are asked for as they're drawn,
/// so after scrolling, what's on screen loads before what scrolled past.
struct Gate {
    state: Mutex<(usize, Vec<tokio::sync::oneshot::Sender<()>>)>,
}

struct Slot(Arc<Gate>);

impl Gate {
    fn new(n: usize) -> Arc<Gate> {
        Arc::new(Gate { state: Mutex::new((n, Vec::new())) })
    }

    async fn acquire(self: &Arc<Self>) -> Slot {
        let rx = {
            let mut s = self.state.lock().unwrap();
            if s.0 > 0 {
                s.0 -= 1;
                return Slot(self.clone());
            }
            let (tx, rx) = tokio::sync::oneshot::channel();
            s.1.push(tx);
            rx
        };
        let _ = rx.await;
        Slot(self.clone())
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut s = self.0.state.lock().unwrap();
        // Hand the slot to the newest waiter still there.
        while let Some(tx) = s.1.pop() {
            if tx.send(()).is_ok() {
                return;
            }
        }
        s.0 += 1;
    }
}

/// egui keeps a decoded copy of every picture (4 bytes a pixel) after it's on
/// the graphics card, where it's never used again; that was ~30 MB on the
/// library alone. Drop those copies every few seconds. Only still images:
/// animated GIF and WebP decode their frames from it as they play.
pub fn trim_decoded(ctx: &egui::Context) {
    static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap();
        if last.is_some_and(|l| l.elapsed() < Duration::from_secs(5)) {
            return;
        }
        *last = Some(std::time::Instant::now());
    }
    for loader in ctx.loaders().image.lock().iter() {
        let ours = loader.id().ends_with("ImageCrateLoader") || loader.id().ends_with("SizedLoader");
        if ours && loader.byte_size() > 4 * 1024 * 1024 && !loader.has_pending() {
            loader.forget_all();
        }
    }
}

/// Where pictures are kept: `<cache dir>/images`.
pub fn dir() -> PathBuf {
    // `STEAMINRUST_IMAGE_CACHE`: another folder (tests with an empty cache).
    if let Some(d) = std::env::var_os("STEAMINRUST_IMAGE_CACHE") {
        return PathBuf::from(d);
    }
    directories::ProjectDirs::from("dev", "SteamInRust", "SteamInRust").map(|d| d.cache_dir().join("images")).unwrap_or_else(|| PathBuf::from("cache/images"))
}

/// Total size of the saved pictures.
pub fn size() -> u64 {
    std::fs::read_dir(dir()).map(|r| r.flatten().filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum()).unwrap_or(0)
}

/// Delete every saved picture (Settings → Storage).
pub fn clear(ctx: &egui::Context) {
    let _ = std::fs::remove_dir_all(dir());
    ctx.forget_all_images();
}

impl ImageCache {
    pub fn install(ctx: &egui::Context, rt: tokio::runtime::Handle) {
        let dir = dir();
        let _ = std::fs::create_dir_all(&dir);
        // Give the active page time to read its covers before scanning the cache.
        let trim_dir = dir.clone();
        rt.spawn(async move {
            tokio::time::sleep(Duration::from_secs(10)).await;
            let _ = tokio::task::spawn_blocking(move || trim(&trim_dir)).await;
        });
        ctx.add_bytes_loader(Arc::new(Self {
            dir, rt, http: Default::default(), slots: Gate::new(PARALLEL), thumbnails: Gate::new(ECON_THUMBNAIL_PARALLEL),
            entries: Default::default(), swept: Mutex::new(std::time::Instant::now()),
        }));
        // Still pictures decoded at the size they're drawn at (sized_images.rs).
        crate::sized_images::SizedLoader::install(ctx);
        // Pictures on the graphics card, freed when no longer drawn.
        crate::texture_cache::TextureCache::install(ctx);
    }

    fn key(uri: &str) -> String {
        Sha256::digest(uri.as_bytes()).iter().take(16).map(|b| format!("{b:02x}")).collect()
    }
}

fn read_meta(path: &PathBuf) -> Meta {
    std::fs::read_to_string(path.with_extension("json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn age(path: &PathBuf) -> Option<Duration> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok().and_then(|t| SystemTime::now().duration_since(t).ok())
}

impl BytesLoader for ImageCache {
    fn id(&self) -> &str {
        egui::generate_loader_id!(ImageCache)
    }

    fn load(&self, ctx: &egui::Context, uri: &str) -> BytesLoadResult {
        if !(uri.starts_with("https://") || uri.starts_with("http://")) {
            return Err(LoadError::NotSupported);
        }
        let found = {
            let mut entries = self.entries.lock().unwrap();
            if let Some(Entry::Ready(_, _, asked)) = entries.get_mut(uri) {
                *asked = std::time::Instant::now();
            }
            entries.get(uri).cloned()
        };
        match found {
            Some(Entry::Pending) => return Ok(BytesPoll::Pending { size: None }),
            Some(Entry::Ready(bytes, mime, _)) => return Ok(BytesPoll::Ready { size: None, bytes, mime }),
            // A hiccup: asked for again a little later, it's tried again.
            Some(Entry::Failed(err, at)) if err.starts_with(ui::widgets::GONE) || at.elapsed() < RETRY_AFTER => return Err(LoadError::Loading(err)),
            _ => {}
        }
        let url = validate_image_url(uri).map_err(|err| LoadError::Loading(format!("{}{err}", ui::widgets::GONE)))?;
        let is_econ_thumbnail = url.host_str() == Some("community.akamai.steamstatic.com")
            && url.path().starts_with("/economy/image/")
            && matches!(url.path().rsplit('/').next(), Some("96x96" | "128x128" | "192x192"));
        let is_points_preview = url.host_str() == Some("shared.fastly.steamstatic.com")
            && url.path().starts_with("/community_assets/images/items/");
        self.entries.lock().unwrap().insert(uri.to_string(), Entry::Pending);
        let (uri, ctx) = (uri.to_string(), ctx.clone());
        let path = self.dir.join(Self::key(&uri));
        let slots = if is_econ_thumbnail || is_points_preview { self.thumbnails.clone() } else { self.slots.clone() };
        let (http, entries) = (self.http.clone(), self.entries.clone());
        self.rt.spawn(async move {
            let done = |e: Entry| {
                if let Entry::Failed(err, _) = &e {
                    tracing::debug!("picture {uri}: {err}");
                }
                entries.lock().unwrap().insert(uri.clone(), e);
                ctx.request_repaint();
            };
            let failed = |err: String| Entry::Failed(err, std::time::Instant::now());
            // 1. A saved copy shows right away (even if it's old, or offline).
            // One that isn't a picture (cut short, or an error page) is fetched again.
            let saved = tokio::task::spawn_blocking({
                let path = path.clone();
                move || {
                    let bytes = std::fs::read(&path).ok().filter(|b| looks_like_picture(b))?;
                    Some((bytes, read_meta(&path), age(&path).is_some_and(|a| a < FRESH_FOR)))
                }
            }).await.ok().flatten();
            let (saved, meta, fresh) = saved.map_or((None, Meta::default(), false), |(bytes, meta, fresh)| (Some(bytes), meta, fresh));
            if let Some(bytes) = &saved {
                done(Entry::Ready(Bytes::from(bytes.clone()), meta.mime.clone(), std::time::Instant::now()));
                if fresh {
                    // Touch-free: fresh enough, nothing else to do.
                    return;
                }
            }
            // 2. Download, or revalidate an old copy.
            let mut slot = Some(slots.acquire().await);
            let http = http.get_or_init(build_http_client);
            let poster = poster_source(&uri);
            let request = || {
                let mut req = http.get(poster.unwrap_or(&uri));
                if saved.is_some() {
                    if let Some(etag) = &meta.etag {
                        req = req.header(reqwest::header::IF_NONE_MATCH, etag);
                    }
                    if let Some(lm) = &meta.last_modified {
                        req = req.header(reqwest::header::IF_MODIFIED_SINCE, lm);
                    }
                }
                req.send()
            };
            // Try again after a dropped or stalled connection or a busy
            // server, with a pause (without holding a download slot).
            let mut attempt = 1;
            let sent = loop {
                let r = request().await;
                let again = match &r {
                    Err(e) => e.is_timeout() || e.is_connect() || e.is_request() || e.is_body(),
                    Ok(resp) => resp.status().is_server_error() || resp.status() == reqwest::StatusCode::TOO_MANY_REQUESTS,
                };
                if !again || attempt >= ATTEMPTS {
                    break r;
                }
                drop(slot.take());
                tokio::time::sleep(Duration::from_millis(700 * 2u64.pow(attempt))).await;
                slot = Some(slots.acquire().await);
                attempt += 1;
            };
            match sent {
                Ok(resp) if resp.remote_addr().is_some_and(|a| !is_public_ip(a.ip())) => {
                    if saved.is_none() {
                        done(failed(format!("{}blocked non-public image host", ui::widgets::GONE)));
                    }
                }
                Ok(resp) if resp.status() == reqwest::StatusCode::NOT_MODIFIED => {
                    // Still current: mark it fresh again.
                    if let Ok(f) = std::fs::File::options().append(true).open(&path) {
                        let _ = f.set_modified(SystemTime::now());
                    }
                }
                Ok(resp) if resp.status().is_success() => {
                    let header = |name| resp.headers().get(name).and_then(|v: &reqwest::header::HeaderValue| v.to_str().ok()).map(String::from);
                    let meta = Meta { mime: header(reqwest::header::CONTENT_TYPE), etag: header(reqwest::header::ETAG), last_modified: header(reqwest::header::LAST_MODIFIED) };
                    match read_image_bytes(resp, poster.is_some()).await {
                        Ok(bytes) => {
                            let tmp = path.with_extension("part");
                            if std::fs::write(&tmp, &bytes).is_ok() {
                                let _ = std::fs::rename(&tmp, &path);
                                let _ = std::fs::write(path.with_extension("json"), serde_json::to_string(&meta).unwrap_or_default());
                            }
                            done(Entry::Ready(Bytes::from(bytes), meta.mime, std::time::Instant::now()));
                        }
                        Err(e) if saved.is_none() => done(failed(e)),
                        Err(_) => {}
                    }
                }
                Ok(resp) if saved.is_none() => {
                    let gone = if final_status(resp.status()) { ui::widgets::GONE } else { "" };
                    done(failed(format!("{gone}HTTP {}", resp.status())));
                }
                Err(e) if saved.is_none() => done(failed(e.to_string())),
                // Offline or the server hiccuped: keep showing the saved copy.
                _ => {}
            }
        });
        Ok(BytesPoll::Pending { size: None })
    }

    fn forget(&self, uri: &str) {
        self.entries.lock().unwrap().remove(uri);
    }

    fn forget_all(&self) {
        self.entries.lock().unwrap().clear();
    }

    fn end_pass(&self, _pass: u64) {
        let mut swept = self.swept.lock().unwrap();
        if swept.elapsed() < Duration::from_secs(5) {
            return;
        }
        *swept = std::time::Instant::now();
        drop_unclaimed(&mut self.entries.lock().unwrap(), UNCLAIMED_FOR);
    }

    fn byte_size(&self) -> usize {
        self.entries.lock().unwrap().values().map(|e| if let Entry::Ready(b, ..) = e { b.len() } else { 0 }).sum()
    }
}

/// Drop downloaded bytes nobody asked for in `after`.
fn drop_unclaimed(entries: &mut HashMap<String, Entry>, after: Duration) {
    entries.retain(|_, e| !matches!(e, Entry::Ready(_, _, asked) if asked.elapsed() > after));
}

/// Delete the oldest pictures until the folder is under 80% of the limit.
fn trim(dir: &PathBuf) {
    let Ok(read) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = read
        .flatten()
        .filter(|e| e.path().extension().is_none())
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            Some((m.modified().ok()?, m.len(), e.path()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    if total <= MAX_BYTES {
        return;
    }
    files.sort_by_key(|f| f.0);
    for (_, len, path) in files {
        if total <= MAX_BYTES / 10 * 8 {
            break;
        }
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("json"));
        total = total.saturating_sub(len);
    }
}

#[cfg(test)]
mod unclaimed_tests {
    use super::*;

    #[test]
    fn bytes_nobody_asks_for_are_dropped() {
        let mut entries = HashMap::new();
        let old = std::time::Instant::now() - Duration::from_secs(60);
        entries.insert("https://x/late.jpg".to_string(), Entry::Ready(Bytes::from(vec![0u8; 1024]), None, old));
        entries.insert("https://x/fresh.jpg".to_string(), Entry::Ready(Bytes::from(vec![0u8; 1024]), None, std::time::Instant::now()));
        entries.insert("https://x/loading.jpg".to_string(), Entry::Pending);
        drop_unclaimed(&mut entries, UNCLAIMED_FOR);
        let mut left: Vec<&String> = entries.keys().collect();
        left.sort();
        assert_eq!(left, ["https://x/fresh.jpg", "https://x/loading.jpg"]);
    }
}

#[cfg(test)]
mod gate_tests {
    use super::Gate;
    use std::sync::{Arc, Mutex};

    #[tokio::test]
    async fn newest_waiter_goes_first() {
        let gate = Gate::new(1);
        let first = gate.acquire().await;
        let order = Arc::new(Mutex::new(Vec::new()));
        let mut tasks = Vec::new();
        for i in 0..3 {
            let (gate, order) = (gate.clone(), order.clone());
            tasks.push(tokio::spawn(async move {
                let _slot = gate.acquire().await;
                order.lock().unwrap().push(i);
            }));
            // Let each one start waiting before the next.
            tokio::task::yield_now().await;
            tokio::task::yield_now().await;
        }
        drop(first);
        for t in tasks {
            t.await.unwrap();
        }
        assert_eq!(*order.lock().unwrap(), vec![2, 1, 0]);
    }
}

const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;
const GIF_POSTER_QUERY: &str = "sir_gif_poster=1";

/// Keep the first-frame preview distinct from the original in the disk cache.
pub(crate) fn poster_url(uri: &str) -> String {
    let separator = if uri.contains('?') { '&' } else { '?' };
    format!("{uri}{separator}{GIF_POSTER_QUERY}")
}

fn poster_source(uri: &str) -> Option<&str> {
    let prefix = uri.strip_suffix(GIF_POSTER_QUERY)?;
    prefix.strip_suffix('&').or_else(|| prefix.strip_suffix('?'))
}

/// End of the first complete GIF image, including its terminating data block.
fn first_gif_frame_end(bytes: &[u8]) -> Option<usize> {
    fn skip_blocks(bytes: &[u8], mut at: usize) -> Option<usize> {
        loop {
            let size = usize::from(*bytes.get(at)?);
            at += 1 + size;
            if size == 0 {
                return Some(at);
            }
        }
    }

    fn color_table(flags: u8) -> usize {
        if flags & 0x80 == 0 { 0 } else { 3 * (2 << (flags & 7)) }
    }

    let mut at = 13 + color_table(*bytes.get(10)?);
    loop {
        match *bytes.get(at)? {
            0x21 => at = skip_blocks(bytes, at + 2)?,
            0x2c => {
                let local = color_table(*bytes.get(at + 9)?);
                return skip_blocks(bytes, at + 11 + local);
            }
            _ => return None,
        }
    }
}

fn is_public_ipv4(ip: std::net::Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    !(ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || a == 0
        || (a == 100 && (b & 0b1100_0000) == 64)
        || (a == 198 && (b & 0b1111_1110) == 18)
        || a >= 240)
}

fn is_public_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => is_public_ipv4(v4),
        std::net::IpAddr::V6(v6) => {
            if v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() {
                return false;
            }
            if let Some(v4) = v6.to_ipv4_mapped().or_else(|| v6.to_ipv4()) {
                return is_public_ipv4(v4);
            }
            let segs = v6.segments();
            !((segs[0] & 0xfe00) == 0xfc00
                || (segs[0] & 0xffc0) == 0xfe80
                || (segs[0] == 0x2001 && segs[1] == 0x0db8))
        }
    }
}

fn validate_parsed_image_url(url: &reqwest::Url) -> Result<(), String> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err("unsupported image scheme".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("image URLs cannot carry credentials".into());
    }
    let Some(host) = url.host_str() else {
        return Err("image URL missing host".into());
    };
    let clean = host.trim_end_matches('.');
    let unbracketed = clean.strip_prefix('[').and_then(|s| s.strip_suffix(']')).unwrap_or(clean);
    if let Ok(ip) = unbracketed.parse::<std::net::IpAddr>() {
        if !is_public_ip(ip) {
            return Err("blocked non-public IP address".into());
        }
        return Ok(());
    }
    let lower = unbracketed.to_ascii_lowercase();
    if lower.is_empty()
        || lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".internal")
    {
        return Err("blocked local image hostname".into());
    }
    Ok(())
}

fn resolve_public_addrs(host: &str) -> Result<Vec<std::net::SocketAddr>, String> {
    use std::net::ToSocketAddrs;
    let mut out = Vec::new();
    for addr in (host, 0).to_socket_addrs().map_err(|e| e.to_string())? {
        if !is_public_ip(addr.ip()) {
            return Err("blocked non-public DNS resolution".into());
        }
        out.push(addr);
    }
    if out.is_empty() {
        return Err("DNS returned no addresses".into());
    }
    Ok(out)
}

struct PublicDnsResolver;

impl reqwest::dns::Resolve for PublicDnsResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_string();
        Box::pin(async move {
            let addrs = tokio::task::spawn_blocking(move || resolve_public_addrs(&host))
                .await
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)?
                .map_err(|e| Box::new(std::io::Error::new(std::io::ErrorKind::PermissionDenied, e)) as Box<dyn std::error::Error + Send + Sync>)?;
            let iter: reqwest::dns::Addrs = Box::new(addrs.into_iter());
            Ok(iter)
        })
    }
}

fn build_http_client() -> reqwest::Client {
    let redirect = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.error("too many redirects");
        }
        if let Err(err) = validate_parsed_image_url(attempt.url()) {
            return attempt.error(err);
        }
        attempt.follow()
    });
    reqwest::Client::builder()
        .user_agent(concat!("SteamInRust/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(30))
        // Now and then a picture stalls; give up on it sooner and try
        // again rather than hold a download slot for half a minute.
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(10))
        .redirect(redirect)
        .dns_resolver(Arc::new(PublicDnsResolver))
        .build()
        .unwrap_or_default()
}

fn validate_image_url(uri: &str) -> Result<reqwest::Url, String> {
    if uri.bytes().any(|b| b < 0x20 || b == 0x7f) || uri.contains('\\') {
        return Err("invalid character in image URL".into());
    }
    let url = reqwest::Url::parse(uri).map_err(|e| e.to_string())?;
    validate_parsed_image_url(&url)?;
    Ok(url)
}

async fn read_image_bytes(mut resp: reqwest::Response, poster: bool) -> Result<Vec<u8>, String> {
    if !poster && resp.content_length().is_some_and(|len| len > MAX_IMAGE_BYTES as u64) {
        return Err("image exceeds 16 MiB limit".into());
    }
    let cap = resp.content_length().map(|n| (n as usize).min(if poster { 128 * 1024 } else { MAX_IMAGE_BYTES })).unwrap_or(0);
    let mut buf = Vec::with_capacity(cap);
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        if buf.len().saturating_add(chunk.len()) > MAX_IMAGE_BYTES {
            return Err("image exceeds 16 MiB limit".into());
        }
        buf.extend_from_slice(&chunk);
        if poster && buf.starts_with(b"GIF8") && let Some(end) = first_gif_frame_end(&buf) {
            buf.truncate(end);
            buf.push(0x3b);
            return Ok(buf);
        }
    }
    Ok(buf)
}

#[cfg(test)]
mod ssrf_tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn gif_preview_stops_after_first_complete_frame() {
        let gif = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff\x21\xf9\x04\x00\x00\x00\x00\x00\x2c\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02\x44\x01\x00\x3b";
        assert_eq!(first_gif_frame_end(gif), Some(gif.len() - 1));
        assert_eq!(first_gif_frame_end(&gif[..gif.len() - 2]), None);
        let url = "https://images.steamusercontent.com/ugc/1/ABC/?imw=480";
        assert_eq!(poster_source(&poster_url(url)), Some(url));
    }

    #[test]
    fn rejects_ssrf_private_loopback_and_link_local_urls() {
        for bad in [
            "http://127.0.0.1/a.png",
            "https://127.0.1.1:8080/a.png",
            "http://[::1]/a.png",
            "http://[::ffff:127.0.0.1]/a.png",
            "http://localhost/a.png",
            "https://sub.localhost/a.png",
            "http://169.254.169.254/latest/meta-data/",
            "http://[fe80::1]/a.png",
            "http://10.0.0.1/a.png",
            "http://172.16.0.1/a.png",
            "http://192.168.1.1/a.png",
            "http://[fc00::1]/a.png",
            "http://[fd12:3456::1]/a.png",
            "http://0.0.0.0/a.png",
        ] {
            assert!(validate_image_url(bad).is_err(), "must reject SSRF url {bad}");
        }
        assert!(validate_image_url("https://shared.fastly.steamstatic.com/store_item_assets/steam/apps/440/header.jpg").is_ok());
    }

    #[tokio::test]
    async fn blocks_redirect_ssrf_and_caps_streaming_body_at_16_mib() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut req = [0u8; 1024];
            let _ = sock.read(&mut req);
            let _ = sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 17825792\r\nConnection: close\r\n\r\n");
            let block = vec![0u8; 1024 * 1024];
            for _ in 0..17 {
                if sock.write_all(&block).is_err() {
                    break;
                }
            }
        });
        let raw_client = reqwest::Client::new();
        let resp = raw_client.get(format!("http://{addr}/bomb.png")).send().await.unwrap();
        assert!(read_image_bytes(resp, false).await.is_err(), "image > 16 MiB must be rejected");
        tokio::task::spawn_blocking(move || srv.join().unwrap()).await.unwrap();

        let chunked = TcpListener::bind("127.0.0.1:0").unwrap();
        let caddr = chunked.local_addr().unwrap();
        let csrv = std::thread::spawn(move || {
            let (mut sock, _) = chunked.accept().unwrap();
            let mut req = [0u8; 1024];
            let _ = sock.read(&mut req);
            let _ = sock.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n");
            let chunk_hdr = format!("{:x}\r\n", 1024 * 1024);
            let block = vec![b'a'; 1024 * 1024];
            for _ in 0..17 {
                if sock.write_all(chunk_hdr.as_bytes()).is_err()
                    || sock.write_all(&block).is_err()
                    || sock.write_all(b"\r\n").is_err()
                {
                    break;
                }
            }
            let _ = sock.write_all(b"0\r\n\r\n");
        });
        let resp = raw_client.get(format!("http://{caddr}/chunked.png")).send().await.unwrap();
        assert!(read_image_bytes(resp, false).await.is_err(), "chunked image > 16 MiB must be rejected");
        drop(raw_client);
        tokio::task::spawn_blocking(move || csrv.join().unwrap()).await.unwrap();

        let redir = TcpListener::bind("127.0.0.1:0").unwrap();
        let raddr = redir.local_addr().unwrap();
        let rsrv = std::thread::spawn(move || {
            let (mut sock, _) = redir.accept().unwrap();
            let mut req = [0u8; 1024];
            let _ = sock.read(&mut req);
            let _ = sock.write_all(b"HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/latest\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        });
        let cache_http = build_http_client();
        let err = cache_http.get(format!("http://{raddr}/redir")).send().await.unwrap_err();
        assert!(err.is_redirect(), "redirect to link-local IP must be blocked, got {err}");
        tokio::task::spawn_blocking(move || rsrv.join().unwrap()).await.unwrap();

        assert!(validate_image_url("http://2130706433/a.png").is_err());
        assert!(validate_image_url("http://0177.0.0.1/a.png").is_err());
        assert!(resolve_public_addrs("127.0.0.1").is_err());
        assert!(resolve_public_addrs("169.254.169.254").is_err());
    }
}
