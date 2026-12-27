#[cfg(test)]
use std::io;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use bytes::Bytes;
use data_core::download::BoxFuture;
#[cfg(test)]
use http::StatusCode;
use kytrix_model::{error::KytrixError, ports::MediaStore};
use tokio_util::sync::CancellationToken;
use transport::{http::HostAllowlist, hub::TransportHub};
use url::Url;

#[cfg(test)]
use crate::media_cache::check_media_http_status;
use crate::{
    endpoints::ROUTE_KEY_ACCOUNT,
    media_cache::{DiskMediaCache, DiskMediaPolicy},
};

pub const MAX_AVATAR_URL_BYTES: usize = 2_048;
pub const MAX_AVATAR_BODY_BYTES: usize = 2 * 1024 * 1024;
pub const DEFAULT_AVATAR_OVERALL_DEADLINE: Duration = Duration::from_secs(10);
pub const DEFAULT_AVATAR_MAX_REDIRECTS: usize = 3;
pub const DEFAULT_AVATAR_MAX_FILES: usize = 64;
pub const DEFAULT_AVATAR_MAX_BYTES: u64 = 16 * 1024 * 1024;

pub fn default_avatar_cache_dir() -> PathBuf {
    config::paths::cache_dir().join("kytrix").join("avatars")
}

fn host_matches_subdomain(host: &str, domain: &str) -> bool {
    host.len() > domain.len() + 1
        && host.ends_with(domain)
        && host.as_bytes()[host.len() - domain.len() - 1] == b'.'
}

fn is_allowed_avatar_host(host: &str) -> bool {
    matches!(
        host,
        "avatars.githubusercontent.com"
            | "cdn.discordapp.com"
            | "t.me"
            | "pbs.twimg.com"
            | "abs.twimg.com"
    ) || host_matches_subdomain(host, "googleusercontent.com")
        || host_matches_subdomain(host, "telesco.pe")
        || host_matches_subdomain(host, "cdn-telegram.org")
        || host_matches_subdomain(host, "microsoft.com")
        || host_matches_subdomain(host, "live.com")
}

pub fn is_allowed_avatar_url(url: &Url) -> bool {
    url.as_str().len() <= MAX_AVATAR_URL_BYTES
        && url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && url.host_str().is_some_and(is_allowed_avatar_host)
}

#[derive(Clone)]
pub struct AvatarStoreConfig {
    pub overall_deadline: Duration,
    pub max_body_bytes: usize,
    pub max_redirects: usize,
    pub max_cache_files: usize,
    pub max_cache_bytes: u64,
    pub url_allowlist: HostAllowlist,
}

impl Default for AvatarStoreConfig {
    fn default() -> Self {
        Self {
            overall_deadline: DEFAULT_AVATAR_OVERALL_DEADLINE,
            max_body_bytes: MAX_AVATAR_BODY_BYTES,
            max_redirects: DEFAULT_AVATAR_MAX_REDIRECTS,
            max_cache_files: DEFAULT_AVATAR_MAX_FILES,
            max_cache_bytes: DEFAULT_AVATAR_MAX_BYTES,
            url_allowlist: Arc::new(is_allowed_avatar_url),
        }
    }
}

pub struct AvatarMediaStore {
    cache: DiskMediaCache,
}

impl AvatarMediaStore {
    pub fn new(transport: Arc<TransportHub>) -> Self {
        Self::with_cache_dir(transport, default_avatar_cache_dir())
    }

    pub fn with_cache_dir(transport: Arc<TransportHub>, cache_dir: PathBuf) -> Self {
        Self::with_config(transport, cache_dir, AvatarStoreConfig::default())
    }

    pub fn with_config(
        transport: Arc<TransportHub>,
        cache_dir: PathBuf,
        config: AvatarStoreConfig,
    ) -> Self {
        Self {
            cache: DiskMediaCache::new(
                transport,
                cache_dir,
                DiskMediaPolicy {
                    route_key: ROUTE_KEY_ACCOUNT,
                    label: "avatar",
                    max_url_bytes: MAX_AVATAR_URL_BYTES,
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

impl MediaStore for AvatarMediaStore {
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

#[cfg(test)]
pub(crate) fn check_avatar_status(status: StatusCode) -> Result<(), KytrixError> {
    check_media_http_status(status, "avatar")
}
