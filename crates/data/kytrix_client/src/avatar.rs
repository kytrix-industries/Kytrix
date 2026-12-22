use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use ahash::AHashMap;
use bytes::Bytes;
use data_core::download::BoxFuture;
use futures::TryFutureExt;
use http::{HeaderMap, HeaderValue, StatusCode, header::ACCEPT_ENCODING};
use kytrix_model::{error::KytrixError, ports::MediaStore};
use parking_lot::Mutex as SyncMutex;
use smol_str::{SmolStr, format_smolstr};
use tokio::{
    fs::{self, File},
    io::AsyncWriteExt,
    sync::{Mutex, watch},
};
use tokio_util::sync::CancellationToken;
use transport::{
    http::{HostAllowlist, HttpProfile},
    hub::TransportHub,
};
use url::Url;
use uuid::Uuid;

use crate::{
    endpoints::ROUTE_KEY_ACCOUNT,
    media::{
        cache_path_for, evict_lru_locked, map_media_transport_error, touch_mtime,
        validate_media_body,
    },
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

fn has_raw_userinfo(raw: &str) -> bool {
    let after_scheme = raw.split_once("://").map_or("", |(_, rest)| rest);
    let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    authority.contains('@')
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

type InFlightSlot = watch::Sender<Option<Result<Bytes, KytrixError>>>;

struct InFlightGuard<'a> {
    map: &'a SyncMutex<AHashMap<SmolStr, InFlightSlot>>,
    key: SmolStr,
    tx: InFlightSlot,
    done: bool,
}

impl InFlightGuard<'_> {
    fn remove_entry(&self) {
        let mut map = self.map.lock();
        if let Some(current) = map.get(&self.key)
            && current.same_channel(&self.tx)
        {
            map.remove(&self.key);
        }
    }

    fn finish(mut self, result: Result<Bytes, KytrixError>) {
        self.remove_entry();
        let _ = self.tx.send(Some(result));
        self.done = true;
    }
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        if !self.done {
            self.remove_entry();
        }
    }
}

