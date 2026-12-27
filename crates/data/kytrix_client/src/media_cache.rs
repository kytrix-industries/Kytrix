use std::{
    collections::VecDeque,
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use ahash::AHashMap;
use bytes::Bytes;
use http::{
    HeaderMap, HeaderValue, StatusCode,
    header::{ACCEPT_ENCODING, CONTENT_TYPE},
};
use kytrix_model::error::KytrixError;
use parking_lot::Mutex as SyncMutex;
use sha2::{Digest, Sha256};
use smol_str::{SmolStr, format_smolstr};
use tokio::{
    fs::{self, File},
    io::AsyncWriteExt,
    sync::{Mutex, watch},
};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    http::{HostAllowlist, HttpProfile},
    hub::TransportHub,
    proxy::router::RouteKey,
};
use url::Url;
use uuid::Uuid;

const RENAME_MAX_RETRIES: usize = 3;
const RENAME_RETRY_DELAY: Duration = Duration::from_millis(5);

pub(crate) fn has_raw_userinfo(raw: &str) -> bool {
    let after_scheme = raw.split_once("://").map_or("", |(_, rest)| rest);
    let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    authority.contains('@')
}

pub(crate) fn has_control_char(value: &str) -> bool {
    if value.is_ascii() {
        value.bytes().any(|b| b < 0x20 || b == 0x7f)
    } else {
        value.chars().any(char::is_control)
    }
}

pub(crate) fn has_clean_raw_url(raw: &str) -> bool {
    !raw.is_empty() && raw == raw.trim() && !has_control_char(raw) && !has_raw_userinfo(raw)
}

pub(crate) fn is_allowed_media_content_type(headers: &HeaderMap) -> bool {
    let Some(val) = headers.get(CONTENT_TYPE) else {
        return true;
    };
    let Ok(raw) = val.to_str() else {
        return false;
    };
    let mime = raw.split(';').next().unwrap_or("").trim();
    if mime.is_empty() {
        return true;
    }
    let bytes = mime.as_bytes();
    (bytes.len() >= 6
        && (bytes[..6].eq_ignore_ascii_case(b"image/")
            || bytes[..6].eq_ignore_ascii_case(b"video/")))
        || mime.eq_ignore_ascii_case("application/octet-stream")
        || mime.eq_ignore_ascii_case("binary/octet-stream")
}

pub(crate) fn cache_key_for(url: &str) -> SmolStr {
    let digest = Sha256::digest(url.as_bytes());
    let mut hex_buf = [0u8; 64];
    let _ = const_hex::encode_to_slice(digest, &mut hex_buf);
    SmolStr::new(std::str::from_utf8(&hex_buf).expect("hex is ascii"))
}

#[cfg(test)]
pub(crate) fn cache_path_for(cache_dir: &Path, url: &str) -> PathBuf {
    let key = cache_key_for(url);
    cache_dir.join(key.as_str())
}

pub(crate) fn validate_media_body(
    body: &Bytes,
    expected_content_length: Option<u64>,
) -> Result<(), KytrixError> {
    if body.is_empty() {
        return Err(KytrixError::Protocol {
            reason: SmolStr::new_static("empty media response body"),
        });
    }
    if let Some(expected) = expected_content_length
        && expected != body.len() as u64
    {
        return Err(KytrixError::Protocol {
            reason: SmolStr::new_static("media content length mismatch"),
        });
    }
    Ok(())
}

pub(crate) fn check_media_http_status(status: StatusCode, label: &str) -> Result<(), KytrixError> {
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
            reason: format_smolstr!("unexpected {label} status {}", status.as_u16()),
        })
    }
}

