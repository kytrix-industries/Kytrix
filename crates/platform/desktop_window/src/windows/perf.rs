use std::time::{Duration, Instant};

use windows::Win32::{
    Foundation::{LPARAM, WPARAM},
    UI::WindowsAndMessaging::{SendMessageW, WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_SIZE},
};

use super::{
    composition::{DisplayColorProfile, Win32FrostedComposition},
    stealth::Win32StealthGuard,
    window::Win32Window,
};
use crate::types::{Dispatcher, SizeF, WindowConfig};

pub fn bench_modal_wm_size_nonblocking_us(iters: usize) -> f64 {
    let _stealth = Win32StealthGuard::enter();
    let cfg = WindowConfig {
        title: String::from("Kytrix Modal WM_SIZE Bench"),
        size: SizeF::new(640.0, 480.0),
        min_size: None,
        max_size: None,
        resizable: true,
        borderless_chrome: true,
        dark_mode: true,
        frosted_backdrop: false,
    };
    let win = Win32Window::create_hidden(&cfg, Dispatcher::new()).expect("hidden win");
    let hwnd = win.hwnd();
    unsafe {
        let _ = SendMessageW(hwnd, WM_ENTERSIZEMOVE, Some(WPARAM(0)), Some(LPARAM(0)));
    }
    let n = iters.max(1);
    let mut samples: Vec<Duration> = Vec::with_capacity(n);
    for i in 0..n {
        let w = 640usize + (i % 64) * 4;
        let h = 480usize + (i % 64) * 3;
        let lp = LPARAM(((h << 16) | w) as isize);
        let t0 = Instant::now();
        unsafe {
            let _ = SendMessageW(hwnd, WM_SIZE, Some(WPARAM(0)), Some(lp));
        }
        samples.push(t0.elapsed());
    }
    unsafe {
        let _ = SendMessageW(hwnd, WM_EXITSIZEMOVE, Some(WPARAM(0)), Some(LPARAM(0)));
    }
    drop(win);
    samples.sort();
    samples[samples.len() / 2].as_secs_f64() * 1_000_000.0
}

pub fn bench_win32_dark_glass_profile_switch_us(iters: usize) -> f64 {
    let _stealth = Win32StealthGuard::enter();
    let n = iters.max(1);
    std::thread::spawn(move || {
        let cfg = WindowConfig {
            title: String::from("Kytrix Dark Glass Bench"),
            size: SizeF::new(320.0, 240.0),
            min_size: None,
            max_size: None,
            resizable: true,
            borderless_chrome: false,
            dark_mode: true,
            frosted_backdrop: false,
        };
        let win = Win32Window::create_hidden(&cfg, Dispatcher::new()).expect("hidden win");
        let sdr = DisplayColorProfile::default();
        let hdr = DisplayColorProfile {
            advanced_color_enabled: true,
            sdr_white_level: 3000,
        };
        let mut comp =
            Win32FrostedComposition::new(win.hwnd(), true, sdr).expect("frosted composition");
        let _ = comp.apply_color_profile(hdr).expect("warmup hdr");
        let _ = comp.apply_color_profile(sdr).expect("warmup sdr");

        let mut samples: Vec<Duration> = Vec::with_capacity(n);
        for i in 0..n {
            let next = if i % 2 == 0 { hdr } else { sdr };
            let t0 = Instant::now();
            let _ = comp.apply_color_profile(next).expect("switch profile");
            samples.push(t0.elapsed());
        }
        drop(comp);
        drop(win);
        samples.sort();
        samples[samples.len() / 2].as_secs_f64() * 1_000_000.0
    })
    .join()
    .expect("dark glass bench thread")
}