pub struct AvatarMediaStore {
    transport: Arc<TransportHub>,
    cache_dir: PathBuf,
    config: AvatarStoreConfig,
    cache_lock: Mutex<()>,
    in_flight: SyncMutex<AHashMap<SmolStr, InFlightSlot>>,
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
            transport,
            cache_dir,
            config,
            cache_lock: Mutex::new(()),
            in_flight: SyncMutex::new(AHashMap::new()),
        }
    }

    pub fn cache_dir(&self) -> &Path {
        self.cache_dir.as_path()
    }

    fn validate_url(&self, raw: &str) -> Result<Url, KytrixError> {
        if raw.len() > MAX_AVATAR_URL_BYTES {
            return Err(KytrixError::InvalidArgument {
                reason: SmolStr::new_static("avatar url exceeds length limit"),
            });
        }
        if has_raw_userinfo(raw) {
            return Err(KytrixError::InvalidArgument {
                reason: SmolStr::new_static("disallowed avatar url"),
            });
        }
        let parsed = Url::parse(raw).map_err(|_| KytrixError::InvalidArgument {
            reason: SmolStr::new_static("malformed avatar url"),
        })?;
        if !(self.config.url_allowlist)(&parsed) {
            return Err(KytrixError::InvalidArgument {
                reason: SmolStr::new_static("disallowed avatar url"),
            });
        }
        Ok(parsed)
    }

    async fn fetch_inner(
        &self,
        url: &str,
        bypass_cache: bool,
        cancel: &CancellationToken,
    ) -> Result<Bytes, KytrixError> {
        let _ = self.validate_url(url)?;
        if cancel.is_cancelled() {
            return Err(KytrixError::Cancelled);
        }

        let cache_path = cache_path_for(&self.cache_dir, url);
        if !bypass_cache
            && let Ok(cached) = fs::read(&cache_path).await
            && !cached.is_empty()
        {
            let _ = touch_mtime(&cache_path).await;
            return Ok(Bytes::from(cached));
        }

        let key = SmolStr::new(url);
        loop {
            enum Role {
                Leader(InFlightSlot),
                Waiter(watch::Receiver<Option<Result<Bytes, KytrixError>>>),
            }
            let role = {
                let mut map = self.in_flight.lock();
                if let Some(existing) = map.get(&key) {
                    Role::Waiter(existing.subscribe())
                } else {
                    let (tx, _rx) = watch::channel(None);
                    map.insert(key.clone(), tx.clone());
                    Role::Leader(tx)
                }
            };

            match role {
                Role::Waiter(mut rx) => {
                    let wait_res = tokio::select! {
                        biased;
                        _ = cancel.cancelled() => return Err(KytrixError::Cancelled),
                        res = rx.wait_for(|v| v.is_some()) => res,
                    };
                    if let Ok(wait_guard) = wait_res
                        && let Some(res) = wait_guard.as_ref()
                    {
                        return res.clone();
                    }
                }
                Role::Leader(tx) => {
                    let guard = InFlightGuard {
                        map: &self.in_flight,
                        key: key.clone(),
                        tx,
                        done: false,
                    };
                    let res = self.fetch_and_store(url, &cache_path, cancel).await;
                    if matches!(res, Err(KytrixError::Cancelled)) && cancel.is_cancelled() {
                        return Err(KytrixError::Cancelled);
                    }
                    guard.finish(res.clone());
                    return res;
                }
            }
        }
    }

    async fn fetch_and_store(
        &self,
        url: &str,
        cache_path: &Path,
        cancel: &CancellationToken,
    ) -> Result<Bytes, KytrixError> {
        let parsed = self.validate_url(url)?;
        let validator = Arc::clone(&self.config.url_allowlist);
        let hop_allow: HostAllowlist = Arc::new(move |u: &Url| {
            u.as_str().len() <= MAX_AVATAR_URL_BYTES
                && !has_raw_userinfo(u.as_str())
                && validator(u)
        });

        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));

        let profile = HttpProfile {
            max_redirects: self.config.max_redirects,
            max_body_bytes: self.config.max_body_bytes,
            ..HttpProfile::media()
        };

        let bytes = tokio::time::timeout(self.config.overall_deadline, async {
            let response = self
                .transport
                .http()
                .get_with_redirects(
                    &ROUTE_KEY_ACCOUNT,
                    parsed,
                    profile,
                    headers,
                    Some(&hop_allow),
                    cancel,
                )
                .await
                .map_err(map_media_transport_error)?;

            check_avatar_status(response.status)?;
            let expected_len = response.content_length();
            let body = response
                .read_bytes_limited(self.config.max_body_bytes, cancel)
                .await
                .map_err(map_media_transport_error)?;
            validate_media_body(&body, expected_len)?;
            Ok::<Bytes, KytrixError>(body)
        })
        .await
        .map_err(|_| KytrixError::Timeout)??;

        let _ = self.store_cached(cache_path, &bytes).await;
        Ok(bytes)
    }

    pub(crate) async fn store_cached(&self, target: &Path, data: &[u8]) -> io::Result<()> {
        let _guard = self.cache_lock.lock().await;
        let tmp = self.cache_dir.join(format!("{}.tmp", Uuid::new_v4()));
        let write_result = fs::create_dir_all(&self.cache_dir)
            .and_then(|()| File::create(&tmp))
            .and_then(|mut file| async move {
                let wrote = file.write_all(data).await;
                let synced = file.sync_all().await;
                wrote.and(synced)
            })
            .and_then(|()| fs::rename(&tmp, target))
            .await;
        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp).await;
            return Err(err);
        }
        evict_lru_locked(
            &self.cache_dir,
            target,
            self.config.max_cache_files,
            self.config.max_cache_bytes,
        )
        .await
    }
}

impl MediaStore for AvatarMediaStore {
    fn fetch<'a>(
        &'a self,
        url: &'a str,
        bypass_cache: bool,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Bytes, KytrixError>> {
        Box::pin(self.fetch_inner(url, bypass_cache, cancel))
    }

    fn evict<'a>(&'a self, url: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let _guard = self.cache_lock.lock().await;
            let path = cache_path_for(&self.cache_dir, url);
            let _ = fs::remove_file(path).await;
        })
    }
}

pub(crate) fn check_avatar_status(status: StatusCode) -> Result<(), KytrixError> {
    if status == StatusCode::OK {
        Ok(())
    } else if status == StatusCode::NOT_FOUND {
        Err(KytrixError::NotFound)
    } else if status == StatusCode::TOO_MANY_REQUESTS {
        Err(KytrixError::RateLimited)
    } else if status.is_server_error() {
        Err(KytrixError::UpstreamUnavailable)
    } else {
        Err(KytrixError::Protocol {
            reason: format_smolstr!("unexpected avatar status {}", status.as_u16()),
        })
    }
}
