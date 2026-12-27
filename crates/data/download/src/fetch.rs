use std::{
    io::{self, SeekFrom},
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use data_core::download::{DownloadFailure, DownloadRequest};
use http::{
    HeaderMap, HeaderValue, StatusCode,
    header::{ACCEPT_ENCODING, CONTENT_RANGE, IF_RANGE, RANGE},
};
use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use smol_str::{SmolStr, format_smolstr};
use tokio::{
    fs::{File, OpenOptions},
    io::{AsyncReadExt, AsyncSeekExt, AsyncWrite, AsyncWriteExt},
    runtime::Handle,
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    http::{HttpProfile, HttpResponse},
    hub::TransportHub,
    proxy::router::RouteKey,
};

use crate::{
    partial::{partial_meta_path, partial_path},
    range::{extract_validator, parse_content_range, parse_retry_after},
};

pub const IO_BUFFER_SIZE: usize = 512 * 1024;
const UNKNOWN_TOTAL: u64 = u64::MAX;
const MAX_RETRY_AFTER_CAP: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct DownloadAttemptError {
    pub failure: DownloadFailure,
    pub retry_after: Option<Duration>,
}

impl From<DownloadFailure> for DownloadAttemptError {
    fn from(failure: DownloadFailure) -> Self {
        Self {
            failure,
            retry_after: None,
        }
    }
}

pub(crate) struct TransferProgress {
    downloaded: AtomicU64,
    total: AtomicU64,
    validator: Mutex<Option<SmolStr>>,
}

impl TransferProgress {
    pub(crate) fn new(downloaded: u64, total: Option<u64>, validator: Option<SmolStr>) -> Self {
        Self {
            downloaded: AtomicU64::new(downloaded),
            total: AtomicU64::new(total.unwrap_or(UNKNOWN_TOTAL)),
            validator: Mutex::new(validator),
        }
    }

    pub(crate) fn downloaded(&self) -> u64 {
        self.downloaded.load(Ordering::Acquire)
    }

    pub(crate) fn total(&self) -> Option<u64> {
        let raw = self.total.load(Ordering::Acquire);
        if raw == UNKNOWN_TOTAL {
            None
        } else {
            Some(raw)
        }
    }

    pub(crate) fn validator(&self) -> Option<SmolStr> {
        self.validator.lock().clone()
    }

    pub(crate) fn set_downloaded(&self, bytes: u64) {
        self.downloaded.store(bytes, Ordering::Release);
    }

    pub(crate) fn set_total(&self, total: Option<u64>) {
        self.total
            .store(total.unwrap_or(UNKNOWN_TOTAL), Ordering::Release);
    }

    pub(crate) fn set_validator(&self, validator: Option<SmolStr>) {
        *self.validator.lock() = validator;
    }
}

#[cfg(test)]
pub(crate) async fn execute_download(
    runtime: &Handle,
    transport: &TransportHub,
    request: &DownloadRequest,
    progress: &TransferProgress,
    cancel: &CancellationToken,
) -> Result<(), DownloadFailure> {
    execute_download_attempt(runtime, transport, request, progress, cancel)
        .await
        .map_err(|err| err.failure)
}

pub(crate) async fn execute_download_attempt(
    runtime: &Handle,
    transport: &TransportHub,
    request: &DownloadRequest,
    progress: &TransferProgress,
    cancel: &CancellationToken,
) -> Result<(), DownloadAttemptError> {
    let partial = partial_path(&request.destination).ok_or(DownloadFailure::InvalidDestination)?;
    let meta_path =
        partial_meta_path(&request.destination).ok_or(DownloadFailure::InvalidDestination)?;
    let max_bytes = request.max_bytes;
    if request.expected_size.is_some_and(|size| size > max_bytes) {
        return Err(DownloadFailure::TooLarge.into());
    }

    if tokio::fs::metadata(&request.destination)
        .await
        .is_ok_and(|meta| meta.is_dir())
    {
        return Err(DownloadFailure::Io.into());
    }

    ensure_parent_dir(&request.destination).await?;

    let mut existing_len = tokio::fs::metadata(&partial)
        .await
        .map(|meta| meta.len())
        .unwrap_or(0);
    let mut prior_validator = progress.validator();

    if existing_len > 0 && prior_validator.is_none() {
        match read_partial_meta(&meta_path).await {
            PartialMetaRead::Valid { url, validator } => {
                if url == request.url.as_str() {
                    prior_validator = Some(validator.clone());
                    progress.set_validator(Some(validator));
                } else {
                    reset_partial_files(&partial, &meta_path, progress).await;
                    existing_len = 0;
                }
            }
            PartialMetaRead::Invalid => {
                reset_partial_files(&partial, &meta_path, progress).await;
                existing_len = 0;
            }
            PartialMetaRead::Absent => {}
        }
    }

    if existing_len > max_bytes
        || request
            .expected_size
            .is_some_and(|expected| existing_len > expected)
    {
        reset_partial_files(&partial, &meta_path, progress).await;
        existing_len = 0;
        prior_validator = None;
    } else if existing_len > 0 && request.expected_size == Some(existing_len) {
        if let Some(expected_hash) = request.expected_sha256 {
            let mut file = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&partial)
                .await
                .map_err(io_failure)?;
            let mut hasher = Sha256::new();
            hash_existing_part(runtime, &mut file, existing_len, &mut hasher, cancel).await?;
            let actual: [u8; 32] = hasher.finalize().into();
            if actual == expected_hash {
                file.sync_data().await.map_err(io_failure)?;
                drop(file);
                progress.set_total(Some(existing_len));
                progress.set_downloaded(existing_len);
                finalize_partial(&partial, &meta_path, &request.destination).await?;
                return Ok(());
            }
        }
        reset_partial_files(&partial, &meta_path, progress).await;
        existing_len = 0;
        prior_validator = None;
    }

    progress.set_downloaded(existing_len);

    let headers = build_request_headers(existing_len, prior_validator.as_deref());
    let route_key = RouteKey::new(request.route_key.clone());
    let profile = HttpProfile::download(usize::try_from(max_bytes).unwrap_or(usize::MAX));

    let mut response = transport
        .http()
        .get_with_redirects(
            &route_key,
            request.url.clone(),
            profile,
            headers,
            None,
            cancel,
        )
        .await
        .map_err(map_transport_error)?;

    let mut checksum = request
        .expected_sha256
        .map(|expected| (Sha256::new(), expected));

    let (mut file, start_offset, required_final_size) = match response.status {
        StatusCode::OK => {
            if let Some(content_len) = response.content_length() {
                if content_len > max_bytes {
                    return Err(DownloadFailure::TooLarge.into());
                }
                if request
                    .expected_size
                    .is_some_and(|expected| content_len != expected)
                {
                    return Err(DownloadFailure::SizeMismatch.into());
                }
            }
            let next_validator = extract_validator(response.headers());
            progress.set_validator(next_validator.clone());
            progress.set_total(response.content_length().or(request.expected_size));
            progress.set_downloaded(0);
            sync_partial_meta(&meta_path, request.url.as_str(), next_validator.as_deref()).await;
            let file = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&partial)
                .await
                .map_err(io_failure)?;
            (file, 0, None)
        }
        StatusCode::PARTIAL_CONTENT => {
            let final_size = validate_partial_response(
                &response,
                existing_len,
                max_bytes,
                request.expected_size,
            )?;
            let resp_validator = extract_validator(response.headers());
            if let (Some(prev), Some(cur)) = (prior_validator.as_deref(), resp_validator.as_deref())
                && cur != prev
            {
                reset_partial_files(&partial, &meta_path, progress).await;
                return Err(DownloadFailure::RangeRejected.into());
            }
            if let Some(validator) = resp_validator {
                progress.set_validator(Some(validator.clone()));
                sync_partial_meta(&meta_path, request.url.as_str(), Some(validator.as_str())).await;
            }
            progress.set_total(Some(final_size));
            let file =
                open_partial_for_resume(runtime, &partial, existing_len, checksum.as_mut(), cancel)
                    .await?;
            (file, existing_len, Some(final_size))
        }
        StatusCode::RANGE_NOT_SATISFIABLE => {
            reset_partial_files(&partial, &meta_path, progress).await;
            return Err(DownloadFailure::RangeRejected.into());
        }
        status => {
            let retry_after = parse_retry_after(response.headers(), MAX_RETRY_AFTER_CAP);
            return Err(DownloadAttemptError {
                failure: DownloadFailure::HttpStatus(status.as_u16()),
                retry_after,
            });
        }
    };

    let stream_res = stream_response_body(
        runtime,
        &mut response,
        &mut file,
        start_offset,
        max_bytes,
        checksum.as_mut().map(|(hasher, _)| hasher),
        progress,
        cancel,
    )
    .await;

    let downloaded = match stream_res {
        Ok(downloaded) => downloaded,
        Err(DownloadFailure::TooLarge) => {
            drop(file);
            reset_partial_files(&partial, &meta_path, progress).await;
            return Err(DownloadFailure::TooLarge.into());
        }
        Err(failure) => return Err(failure.into()),
    };

    let size_mismatch = request
        .expected_size
        .is_some_and(|expected| downloaded != expected)
        || required_final_size.is_some_and(|expected| downloaded != expected);
    if size_mismatch {
        drop(file);
        reset_partial_files(&partial, &meta_path, progress).await;
        return Err(DownloadFailure::SizeMismatch.into());
    }

    if let Some((hasher, expected_hash)) = checksum {
        let actual: [u8; 32] = hasher.finalize().into();
        if actual != expected_hash {
            drop(file);
            reset_partial_files(&partial, &meta_path, progress).await;
            return Err(DownloadFailure::ChecksumMismatch.into());
        }
    }

    file.sync_data().await.map_err(io_failure)?;
    drop(file);

    finalize_partial(&partial, &meta_path, &request.destination).await?;
    Ok(())
}

