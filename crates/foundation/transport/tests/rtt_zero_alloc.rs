use std::{
    alloc::{GlobalAlloc, Layout, System},
    hint::black_box,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use bytes::Bytes;
use platform_proxy::api::{SystemProxySource, WinHttpProxyConfig};
use transport::{
    http::{HttpClientPool, HttpProfile},
    hub::TransportPolicy,
    probe::parse_h1_response,
    proxy::{
        parse::should_bypass,
        router::{
            ProxyRouter, ProxyRule, ProxyTable, ResolvedProxy, RouteCheck, RouteKey,
            SystemProxyProvider,
        },
        system::OsSystemProxy,
    },
    rtt::{RttFilter, WsRttAction, WsRttConfig, WsRttProber},
    ws::{WsMessage, decode_frame},
};
use url::Url;
use yawc::frame::OpCode;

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

struct MockStaticSource {
    winhttp_queries: AtomicUsize,
}

impl SystemProxySource for MockStaticSource {
    fn query_winhttp_ie_config(&self) -> Option<WinHttpProxyConfig> {
        self.winhttp_queries.fetch_add(1, Ordering::Relaxed);
        Some(WinHttpProxyConfig {
            auto_detect: false,
            auto_config_url: None,
            proxy: Some("http=127.0.0.1:8080;https=127.0.0.1:8443".to_owned()),
            proxy_bypass: Some(
                "<local>;10.0.0.0/8;172.16.0.0/12;192.168.0.0/16;fe80::/10;*.internal.corp;.example.org;api.bypass.test:8443"
                    .to_owned(),
            ),
        })
    }

    fn env_var(&self, _key: &str) -> Option<String> {
        None
    }

    fn fingerprint_env_keys(&self) -> &'static [&'static str] {
        &["HTTP_PROXY", "HTTPS_PROXY", "NO_PROXY"]
    }
}