pub(crate) fn map_media_transport_error(err: TransportError) -> KytrixError {
    match err {
        TransportError::Cancelled => KytrixError::Cancelled,
        TransportError::Closed => KytrixError::Closed,
        TransportError::ResponseBodyTooLarge { .. } => KytrixError::Protocol {
            reason: SmolStr::new_static("media response body exceeds limit"),
        },
        TransportError::RedirectLimit { .. }
        | TransportError::RedirectMissingLocation
        | TransportError::RedirectMalformedLocation { .. }
        | TransportError::RedirectDisallowedScheme { .. }
        | TransportError::RedirectDowngrade
        | TransportError::RedirectDisallowedHost { .. } => KytrixError::Protocol {
            reason: SmolStr::new_static("invalid media redirect"),
        },
        other if other.is_timeout() => KytrixError::Timeout,
        other => KytrixError::Network {
            reason: SmolStr::new(other.to_string()),
        },
    }
}

pub(crate) struct DiskMediaPolicy {
    pub route_key: RouteKey,
    pub label: &'static str,
    pub max_url_bytes: usize,
    pub overall_deadline: Duration,
    pub max_body_bytes: usize,
    pub max_redirects: usize,
    pub max_cache_files: usize,
    pub max_cache_bytes: u64,
    pub url_allowlist: HostAllowlist,
}

struct CacheEntry {
    len: u64,
    touch_seq: u64,
}

struct CacheIndex {
    entries: AHashMap<SmolStr, CacheEntry>,
    lru_order: VecDeque<(SmolStr, u64)>,
    total_bytes: u64,
    next_seq: u64,
}

impl CacheIndex {
    fn from_scanned(mut scanned: Vec<(SmolStr, u64, SystemTime)>) -> Self {
        scanned.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| a.0.cmp(&b.0)));
        let mut entries = AHashMap::with_capacity(scanned.len());
        let mut lru_order = VecDeque::with_capacity(scanned.len());
        let mut total_bytes = 0u64;
        let mut next_seq = 0u64;
        for (name, len, _) in scanned {
            next_seq += 1;
            total_bytes = total_bytes.saturating_add(len);
            lru_order.push_back((name.clone(), next_seq));
            entries.insert(
                name,
                CacheEntry {
                    len,
                    touch_seq: next_seq,
                },
            );
        }
        Self {
            entries,
            lru_order,
            total_bytes,
            next_seq,
        }
    }

    fn touch(&mut self, name: &str) {
        if let Some(entry) = self.entries.get_mut(name) {
            self.next_seq = self.next_seq.wrapping_add(1);
            entry.touch_seq = self.next_seq;
            self.lru_order
                .push_back((SmolStr::new(name), self.next_seq));
            self.maybe_compact();
        }
    }

    fn record_write(&mut self, name: SmolStr, len: u64) {
        self.next_seq = self.next_seq.wrapping_add(1);
        let seq = self.next_seq;
        if let Some(existing) = self.entries.get_mut(&name) {
            self.total_bytes = self
                .total_bytes
                .saturating_sub(existing.len)
                .saturating_add(len);
            existing.len = len;
            existing.touch_seq = seq;
        } else {
            self.total_bytes = self.total_bytes.saturating_add(len);
            self.entries.insert(
                name.clone(),
                CacheEntry {
                    len,
                    touch_seq: seq,
                },
            );
        }
        self.lru_order.push_back((name, seq));
        self.maybe_compact();
    }

    fn remove(&mut self, name: &str) {
        if let Some(removed) = self.entries.remove(name) {
            self.total_bytes = self.total_bytes.saturating_sub(removed.len);
        }
    }

    fn needs_eviction(&self, max_files: usize, max_bytes: u64) -> bool {
        self.entries.len() > max_files || self.total_bytes > max_bytes
    }

    fn pop_next_victim(&mut self, keep_name: &str) -> Option<(SmolStr, u64)> {
        while let Some((name, seq)) = self.lru_order.pop_front() {
            let Some(entry) = self.entries.get(&name) else {
                continue;
            };
            if entry.touch_seq != seq {
                continue;
            }
            if name.as_str() == keep_name {
                self.lru_order.push_back((name, seq));
                if self.entries.len() <= 1 {
                    return None;
                }
                continue;
            }
            return Some((name, seq));
        }
        None
    }

    fn requeue_front(&mut self, item: (SmolStr, u64)) {
        self.lru_order.push_front(item);
    }

    fn maybe_compact(&mut self) {
        if self.lru_order.len() > self.entries.len().saturating_mul(4).saturating_add(64) {
            let entries = &self.entries;
            self.lru_order
                .retain(|(name, seq)| entries.get(name).is_some_and(|e| e.touch_seq == *seq));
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

struct TempFileGuard {
    path: Option<PathBuf>,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.take()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            handle.spawn(async move {
                let _ = fs::remove_file(path).await;
            });
        }
    }
}