enum PartialMetaRead {
    Absent,
    Invalid,
    Valid { url: SmolStr, validator: SmolStr },
}

async fn read_partial_meta(meta_path: &Path) -> PartialMetaRead {
    let raw = match tokio::fs::read_to_string(meta_path).await {
        Ok(raw) => raw,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return PartialMetaRead::Absent,
        Err(_) => return PartialMetaRead::Invalid,
    };
    let mut lines = raw.lines();
    let (Some(version), Some(url), Some(validator)) = (lines.next(), lines.next(), lines.next())
    else {
        return PartialMetaRead::Invalid;
    };
    if version != "v1" || url.is_empty() || validator.is_empty() || lines.next().is_some() {
        return PartialMetaRead::Invalid;
    }
    PartialMetaRead::Valid {
        url: SmolStr::new(url),
        validator: SmolStr::new(validator),
    }
}

async fn sync_partial_meta(meta_path: &Path, url: &str, validator: Option<&str>) {
    match validator {
        Some(tag) if !tag.contains('\n') && !tag.contains('\r') => {
            let content = format!("v1\n{url}\n{tag}\n");
            let _ = tokio::fs::write(meta_path, content.as_bytes()).await;
        }
        _ => {
            let _ = tokio::fs::remove_file(meta_path).await;
        }
    }
}

