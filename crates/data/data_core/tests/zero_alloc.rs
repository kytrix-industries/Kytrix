use std::{
    alloc::{GlobalAlloc, Layout, System},
    fmt::{self, Write as _},
    hint::black_box,
    sync::atomic::{AtomicUsize, Ordering},
};

use data_core::{
    address::{EvmAddress, EvmTxHash, SolanaAddress, WalletAddress},
    decimal::{
        Decimal, decimal_ceil_to_tick, decimal_floor_to_tick, format_decimal_places, parse_decimal,
        parse_non_negative_decimal, parse_positive_decimal,
    },
    time::UnixMillis,
};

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

struct FixedWriter<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> FixedWriter<N> {
    const fn new() -> Self {
        Self {
            buf: [0u8; N],
            len: 0,
        }
    }

    fn reset(&mut self) {
        self.len = 0;
    }

    fn as_str(&self) -> &str {
        std::str::from_utf8(&self.buf[..self.len]).unwrap()
    }
}

impl<const N: usize> fmt::Write for FixedWriter<N> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let bytes = s.as_bytes();
        let end = self.len + bytes.len();
        self.buf[self.len..end].copy_from_slice(bytes);
        self.len = end;
        Ok(())
    }
}

fn assert_zero_allocs(label: &str, f: impl FnOnce()) {
    let a0 = ALLOCATIONS.load(Ordering::SeqCst);
    let d0 = DEALLOCATIONS.load(Ordering::SeqCst);
    f();
    let a1 = ALLOCATIONS.load(Ordering::SeqCst);
    let d1 = DEALLOCATIONS.load(Ordering::SeqCst);
    assert_eq!(a1 - a0, 0, "{label}: unexpected heap allocations");
    assert_eq!(d1 - d0, 0, "{label}: unexpected heap deallocations");
}

#[test]
fn data_core_hot_paths_perform_zero_heap_allocations() {
    let evm_raw = "0x0123456789abcdef0123456789abcdef01234567";
    let evm_json = "\"0x0123456789abcdef0123456789abcdef01234567\"";
    let sol_raw = "So11111111111111111111111111111111111111112";
    let sol_json = "\"So11111111111111111111111111111111111111112\"";
    let tx_raw = "0x0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let tx_json = "\"0x0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\"";

    let evm = EvmAddress::parse(evm_raw).unwrap();
    let sol = SolanaAddress::parse(sol_raw).unwrap();
    let tx = EvmTxHash::parse(tx_raw).unwrap();
    let wallet_evm = WalletAddress::Evm(evm);
    let wallet_sol = WalletAddress::Solana(sol);

    let mut sink = FixedWriter::<128>::new();
    let mut json_buf = [0u8; 128];
    let price = Decimal::new(9412345, 2);
    let tick = Decimal::new(25, 2);

    assert_zero_allocs("address parse", || {
        for _ in 0..32 {
            let e = EvmAddress::parse(black_box(evm_raw)).unwrap();
            let e_ci = EvmAddress::parse_case_insensitive(black_box(evm_raw)).unwrap();
            let s = SolanaAddress::parse(black_box(sol_raw)).unwrap();
            let h = EvmTxHash::parse(black_box(tx_raw)).unwrap();
            black_box((e, e_ci, s, h));
        }
    });

    assert_zero_allocs("address display and debug", || {
        for _ in 0..32 {
            sink.reset();
            write!(&mut sink, "{evm}").unwrap();
            assert_eq!(sink.as_str(), evm_raw);
            sink.reset();
            write!(&mut sink, "{evm:?}").unwrap();
            sink.reset();
            write!(&mut sink, "{sol}").unwrap();
            assert_eq!(sink.as_str(), sol_raw);
            sink.reset();
            write!(&mut sink, "{tx}").unwrap();
            assert_eq!(sink.as_str(), tx_raw);
            sink.reset();
            write!(&mut sink, "{wallet_evm}").unwrap();
            sink.reset();
            write!(&mut sink, "{wallet_sol}").unwrap();
        }
    });

    assert_zero_allocs("address serde serialize", || {
        for _ in 0..32 {
            let mut cursor = std::io::Cursor::new(&mut json_buf[..]);
            serde_json::to_writer(&mut cursor, &evm).unwrap();
            let mut cursor = std::io::Cursor::new(&mut json_buf[..]);
            serde_json::to_writer(&mut cursor, &sol).unwrap();
            let mut cursor = std::io::Cursor::new(&mut json_buf[..]);
            serde_json::to_writer(&mut cursor, &tx).unwrap();
            let mut cursor = std::io::Cursor::new(&mut json_buf[..]);
            serde_json::to_writer(&mut cursor, &wallet_evm).unwrap();
        }
    });

    assert_zero_allocs("address serde deserialize", || {
        for _ in 0..32 {
            let de_e: EvmAddress = serde_json::from_str(black_box(evm_json)).unwrap();
            let de_s: SolanaAddress = serde_json::from_str(black_box(sol_json)).unwrap();
            let de_h: EvmTxHash = serde_json::from_str(black_box(tx_json)).unwrap();
            let de_we: WalletAddress = serde_json::from_str(black_box(evm_json)).unwrap();
            let de_ws: WalletAddress = serde_json::from_str(black_box(sol_json)).unwrap();
            black_box((de_e, de_s, de_h, de_we, de_ws));
        }
    });

    assert_zero_allocs("decimal parse and tick snap", || {
        for _ in 0..32 {
            let d1 = parse_decimal(black_box("94123.45")).unwrap();
            let d2 = parse_non_negative_decimal(black_box("0.00125")).unwrap();
            let d3 = parse_positive_decimal(black_box("1.25e-2")).unwrap();
            let fl = decimal_floor_to_tick(black_box(price), black_box(tick)).unwrap();
            let cl = decimal_ceil_to_tick(black_box(price), black_box(tick)).unwrap();
            black_box((d1, d2, d3, fl, cl));
        }
    });

    assert_zero_allocs("format_decimal_places", || {
        for _ in 0..32 {
            let fmt = format_decimal_places(black_box(price), 2);
            black_box(fmt);
        }
    });

    assert_zero_allocs("UnixMillis::now", || {
        for _ in 0..32 {
            black_box(UnixMillis::now());
        }
    });
}