#[test]
fn transport_hot_paths_perform_zero_heap_allocations() {
    let base = Instant::now();
    let mut filter = RttFilter::new();
    let warmup = filter.push(20, base);
    assert_eq!(warmup, 20);
    assert_eq!(filter.current(base, Duration::from_secs(45)), Some(20));

    let before_a = ALLOCATIONS.load(Ordering::SeqCst);
    let before_d = DEALLOCATIONS.load(Ordering::SeqCst);
    let mut now = base;
    for i in 0u32..10_000 {
        now += Duration::from_millis(10);
        let sample = 15 + (i % 25);
        let median = filter.push(sample, now);
        let current = filter.current(now, Duration::from_secs(45));
        black_box((median, current));
        if i % 250 == 249 {
            filter.reset();
        }
    }
    assert_eq!(ALLOCATIONS.load(Ordering::SeqCst) - before_a, 0);
    assert_eq!(DEALLOCATIONS.load(Ordering::SeqCst) - before_d, 0);

    let cfg = WsRttConfig {
        unsupported_threshold: 1,
        ..WsRttConfig::market_default()
    };
    let mut prober = WsRttProber::new(cfg, 0x1234_5678_9ABC_DEF0, base);
    let (warm_act, _) = prober.poll_action(base);
    if let WsRttAction::SendPing(tok) = warm_act {
        prober.mark_ping_sent(tok, base);
        let _ = prober.on_pong(&tok, base + Duration::from_millis(12));
    }
    prober.reset(base);

    let before_a = ALLOCATIONS.load(Ordering::SeqCst);
    let before_d = DEALLOCATIONS.load(Ordering::SeqCst);
    let mut t = base;
    for i in 0u32..10_000 {
        let (action, update) = prober.poll_action(t);
        black_box(update);
        if let WsRttAction::SendPing(token) = action {
            prober.mark_ping_sent(token, t);
            prober.on_non_pong_frame();
            if i % 7 == 0 {
                t += cfg.pong_timeout;
                let (fb_action, fb_update) = prober.poll_action(t);
                black_box(fb_update);
                if matches!(fb_action, WsRttAction::TriggerFallbackProbe) {
                    let fb = prober.on_fallback_rtt(18 + (i % 10), t);
                    black_box(fb);
                }
            } else {
                t += Duration::from_millis(10 + u64::from(i % 20));
                let pong = prober.on_pong(&token, t);
                black_box(pong);
            }
        }
        if let Some(deadline) = prober.next_deadline() {
            t = deadline;
        } else {
            t += Duration::from_secs(10);
        }
        if i % 200 == 199 {
            prober.reset(t);
        }
    }
    assert_eq!(ALLOCATIONS.load(Ordering::SeqCst) - before_a, 0);
    assert_eq!(DEALLOCATIONS.load(Ordering::SeqCst) - before_d, 0);

    let rules = "<local>;10.0.0.0/8;172.16.0.0/12;192.168.0.0/16;fe80::/10;2001:db8::/32;*.internal.corp;.example.org;svc.domain.io:8443;http://plain.local;alpha.beta.gamma;delta.epsilon.zeta";
    let bypass_urls = [
        Url::parse("https://api.binance.com/api/v3/depth").unwrap(),
        Url::parse("https://sub.internal.corp/health").unwrap(),
        Url::parse("https://10.42.1.7/v1").unwrap(),
        Url::parse("https://[::ffff:10.42.1.7]/v1").unwrap(),
        Url::parse("https://[fe80::1]:8443/v1").unwrap(),
        Url::parse("https://api.example.org./v2").unwrap(),
    ];
    for u in &bypass_urls {
        black_box(should_bypass(u, rules));
    }
    let before_a = ALLOCATIONS.load(Ordering::SeqCst);
    let before_d = DEALLOCATIONS.load(Ordering::SeqCst);
    for i in 0..5_000usize {
        let matched = should_bypass(&bypass_urls[i % bypass_urls.len()], rules);
        black_box(matched);
    }
    assert_eq!(ALLOCATIONS.load(Ordering::SeqCst) - before_a, 0);
    assert_eq!(DEALLOCATIONS.load(Ordering::SeqCst) - before_d, 0);

    let mock_source = Arc::new(MockStaticSource {
        winhttp_queries: AtomicUsize::new(0),
    });
    let os_proxy = Arc::new(OsSystemProxy::from_source(
        Arc::clone(&mock_source) as Arc<dyn SystemProxySource>
    ));
    let route_dir = RouteKey::new_static("venue:binance");
    let route_sys = RouteKey::new_static("service:kytrix");
    let table = ProxyTable::default()
        .with_default(ProxyRule::Direct)
        .with_override(route_dir.clone(), ProxyRule::Direct)
        .with_override(route_sys.clone(), ProxyRule::System);
    let router = ProxyRouter::new(table, Arc::clone(&os_proxy) as Arc<dyn SystemProxyProvider>);
    let bypassed_url = Url::parse("https://sub.internal.corp/stream").unwrap();
    let active_dir = router.resolve(&route_dir, &bypassed_url).unwrap();
    let active_sys = router.resolve(&route_sys, &bypassed_url).unwrap();
    assert_eq!(active_sys.proxy, ResolvedProxy::Direct);
    let queries_after_warmup = mock_source.winhttp_queries.load(Ordering::Relaxed);

    let before_a = ALLOCATIONS.load(Ordering::SeqCst);
    let before_d = DEALLOCATIONS.load(Ordering::SeqCst);
    for _ in 0..5_000 {
        let r_dir = router.resolve(&route_dir, &bypassed_url).unwrap();
        let r_sys = router.resolve(&route_sys, &bypassed_url).unwrap();
        let c1 = router.check_route(&route_dir, &bypassed_url, &active_dir);
        let c2 = router.check_route(&route_sys, &bypassed_url, &active_sys);
        debug_assert_eq!(c1, RouteCheck::Unchanged);
        debug_assert_eq!(c2, RouteCheck::Unchanged);
        black_box((r_dir.route_generation, r_sys.route_generation, c1, c2));
    }
    assert_eq!(ALLOCATIONS.load(Ordering::SeqCst) - before_a, 0);
    assert_eq!(DEALLOCATIONS.load(Ordering::SeqCst) - before_d, 0);
    assert_eq!(
        mock_source.winhttp_queries.load(Ordering::Relaxed),
        queries_after_warmup
    );

    let payload_4kb = Bytes::from("{\"e\":\"depthUpdate\",\"s\":\"BTCUSDT\"}".repeat(120));
    let decoded_warm = decode_frame(OpCode::Text, payload_4kb.clone()).unwrap();
    assert!(matches!(decoded_warm, WsMessage::Text(_)));
    let before_a = ALLOCATIONS.load(Ordering::SeqCst);
    let before_d = DEALLOCATIONS.load(Ordering::SeqCst);
    for _ in 0..5_000 {
        let msg = decode_frame(OpCode::Text, payload_4kb.clone()).unwrap();
        black_box(msg);
    }
    assert_eq!(ALLOCATIONS.load(Ordering::SeqCst) - before_a, 0);
    assert_eq!(DEALLOCATIONS.load(Ordering::SeqCst) - before_d, 0);

    let http_pool = HttpClientPool::new(TransportPolicy::default());
    let warm_client = http_pool
        .client(&route_dir, &active_dir, HttpProfile::api())
        .unwrap();
    black_box(warm_client);
    let before_a = ALLOCATIONS.load(Ordering::SeqCst);
    let before_d = DEALLOCATIONS.load(Ordering::SeqCst);
    for _ in 0..5_000 {
        let client = http_pool
            .client(&route_dir, &active_dir, HttpProfile::api())
            .unwrap();
        black_box(client);
    }
    assert_eq!(ALLOCATIONS.load(Ordering::SeqCst) - before_a, 0);
    assert_eq!(DEALLOCATIONS.load(Ordering::SeqCst) - before_d, 0);

    let h1_resp =
        b"HTTP/1.1 200 OK\r\nServer: Kytrix\r\nConnection: keep-alive\r\nContent-Length: 0\r\n\r\n";
    let header_end = h1_resp.len() - 4;
    assert!(parse_h1_response(h1_resp, header_end).unwrap());
    let before_a = ALLOCATIONS.load(Ordering::SeqCst);
    let before_d = DEALLOCATIONS.load(Ordering::SeqCst);
    for _ in 0..5_000 {
        let ka = parse_h1_response(h1_resp, header_end).unwrap();
        black_box(ka);
    }
    assert_eq!(ALLOCATIONS.load(Ordering::SeqCst) - before_a, 0);
    assert_eq!(DEALLOCATIONS.load(Ordering::SeqCst) - before_d, 0);
}