pub(crate) struct DiskMediaCache {
    transport: Arc<TransportHub>,
    cache_dir: PathBuf,
    policy: DiskMediaPolicy,
    hop_allow: HostAllowlist,
    cache_lock: Mutex<()>,
    index: SyncMutex<Option<CacheIndex>>,
    in_flight: SyncMutex<AHashMap<SmolStr, InFlightSlot>>,
}

impl DiskMediaCache {
    pub(crate) fn new(
        transport: Arc<TransportHub>,
        cache_dir: PathBuf,
        policy: DiskMediaPolicy,
    ) -> Self {
        let validator = Arc::clone(&policy.url_allowlist);
        let max_url_bytes = policy.max_url_bytes;
        let hop_allow: HostAllowlist = Arc::new(move |u: &Url| {
            let raw = u.as_str();
            raw.len() <= max_url_bytes && has_clean_raw_url(raw) && validator(u)
        });
        Self {
            transport,
            cache_dir,
            policy,
            hop_allow,
            cache_lock: Mutex::new(()),
            index: SyncMutex::new(None),
            in_flight: SyncMutex::new(AHashMap::new()),
        }
    }

    pub(crate) fn cache_dir(&self) -> &Path {
        self.cache_dir.as_path()
    }

    fn validate_url(&self, raw: &str) -> Result<Url, KytrixError> {
        let label = self.policy.label;
        if raw.len() > self.policy.max_url_bytes {
            return Err(KytrixError::InvalidArgument {
                reason: format_smolstr!("{label} url exceeds length limit"),
            });
        }
        if !has_clean_raw_url(raw) {
            return Err(KytrixError::InvalidArgument {
                reason: format_smolstr!("disallowed {label} url"),
            });
        }
        let parsed = Url::parse(raw).map_err(|_| KytrixError::InvalidArgument {
            reason: format_smolstr!("malformed {label} url"),
        })?;
        if !(self.policy.url_allowlist)(&parsed) {
            return Err(KytrixError::InvalidArgument {
                reason: format_smolstr!("disallowed {label} url"),
            });
        }
        Ok(parsed)
    }

