use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use config::{
    hub::ConfigHub,
    secret::{InMemorySecretStore, SecretStore},
};
use tempfile::TempDir;

struct CountingAlloc;

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
static DEALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        DEALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

#[test]
fn config_snapshot_hot_reads_perform_zero_heap_allocations_or_deallocations() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("zero_alloc.json");
    let secrets: Arc<dyn SecretStore> = Arc::new(InMemorySecretStore::new());
    let (hub, _) = ConfigHub::open_at(path, secrets).unwrap();
    hub.update(|cfg| {
        cfg.reduce_motion = true;
        Ok(())
    })
    .unwrap();
    hub.flush().unwrap();

    let warm_guard = hub.load();
    let _ = warm_guard.reduce_motion;
    drop(warm_guard);
    let warm_arc = hub.current();
    let _ = warm_arc.data_time_zone.utc_offset();
    drop(warm_arc);

    let allocs_before = ALLOCATIONS.load(Ordering::SeqCst);
    let deallocs_before = DEALLOCATIONS.load(Ordering::SeqCst);

    for _ in 0..1000 {
        let guard = hub.load();
        let _ = guard.reduce_motion;
        let _ = guard.market_color_scheme;
        let _ = guard.data_time_zone.utc_offset();
        let _ = guard.network.route_for("binance");

        let snap = hub.current();
        let _ = snap.audio.master_volume;
        drop(snap);
    }

    let allocs_after = ALLOCATIONS.load(Ordering::SeqCst);
    let deallocs_after = DEALLOCATIONS.load(Ordering::SeqCst);

    assert_eq!(
        allocs_after - allocs_before,
        0,
        "ConfigHub::load and ConfigHub::current must perform zero heap allocations"
    );
    assert_eq!(
        deallocs_after - deallocs_before,
        0,
        "ConfigHub::load and ConfigHub::current must perform zero heap deallocations"
    );
}
