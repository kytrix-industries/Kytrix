use std::{fmt, future::Future, pin::Pin, sync::Arc};

use ahash::AHashMap;
use parking_lot::RwLock;
use platform_keyring::{api::Keyring, error::KeyringError, native::NativeKeyring};
use smol_str::{SmolStr, format_smolstr};
use tokio::runtime::Handle;
use zeroize::Zeroizing;

use crate::error::SecretError;

pub const MAX_SECRET_BYTES: usize = 4096;
pub const KEYRING_CHUNK_BYTES: usize = 1024;
pub const DEFAULT_KEYRING_SERVICE: &str = "xyz.kytrix.desktop";

const CHUNK_MANIFEST_PREFIX: &str = "\x1ekytrix:chunked:v1:";
const MAX_CHUNKS: usize = 5;
const MAX_KEY_SEGMENT_LEN: usize = 128;

pub type SecretFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, SecretError>> + Send + 'a>>;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum SecretKey {
    KytrixOAuth,
    ProxyPassword(SmolStr),
    VenueCredential { venue: SmolStr, slot: SmolStr },
}

impl SecretKey {
    pub fn storage_key(&self) -> SmolStr {
        match self {
            Self::KytrixOAuth => SmolStr::new_static("oauth"),
            Self::ProxyPassword(name) => format_smolstr!("proxy:{name}"),
            Self::VenueCredential { venue, slot } => format_smolstr!("venue:{venue}:{slot}"),
        }
    }

    pub fn validated_storage_key(&self) -> Result<SmolStr, SecretError> {
        match self {
            Self::KytrixOAuth => Ok(SmolStr::new_static("oauth")),
            Self::ProxyPassword(name) => {
                validate_key_segment("proxy", name.as_str())?;
                Ok(format_smolstr!("proxy:{name}"))
            }
            Self::VenueCredential { venue, slot } => {
                validate_key_segment("venue", venue.as_str())?;
                validate_key_segment("slot", slot.as_str())?;
                Ok(format_smolstr!("venue:{venue}:{slot}"))
            }
        }
    }
}

fn validate_key_segment(kind: &str, segment: &str) -> Result<(), SecretError> {
    if segment.is_empty() || segment.len() > MAX_KEY_SEGMENT_LEN {
        return Err(SecretError::InvalidKey {
            reason: format_smolstr!("{kind} segment length out of bounds"),
        });
    }
    if !segment
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(SecretError::InvalidKey {
            reason: format_smolstr!("{kind} segment contains forbidden characters"),
        });
    }
    Ok(())
}

pub trait SecretStore: Send + Sync {
    fn get(&self, key: &SecretKey) -> SecretFuture<'_, Option<Zeroizing<String>>>;
    fn set(&self, key: &SecretKey, value: Zeroizing<String>) -> SecretFuture<'_, ()>;
    fn delete(&self, key: &SecretKey) -> SecretFuture<'_, ()>;
}

#[derive(Default)]
pub struct InMemorySecretStore {
    entries: RwLock<AHashMap<SmolStr, Zeroizing<String>>>,
}

impl InMemorySecretStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl fmt::Debug for InMemorySecretStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self.entries.read().len();
        f.debug_struct("InMemorySecretStore")
            .field("count", &count)
            .finish()
    }
}

impl SecretStore for InMemorySecretStore {
    fn get(&self, key: &SecretKey) -> SecretFuture<'_, Option<Zeroizing<String>>> {
        let key = key.clone();
        Box::pin(async move {
            let storage_key = key.validated_storage_key()?;
            Ok(self.entries.read().get(&storage_key).cloned())
        })
    }

    fn set(&self, key: &SecretKey, value: Zeroizing<String>) -> SecretFuture<'_, ()> {
        let key = key.clone();
        Box::pin(async move {
            let storage_key = key.validated_storage_key()?;
            validate_secret_size(value.as_str())?;
            self.entries.write().insert(storage_key, value);
            Ok(())
        })
    }

    fn delete(&self, key: &SecretKey) -> SecretFuture<'_, ()> {
        let key = key.clone();
        Box::pin(async move {
            let storage_key = key.validated_storage_key()?;
            self.entries.write().remove(&storage_key);
            Ok(())
        })
    }
}

pub struct KeyringSecretStore<B: Keyring = NativeKeyring> {
    backend: Arc<B>,
    service: SmolStr,
    handle: Handle,
}

impl KeyringSecretStore<NativeKeyring> {
    pub fn new(handle: Handle) -> Self {
        Self::with_service(handle, SmolStr::new_static(DEFAULT_KEYRING_SERVICE))
    }

    pub fn with_service(handle: Handle, service: impl Into<SmolStr>) -> Self {
        Self::with_backend(handle, Arc::new(NativeKeyring::default()), service)
    }
}

impl<B: Keyring> KeyringSecretStore<B> {
    pub fn with_backend(handle: Handle, backend: Arc<B>, service: impl Into<SmolStr>) -> Self {
        Self {
            backend,
            service: service.into(),
            handle,
        }
    }

    pub fn service(&self) -> &str {
        self.service.as_str()
    }
}

impl<B: Keyring> fmt::Debug for KeyringSecretStore<B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyringSecretStore")
            .field("service", &self.service)
            .finish()
    }
}

