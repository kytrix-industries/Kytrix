pub mod a11y;
pub mod chrome;
pub mod composition;
pub mod cursor;
pub mod event_loop;
pub mod ime;
pub mod perf;
pub mod stealth;
pub mod window;
pub(crate) mod window_ffi;

#[cfg(all(test, target_os = "windows"))]
mod composition_tests;
#[cfg(all(test, target_os = "windows"))]
mod win32_tests;
