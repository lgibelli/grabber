//! Thumbnails for egui's `Image::new("https://…")`, fetched with the app's
//! own HTTP client (the system's TLS, util::http) instead of egui_extras'
//! loader, which brings a second TLS stack that doesn't cross-build.

use egui::load::{Bytes, BytesLoadResult, BytesLoader, BytesPoll, LoadError};
use egui::mutex::Mutex;
use std::collections::HashMap;
use std::io::Read;
use std::sync::Arc;
use std::task::Poll;

/// No thumbnail is bigger than this.
const MAX_BYTES: u64 = 16 * 1024 * 1024;

type Entry = Poll<Result<(Arc<[u8]>, Option<String>), String>>;

#[derive(Default)]
pub struct HttpLoader {
    cache: Arc<Mutex<HashMap<String, Entry>>>,
}

impl HttpLoader {
    pub const ID: &'static str = egui::generate_loader_id!(HttpLoader);
}

/// Thumbnail addresses come from the sites: one could name a machine on the
/// user's network (a router's page, a printer) for Grabber to request. So:
/// https only, and never a private, loopback or link-local address, checked
/// again at each redirect, which Grabber follows itself.
fn fetch(uri: &str) -> Result<(Arc<[u8]>, Option<String>), String> {
    let fail = |e: &dyn std::fmt::Display| format!("Couldn't load {uri}: {e}");
    // Most sites serve their http thumbnails over https too.
    let mut url = match uri.strip_prefix("http://") {
        Some(rest) => format!("https://{rest}"),
        None => uri.to_string(),
    };
    for _ in 0..4 {
        check_public(&url).map_err(|e| fail(&e))?;
        let mut resp = crate::util::http()
            .get(&url)
            .config()
            .max_redirects(0)
            .http_status_as_error(false)
            .build()
            .call()
            .map_err(|e| fail(&e))?;
        let status = resp.status();
        if status.is_redirection() {
            let location = resp.headers().get("location").and_then(|v| v.to_str().ok()).ok_or_else(|| fail(&"a redirect to nowhere"))?;
            url = redirect_target(&url, location).ok_or_else(|| fail(&"a redirect away from https"))?;
            continue;
        }
        if !status.is_success() {
            return Err(fail(&status));
        }
        let mime = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).map(str::to_owned);
        let mut bytes = Vec::new();
        resp.body_mut().with_config().limit(MAX_BYTES).reader().read_to_end(&mut bytes).map_err(|e| fail(&e))?;
        return Ok((bytes.into(), mime));
    }
    Err(fail(&"too many redirects"))
}

/// Where a redirect goes: an https address, or a path on the same host.
fn redirect_target(from: &str, location: &str) -> Option<String> {
    if location.starts_with("https://") {
        return Some(location.to_string());
    }
    if location.starts_with('/') && !location.starts_with("//") {
        let rest = from.strip_prefix("https://")?;
        let host = rest.split('/').next()?;
        return Some(format!("https://{host}{location}"));
    }
    None
}

/// The URL is https, and every address its host has is a public one.
fn check_public(url: &str) -> Result<(), String> {
    use std::net::ToSocketAddrs;
    let uri: ureq::http::Uri = url.parse().map_err(|_| "not a web address".to_string())?;
    if uri.scheme_str() != Some("https") {
        return Err("not https".into());
    }
    let host = uri.host().ok_or("no host")?.trim_start_matches('[').trim_end_matches(']');
    let addrs: Vec<_> = (host, uri.port_u16().unwrap_or(443)).to_socket_addrs().map_err(|e| e.to_string())?.collect();
    if addrs.is_empty() || addrs.iter().any(|a| !is_public(a.ip())) {
        return Err("an address on the local network".into());
    }
    Ok(())
}

fn is_public(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_unspecified()
                || v4.is_documentation()
                || v4.is_multicast()
                || a == 0
                || a >= 240
                || (a == 100 && (b & 0xc0) == 64)) // carrier-grade NAT, 100.64.0.0/10
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public(IpAddr::V4(v4));
            }
            let first = v6.segments()[0];
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (first & 0xfe00) == 0xfc00 // unique local, fc00::/7
                || (first & 0xffc0) == 0xfe80) // link-local, fe80::/10
        }
    }
}

