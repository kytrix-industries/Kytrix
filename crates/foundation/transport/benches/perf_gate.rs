use std::{
    fmt::Write as _,
    hint::black_box,
    sync::Arc,
    time::{Duration, Instant},
};

use bytes::Bytes;
use platform_proxy::api::{SystemProxySource, WinHttpProxyConfig};
use smol_str::SmolStr;
use transport::{
    http::{HttpClientPool, HttpProfile},
    hub::TransportPolicy,
    probe::parse_h1_response,
    proxy::{
        parse::{parse_proxy_url, parse_winhttp_proxy_list, should_bypass},
        router::{
            ProxyEndpoint, ProxyRouter, ProxyRule, ProxyTable, RouteCheck, RouteKey,
            Socks5Endpoint, SystemProxyProvider,
        },
        system::OsSystemProxy,
    },
    rtt::{RttFilter, WsRttAction, WsRttConfig, WsRttProber},
    ws::decode_frame,
};
use url::Url;
use yawc::frame::OpCode;

struct PerfMetric {
    name: &'static str,
    median_us: f64,
    ci_low_us: Option<f64>,
    ci_high_us: Option<f64>,
    max_us_redline: f64,
}

struct PerfSuite {
    os: &'static str,
    arch: &'static str,
    backend: &'static str,
    profile: String,
    rounds: usize,
    metrics: Vec<PerfMetric>,
}

impl PerfSuite {
    fn new() -> Self {
        let profile = match std::env::var("KYTRIX_PERF_PROFILE") {
            Ok(v) if !v.trim().is_empty() => v.trim().to_owned(),
            _ if cfg!(debug_assertions) => String::from("dev"),
            _ => String::from("perf-gate"),
        };
        let rounds = std::env::var("KYTRIX_PERF_ROUNDS")
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .unwrap_or(1)
            .max(1);
        Self {
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            backend: "none",
            profile,
            rounds,
            metrics: Vec::new(),
        }
    }

    fn spin_warmup_cpu() {
        if !cfg!(debug_assertions) {
            let start = Instant::now();
            let mut acc = 0x9E37_79B9_7F4A_7C15u64;
            while start.elapsed() < Duration::from_millis(40) {
                for _ in 0..1024 {
                    acc = black_box(
                        acc.wrapping_mul(6_364_136_223_846_793_005)
                            .wrapping_add(1_442_695_040_888_963_407),
                    );
                }
            }
            black_box(acc);
        }
    }

    fn measure_batched_us(
        &mut self,
        name: &'static str,
        warmup: usize,
        iters: usize,
        max_us_redline: f64,
        mut f: impl FnMut(),
    ) {
        if self.rounds <= 1 {
            let median_us = measure_batched_once_us(warmup, iters, cfg!(debug_assertions), &mut f);
            self.metrics.push(PerfMetric {
                name,
                median_us,
                ci_low_us: None,
                ci_high_us: None,
                max_us_redline,
            });
            return;
        }
        let _ = measure_batched_once_us(warmup, iters, cfg!(debug_assertions), &mut f);
        let mut vals = Vec::with_capacity(self.rounds);
        for round_idx in 0..self.rounds {
            if round_idx > 0 {
                std::thread::sleep(Duration::from_millis(1));
            }
            vals.push(measure_batched_once_us(
                warmup,
                iters,
                cfg!(debug_assertions),
                &mut f,
            ));
        }
        let (median_us, ci_low_us, ci_high_us) = summarize_rounds(vals);
        self.metrics.push(PerfMetric {
            name,
            median_us,
            ci_low_us,
            ci_high_us,
            max_us_redline,
        });
    }

    fn to_json(&self) -> String {
        let mut out = String::with_capacity(2048);
        out.push_str("{\"os\":\"");
        push_json_escaped(&mut out, self.os);
        out.push_str("\",\"arch\":\"");
        push_json_escaped(&mut out, self.arch);
        out.push_str("\",\"backend\":\"");
        push_json_escaped(&mut out, self.backend);
        out.push_str("\",\"profile\":\"");
        push_json_escaped(&mut out, &self.profile);
        out.push_str("\",\"metrics\":[");
        for (i, m) in self.metrics.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"name\":\"");
            push_json_escaped(&mut out, m.name);
            let _ = write!(out, "\",\"median_us\":{:.3}", m.median_us);
            if let (Some(lo), Some(hi)) = (m.ci_low_us, m.ci_high_us) {
                let _ = write!(out, ",\"ci_low_us\":{lo:.3},\"ci_high_us\":{hi:.3}");
            }
            let _ = write!(out, ",\"max_us_redline\":{:.3}}}", m.max_us_redline);
        }
        out.push_str("]}");
        out
    }

    fn finish(self) {
        let xtask_mode = std::env::var_os("KYTRIX_PERF_GATE_XTASK").is_some();
        let enforce_redlines = !cfg!(debug_assertions);
        for m in &self.metrics {
            let passed = m.median_us.is_finite() && m.median_us <= m.max_us_redline;
            let tag = if passed { "PASS" } else { "FAIL" };
            println!(
                "[{tag}] {} median={:.3}us redline={:.3}us",
                m.name, m.median_us, m.max_us_redline
            );
        }
        if xtask_mode {
            println!("\nPERF_GATE_JSON:{}", self.to_json());
            return;
        }
        if enforce_redlines {
            for m in &self.metrics {
                assert!(
                    m.median_us.is_finite() && m.median_us <= m.max_us_redline,
                    "perf redline `{}` failed: median={:.2}us > {:.2}us",
                    m.name,
                    m.median_us,
                    m.max_us_redline
                );
            }
        }
    }
}

