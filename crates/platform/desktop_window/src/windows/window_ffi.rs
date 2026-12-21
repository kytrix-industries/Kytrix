use std::path::PathBuf;

use windows::{
    Win32::{
        Foundation::HWND,
        Graphics::Dwm::DwmFlush,
        System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree},
        UI::{
            Shell::{
                Common::COMDLG_FILTERSPEC, FILEOPENDIALOGOPTIONS, FOS_FILEMUSTEXIST,
                FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FileOpenDialog, IFileOpenDialog,
                SIGDN_FILESYSPATH,
            },
            WindowsAndMessaging::{CW_USEDEFAULT, SHOW_WINDOW_CMD, ShowWindow, WINDOW_EX_STYLE},
        },
    },
    core::PCWSTR,
};

use super::{chrome::apply_window_cloak, window::ComStaGuard};
use crate::file_dialog::{OpenFileDialogSpec, prepare_windows_dialog_args};

pub(crate) fn real_show_window(hwnd: HWND, cmd: SHOW_WINDOW_CMD) {
    unsafe {
        let _ = ShowWindow(hwnd, cmd);
    }
}

pub(crate) fn default_create_config() -> (WINDOW_EX_STYLE, i32, i32) {
    (WINDOW_EX_STYLE::default(), CW_USEDEFAULT, CW_USEDEFAULT)
}

pub(crate) fn noop_post_create(_hwnd: HWND) {}

pub(crate) fn real_reveal_window(hwnd: HWND) {
    apply_window_cloak(hwnd, false);
}

pub(crate) fn real_first_reveal_flush() {
    unsafe {
        let _ = DwmFlush();
    }
}

pub fn open_file_dialog(spec: &OpenFileDialogSpec) -> Option<PathBuf> {
    let args = prepare_windows_dialog_args(spec);
    let _com_sta = ComStaGuard::enter();
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
        let opts = dialog.GetOptions().unwrap_or(FILEOPENDIALOGOPTIONS(0));
        let _ = dialog.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST | FOS_NOCHANGEDIR);
        if let Some(title) = args.title_wide.as_deref() {
            let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));
        }
        if let (Some(name), Some(pattern)) = (
            args.filter_name_wide.as_deref(),
            args.filter_spec_wide.as_deref(),
        ) {
            let filters = [COMDLG_FILTERSPEC {
                pszName: PCWSTR(name.as_ptr()),
                pszSpec: PCWSTR(pattern.as_ptr()),
            }];
            let _ = dialog.SetFileTypes(&filters);
        }
        dialog.Show(None).ok()?;
        let item = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let selected = pwstr.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(pwstr.as_ptr().cast()));
        selected
    }
}