    pub(crate) async fn fetch(
        &self,
        raw_url: &str,
        bypass_cache: bool,
        cancel: &CancellationToken,
    ) -> Result<Bytes, KytrixError> {
        let parsed = self.validate_url(raw_url)?;
        if cancel.is_cancelled() {
            return Err(KytrixError::Cancelled);
        }

        let canonical_url = SmolStr::new(parsed.as_str());
        let file_key = cache_key_for(canonical_url.as_str());
        let cache_path = self.cache_dir.join(file_key.as_str());

        if !bypass_cache && let Some(cached) = self.try_read_cached(&file_key, &cache_path).await {
            return Ok(cached);
        }

        loop {
            enum Role {
                Leader(InFlightSlot),
                Waiter(watch::Receiver<Option<Result<Bytes, KytrixError>>>),
            }
            let role = {
                let mut map = self.in_flight.lock();
                if let Some(existing) = map.get(&canonical_url) {
                    Role::Waiter(existing.subscribe())
                } else {
                    let (tx, _rx) = watch::channel(None);
                    map.insert(canonical_url.clone(), tx.clone());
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
                        key: canonical_url.clone(),
                        tx,
                        done: false,
                    };
                    let res = self
                        .fetch_and_store(parsed.clone(), &cache_path, cancel)
                        .await;
                    if matches!(res, Err(KytrixError::Cancelled)) && cancel.is_cancelled() {
                        return Err(KytrixError::Cancelled);
                    }
                    guard.finish(res.clone());
                    return res;
                }
            }
        }
    }

    async fn try_read_cached(&self, file_key: &str, cache_path: &Path) -> Option<Bytes> {
        let meta = fs::metadata(cache_path).await.ok()?;
        if !meta.is_file() {
            return None;
        }
        let len = meta.len();
        if len == 0 || len > self.policy.max_body_bytes as u64 {
            let _ = fs::remove_file(cache_path).await;
            if let Some(idx) = self.index.lock().as_mut() {
                idx.remove(file_key);
            }
            return None;
        }
        let cached = fs::read(cache_path).await.ok()?;
        if cached.is_empty() || cached.len() > self.policy.max_body_bytes {
            let _ = fs::remove_file(cache_path).await;
            if let Some(idx) = self.index.lock().as_mut() {
                idx.remove(file_key);
            }
            return None;
        }
        if let Some(idx) = self.index.lock().as_mut() {
            idx.touch(file_key);
        }
        Some(Bytes::from(cached))
    }

    async fn fetch_and_store(
        &self,
        parsed: Url,
        cache_path: &Path,
        cancel: &CancellationToken,
    ) -> Result<Bytes, KytrixError> {
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));

        let profile = HttpProfile {
            max_redirects: self.policy.max_redirects,
            max_body_bytes: self.policy.max_body_bytes,
            ..HttpProfile::media()
        };

        let started = Instant::now();
        let bytes = tokio::time::timeout(self.policy.overall_deadline, async {
            let response = self
                .transport
                .http()
                .get_with_redirects(
                    &self.policy.route_key,
                    parsed,
                    profile,
                    headers,
                    Some(&self.hop_allow),
                    cancel,
                )
                .await
                .map_err(map_media_transport_error)?;

            check_media_http_status(response.status, self.policy.label)?;
            if !is_allowed_media_content_type(response.headers()) {
                return Err(KytrixError::Protocol {
                    reason: SmolStr::new_static("unexpected media content-type"),
                });
            }
            let expected_len = response.content_length();
            let body = response
                .read_bytes_limited(self.policy.max_body_bytes, cancel)
                .await
                .map_err(map_media_transport_error)?;
            validate_media_body(&body, expected_len)?;
            Ok::<Bytes, KytrixError>(body)
        })
        .await
        .map_err(|_| KytrixError::Timeout)??;

        let remaining = self
            .policy
            .overall_deadline
            .saturating_sub(started.elapsed());
        if !cancel.is_cancelled() && !remaining.is_zero() {
            let _ = tokio::select! {
                biased;
                _ = cancel.cancelled() => Ok(Ok(())),
                res = tokio::time::timeout(remaining, self.store_cached(cache_path, &bytes)) => res,
            };
        }

        Ok(bytes)
    }

    pub(crate) async fn store_cached(&self, target: &Path, data: &[u8]) -> io::Result<()> {
        fs::create_dir_all(&self.cache_dir).await?;
        let tmp = self.cache_dir.join(format!("{}.tmp", Uuid::new_v4()));
        let mut guard = TempFileGuard::new(tmp.clone());

        let mut file = File::create(&tmp).await?;
        file.write_all(data).await?;
        file.flush().await?;
        drop(file);

        let _lock = self.cache_lock.lock().await;
        rename_with_windows_retry(&tmp, target).await?;
        guard.disarm();

        self.ensure_index_hydrated_locked().await?;

        let keep_name = target
            .file_name()
            .and_then(|n| n.to_str())
            .map(SmolStr::new)
            .unwrap_or_default();
        if !keep_name.is_empty()
            && let Some(idx) = self.index.lock().as_mut()
        {
            idx.record_write(keep_name.clone(), data.len() as u64);
        }

        self.evict_overflow_locked(keep_name.as_str()).await;
        Ok(())
    }

    pub(crate) async fn evict(&self, raw_url: &str) {
        let canonical = Url::parse(raw_url)
            .ok()
            .map(|u| SmolStr::new(u.as_str()))
            .unwrap_or_else(|| SmolStr::new(raw_url));
        let file_key = cache_key_for(canonical.as_str());
        let path = self.cache_dir.join(file_key.as_str());
        let _lock = self.cache_lock.lock().await;
        let removed = match fs::remove_file(&path).await {
            Ok(()) => true,
            Err(err) if err.kind() == io::ErrorKind::NotFound => true,
            Err(_) => false,
        };
        if removed && let Some(idx) = self.index.lock().as_mut() {
            idx.remove(file_key.as_str());
        }
    }

    async fn ensure_index_hydrated_locked(&self) -> io::Result<()> {
        if self.index.lock().is_some() {
            return Ok(());
        }
        let mut read_dir = fs::read_dir(&self.cache_dir).await?;
        let mut scanned = Vec::new();
        while let Ok(Some(entry)) = read_dir.next_entry().await {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("tmp") {
                let _ = fs::remove_file(&path).await;
                continue;
            }
            if let Some(meta) = entry.metadata().await.ok().filter(|m| m.is_file())
                && let Some(name) = path.file_name().and_then(|n| n.to_str())
            {
                let modified = meta.modified().unwrap_or(UNIX_EPOCH);
                scanned.push((SmolStr::new(name), meta.len(), modified));
            }
        }
        let hydrated = CacheIndex::from_scanned(scanned);
        *self.index.lock() = Some(hydrated);
        Ok(())
    }

    async fn evict_overflow_locked(&self, keep_name: &str) {
        let mut deferred = Vec::new();
        loop {
            let next_victim = {
                let mut guard = self.index.lock();
                let Some(idx) = guard.as_mut() else {
                    break;
                };
                if !idx.needs_eviction(self.policy.max_cache_files, self.policy.max_cache_bytes) {
                    break;
                }
                idx.pop_next_victim(keep_name)
            };
            let Some((victim_name, victim_seq)) = next_victim else {
                break;
            };
            let victim_path = self.cache_dir.join(victim_name.as_str());
            match fs::remove_file(&victim_path).await {
                Ok(()) => {
                    if let Some(idx) = self.index.lock().as_mut() {
                        idx.remove(victim_name.as_str());
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    if let Some(idx) = self.index.lock().as_mut() {
                        idx.remove(victim_name.as_str());
                    }
                }
                Err(_) => {
                    deferred.push((victim_name, victim_seq));
                }
            }
        }
        if !deferred.is_empty()
            && let Some(idx) = self.index.lock().as_mut()
        {
            for item in deferred.into_iter().rev() {
                idx.requeue_front(item);
            }
        }
    }
}

async fn rename_with_windows_retry(tmp: &Path, target: &Path) -> io::Result<()> {
    for attempt in 0..=RENAME_MAX_RETRIES {
        match fs::rename(tmp, target).await {
            Ok(()) => return Ok(()),
            Err(err)
                if err.kind() == io::ErrorKind::PermissionDenied
                    && attempt < RENAME_MAX_RETRIES =>
            {
                if fs::metadata(target).await.is_ok_and(|m| m.is_dir()) {
                    return Err(err);
                }
                tokio::time::sleep(RENAME_RETRY_DELAY).await;
            }
            Err(err) => return Err(err),
        }
    }
    unreachable!("rename retry loop returns on last attempt")
}
