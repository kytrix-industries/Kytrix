use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

use serde::{Serialize, de::DeserializeOwned};
use smol_str::SmolStr;
use tempfile::NamedTempFile;

use crate::error::ConfigError;

pub const MAX_CONFIG_BYTES: usize = 4 * 1024 * 1024;
const MAX_CORRUPT_BACKUPS: u16 = 1000;
const WINDOWS_PERSIST_RETRIES: u32 = 5;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecoveryInfo {
    pub backup_path: PathBuf,
    pub reason: SmolStr,
}

fn map_io(path: &Path, source: io::Error) -> ConfigError {
    ConfigError::Io {
        path: path.to_path_buf(),
        source,
    }
}

pub fn save_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), ConfigError> {
    let parent = parent_dir(path);
    let mut tmp = fs::create_dir_all(parent)
        .and_then(|()| NamedTempFile::new_in(parent))
        .map_err(|source| map_io(path, source))?;
    {
        let mut writer = io::BufWriter::new(tmp.as_file_mut());
        serde_json::to_writer_pretty(&mut writer, value).map_err(ConfigError::Json)?;
        writer
            .write_all(b"\n")
            .and_then(|()| writer.flush())
            .map_err(|source| map_io(path, source))?;
    }
    tmp.as_file()
        .sync_all()
        .and_then(|()| persist_with_retry(tmp, path))
        .map_err(|source| map_io(path, source))?;
    sync_parent_dir(parent);
    Ok(())
}

pub fn load_or_recover<T: Default + Serialize + DeserializeOwned>(
    path: &Path,
) -> Result<(T, Option<RecoveryInfo>), ConfigError> {
    load_or_recover_validated(path, |_| Ok(()))
}

pub fn load_or_recover_validated<T, F>(
    path: &Path,
    validate: F,
) -> Result<(T, Option<RecoveryInfo>), ConfigError>
where
    T: Default + Serialize + DeserializeOwned,
    F: FnOnce(&T) -> Result<(), ConfigError>,
{
    read_optional_file(path, MAX_CONFIG_BYTES).and_then(|maybe_bytes| match maybe_bytes {
        None => Ok((T::default(), None)),
        Some(bytes) => decode_or_recover(path, &bytes, validate),
    })
}

fn decode_or_recover<T, F>(
    path: &Path,
    bytes: &[u8],
    validate: F,
) -> Result<(T, Option<RecoveryInfo>), ConfigError>
where
    T: Default + Serialize + DeserializeOwned,
    F: FnOnce(&T) -> Result<(), ConfigError>,
{
    let failure_reason = match serde_json::from_slice::<T>(bytes) {
        Ok(value) => match validate(&value) {
            Ok(()) => return Ok((value, None)),
            Err(err) => SmolStr::new(err.to_string()),
        },
        Err(err) => SmolStr::new(err.to_string()),
    };

    let default_value = T::default();
    let info = recover_corrupt_file(path, failure_reason, &default_value, MAX_CORRUPT_BACKUPS)?;
    Ok((default_value, Some(info)))
}

pub(crate) fn read_optional_file(
    path: &Path,
    max_bytes: usize,
) -> Result<Option<Vec<u8>>, ConfigError> {
    let bytes = match read_capped_io(path, max_bytes) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(map_io(path, source)),
    };
    Ok(Some(bytes))
}

fn read_capped_io(path: &Path, max_bytes: usize) -> io::Result<Vec<u8>> {
    let file = File::open(path)?;
    let mut bytes = Vec::new();
    let cap = (max_bytes as u64).saturating_add(1);
    file.take(cap).read_to_end(&mut bytes)?;
    if bytes.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("config file exceeds maximum size of {max_bytes} bytes"),
        ));
    }
    Ok(bytes)
}

pub(crate) fn parent_dir(path: &Path) -> &Path {
    match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    }
}

pub(crate) fn is_transient_sharing_error(err: &io::Error) -> bool {
    matches!(err.raw_os_error(), Some(5 | 32))
}

pub(crate) fn retry_sharing_io<S, F>(mut state: S, max_retries: u32, mut op: F) -> io::Result<()>
where
    F: FnMut(S) -> Result<(), (S, io::Error)>,
{
    let mut attempt = 0u32;
    loop {
        match op(state) {
            Ok(()) => return Ok(()),
            Err((returned, err)) => {
                if attempt < max_retries && is_transient_sharing_error(&err) {
                    state = returned;
                    let delay_ms = 2u64 << attempt;
                    attempt += 1;
                    thread::sleep(Duration::from_millis(delay_ms));
                    continue;
                }
                return Err(err);
            }
        }
    }
}

fn persist_with_retry(tmp: NamedTempFile, path: &Path) -> io::Result<()> {
    let retries = if cfg!(windows) {
        WINDOWS_PERSIST_RETRIES
    } else {
        0
    };
    retry_sharing_io(tmp, retries, |file| {
        file.persist(path)
            .map(|_| ())
            .map_err(|e| (e.file, e.error))
    })
}

#[cfg(unix)]
fn sync_parent_dir(parent: &Path) {
    if let Ok(dir) = File::open(parent) {
        let _ = dir.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_parent_dir(_parent: &Path) {}

pub(crate) fn copy_backup_exclusive(src: &Path, dst: &Path) -> io::Result<()> {
    let mut input = File::open(src)?;
    let mut output = OpenOptions::new().write(true).create_new(true).open(dst)?;
    io::copy(&mut input, &mut output)?;
    output.sync_all()
}

pub(crate) fn create_backup_file(path: &Path, max_attempts: u16) -> Result<PathBuf, ConfigError> {
    for index in 1..=max_attempts {
        let mut raw = path.as_os_str().to_os_string();
        raw.push(format!(".corrupt-{index}.bak"));
        let candidate = PathBuf::from(raw);
        let res = fs::hard_link(path, &candidate).or_else(|err| {
            if matches!(
                err.kind(),
                io::ErrorKind::AlreadyExists | io::ErrorKind::NotFound
            ) {
                Err(err)
            } else {
                copy_backup_exclusive(path, &candidate)
            }
        });
        match res {
            Ok(()) => {
                sync_parent_dir(parent_dir(&candidate));
                return Ok(candidate);
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(source) => return Err(map_io(path, source)),
        }
    }
    Err(map_io(
        path,
        io::Error::new(
            io::ErrorKind::AlreadyExists,
            "exhausted corrupt backup slots",
        ),
    ))
}

pub(crate) fn recover_corrupt_file<T: Serialize>(
    path: &Path,
    reason: SmolStr,
    default_value: &T,
    max_attempts: u16,
) -> Result<RecoveryInfo, ConfigError> {
    let backup_path = create_backup_file(path, max_attempts)?;
    save_atomic(path, default_value).map(|()| RecoveryInfo {
        backup_path,
        reason,
    })
}