async fn reset_partial_files(partial: &Path, meta_path: &Path, progress: &TransferProgress) {
    let _ = tokio::fs::remove_file(partial).await;
    let _ = tokio::fs::remove_file(meta_path).await;
    progress.set_validator(None);
    progress.set_downloaded(0);
}

async fn finalize_partial(
    partial: &Path,
    meta_path: &Path,
    destination: &Path,
) -> Result<(), DownloadFailure> {
    rename_atomic_resilient(partial, destination).await?;
    let _ = tokio::fs::remove_file(meta_path).await;
    Ok(())
}

#[cfg(windows)]
async fn rename_atomic_resilient(from: &Path, to: &Path) -> Result<(), DownloadFailure> {
    const RETRY_DELAYS_MS: [u64; 5] = [10, 25, 50, 100, 200];
    let mut attempt_delays = RETRY_DELAYS_MS.iter().copied();
    loop {
        match tokio::fs::rename(from, to).await {
            Ok(()) => return Ok(()),
            Err(err) => {
                let retryable = err.kind() == io::ErrorKind::PermissionDenied
                    || matches!(err.raw_os_error(), Some(5 | 32));
                if !retryable {
                    return Err(io_failure(err));
                }
                let Some(delay_ms) = attempt_delays.next() else {
                    return Err(io_failure(err));
                };
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            }
        }
    }
}