impl<B: Keyring> SecretStore for KeyringSecretStore<B> {
    fn get(&self, key: &SecretKey) -> SecretFuture<'_, Option<Zeroizing<String>>> {
        let backend = Arc::clone(&self.backend);
        let service = self.service.clone();
        let key = key.clone();
        let handle = self.handle.clone();
        Box::pin(async move {
            let account = key.validated_storage_key()?;
            handle
                .spawn_blocking(move || keyring_get_chunked(backend.as_ref(), &service, &account))
                .await?
        })
    }

    fn set(&self, key: &SecretKey, value: Zeroizing<String>) -> SecretFuture<'_, ()> {
        let backend = Arc::clone(&self.backend);
        let service = self.service.clone();
        let key = key.clone();
        let handle = self.handle.clone();
        Box::pin(async move {
            let account = key.validated_storage_key()?;
            validate_secret_size(value.as_str())?;
            handle
                .spawn_blocking(move || {
                    keyring_set_chunked(backend.as_ref(), &service, &account, value)
                })
                .await?
        })
    }

    fn delete(&self, key: &SecretKey) -> SecretFuture<'_, ()> {
        let backend = Arc::clone(&self.backend);
        let service = self.service.clone();
        let key = key.clone();
        let handle = self.handle.clone();
        Box::pin(async move {
            let account = key.validated_storage_key()?;
            handle
                .spawn_blocking(move || {
                    keyring_delete_chunked(backend.as_ref(), &service, &account)
                })
                .await?
        })
    }
}

fn chunk_account(base: &str, idx: usize) -> SmolStr {
    format_smolstr!("{base}#{idx}")
}

fn parse_chunk_count(raw: &str) -> Option<usize> {
    let rest = raw.strip_prefix(CHUNK_MANIFEST_PREFIX)?;
    let count = rest.parse::<usize>().ok()?;
    (1..=MAX_CHUNKS).contains(&count).then_some(count)
}

fn split_utf8_chunks(value: &str) -> Vec<&str> {
    let mut chunks = Vec::with_capacity(value.len().div_ceil(KEYRING_CHUNK_BYTES).max(1));
    let mut cursor = 0usize;
    while cursor < value.len() {
        let mut end = (cursor + KEYRING_CHUNK_BYTES).min(value.len());
        while !value.is_char_boundary(end) {
            end -= 1;
        }
        chunks.push(&value[cursor..end]);
        cursor = end;
    }
    chunks
}

fn cleanup_trailing_chunks<B: Keyring>(backend: &B, service: &str, account: &str, start: usize) {
    for idx in start..MAX_CHUNKS {
        let sub = chunk_account(account, idx);
        match backend.get(service, &sub) {
            Ok(Some(_)) => {
                let _ = backend.delete(service, &sub);
            }
            _ => break,
        }
    }
}

fn keyring_get_chunked<B: Keyring>(
    backend: &B,
    service: &str,
    account: &str,
) -> Result<Option<Zeroizing<String>>, SecretError> {
    let Some(primary) = backend.get(service, account)? else {
        return Ok(None);
    };
    let Some(chunk_count) = parse_chunk_count(primary.as_str()) else {
        return Ok(Some(primary));
    };
    let mut assembled = Zeroizing::new(String::with_capacity(chunk_count * KEYRING_CHUNK_BYTES));
    for idx in 0..chunk_count {
        let sub = chunk_account(account, idx);
        let Some(part) = backend.get(service, &sub)? else {
            return Err(SecretError::Io {
                reason: format_smolstr!("missing secret chunk {idx} of {chunk_count}"),
            });
        };
        assembled.push_str(part.as_str());
    }
    Ok(Some(assembled))
}

fn keyring_set_chunked<B: Keyring>(
    backend: &B,
    service: &str,
    account: &str,
    value: Zeroizing<String>,
) -> Result<(), SecretError> {
    if value.len() <= KEYRING_CHUNK_BYTES && !value.starts_with(CHUNK_MANIFEST_PREFIX) {
        backend.set(service, account, value)?;
        cleanup_trailing_chunks(backend, service, account, 0);
        return Ok(());
    }

    let chunks = split_utf8_chunks(value.as_str());
    let chunk_count = chunks.len();
    for (idx, chunk) in chunks.iter().enumerate() {
        let sub = chunk_account(account, idx);
        if let Err(err) = backend.set(service, &sub, Zeroizing::new((*chunk).to_owned())) {
            for rollback_idx in 0..idx {
                let _ = backend.delete(service, &chunk_account(account, rollback_idx));
            }
            return Err(err.into());
        }
    }

    let manifest = Zeroizing::new(format!("{CHUNK_MANIFEST_PREFIX}{chunk_count}"));
    if let Err(err) = backend.set(service, account, manifest) {
        for rollback_idx in 0..chunk_count {
            let _ = backend.delete(service, &chunk_account(account, rollback_idx));
        }
        return Err(err.into());
    }

    cleanup_trailing_chunks(backend, service, account, chunk_count);
    Ok(())
}

fn keyring_delete_chunked<B: Keyring>(
    backend: &B,
    service: &str,
    account: &str,
) -> Result<(), SecretError> {
    let chunk_count = backend
        .get(service, account)?
        .and_then(|v| parse_chunk_count(v.as_str()))
        .unwrap_or(0);
    backend.delete(service, account)?;
    for idx in 0..chunk_count {
        backend.delete(service, &chunk_account(account, idx))?;
    }
    Ok(())
}

impl From<KeyringError> for SecretError {
    fn from(err: KeyringError) -> Self {
        match err {
            KeyringError::Unavailable(reason) => Self::Unavailable { reason },
            KeyringError::Io(reason) => Self::Io { reason },
        }
    }
}

fn validate_secret_size(secret: &str) -> Result<(), SecretError> {
    let actual = secret.len();
    if actual > MAX_SECRET_BYTES {
        return Err(SecretError::TooLarge {
            actual,
            limit: MAX_SECRET_BYTES,
        });
    }
    Ok(())
}
