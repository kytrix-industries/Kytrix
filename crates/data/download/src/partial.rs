use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

pub fn partial_path(destination: &Path) -> Option<PathBuf> {
    append_suffix(destination, ".part")
}

pub fn partial_meta_path(destination: &Path) -> Option<PathBuf> {
    append_suffix(destination, ".part.meta")
}

fn append_suffix(destination: &Path, suffix: &str) -> Option<PathBuf> {
    let raw = destination.as_os_str().as_encoded_bytes();
    if raw.is_empty() || raw.ends_with(b"/") || raw.ends_with(b"\\") {
        return None;
    }
    let file_name = destination.file_name()?;
    let mut name = OsString::with_capacity(file_name.len() + suffix.len());
    name.push(file_name);
    name.push(suffix);
    Some(destination.with_file_name(name))
}
