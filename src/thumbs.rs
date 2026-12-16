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
/// https only, and never to a private, loopback or link-local address. That
/// is checked before each request (check_target), and again where the
/// connection is made (PublicOnly), so a name can't resolve to a public
/// address for one check and a private one for the request. Redirects are
/// followed here, one hop at a time, so each is checked too.
fn fetch(uri: &str) -> Result<(Arc<[u8]>, Option<String>), String> {
    let fail = |e: &dyn std::fmt::Display| format!("Couldn't load {uri}: {e}");
    // Most sites serve their http thumbnails over https too.
    let mut url = match uri.strip_prefix("http://") {
        Some(rest) => format!("https://{rest}"),
        None => uri.to_string(),
    };
    for _ in 0..4 {
        check_target(&url).map_err(|e| fail(&e))?;
        let mut resp = agent().get(&url).config().http_status_as_error(false).build().call().map_err(|e| fail(&e))?;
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

/// The thumbnails' own client: Grabber's settings, no redirects followed for
/// it, and PublicOnly resolving every address it connects to.
fn agent() -> &'static ureq::Agent {
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    AGENT.get_or_init(|| {
        let config = crate::util::http_config().max_redirects(0).build();
        ureq::Agent::with_parts(config, ureq::unversioned::transport::DefaultConnector::default(), PublicOnly::default())
    })
}

/// Before a request: https, and a host that isn't, or doesn't resolve to, a
/// non-public address. Through a proxy (HTTPS_PROXY…), Grabber's own resolver
/// never sees the site's name, the proxy looks it up: so this is the check
/// that counts then, as far as this machine's DNS can tell (a name only the
/// proxy can resolve goes through). A thumbnail on the proxy's own host is
/// refused, so PublicOnly's exception for the proxy covers only the proxy.
fn check_target(url: &str) -> Result<(), String> {
    use std::net::ToSocketAddrs;
    let uri: ureq::http::Uri = url.parse().map_err(|_| "not a web address".to_string())?;
    if uri.scheme_str() != Some("https") {
        return Err("not https".into());
    }
    let host = uri.host().ok_or("no host")?;
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare.parse::<std::net::IpAddr>() {
        return if is_public(ip) { Ok(()) } else { Err(format!("{host} is on the local network")) };
    }
    let config = agent().config();
    if config.proxy().is_some_and(|p| p.host().eq_ignore_ascii_case(bare)) {
        return Err(format!("{host} is the proxy's own address"));
    }
    if let Ok(addrs) = (bare, uri.port_u16().unwrap_or(443)).to_socket_addrs()
        && addrs.into_iter().any(|a| !is_public(a.ip()))
    {
        return Err(format!("{host} is on the local network"));
    }
    Ok(())
}

/// Resolves names as usual, then refuses any that has a non-public address,
/// except the proxy the user set up, host and port, which is theirs to reach.
/// (ureq's resolver API is "unversioned": Cargo.lock pins it.)
#[derive(Debug, Default)]
struct PublicOnly(ureq::unversioned::resolver::DefaultResolver);

impl ureq::unversioned::resolver::Resolver for PublicOnly {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        let addrs = self.0.resolve(uri, config, timeout)?;
        if !is_proxy_endpoint(config, uri) && addrs.iter().any(|a| !is_public(a.ip())) {
            return Err(ureq::Error::BadUri(format!("{} is on the local network", uri.host().unwrap_or("?"))));
        }
        Ok(addrs)
    }
}