fn measure_batched_once_us(warmup: usize, iters: usize, debug: bool, f: &mut impl FnMut()) -> f64 {
    if debug {
        f();
        let mut samples = Vec::with_capacity(3);
        for _ in 0..3 {
            let t0 = Instant::now();
            f();
            samples.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
        }
        samples.sort_by(f64::total_cmp);
        return samples[samples.len() / 2];
    }
    for _ in 0..warmup {
        f();
    }
    let mut batch = 1usize;
    loop {
        let t0 = Instant::now();
        for _ in 0..batch {
            f();
        }
        let elapsed_us = t0.elapsed().as_secs_f64() * 1_000_000.0;
        if elapsed_us >= 250.0 || batch >= 16_384 {
            break;
        }
        batch = (batch * 2).min(16_384);
    }
    let n = iters.max(1);
    let mut samples = Vec::with_capacity(n);
    for _ in 0..n {
        let t0 = Instant::now();
        for _ in 0..batch {
            f();
        }
        samples.push((t0.elapsed().as_secs_f64() * 1_000_000.0) / (batch as f64));
    }
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}

fn summarize_rounds(mut vals: Vec<f64>) -> (f64, Option<f64>, Option<f64>) {
    vals.sort_by(f64::total_cmp);
    let mid = vals.len() / 2;
    let median_us = if vals.len() % 2 == 1 {
        vals[mid]
    } else {
        (vals[mid - 1] + vals[mid]) * 0.5
    };
    if vals.len() >= 4 {
        (median_us, Some(vals[1]), Some(vals[vals.len() - 2]))
    } else {
        (median_us, vals.first().copied(), vals.last().copied())
    }
}

fn push_json_escaped(out: &mut String, s: &str) {
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
}

struct BenchSystemProxySource;

