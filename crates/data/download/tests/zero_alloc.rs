use std::{
    alloc::{GlobalAlloc, Layout, System},
    hint::black_box,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

use data_core::download::{DownloadId, DownloadStatus, DownloadTask};
use download::{
    provider::DownloadRetryPolicy,
    range::{parse_content_range, parse_retry_after},
};
use http::{HeaderMap, HeaderValue, header::RETRY_AFTER};
use url::Url;

struct CountingAlloc;

static ALLOCS: AtomicUsize = AtomicUsize::new(0);
static DEALLOCS: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        DEALLOCS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

fn reset_counts() {
    ALLOCS.store(0, Ordering::SeqCst);
    DEALLOCS.store(0, Ordering::SeqCst);
}

fn assert_zero_allocs(label: &str) {
    let a = ALLOCS.load(Ordering::SeqCst);
    let d = DEALLOCS.load(Ordering::SeqCst);
    assert_eq!(
        (a, d),
        (0, 0),
        "{label} performed unexpected heap traffic: allocs={a}, deallocs={d}"
    );
}

#[test]
fn download_hot_paths_zero_alloc() {
    let mut headers = HeaderMap::new();
    headers.insert(RETRY_AFTER, HeaderValue::from_static("15"));
    let policy = DownloadRetryPolicy::default();
    let task = DownloadTask {
        id: DownloadId::new_v4(),
        url: Url::parse("https://example.com/file.bin").unwrap(),
        destination: PathBuf::from("file.bin"),
        status: DownloadStatus::Downloading,
        downloaded_bytes: 1_048_576,
        total_bytes: Some(10_485_760),
        bytes_per_second: 52_428_800,
    };

    let _ = black_box(parse_content_range("bytes 1024-2047/4096"));
    let _ = black_box(parse_retry_after(&headers, Duration::from_secs(60)));
    let _ = black_box(policy.delay_for_attempt(2, Some(Duration::from_secs(5))));
    let _ = black_box(task.mb_per_second());

    reset_counts();
    for attempt in 0..512u32 {
        black_box(parse_content_range("bytes 1024-2047/4096"));
        black_box(parse_content_range("BYTES 0-999/*"));
        black_box(parse_content_range("bytes bad-range"));
        black_box(parse_retry_after(&headers, Duration::from_secs(60)));
        black_box(policy.delay_for_attempt(attempt % 8, None));
        black_box(policy.delay_for_attempt(attempt % 8, Some(Duration::from_secs(3))));
        black_box(task.mb_per_second());
    }
    assert_zero_allocs("download range/retry/rate hot paths");
}
