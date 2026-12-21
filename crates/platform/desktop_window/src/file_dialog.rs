use std::path::PathBuf;

use smol_str::SmolStr;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct OpenFileDialogSpec {
    pub title: SmolStr,
    pub allowed_extensions: Vec<SmolStr>,
}

impl OpenFileDialogSpec {
    pub fn new(title: impl Into<SmolStr>) -> Self {
        Self {
            title: title.into(),
            allowed_extensions: Vec::new(),
        }
    }

    pub fn with_extensions<I, S>(mut self, extensions: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<SmolStr>,
    {
        for extension in extensions {
            self.allowed_extensions.push(extension.into());
        }
        self
    }

    pub fn with_extension(mut self, extension: impl Into<SmolStr>) -> Self {
        self.allowed_extensions.push(extension.into());
        self
    }

    pub fn normalized_title(&self) -> Option<&str> {
        let trimmed = self.title.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    }

    pub fn normalized_extensions(&self) -> Vec<SmolStr> {
        let mut out = Vec::new();
        for raw in &self.allowed_extensions {
            let trimmed = raw.trim().trim_start_matches('*').trim_start_matches('.');
            if trimmed.is_empty() || !is_valid_extension(trimmed) {
                continue;
            }
            let lower = SmolStr::new(trimmed.to_ascii_lowercase());
            if !out.contains(&lower) {
                out.push(lower);
            }
        }
        out
    }

    pub fn windows_filter_spec(&self) -> Option<(String, String)> {
        let extensions = self.normalized_extensions();
        if extensions.is_empty() {
            return None;
        }
        let mut label_parts = Vec::with_capacity(extensions.len());
        let mut pattern_parts = Vec::with_capacity(extensions.len());
        for ext in extensions {
            let glob = format!("*.{ext}");
            label_parts.push(glob.clone());
            pattern_parts.push(glob);
        }
        let label = format!("Files ({})", label_parts.join(", "));
        let pattern = pattern_parts.join(";");
        Some((label, pattern))
    }

    pub fn space_separated_globs(&self) -> Option<String> {
        let extensions = self.normalized_extensions();
        if extensions.is_empty() {
            return None;
        }
        let globs: Vec<String> = extensions
            .into_iter()
            .map(|ext| format!("*.{ext}"))
            .collect();
        Some(globs.join(" "))
    }
}

fn is_valid_extension(ext: &str) -> bool {
    !ext.is_empty()
        && ext.len() <= 32
        && ext
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'+' || b == b'.')
        && !ext.ends_with('.')
        && !ext.contains("..")
}

pub fn normalize_selected_path(path: Option<PathBuf>) -> Option<PathBuf> {
    path.filter(|candidate| !candidate.as_os_str().is_empty())
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn encode_utf16_nul(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

#[cfg(any(target_os = "windows", test))]
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct WindowsFileDialogArgs {
    pub title_wide: Option<Vec<u16>>,
    pub filter_name_wide: Option<Vec<u16>>,
    pub filter_spec_wide: Option<Vec<u16>>,
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn prepare_windows_dialog_args(spec: &OpenFileDialogSpec) -> WindowsFileDialogArgs {
    let title_wide = spec.normalized_title().map(encode_utf16_nul);
    let (filter_name_wide, filter_spec_wide) = match spec.windows_filter_spec() {
        Some((label, pattern)) => (
            Some(encode_utf16_nul(&label)),
            Some(encode_utf16_nul(&pattern)),
        ),
        None => (None, None),
    };
    WindowsFileDialogArgs {
        title_wide,
        filter_name_wide,
        filter_spec_wide,
    }
}

pub fn open_file_dialog(spec: &OpenFileDialogSpec) -> Option<PathBuf> {
    open_file_dialog_with(spec, platform_open_file_dialog)
}

pub(crate) fn open_file_dialog_with(
    spec: &OpenFileDialogSpec,
    backend: impl FnOnce(&OpenFileDialogSpec) -> Option<PathBuf>,
) -> Option<PathBuf> {
    normalize_selected_path(backend(spec))
}

#[cfg(target_os = "windows")]
fn platform_open_file_dialog(spec: &OpenFileDialogSpec) -> Option<PathBuf> {
    crate::windows::window_ffi::open_file_dialog(spec)
}

#[cfg(target_os = "macos")]
fn platform_open_file_dialog(spec: &OpenFileDialogSpec) -> Option<PathBuf> {
    crate::macos::window_ffi::open_file_dialog(spec)
}

#[cfg(target_os = "linux")]
fn platform_open_file_dialog(spec: &OpenFileDialogSpec) -> Option<PathBuf> {
    crate::linux::file_dialog::open_file_dialog(spec)
}