#[cfg(not(windows))]
async fn rename_atomic_resilient(from: &Path, to: &Path) -> Result<(), DownloadFailure> {
    tokio::fs::rename(from, to).await.map_err(io_failure)
}

pub(crate) async fn ensure_parent_dir(destination: &Path) -> Result<(), DownloadFailure> {
    if let Some(parent) = destination.parent()
        && !parent.as_os_str().is_empty()
    {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(io_failure)?;
    }
    Ok(())
}

pub(crate) fn build_request_headers(offset: u64, validator: Option<&str>) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
    if offset > 0 {
        let range = format_smolstr!("bytes={offset}-");
        headers.extend(
            HeaderValue::from_str(range.as_str())
                .ok()
                .map(|value| (RANGE, value)),
        );
        if let Some(tag) = validator {
            headers.extend(
                HeaderValue::from_str(tag)
                    .ok()
                    .map(|value| (IF_RANGE, value)),
            );
        }
    }
    headers
}

fn validate_partial_response(
    response: &HttpResponse,
    offset: u64,
    max_bytes: u64,
    expected_size: Option<u64>,
) -> Result<u64, DownloadFailure> {
    if offset == 0 {
        return Err(DownloadFailure::RangeRejected);
    }
    let mut cr_iter = response.headers().get_all(CONTENT_RANGE).iter();
    let Some(cr_value) = cr_iter.next() else {
        return Err(DownloadFailure::RangeRejected);
    };
    if cr_iter.next().is_some() {
        return Err(DownloadFailure::RangeRejected);
    }
    let range = cr_value
        .to_str()
        .ok()
        .and_then(parse_content_range)
        .ok_or(DownloadFailure::RangeRejected)?;
    if range.start != offset {
        return Err(DownloadFailure::RangeRejected);
    }
    let range_len = range.end - range.start + 1;
    if let Some(content_len) = response.content_length()
        && content_len != range_len
    {
        return Err(DownloadFailure::RangeRejected);
    }
    let final_size = range.end + 1;
    if let Some(total) = range.total {
        if total > max_bytes {
            return Err(DownloadFailure::TooLarge);
        }
        if total != final_size {
            return Err(DownloadFailure::RangeRejected);
        }
    }
    if final_size > max_bytes {
        return Err(DownloadFailure::TooLarge);
    }
    if expected_size.is_some_and(|expected| final_size != expected) {
        return Err(DownloadFailure::SizeMismatch);
    }
    Ok(final_size)
}

pub(crate) async fn open_partial_for_resume(
    runtime: &Handle,
    partial: &Path,
    existing_len: u64,
    checksum: Option<&mut (Sha256, [u8; 32])>,
    cancel: &CancellationToken,
) -> Result<File, DownloadFailure> {
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(partial)
        .await
        .map_err(io_failure)?;
    let actual_len = file.metadata().await.map_err(io_failure)?.len();
    if actual_len < existing_len {
        return Err(DownloadFailure::SizeMismatch);
    }
    if actual_len > existing_len {
        file.set_len(existing_len).await.map_err(io_failure)?;
    }
    match checksum {
        Some((hasher, _)) => {
            hash_existing_part(runtime, &mut file, existing_len, hasher, cancel).await?;
        }
        None => {
            file.seek(SeekFrom::Start(existing_len))
                .await
                .map_err(io_failure)?;
        }
    }
    Ok(file)
}

