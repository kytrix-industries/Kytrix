#[cfg(test)]
use std::io;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use bytes::Bytes;
use data_core::download::BoxFuture;
use kytrix_model::{error::KytrixError, ports::MediaStore};
use tokio_util::sync::CancellationToken;
use transport::{http::HostAllowlist, hub::TransportHub};
use url::Url;

use crate::{
    endpoints::ROUTE_KEY_X_MEDIA,
    media_cache::{DiskMediaCache, DiskMediaPolicy},
};

pub const MAX_MEDIA_URL_BYTES: usize = 2_048;
pub const MAX_MEDIA_BODY_BYTES: usize = 32 * 1024 * 1024;
pub const DEFAULT_MEDIA_OVERALL_DEADLINE: Duration = Duration::from_secs(15);
pub const DEFAULT_MEDIA_MAX_FILES: usize = 512;
pub const DEFAULT_MEDIA_MAX_BYTES: u64 = 512 * 1024 * 1024;
pub const DEFAULT_MEDIA_MAX_REDIRECTS: usize = 4;

pub fn default_x_media_cache_dir() -> PathBuf {
    config::paths::cache_dir().join("kytrix").join("x")
}

pub fn is_allowed_x_media_url(url: &Url) -> bool {
    url.as_str().len() <= MAX_MEDIA_URL_BYTES
        && url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && matches!(url.host_str(), Some("pbs.twimg.com" | "video.twimg.com"))
}

#[derive(Clone)]
pub struct XMediaStoreConfig {
    pub overall_deadline: Duration,
    pub max_body_bytes: usize,
    pub max_redirects: usize,
    pub max_cache_files: usize,
    pub max_cache_bytes: u64,
    pub url_allowlist: HostAllowlist,
}

impl Default for XMediaStoreConfig {
    fn default() -> Self {
        Self {
            overall_deadline: DEFAULT_MEDIA_OVERALL_DEADLINE,
            max_body_bytes: MAX_MEDIA_BODY_BYTES,
            max_redirects: DEFAULT_MEDIA_MAX_REDIRECTS,
            max_cache_files: DEFAULT_MEDIA_MAX_FILES,
            max_cache_bytes: DEFAULT_MEDIA_MAX_BYTES,
            url_allowlist: Arc::new(is_allowed_x_media_url),
        }
    }
}

pub struct XMediaStore {
    cache: DiskMediaCache,
}

impl XMediaStore {
    pub fn new(transport: Arc<TransportHub>) -> Self {
        Self::with_cache_dir(transport, default_x_media_cache_dir())
    }

    pub fn with_cache_dir(transport: Arc<TransportHub>, cache_dir: PathBuf) -> Self {
        Self::with_config(transport, cache_dir, XMediaStoreConfig::default())
    }

    pub fn with_config(
        transport: Arc<TransportHub>,
        cache_dir: PathBuf,
        config: XMediaStoreConfig,
    ) -> Self {
        Self {
            cache: DiskMediaCache::new(
                transport,
                cache_dir,
                DiskMediaPolicy {
                    route_key: ROUTE_KEY_X_MEDIA,
                    label: "media",
                    max_url_bytes: MAX_MEDIA_URL_BYTES,
                    overall_deadline: config.overall_deadline,
                    max_body_bytes: config.max_body_bytes,
                    max_redirects: config.max_redirects,
                    max_cache_files: config.max_cache_files,
                    max_cache_bytes: config.max_cache_bytes,
                    url_allowlist: config.url_allowlist,
                },
            ),
        }
    }

    pub fn cache_dir(&self) -> &Path {
        self.cache.cache_dir()
    }

    #[cfg(test)]
    pub(crate) async fn store_cached(&self, target: &Path, data: &[u8]) -> io::Result<()> {
        self.cache.store_cached(target, data).await
    }
}

impl MediaStore for XMediaStore {
    fn fetch<'a>(
        &'a self,
        url: &'a str,
        bypass_cache: bool,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Bytes, KytrixError>> {
        Box::pin(self.cache.fetch(url, bypass_cache, cancel))
    }

    fn evict<'a>(&'a self, url: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(self.cache.evict(url))
    }
}
