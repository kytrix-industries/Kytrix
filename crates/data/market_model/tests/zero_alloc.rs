use std::{
    alloc::{GlobalAlloc, Layout, System},
    hint::black_box,
    sync::atomic::{AtomicUsize, Ordering},
};

use data_core::decimal::Decimal;
use market_model::{
    instrument::{
        CatalogSnapshot, ContractDate, Instrument, InstrumentKind, ListingInfo, QuantityKind,
    },
    venue::{
        BINANCE_SPOT, CapabilityId, CapabilitySet, OKX_SPOT, ScopeDescriptor, VenueId, VenueMask,
        VenueRoute, venues_supporting_mask,
    },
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
    let binance_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let okx_route = VenueRoute::new_static(VenueId::Okx, OKX_SPOT);
    let caps = CapabilitySet::bit(CapabilityId::Candlesticks).with(CapabilityId::OrderBook);

    let inst = Instrument::Spot {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USDT"),
        disambiguator: None,
    };
    let key = inst.listing_key(binance_route.clone());
    let listing = ListingInfo::new(
        key.clone(),
        inst,
        SmolStr::new_static("BTCUSDT"),
        Decimal::new(1, 2),
        Decimal::new(1, 4),
        QuantityKind::BaseUnits,
        caps,
    );
    let catalog = CatalogSnapshot::new(
        1,
        vec![ScopeDescriptor {
            route: binance_route.clone(),
            capabilities: caps,
            has_catalog: true,
        }],
        vec![listing],
    );

    assert_zero_allocs("venues_supporting_mask and mask/set iterators", || {
        let mut total = 0usize;
        for cap in CapabilityId::ALL {
            let mask = venues_supporting_mask(black_box(cap));
            for v in mask.iter() {
                total += v as usize;
            }
        }
        let combined = VenueMask::ALL & VenueMask::from_slice(&[VenueId::Binance, VenueId::Okx]);
        for v in combined.iter() {
            total += v as usize;
        }
        for cap in (CapabilitySet::ALL & caps).iter() {
            total += cap as usize;
        }
        black_box(total);
    });

    assert_zero_allocs("CatalogSnapshot get/route/venue/filter_iter", || {
        let got = catalog.get(black_box(&key)).unwrap();
        let decs = got.price_decimals() + got.qty_decimals();
        let sym_len = got.symbol().len();
        let route_slice = catalog.listings_for_route(black_box(&binance_route));
        let empty_slice = catalog.listings_for_route(black_box(&okx_route));
        let venue_slice = catalog.listings_for_venue(VenueId::Binance);
        let filtered_count = catalog
            .filter_iter(
                Some(CapabilityId::OrderBook),
                Some(InstrumentKind::Spot),
                Some(VenueId::Binance),
            )
            .count();
        black_box((
            decs,
            sym_len,
            route_slice.len(),
            empty_slice.len(),
            venue_slice.len(),
            filtered_count,
        ));
    });

    assert_zero_allocs("ContractDate format_yymmdd", || {
        let d = ContractDate::new(2026, 12, 25).unwrap();
        let s = d.format_yymmdd();
        black_box(s);
    });
}
