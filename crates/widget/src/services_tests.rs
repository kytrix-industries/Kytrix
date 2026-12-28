use std::{
    sync::{
        Arc, Barrier,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

use crate::services::ServiceMap;

struct DummyService {
    id: usize,
}

trait NamedService: Send + Sync {
    fn name(&self) -> &'static str;
}

struct AlphaService;

impl NamedService for AlphaService {
    fn name(&self) -> &'static str {
        "alpha"
    }
}

#[test]
fn service_map_get_or_insert_with_initializes_once_and_reuses_existing() {
    let map = ServiceMap::new();
    let calls = AtomicUsize::new(0);

    let first = map.get_or_insert_with(|| {
        let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
        Arc::new(DummyService { id: n })
    });
    assert_eq!(first.id, 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(map.contains::<DummyService>());

    let second = map.get_or_insert_with(|| {
        calls.fetch_add(1, Ordering::SeqCst);
        Arc::new(DummyService { id: 999 })
    });
    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let preset = Arc::new(42u64);
    map.insert(Arc::clone(&preset));
    let fetched = map.get_or_insert_with(|| {
        calls.fetch_add(1, Ordering::SeqCst);
        Arc::new(0u64)
    });
    assert!(Arc::ptr_eq(&preset, &fetched));
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let trait_obj: Arc<dyn NamedService> =
        map.get_or_insert_with::<dyn NamedService>(|| Arc::new(AlphaService));
    assert_eq!(trait_obj.name(), "alpha");
    let trait_obj_again: Arc<dyn NamedService> =
        map.get_or_insert_with::<dyn NamedService>(|| panic!("trait object already inserted"));
    assert!(Arc::ptr_eq(&trait_obj, &trait_obj_again));

    assert!(map.remove::<DummyService>());
    assert!(!map.contains::<DummyService>());
}

#[test]
fn service_map_get_or_insert_with_is_single_init_under_concurrency() {
    let map = Arc::new(ServiceMap::new());
    let init_count = Arc::new(AtomicUsize::new(0));
    let barrier = Arc::new(Barrier::new(8));

    let results: Vec<Arc<DummyService>> = thread::scope(|scope| {
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let map = Arc::clone(&map);
                let init_count = Arc::clone(&init_count);
                let barrier = Arc::clone(&barrier);
                scope.spawn(move || {
                    barrier.wait();
                    map.get_or_insert_with(|| {
                        let id = init_count.fetch_add(1, Ordering::SeqCst) + 1;
                        Arc::new(DummyService { id })
                    })
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("join"))
            .collect()
    });

    assert_eq!(init_count.load(Ordering::SeqCst), 1);
    let canonical = &results[0];
    assert_eq!(canonical.id, 1);
    for item in &results[1..] {
        assert!(Arc::ptr_eq(canonical, item));
    }
}

struct CompositeService {
    named: Arc<dyn NamedService>,
    dependency: Arc<DummyService>,
    missing_present: bool,
}

#[test]
fn service_map_get_or_insert_with_allows_reentrant_reads_and_nested_init() {
    let map = ServiceMap::new();
    let named: Arc<dyn NamedService> = Arc::new(AlphaService);
    map.insert(Arc::clone(&named));

    let composite = map.get_or_insert_with(|| {
        let fetched_named = map
            .get::<dyn NamedService>()
            .expect("reentrant get must not deadlock");
        let nested_dep = map.get_or_insert_with(|| Arc::new(DummyService { id: 7 }));
        let missing_present = map.get::<String>().is_some();
        Arc::new(CompositeService {
            named: fetched_named,
            dependency: nested_dep,
            missing_present,
        })
    });

    assert_eq!(composite.named.name(), "alpha");
    assert_eq!(composite.dependency.id, 7);
    assert!(!composite.missing_present);
    assert!(Arc::ptr_eq(&composite.named, &named));
    assert!(Arc::ptr_eq(
        &composite.dependency,
        &map.get::<DummyService>().expect("nested dependency stored")
    ));
}