pub(crate) async fn hash_existing_part(
    runtime: &Handle,
    file: &mut File,
    expected_len: u64,
    hasher: &mut Sha256,
    cancel: &CancellationToken,
) -> Result<(), DownloadFailure> {
    let mut remaining = expected_len;
    let buf_cap = (expected_len.min(IO_BUFFER_SIZE as u64) as usize).max(1);
    let mut active_buf = vec![0u8; buf_cap];
    let mut spare_buf = Vec::with_capacity(buf_cap);
    let mut owned_hasher = std::mem::take(hasher);
    let mut pending_hash: Option<JoinHandle<(Sha256, Vec<u8>)>> = None;

    let result = async {
        while remaining > 0 {
            if cancel.is_cancelled() {
                return Err(DownloadFailure::Cancelled);
            }
            let to_read = remaining.min(active_buf.len() as u64) as usize;
            let read = file
                .read(&mut active_buf[..to_read])
                .await
                .map_err(io_failure)?;
            if read == 0 {
                return Err(DownloadFailure::SizeMismatch);
            }
            if let Some(handle) = pending_hash.take() {
                let (h, mut recycled) = handle.await.map_err(|_| DownloadFailure::Io)?;
                owned_hasher = h;
                recycled.resize(buf_cap, 0);
                spare_buf = recycled;
            } else if spare_buf.len() != buf_cap {
                spare_buf.resize(buf_cap, 0);
            }
            let mut batch = std::mem::replace(&mut active_buf, std::mem::take(&mut spare_buf));
            batch.truncate(read);
            let h = std::mem::take(&mut owned_hasher);
            pending_hash = Some(runtime.spawn_blocking(move || {
                let mut hasher = h;
                hasher.update(&batch);
                (hasher, batch)
            }));
            remaining -= read as u64;
        }
        Ok(())
    }
    .await;

    if let Some(handle) = pending_hash
        && let Ok((h, _)) = handle.await
    {
        owned_hasher = h;
    }
    *hasher = owned_hasher;
    result
}

pub(crate) async fn stream_response_body<W: AsyncWrite + Unpin + Send>(
    runtime: &Handle,
    response: &mut HttpResponse,
    writer: &mut W,
    start_offset: u64,
    max_bytes: u64,
    mut hasher: Option<&mut Sha256>,
    progress: &TransferProgress,
    cancel: &CancellationToken,
) -> Result<u64, DownloadFailure> {
    let mut downloaded = start_offset;
    let mut active_buf = Vec::with_capacity(IO_BUFFER_SIZE);
    let mut spare_buf = Vec::with_capacity(if hasher.is_some() { IO_BUFFER_SIZE } else { 0 });
    let mut owned_hasher = hasher.as_ref().map(|_| Sha256::new());
    if let (Some(dst), Some(src)) = (&mut owned_hasher, hasher.as_deref_mut()) {
        *dst = std::mem::take(src);
    }
    let mut pending_hash: Option<JoinHandle<(Sha256, Vec<u8>)>> = None;

    let stream_outcome = async {
        loop {
            match response.next_chunk(cancel).await {
                Ok(Some(chunk)) => {
                    let next = downloaded.saturating_add(chunk.len() as u64);
                    if next > max_bytes {
                        return Err(DownloadFailure::TooLarge);
                    }
                    let mut slice = chunk.as_ref();
                    while !slice.is_empty() {
                        let space = IO_BUFFER_SIZE.saturating_sub(active_buf.len());
                        let take = slice.len().min(space);
                        active_buf.extend_from_slice(&slice[..take]);
                        slice = &slice[take..];
                        if active_buf.len() >= IO_BUFFER_SIZE {
                            flush_coalesced_buffer(
                                runtime,
                                writer,
                                &mut active_buf,
                                &mut spare_buf,
                                &mut owned_hasher,
                                &mut pending_hash,
                            )
                            .await?;
                        }
                    }
                    downloaded = next;
                    progress.set_downloaded(downloaded);
                }
                Ok(None) => {
                    if !active_buf.is_empty() {
                        flush_coalesced_buffer(
                            runtime,
                            writer,
                            &mut active_buf,
                            &mut spare_buf,
                            &mut owned_hasher,
                            &mut pending_hash,
                        )
                        .await?;
                    }
                    writer.flush().await.map_err(io_failure)?;
                    return Ok(downloaded);
                }
                Err(err) => {
                    if !active_buf.is_empty() {
                        let _ = writer.write_all(&active_buf).await;
                        active_buf.clear();
                    }
                    let _ = writer.flush().await;
                    return Err(map_transport_error(err));
                }
            }
        }
    }
    .await;

    if let Some(handle) = pending_hash
        && let Ok((h, _)) = handle.await
    {
        owned_hasher = Some(h);
    }
    if let (Some(dst), Some(src)) = (hasher, owned_hasher) {
        *dst = src;
    }

    stream_outcome
}