/// The proxy the user set up, host and port: ureq resolves it with the
/// same resolver.
fn is_proxy_endpoint(config: &ureq::config::Config, uri: &ureq::http::Uri) -> bool {
    config.proxy().is_some_and(|p| {
        uri.host().is_some_and(|h| h.eq_ignore_ascii_case(p.host())) && uri.port_u16().unwrap_or(p.port()) == p.port()
    })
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

/// An address on the public internet. For IPv6, only global unicast
/// (2000::/3), less the ranges that are, or carry, something else.
fn is_public(ip: std::net::IpAddr) -> bool {
    use std::net::{IpAddr, Ipv4Addr};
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
                || (a == 100 && (b & 0xc0) == 64) // carrier-grade NAT, 100.64.0.0/10
                || (a == 192 && b == 0 && v4.octets()[2] == 0) // IETF, 192.0.0.0/24
                || (a == 198 && (b & 0xfe) == 18)) // benchmarking, 198.18.0.0/15
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            let embedded = |hi: u16, lo: u16| IpAddr::V4(Ipv4Addr::from(((hi as u32) << 16) | lo as u32));
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public(IpAddr::V4(v4)); // ::ffff:a.b.c.d
            }
            if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                return is_public(embedded(s[6], s[7])); // NAT64, 64:ff9b::/96
            }
            if s[0] == 0x2002 {
                return is_public(embedded(s[1], s[2])); // 6to4, 2002::/16
            }
            (s[0] & 0xe000) == 0x2000 // global unicast, 2000::/3
                && !(s[0] == 0x2001 && s[1] == 0) // Teredo, 2001::/32
                && !(s[0] == 0x2001 && s[1] == 0x0db8) // documentation, 2001:db8::/32
                && !(s[0] == 0x2001 && s[1] < 0x0200 && s[1] != 0) // IETF protocols, 2001::/23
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
    fn only_public_addresses() {
        for ip in [
            "127.0.0.1", "10.0.0.5", "172.16.3.4", "192.168.1.1", "169.254.169.254", "100.64.1.1", "0.0.0.0",
            "255.255.255.255", "224.0.0.1", "192.0.0.8", "198.18.0.1",
            "::1", "::", "fe80::1", "fd00::1", "fec0::1", "ff02::1",
            "::ffff:192.168.1.1", "::192.168.1.1", "64:ff9b::a00:1", "2002:c0a8:101::1",
            "2001:0:4136:e378::1", "2001:db8::1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["8.8.8.8", "142.250.180.14", "2a00:1450:4002:800::200e", "64:ff9b::808:808", "2002:808:808::1"] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn never_asks_the_local_network() {
        for url in ["https://127.0.0.1/x.jpg", "https://localhost/x.jpg", "https://[::1]/x.jpg", "http://127.0.0.1/x.jpg"] {
            let error = fetch(url).unwrap_err();
            assert!(error.contains("local network"), "{url}: {error}");
        }
    }

    #[test]
    fn checks_the_site_before_any_request() {
        for url in [
            "https://192.168.1.1/x.jpg",
            "https://[fd00::1]/x.jpg",
            "https://localhost/x.jpg",
            "http://8.8.8.8/x.jpg",
            "file:///etc/passwd",
        ] {
            assert!(check_target(url).is_err(), "{url}");
        }
        assert!(check_target("https://8.8.8.8/x.jpg").is_ok());
    }

    /// Through a proxy, the site's address is checked before the request,
    /// since the connection-time check sees only the proxy's.
    #[test]
    fn checks_the_site_behind_a_proxy_too() {
        let proxy = ureq::Proxy::new("http://127.0.0.1:3128").unwrap();
        let config = crate::util::http_config().proxy(Some(proxy)).build();
        let uri = |u: &str| u.parse::<ureq::http::Uri>().unwrap();
        // The proxy itself may be local: PublicOnly lets it through...
        assert!(is_proxy_endpoint(&config, &uri("http://127.0.0.1:3128")));
        // ...but not another port on that host, nor without a proxy...
        assert!(!is_proxy_endpoint(&config, &uri("https://127.0.0.1:8443")));
        assert!(!is_proxy_endpoint(&crate::util::http_config().proxy(None).build(), &uri("http://127.0.0.1:3128")));
        // ...and check_target refuses local sites whatever the proxy.
        assert!(check_target("https://127.0.0.1:3128/x.jpg").is_err());
        assert!(check_target("https://localhost/x.jpg").is_err());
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
