use std::{ffi::c_void, path::PathBuf};

use objc2::MainThreadOnly;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSModalResponseOK, NSOpenPanel, NSWindow,
};
use objc2_foundation::{MainThreadMarker, NSArray, NSPoint, NSString};
use smol_str::SmolStr;

use crate::file_dialog::OpenFileDialogSpec;

unsafe extern "C" {
    static _dispatch_main_q: u8;
    fn dispatch_sync_f(queue: *const u8, context: *mut c_void, work: extern "C" fn(*mut c_void));
}

struct OpenDialogCall<'a> {
    title: Option<&'a str>,
    extensions: &'a [SmolStr],
    result: Option<PathBuf>,
}

extern "C" fn run_open_panel_on_main(ctx: *mut c_void) {
    let call = unsafe { &mut *ctx.cast::<OpenDialogCall<'_>>() };
    let mtm = unsafe { MainThreadMarker::new_unchecked() };
    call.result = run_open_panel(mtm, call.title, call.extensions);
}

fn run_open_panel(
    mtm: MainThreadMarker,
    title: Option<&str>,
    extensions: &[SmolStr],
) -> Option<PathBuf> {
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setCanChooseFiles(true);
    panel.setCanChooseDirectories(false);
    panel.setAllowsMultipleSelection(false);
    if let Some(title) = title {
        let ns_title = NSString::from_str(title);
        panel.setTitle(Some(&ns_title));
    }
    if !extensions.is_empty() {
        let ns_exts: Vec<_> = extensions
            .iter()
            .map(|ext| NSString::from_str(ext.as_str()))
            .collect();
        let refs: Vec<&NSString> = ns_exts.iter().map(|s| &**s).collect();
        let array = NSArray::from_slice(&refs);
        let _: () = unsafe { objc2::msg_send![&*panel, setAllowedFileTypes: &*array] };
    }
    if panel.runModal() == NSModalResponseOK {
        panel
            .URL()
            .filter(|url| url.isFileURL())
            .and_then(|url| url.path())
            .map(|path| PathBuf::from(path.to_string()))
    } else {
        None
    }
}

pub(crate) fn default_window_origin() -> NSPoint {
    NSPoint::new(0.0, 0.0)
}

pub(crate) fn noop_post_create(_window: &NSWindow) {}

pub(crate) fn real_reveal_window(window: &NSWindow) {
    NSApplication::sharedApplication(window.mtm()).activate();
    window.makeKeyAndOrderFront(None);
}

pub(crate) fn default_activation_policy() -> NSApplicationActivationPolicy {
    NSApplicationActivationPolicy::Regular
}

pub fn open_file_dialog(spec: &OpenFileDialogSpec) -> Option<PathBuf> {
    let title = spec.normalized_title();
    let extensions = spec.normalized_extensions();
    if let Some(mtm) = MainThreadMarker::new() {
        return run_open_panel(mtm, title, &extensions);
    }
    let mut call = OpenDialogCall {
        title,
        extensions: &extensions,
        result: None,
    };
    unsafe {
        dispatch_sync_f(
            &raw const _dispatch_main_q,
            (&raw mut call).cast::<c_void>(),
            run_open_panel_on_main,
        );
    }
    call.result
}
