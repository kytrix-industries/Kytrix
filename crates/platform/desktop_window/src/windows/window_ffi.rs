use std::{mem::size_of, path::PathBuf};

use windows::{
    Win32::{
        Devices::Display::*,
        Foundation::{ERROR_SUCCESS, HWND, LUID},
        Graphics::{Dwm::DwmFlush, Gdi::*},
        System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree},
        UI::{
            Shell::{Common::COMDLG_FILTERSPEC, *},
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

pub(crate) fn monitor_handle_raw(hwnd: HWND) -> isize {
    unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) }.0 as isize
}

fn dc_get<T: Default>(
    ty: DISPLAYCONFIG_DEVICE_INFO_TYPE,
    aid: LUID,
    id: u32,
    hdr: impl FnOnce(&mut T) -> &mut DISPLAYCONFIG_DEVICE_INFO_HEADER,
) -> Option<T> {
    let mut pkt = T::default();
    let h = hdr(&mut pkt);
    *h = DISPLAYCONFIG_DEVICE_INFO_HEADER {
        r#type: ty,
        size: size_of::<T>() as u32,
        adapterId: aid,
        id,
    };
    (unsafe { DisplayConfigGetDeviceInfo(h) } == 0).then_some(pkt)
}

pub(crate) fn query_monitor_display_color_raw(hwnd: HWND) -> (isize, Option<(bool, u32)>) {
    let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let raw = hmon.0 as isize;
    let mut mi = MONITORINFOEXW::default();
    mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    if hmon.0.is_null() || !unsafe { GetMonitorInfoW(hmon, &mut mi.monitorInfo) }.as_bool() {
        return (raw, None);
    }
    let (mut np, mut nm) = (0u32, 0u32);
    let qdc = QDC_ONLY_ACTIVE_PATHS;
    if unsafe { GetDisplayConfigBufferSizes(qdc, &mut np, &mut nm) } != ERROR_SUCCESS || np == 0 {
        return (raw, None);
    }
    let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
    let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
    let (pp, mp) = (paths.as_mut_ptr(), modes.as_mut_ptr());
    if unsafe { QueryDisplayConfig(qdc, &mut np, pp, &mut nm, mp, None) } != ERROR_SUCCESS {
        return (raw, None);
    }
    fn cut(s: &[u16]) -> &[u16] {
        &s[..s.iter().position(|&c| c == 0).unwrap_or(s.len())]
    }
    let dev = cut(&mi.szDevice);
    let get_src = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
    let get_adv = DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO;
    let get_sdr = DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL;
    for p in &paths[..(np as usize).min(paths.len())] {
        let (sa, sid) = (p.sourceInfo.adapterId, p.sourceInfo.id);
        let src = dc_get::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>(get_src, sa, sid, |x| &mut x.header);
        if !src.is_some_and(|s| cut(&s.viewGdiDeviceName) == dev) {
            continue;
        }
        let (ta, tid) = (p.targetInfo.adapterId, p.targetInfo.id);
        let adv =
            dc_get::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>(get_adv, ta, tid, |x| &mut x.header)
                .is_some_and(|a| (unsafe { a.Anonymous.value } & 0b10) != 0);
        let lvl = dc_get::<DISPLAYCONFIG_SDR_WHITE_LEVEL>(get_sdr, ta, tid, |x| &mut x.header)
            .map_or(1000, |s| s.SDRWhiteLevel);
        return (raw, Some((adv, lvl)));
    }
    (raw, None)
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
