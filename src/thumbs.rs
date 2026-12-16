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

fn fetch(uri: &str) -> Result<(Arc<[u8]>, Option<String>), String> {
    let mut resp = crate::util::http().get(uri).call().map_err(|e| format!("Couldn't load {uri}: {e}"))?;
    let mime = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).map(str::to_owned);
    let mut bytes = Vec::new();
    resp.body_mut()
        .with_config()
        .limit(MAX_BYTES)
        .reader()
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Couldn't load {uri}: {e}"))?;
    Ok((bytes.into(), mime))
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
    #[test]
    #[ignore] // needs the network
    fn fetches_a_thumbnail() {
        let (bytes, mime) = super::fetch("https://i.ytimg.com/vi/jNQXAC9IVRw/hqdefault.jpg").unwrap();
        assert_eq!(mime.as_deref(), Some("image/jpeg"));
        assert!(image::load_from_memory(&bytes).is_ok());
    }
}
