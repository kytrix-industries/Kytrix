#[macro_use]
mod macros;

mod a11y;
pub(crate) mod internal;
mod layout;
mod platform;
mod render;
mod scene;

pub mod animation;
pub mod app;
pub mod canvas;
pub mod color;
pub mod context;
pub mod controls;
pub mod error;
pub mod event;
pub mod format;
pub mod headless;
pub mod interaction;
pub mod math;
pub mod perf;
pub mod reactive;
pub mod resources;
pub mod runtime;
pub mod style;
pub mod text;
pub mod theme;
pub mod tooltip;
pub mod tree;

#[cfg(test)]
mod context_tests;
#[cfg(test)]
mod core_tests;
#[cfg(test)]
mod format_tests;
#[cfg(test)]
mod perf_tests;
#[cfg(test)]
mod platform_tests;
#[cfg(test)]
mod render_tests;
#[cfg(test)]
mod window_tests;
