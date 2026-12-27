use std::{
    alloc::{GlobalAlloc, Layout, System},
    hint::black_box,
    sync::atomic::{AtomicUsize, Ordering},
};

use jiff::Timestamp;
use kytrix_model::{
    calendar::{
        MarketEvalSnapshot, PinnedMarketEvalVec, format_countdown_seconds, format_local_hhmm,
        format_utc_clock, test_default_calendar,
    },
    domains::parse_x_handle_or_url,
};
use smol_str::SmolStr;

struct CountingAlloc;

static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);
static DEALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        DEALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

fn assert_zero_allocs(label: &str, f: impl FnOnce()) {
    let a0 = ALLOC_COUNT.load(Ordering::SeqCst);
    let d0 = DEALLOC_COUNT.load(Ordering::SeqCst);
    f();
    let a1 = ALLOC_COUNT.load(Ordering::SeqCst);
    let d1 = DEALLOC_COUNT.load(Ordering::SeqCst);
    assert_eq!(a1 - a0, 0, "{label}: unexpected heap allocations");
    assert_eq!(d1 - d0, 0, "{label}: unexpected heap deallocations");
}

#[test]
fn hot_paths_perform_zero_heap_allocations() {
    let cal = test_default_calendar();
    let normal_ts: Timestamp = "2026-07-15T14:30:00Z".parse().unwrap();
    let holiday_ts: Timestamp = "2026-01-19T15:00:00Z".parse().unwrap();
    let dst_spring_ts: Timestamp = "2026-03-08T06:30:00Z".parse().unwrap();
    let dst_fall_ts: Timestamp = "2026-11-01T05:30:00Z".parse().unwrap();

    let pinned_mics = [
        SmolStr::new_static("XNYS"),
        SmolStr::new_static("XLON"),
        SmolStr::new_static("XSHG"),
        SmolStr::new_static("XHKG"),
        SmolStr::new_static("FX"),
    ];
    let pinned_indices: [u16; 5] = [0, 2, 7, 6, 12];
    let mut all_buf: Vec<MarketEvalSnapshot> = Vec::with_capacity(cal.market_count());
    let mut pinned_buf = PinnedMarketEvalVec::new();

    cal.evaluate_all_into(normal_ts, &mut all_buf);
    cal.evaluate_pinned_into(&pinned_mics, normal_ts, &mut pinned_buf);

    assert_zero_allocs("evaluate_all_into normal day", || {
        for _ in 0..16 {
            cal.evaluate_all_into(black_box(normal_ts), &mut all_buf);
            black_box(all_buf.len());
        }
    });

    assert_zero_allocs("evaluate_all_into holiday override", || {
        for _ in 0..16 {
            cal.evaluate_all_into(black_box(holiday_ts), &mut all_buf);
            black_box(all_buf.len());
        }
    });

    assert_zero_allocs("evaluate_all_into DST windows", || {
        cal.evaluate_all_into(black_box(dst_spring_ts), &mut all_buf);
        cal.evaluate_all_into(black_box(dst_fall_ts), &mut all_buf);
        black_box(all_buf.len());
    });

    assert_zero_allocs("evaluate_pinned_into 5 markets", || {
        for _ in 0..16 {
            let min_ts =
                cal.evaluate_pinned_into(&pinned_mics, black_box(normal_ts), &mut pinned_buf);
            black_box(min_ts);
        }
    });

    assert_zero_allocs("evaluate_pinned_indices_into 5 markets", || {
        for _ in 0..16 {
            let min_ts = cal.evaluate_pinned_indices_into(
                &pinned_indices,
                black_box(holiday_ts),
                &mut pinned_buf,
            );
            black_box(min_ts);
        }
    });

    assert_zero_allocs("calendar clock and countdown formatters", || {
        black_box(format_utc_clock(normal_ts));
        black_box(format_local_hhmm(14, 35));
        black_box(format_countdown_seconds(45));
        black_box(format_countdown_seconds(25 * 60));
        black_box(format_countdown_seconds(135 * 60));
        black_box(format_countdown_seconds(3 * 86_400 + 7 * 3600));
    });

    assert_zero_allocs("parse_x_handle_or_url", || {
        for input in [
            "@VitalikButerin",
            "https://x.com/Alice_1/status/123?s=20",
            "twitter.com/@Bob_42",
        ] {
            let parsed = parse_x_handle_or_url(black_box(input)).unwrap();
            black_box(parsed);
        }
    });
}