impl BytesLoader for HttpLoader {
    fn id(&self) -> &str {
        Self::ID
    }

    fn load(&self, ctx: &egui::Context, uri: &str) -> BytesLoadResult {
        if !(uri.starts_with("https://") || uri.starts_with("http://")) {
            return Err(LoadError::NotSupported);
        }
        let mut cache = self.cache.lock();
        match cache.get(uri) {
            Some(Poll::Ready(Ok((bytes, mime)))) => {
                Ok(BytesPoll::Ready { size: None, bytes: Bytes::Shared(bytes.clone()), mime: mime.clone() })
            }
            Some(Poll::Ready(Err(e))) => Err(LoadError::Loading(e.clone())),
            Some(Poll::Pending) => Ok(BytesPoll::Pending { size: None }),
            None => {
                cache.insert(uri.to_owned(), Poll::Pending);
                drop(cache);
                let (uri, cache, ctx) = (uri.to_owned(), self.cache.clone(), ctx.clone());
                std::thread::spawn(move || {
                    let result = fetch(&uri);
                    // Not if it was forgotten meanwhile.
                    let stored = match cache.lock().get_mut(&uri) {
                        Some(entry) => {
                            *entry = Poll::Ready(result);
                            true
                        }
                        None => false,
                    };
                    // Never with the cache locked (egui's loaders lock the context too).
                    if stored {
                        ctx.request_repaint();
                    }
                });
                Ok(BytesPoll::Pending { size: None })
            }
        }
    }

    fn forget(&self, uri: &str) {
        self.cache.lock().remove(uri);
    }

    fn forget_all(&self) {
        self.cache.lock().clear();
    }

    fn byte_size(&self) -> usize {
        self.cache
            .lock()
            .values()
            .map(|entry| match entry {
                Poll::Ready(Ok((bytes, _))) => bytes.len(),
                Poll::Ready(Err(e)) => e.len(),
                Poll::Pending => 0,
            })
            .sum()
    }

    fn has_pending(&self) -> bool {
        self.cache.lock().values().any(Poll::is_pending)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore] // needs the network
    fn fetches_a_thumbnail() {
        let (bytes, mime) = fetch("https://i.ytimg.com/vi/jNQXAC9IVRw/hqdefault.jpg").unwrap();
        assert_eq!(mime.as_deref(), Some("image/jpeg"));
        assert!(image::load_from_memory(&bytes).is_ok());
    }

    #[test]
    fn never_asks_the_local_network() {
        for url in [
            "https://127.0.0.1/x.jpg",
            "https://localhost/x.jpg",
            "https://192.168.1.1/admin",
            "https://10.0.0.5/x.jpg",
            "https://172.16.3.4/x.jpg",
            "https://169.254.169.254/latest/meta-data",
            "https://100.64.1.1/x.jpg",
            "https://[::1]/x.jpg",
            "https://[fe80::1]/x.jpg",
            "https://[fd00::1]/x.jpg",
            "https://[::ffff:192.168.1.1]/x.jpg",
            "http://8.8.8.8/x.jpg",
        ] {
            assert!(check_public(url).is_err(), "{url}");
        }
        assert!(check_public("https://8.8.8.8/x.jpg").is_ok());
        assert!(fetch("http://127.0.0.1/x.jpg").is_err(), "upgraded to https, still refused");
    }

    #[test]
    fn follows_redirects_only_to_https() {
        assert_eq!(redirect_target("https://a.test/x", "/y.jpg").as_deref(), Some("https://a.test/y.jpg"));
        assert_eq!(redirect_target("https://a.test/x", "https://b.test/y.jpg").as_deref(), Some("https://b.test/y.jpg"));
        assert_eq!(redirect_target("https://a.test/x", "http://b.test/y.jpg"), None);
        assert_eq!(redirect_target("https://a.test/x", "//b.test/y.jpg"), None);
        assert_eq!(redirect_target("https://a.test/x", "file:///etc/passwd"), None);
    }
}