async fn flush_coalesced_buffer<W: AsyncWrite + Unpin + Send>(
    runtime: &Handle,
    writer: &mut W,
    active_buf: &mut Vec<u8>,
    spare_buf: &mut Vec<u8>,
    owned_hasher: &mut Option<Sha256>,
    pending_hash: &mut Option<JoinHandle<(Sha256, Vec<u8>)>>,
) -> Result<(), DownloadFailure> {
    writer.write_all(active_buf).await.map_err(io_failure)?;
    if owned_hasher.is_some() || pending_hash.is_some() {
        if let Some(handle) = pending_hash.take() {
            let (h, recycled) = handle.await.map_err(|_| DownloadFailure::Io)?;
            *owned_hasher = Some(h);
            *spare_buf = recycled;
        }
        let mut h = owned_hasher.take().unwrap_or_default();
        let mut batch = std::mem::replace(active_buf, std::mem::take(spare_buf));
        *pending_hash = Some(runtime.spawn_blocking(move || {
            h.update(&batch);
            batch.clear();
            (h, batch)
        }));
    } else {
        active_buf.clear();
    }
    Ok(())
}

pub(crate) fn map_transport_error(err: TransportError) -> DownloadFailure {
    match err {
        TransportError::InvalidProxy { .. } | TransportError::SystemProxy { .. } => {
            DownloadFailure::Proxy
        }
        TransportError::RedirectLimit { .. }
        | TransportError::RedirectMissingLocation
        | TransportError::RedirectMalformedLocation { .. }
        | TransportError::RedirectDisallowedScheme { .. }
        | TransportError::RedirectDowngrade
        | TransportError::RedirectDisallowedHost { .. } => DownloadFailure::Redirect,
        TransportError::ResponseBodyTooLarge { .. } => DownloadFailure::TooLarge,
        TransportError::Cancelled | TransportError::Closed => DownloadFailure::Cancelled,
        TransportError::ClientBuild { .. }
        | TransportError::Request { .. }
        | TransportError::ResponseRead { .. }
        | TransportError::InvalidWebSocketScheme { .. }
        | TransportError::WebSocketConnect { .. }
        | TransportError::WebSocketIo { .. }
        | TransportError::Probe { .. }
        | TransportError::InvalidProbeScheme { .. } => DownloadFailure::Network,
    }
}

fn io_failure(_: io::Error) -> DownloadFailure {
    DownloadFailure::Io
}

pub async fn bench_hash_existing_part_bytes(
    runtime: &Handle,
    path: &Path,
    len: u64,
) -> Result<[u8; 32], DownloadFailure> {
    let mut file = OpenOptions::new()
        .read(true)
        .open(path)
        .await
        .map_err(io_failure)?;
    let mut hasher = Sha256::new();
    let cancel = CancellationToken::new();
    hash_existing_part(runtime, &mut file, len, &mut hasher, &cancel).await?;
    Ok(hasher.finalize().into())
}

pub async fn bench_stream_write_and_sha256(
    runtime: &Handle,
    path: &Path,
    chunks: &[&[u8]],
) -> Result<[u8; 32], DownloadFailure> {
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
        .await
        .map_err(io_failure)?;
    let mut active_buf = Vec::with_capacity(IO_BUFFER_SIZE);
    let mut spare_buf = Vec::with_capacity(IO_BUFFER_SIZE);
    let mut owned_hasher = Some(Sha256::new());
    let mut pending_hash: Option<JoinHandle<(Sha256, Vec<u8>)>> = None;

    for chunk in chunks {
        let mut slice = *chunk;
        while !slice.is_empty() {
            let space = IO_BUFFER_SIZE.saturating_sub(active_buf.len());
            let take = slice.len().min(space);
            active_buf.extend_from_slice(&slice[..take]);
            slice = &slice[take..];
            if active_buf.len() >= IO_BUFFER_SIZE {
                flush_coalesced_buffer(
                    runtime,
                    &mut file,
                    &mut active_buf,
                    &mut spare_buf,
                    &mut owned_hasher,
                    &mut pending_hash,
                )
                .await?;
            }
        }
    }
    if !active_buf.is_empty() {
        flush_coalesced_buffer(
            runtime,
            &mut file,
            &mut active_buf,
            &mut spare_buf,
            &mut owned_hasher,
            &mut pending_hash,
        )
        .await?;
    }
    file.flush().await.map_err(io_failure)?;
    if let Some(handle) = pending_hash
        && let Ok((h, _)) = handle.await
    {
        owned_hasher = Some(h);
    }
    Ok(owned_hasher.unwrap_or_default().finalize().into())
}