impl SystemProxySource for BenchSystemProxySource {
    fn query_winhttp_ie_config(&self) -> Option<WinHttpProxyConfig> {
        Some(WinHttpProxyConfig {
            auto_detect: false,
            auto_config_url: None,
            proxy: Some("http=127.0.0.1:8080;https=127.0.0.1:8443;socks=127.0.0.1:1080".to_owned()),
            proxy_bypass: Some(
                "<local>;10.0.0.0/8;172.16.0.0/12;192.168.0.0/16;fe80::/10;2001:db8::/32;*.internal.corp;.corp.example;api.bypass.local:8443;svc1.local;svc2.local;svc3.local;svc4.local;svc5.local;svc6.local;svc7.local;svc8.local;svc9.local;svc10.local;svc11.local;svc12.local;svc13.local;svc14.local;svc15.local;svc16.local;svc17.local;svc18.local;svc19.local;svc20.local;http://plain.only"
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

fn main() {
    PerfSuite::spin_warmup_cpu();
    let mut suite = PerfSuite::new();

    let rules_30 = "<local>;10.0.0.0/8;172.16.0.0/12;192.168.0.0/16;fe80::/10;2001:db8::/32;*.internal.corp;.corp.example;api.bypass.local:8443;svc1.local;svc2.local;svc3.local;svc4.local;svc5.local;svc6.local;svc7.local;svc8.local;svc9.local;svc10.local;svc11.local;svc12.local;svc13.local;svc14.local;svc15.local;svc16.local;svc17.local;svc18.local;svc19.local;svc20.local;http://plain.only";
    let bypass_target = Url::parse("https://api.binance.com/api/v3/depth").unwrap();
    suite.measure_batched_us("transport_should_bypass_30_rules_us", 128, 64, 5.0, || {
        let hit = should_bypass(black_box(&bypass_target), black_box(rules_30));
        black_box(hit);
    });

    let os_proxy = Arc::new(OsSystemProxy::from_source(Arc::new(BenchSystemProxySource)));
    let _ = os_proxy.resolve(&bypass_target).unwrap();
    suite.measure_batched_us(
        "transport_os_system_proxy_cached_resolve_us",
        128,
        64,
        2.0,
        || {
            let resolved = os_proxy.resolve(black_box(&bypass_target)).unwrap();
            black_box(resolved);
        },
    );

    suite.measure_batched_us("transport_parse_proxy_url_us", 128, 64, 5.0, || {
        let parsed = parse_proxy_url(
            black_box("https://user%40corp:p%3Ass@proxy.example.com:8443"),
            "http",
        )
        .unwrap();
        black_box(parsed);
    });

    let winhttp_list = "http=127.0.0.1:8080;https=127.0.0.1:8443;socks=127.0.0.1:1080";
    suite.measure_batched_us("transport_parse_winhttp_list_us", 128, 64, 5.0, || {
        let parsed =
            parse_winhttp_proxy_list(black_box(winhttp_list), black_box(&bypass_target)).unwrap();
        black_box(parsed);
    });

    let rk_direct = RouteKey::new_static("venue:binance");
    let rk_http = RouteKey::new_static("venue:okx");
    let rk_socks = RouteKey::new_static("venue:hyperliquid");
    let rk_system = RouteKey::new_static("service:kytrix");
    let table = ProxyTable::default()
        .with_default(ProxyRule::Direct)
        .with_override(rk_direct.clone(), ProxyRule::Direct)
        .with_override(
            rk_http,
            ProxyRule::Http(ProxyEndpoint {
                host: SmolStr::new_static("127.0.0.1"),
                port: 18080,
                auth: None,
            }),
        )
        .with_override(
            rk_socks,
            ProxyRule::Socks5(Socks5Endpoint {
                host: SmolStr::new_static("127.0.0.1"),
                port: 11080,
                auth: None,
                resolve_dns_at_remote: true,
            }),
        )
        .with_override(rk_system.clone(), ProxyRule::System);
    let router = ProxyRouter::new(table, os_proxy as Arc<dyn SystemProxyProvider>);
    let active_direct = router.resolve(&rk_direct, &bypass_target).unwrap();
    let active_system = router.resolve(&rk_system, &bypass_target).unwrap();

    suite.measure_batched_us(
        "transport_proxy_router_resolve_hot_us",
        128,
        64,
        1.0,
        || {
            let r = router
                .resolve(black_box(&rk_direct), black_box(&bypass_target))
                .unwrap();
            black_box(r.route_generation);
        },
    );

    suite.measure_batched_us(
        "transport_proxy_router_check_route_fast_us",
        128,
        64,
        1.0,
        || {
            let c1 = router.check_route(
                black_box(&rk_direct),
                black_box(&bypass_target),
                black_box(&active_direct),
            );
            let c2 = router.check_route(
                black_box(&rk_system),
                black_box(&bypass_target),
                black_box(&active_system),
            );
            debug_assert_eq!(c1, RouteCheck::Unchanged);
            debug_assert_eq!(c2, RouteCheck::Unchanged);
            black_box((c1, c2));
        },
    );

    let ws_payload_4kb = Bytes::from("{\"e\":\"depthUpdate\",\"s\":\"BTCUSDT\"}".repeat(120));
    suite.measure_batched_us(
        "transport_ws_decode_text_4kb_zero_copy_us",
        128,
        64,
        5.0,
        || {
            let msg = decode_frame(OpCode::Text, black_box(ws_payload_4kb.clone())).unwrap();
            black_box(msg);
        },
    );

    let http_pool = HttpClientPool::new(TransportPolicy::default());
    let _ = http_pool
        .client(&rk_direct, &active_direct, HttpProfile::api())
        .unwrap();
    suite.measure_batched_us("transport_http_pool_hit_us", 128, 64, 1.0, || {
        let client = http_pool
            .client(
                black_box(&rk_direct),
                black_box(&active_direct),
                HttpProfile::api(),
            )
            .unwrap();
        black_box(client);
    });

    let mut filter = RttFilter::new();
    let base = Instant::now();
    suite.measure_batched_us("transport_rtt_filter_1k_push_us", 32, 48, 25.0, || {
        let mut sum = 0u64;
        for i in 0u32..1_000 {
            let med = filter.push(15 + (i % 60), base + Duration::from_millis(u64::from(i)));
            sum = sum.wrapping_add(u64::from(med));
        }
        black_box(sum);
    });

    let mut prober = WsRttProber::new(WsRttConfig::market_default(), 0x0F1E_2D3C_4B5A_6978, base);
    suite.measure_batched_us("transport_ws_rtt_prober_1k_cycle_us", 16, 48, 150.0, || {
        prober.reset(base);
        let mut cur = base;
        let mut changed = 0u32;
        for i in 0u32..1_000 {
            let (action, _) = prober.poll_action(cur);
            if let WsRttAction::SendPing(tok) = action {
                prober.mark_ping_sent(tok, cur);
                prober.on_non_pong_frame();
                cur += Duration::from_millis(12 + u64::from(i % 25));
                if prober.on_pong(&tok, cur).changed {
                    changed += 1;
                }
            }
            if let Some(next_at) = prober.next_deadline() {
                cur = next_at;
            }
        }
        black_box(changed);
    });

    let h1_resp =
        b"HTTP/1.1 200 OK\r\nServer: Kytrix\r\nConnection: keep-alive\r\nContent-Length: 0\r\n\r\n";
    let header_end = h1_resp.len() - 4;
    suite.measure_batched_us("transport_parse_h1_response_us", 128, 64, 1.0, || {
        let ka = parse_h1_response(black_box(h1_resp), header_end).unwrap();
        black_box(ka);
    });

    suite.finish();
}
