use std::{
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};

use ahash::{AHashMap, AHashSet};
use bytes::Bytes;
use futures::{SinkExt, StreamExt};
use http::{
    HeaderMap, HeaderName, HeaderValue, Method, Request, Response, StatusCode,
    header::{AUTHORIZATION, COOKIE, HOST, LOCATION, PROXY_AUTHORIZATION},
};
use hyper::{body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use proptest::prelude::*;
use reqwest::dns::{Name, Resolve};
use sha1::{Digest, Sha1};
use smol_str::SmolStr;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::mpsc,
};
use tokio_util::sync::CancellationToken;
use url::Url;
use yawc::frame::OpCode;
use zeroize::Zeroizing;

use crate::{
    dns::{LocalhostDnsResolver, is_localhost_domain},
    error::TransportError,
    http::{
        HostAllowlist, HttpClientPool, HttpProfile, HttpRequest, build_http_client,
        is_followable_redirect, validate_redirect_target,
    },
    hub::{LifecycleBarrier, TransportHub, TransportPolicy},
    proxy::{
        parse::{
            CompiledBypassTable, glob_match, normalize_host, parse_env_proxy, parse_proxy_url,
            parse_winhttp_proxy_list, should_bypass,
        },
        router::{
            DefaultSystemProxy, ProxyAuth, ProxyEndpoint, ProxyRouter, ProxyRouterEvent, ProxyRule,
            ProxyTable, ResolvedProxy, ResolvedRoute, RouteCheck, RouteKey, Socks5Endpoint,
            SystemProxyProvider,
        },
    },
    ws::{
        Utf8Bytes, WsClientPool, WsCloseFrame, WsMessage, build_ws_client, decode_frame,
        validate_ws_scheme,
    },
};

struct FakeSystemProxy {
    result: Result<ResolvedProxy, TransportError>,
    fp: AtomicU64,
}

impl SystemProxyProvider for FakeSystemProxy {
    fn resolve(&self, _target: &Url) -> Result<ResolvedProxy, TransportError> {
        self.result.clone()
    }

    fn fingerprint(&self) -> u64 {
        self.fp.load(Ordering::Relaxed)
    }
}

fn env_lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let map: AHashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    move |k: &str| map.get(k).cloned()
}

fn incompressible_payload(len: usize) -> Bytes {
    let mut data = Vec::with_capacity(len);
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    for _ in 0..len {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        data.push((state >> 56) as u8);
    }
    Bytes::from(data)
}

#[test]
fn error_classification_and_display() {
    let cases = [
        (
            TransportError::InvalidProxy {
                reason: SmolStr::new_static("bad"),
            },
            true,
            false,
            false,
            "bad",
        ),
        (
            TransportError::SystemProxy {
                reason: SmolStr::new_static("sys"),
            },
            true,
            false,
            false,
            "sys",
        ),
        (
            TransportError::ClientBuild {
                reason: SmolStr::new_static("build"),
            },
            true,
            false,
            false,
            "build",
        ),
        (
            TransportError::Request {
                reason: SmolStr::new_static("conn"),
                is_connect: true,
                is_timeout: false,
            },
            true,
            false,
            false,
            "conn",
        ),
        (
            TransportError::Request {
                reason: SmolStr::new_static("to"),
                is_connect: false,
                is_timeout: true,
            },
            false,
            true,
            false,
            "to",
        ),
        (
            TransportError::ResponseRead {
                reason: SmolStr::new_static("read"),
            },
            false,
            false,
            false,
            "read",
        ),
        (
            TransportError::ResponseBodyTooLarge {
                limit: 10,
                actual: Some(20),
            },
            false,
            false,
            false,
            "10",
        ),
        (
            TransportError::RedirectLimit { limit: 3 },
            false,
            false,
            false,
            "3",
        ),
        (
            TransportError::RedirectMissingLocation,
            false,
            false,
            false,
            "Location",
        ),
        (
            TransportError::RedirectMalformedLocation {
                location: SmolStr::new_static(":::"),
            },
            false,
            false,
            false,
            ":::",
        ),
        (
            TransportError::RedirectDisallowedScheme {
                scheme: SmolStr::new_static("ftp"),
            },
            false,
            false,
            false,
            "ftp",
        ),
        (
            TransportError::RedirectDowngrade,
            false,
            false,
            false,
            "downgrade",
        ),
        (
            TransportError::RedirectDisallowedHost {
                host: SmolStr::new_static("evil.example"),
            },
            false,
            false,
            false,
            "evil.example",
        ),
        (TransportError::Cancelled, false, false, true, "cancelled"),
        (
            TransportError::InvalidWebSocketScheme {
                scheme: SmolStr::new_static("http"),
            },
            false,
            false,
            false,
            "http",
        ),
        (
            TransportError::WebSocketConnect {
                reason: SmolStr::new_static("ws"),
                is_timeout: true,
            },
            false,
            true,
            false,
            "ws",
        ),
        (
            TransportError::WebSocketConnect {
                reason: SmolStr::new_static("ws-refused"),
                is_timeout: false,
            },
            false,
            false,
            false,
            "ws-refused",
        ),
        (
            TransportError::WebSocketIo {
                reason: SmolStr::new_static("io"),
                is_timeout: false,
            },
            false,
            false,
            false,
            "io",
        ),
        (
            TransportError::WebSocketIo {
                reason: SmolStr::new_static("write timed out"),
                is_timeout: true,
            },
            false,
            true,
            false,
            "write timed out",
        ),
        (TransportError::Closed, false, false, true, "closed"),
    ];

    for (err, expect_connect, expect_timeout, expect_cancelled, snippet) in cases {
        let rendered = err.to_string();
        assert!(rendered.contains(snippet));
        assert_eq!(err.is_connect_only(), expect_connect);
        assert_eq!(err.is_timeout(), expect_timeout);
        assert_eq!(err.is_cancelled(), expect_cancelled);
    }
}

#[test]
fn proxy_normalize_host_and_bypass_rules() {
    assert_eq!(
        normalize_host("  Example.COM ").unwrap().as_str(),
        "example.com"
    );
    assert_eq!(normalize_host("[::1]").unwrap().as_str(), "::1");
    assert_eq!(normalize_host("[0:0:0:0:0:0:0:1]").unwrap().as_str(), "::1");
    assert_eq!(
        normalize_host("2001:0db8::0001").unwrap().as_str(),
        "2001:db8::1"
    );
    let long_host = format!("{}.COM", "A".repeat(260));
    assert_eq!(
        normalize_host(&long_host).unwrap().as_str(),
        long_host.to_ascii_lowercase()
    );
    assert!(normalize_host("   ").is_err());
    assert!(normalize_host("[]").is_err());
    assert!(normalize_host("[example.com]").is_err());
    assert!(normalize_host("[[::1]]").is_err());
    assert!(normalize_host("[::1").is_err());
    assert!(normalize_host("::1]").is_err());
    assert!(normalize_host("example.com:8080").is_err());
    assert!(normalize_host("bad host").is_err());
    assert!(normalize_host("bad/host").is_err());
    assert!(normalize_host("user@host").is_err());
    assert!(normalize_host("bad\r\nhost").is_err());
    assert!(normalize_host("bad\0host").is_err());

    let http_url = Url::parse("http://api.example.com:8080/v1").unwrap();
    let https_url = Url::parse("https://api.example.com/v1").unwrap();
    let fqdn_dot_url = Url::parse("https://api.example.com./v1").unwrap();
    let local_url = Url::parse("http://intranet/path").unwrap();
    let loopback_url = Url::parse("http://127.0.0.1:9000/").unwrap();
    let loopback_v6_url = Url::parse("http://[::1]:9000/").unwrap();
    let v4_mapped_loopback = Url::parse("http://[::ffff:127.0.0.1]:9000/").unwrap();
    let v4_mapped_private = Url::parse("http://[::ffff:10.1.2.3]:8080/").unwrap();
    let ip_v4_url = Url::parse("http://10.1.2.3:8080/").unwrap();
    let ip_v4_192 = Url::parse("http://192.168.1.1:8080/").unwrap();
    let ip_v6_url = Url::parse("http://[fe80::1]:8080/").unwrap();
    let ip_v6_noncanon = Url::parse("http://[fe80:0:0:0:0:0:0:1]:8080/").unwrap();
    let no_host_url = Url::parse("data:text/plain,hi").unwrap();

    let assert_bypass = |url: &Url, rules: &str, expected: bool| {
        assert_eq!(
            should_bypass(url, rules),
            expected,
            "rules={rules} url={url}"
        );
        let compiled = CompiledBypassTable::compile(rules);
        assert_eq!(
            compiled.matches(url),
            expected,
            "compiled rules={rules} url={url}"
        );
    };

    assert_bypass(&no_host_url, "*", false);
    assert_bypass(&http_url, "*", true);
    assert_bypass(&local_url, ", ; <LOCAL>", true);
    assert_bypass(&loopback_url, "<local>", true);
    assert_bypass(&loopback_v6_url, "<local>", true);
    assert_bypass(&v4_mapped_loopback, "<local>", true);
    assert_bypass(
        &Url::parse("http://api.localhost/").unwrap(),
        "<local>",
        true,
    );
    assert_bypass(&Url::parse("ws://api.localhost/").unwrap(), "<local>", true);
    assert_bypass(
        &Url::parse("http://sub.api.localhost./").unwrap(),
        "<local>",
        true,
    );
    assert_bypass(&Url::parse("http://localhost./").unwrap(), "<local>", true);
    assert_bypass(
        &Url::parse("http://notlocalhost.example/").unwrap(),
        "<local>",
        false,
    );
    assert_bypass(
        &Url::parse("http://localhost.example.com/").unwrap(),
        "<local>",
        false,
    );
    assert_bypass(&https_url, "<local>", false);
    assert_bypass(&ip_v4_url, "<local>", false);

    assert_bypass(&ip_v4_url, "10.0.0.0/8", true);
    assert_bypass(&v4_mapped_private, "10.0.0.0/8", true);
    assert_bypass(&v4_mapped_private, "::ffff:10.0.0.0/104", true);
    assert_bypass(&v4_mapped_loopback, "127.0.0.1", true);
    assert_bypass(&v4_mapped_loopback, "127.0.0.1:9000", true);
    assert_bypass(&v4_mapped_loopback, "127.0.0.1:9001", false);
    assert_bypass(&ip_v4_url, "0.0.0.0/0", true);
    assert_bypass(&ip_v4_url, "192.168.0.0/16", false);
    assert_bypass(&ip_v6_url, "fe80::/10", true);
    assert_bypass(&ip_v6_noncanon, "[fe80::1]:8080", true);
    assert_bypass(&ip_v6_url, "[fe80:0:0:0:0:0:0:1]:8080", true);
    assert_bypass(&ip_v6_url, "::/0", true);
    assert_bypass(&ip_v6_url, "2001::/16", false);
    assert_bypass(&ip_v6_url, "10.0.0.0/8", false);
    assert_bypass(&ip_v4_url, "10.0.0.0/33", false);
    assert_bypass(&ip_v6_url, "fe80::/129", false);
    assert_bypass(&ip_v4_url, "not-an-ip/8", false);
    assert_bypass(&ip_v4_url, "10.0.0.0/bad", false);

    assert_bypass(&ip_v4_192, "168.1.1", false);
    assert_bypass(&ip_v4_192, ".168.1.1", false);
    assert_bypass(&ip_v4_192, "1.1", false);
    assert_bypass(&ip_v4_192, "192.168.*", true);

    assert_bypass(&http_url, "api.example.com:8080", true);
    assert_bypass(&http_url, "api.example.com:9090", false);
    assert_bypass(&http_url, "api.example.com:bad", false);
    assert_bypass(&http_url, "api.example.com:0", false);
    assert_bypass(&ip_v6_url, "[fe80::1]:8080", true);
    assert_bypass(&ip_v6_url, "[fe80::1]", true);
    assert_bypass(&ip_v6_url, "[fe80::1]:9090", false);
    assert_bypass(&ip_v6_url, "[fe80::1]:bad", false);
    assert_bypass(&ip_v6_url, "[fe80::1", false);

    assert_bypass(&http_url, "http://api.example.com", true);
    assert_bypass(&https_url, "http://api.example.com", false);
    assert_bypass(&http_url, "http://api.example.com:8080/path", true);
    assert_bypass(&http_url, "bad scheme://api.example.com", false);
    assert_bypass(&http_url, "://api.example.com", false);
    assert_bypass(&http_url, "http://", false);

    assert_bypass(&http_url, "*.example.com", true);
    assert_bypass(&http_url, "api.?.example.com,api.example.com", true);
    assert_bypass(&http_url, "api.?.example.com", false);
    assert_bypass(&https_url, ".example.com", true);
    assert_bypass(&fqdn_dot_url, "example.com", true);
    assert_bypass(&fqdn_dot_url, ".example.com", true);
    assert_bypass(&fqdn_dot_url, "*.example.com", true);
    assert_bypass(&https_url, ".other.com", false);
    assert_bypass(
        &Url::parse("https://example.com").unwrap(),
        ".example.com",
        true,
    );
    assert_bypass(&https_url, "example.com", true);
    assert_bypass(
        &Url::parse("https://notexample.com").unwrap(),
        "example.com",
        false,
    );
    assert_bypass(&https_url, "other.com", false);

    assert!(glob_match("abc", "a?c"));
    assert!(glob_match("abcdef", "a*f**"));
    assert!(glob_match("abcbd", "a*bd"));
    assert!(!glob_match("abc", "a*d"));
}

#[test]
fn proxy_url_winhttp_and_env_parsing() {
    let http_url = Url::parse("http://api.example.com:8080/v1").unwrap();
    let https_url = Url::parse("https://api.example.com/v1").unwrap();
    let wss_url = Url::parse("wss://api.example.com/stream").unwrap();

    assert!(parse_proxy_url("   ", "http").is_err());
    assert!(parse_proxy_url("http://[::1", "http").is_err());
    assert!(parse_proxy_url("file:///tmp", "http").is_err());
    assert!(parse_proxy_url("http://example.com", "http").is_err());
    assert!(parse_proxy_url("https://example.com", "http").is_err());
    assert!(parse_proxy_url("http://example.com:0", "http").is_err());
    assert!(parse_proxy_url("ftp://example.com:2121", "http").is_err());
    assert!(parse_proxy_url("http://bad host:8080", "http").is_err());
    assert!(parse_proxy_url("http://%FF:pw@127.0.0.1:8080", "http").is_err());
    assert!(parse_proxy_url("http://user:%FE@127.0.0.1:8080", "http").is_err());

    let p_http_80 = parse_proxy_url("http://127.0.0.1:80", "http").unwrap();
    assert_eq!(
        p_http_80.endpoint_url().as_deref().map(String::as_str),
        Some("http://127.0.0.1:80")
    );
    let p_https_443 = parse_proxy_url("https://127.0.0.1:443", "http").unwrap();
    assert!(matches!(p_https_443, ResolvedProxy::Https(_)));
    assert_eq!(
        p_https_443.endpoint_url().as_deref().map(String::as_str),
        Some("https://127.0.0.1:443")
    );
    let p_v6_80 = parse_proxy_url("http://[::1]:80", "http").unwrap();
    assert_eq!(
        p_v6_80.endpoint_url().as_deref().map(String::as_str),
        Some("http://[::1]:80")
    );
    let p_v6_443 = parse_proxy_url("https://[::1]:443", "http").unwrap();
    assert_eq!(
        p_v6_443.endpoint_url().as_deref().map(String::as_str),
        Some("https://[::1]:443")
    );
    let p_http_path = parse_proxy_url("http://127.0.0.1:80/ignored?x=1", "http").unwrap();
    assert_eq!(
        p_http_path.endpoint_url().as_deref().map(String::as_str),
        Some("http://127.0.0.1:80")
    );

    let p_http = parse_proxy_url("http://u%201:p%3A2@127.0.0.1:8080", "http").unwrap();
    assert!(!p_http.is_direct());
    assert_eq!(
        p_http.endpoint_url().as_deref().map(String::as_str),
        Some("http://u%201:p%3A2@127.0.0.1:8080")
    );
    let p_https = parse_proxy_url("https://PROXY.EXAMPLE.COM:8443", "http").unwrap();
    assert!(matches!(p_https, ResolvedProxy::Https(_)));
    assert_eq!(
        p_https.endpoint_url().as_deref().map(String::as_str),
        Some("https://proxy.example.com:8443")
    );
    let p_s5 = parse_proxy_url("socks5://127.0.0.1:1080", "http").unwrap();
    assert_eq!(
        p_s5.endpoint_url().as_deref().map(String::as_str),
        Some("socks5://127.0.0.1:1080")
    );
    let p_s5_alias = parse_proxy_url("socks://127.0.0.1:1080", "http").unwrap();
    assert_eq!(p_s5_alias, p_s5);
    let p_s5h = parse_proxy_url("socks5h://[::1]:1080", "http").unwrap();
    assert_eq!(
        p_s5h.endpoint_url().as_deref().map(String::as_str),
        Some("socks5h://[::1]:1080")
    );
    let p_user_only = parse_proxy_url("http://alice@127.0.0.1:8080", "http").unwrap();
    assert_eq!(
        p_user_only.endpoint_url().as_deref().map(String::as_str),
        Some("http://alice:@127.0.0.1:8080")
    );
    let bracketed_ep = ResolvedProxy::Https(ProxyEndpoint {
        host: SmolStr::new_static("[::1]"),
        port: 8443,
        auth: None,
    });
    assert_eq!(
        bracketed_ep.endpoint_url().as_deref().map(String::as_str),
        Some("https://[::1]:8443")
    );
    assert!(ResolvedProxy::Direct.is_direct());
    assert!(ResolvedProxy::Direct.endpoint_url().is_none());

    assert_eq!(
        parse_winhttp_proxy_list("  ", &https_url).unwrap(),
        ResolvedProxy::Direct
    );
    assert_eq!(
        parse_winhttp_proxy_list(
            "http=127.0.0.1:8080;;https=127.0.0.1:8443;socks=127.0.0.1:1080",
            &https_url
        )
        .unwrap()
        .endpoint_url()
        .as_deref()
        .map(String::as_str),
        Some("http://127.0.0.1:8443")
    );
    assert_eq!(
        parse_winhttp_proxy_list("http=127.0.0.1:8080;http=127.0.0.1:8081", &http_url)
            .unwrap()
            .endpoint_url()
            .as_deref()
            .map(String::as_str),
        Some("http://127.0.0.1:8080")
    );
    assert_eq!(
        parse_winhttp_proxy_list("http://user:pa=ss@127.0.0.1:8080", &http_url)
            .unwrap()
            .endpoint_url()
            .as_deref()
            .map(String::as_str),
        Some("http://user:pa%3Dss@127.0.0.1:8080")
    );
    assert_eq!(
        parse_winhttp_proxy_list("http=127.0.0.1:8080;https=127.0.0.1:8443", &wss_url)
            .unwrap()
            .endpoint_url()
            .as_deref()
            .map(String::as_str),
        Some("http://127.0.0.1:8443")
    );
    assert_eq!(
        parse_winhttp_proxy_list("http=127.0.0.1:8080", &https_url)
            .unwrap()
            .endpoint_url()
            .as_deref()
            .map(String::as_str),
        Some("http://127.0.0.1:8080")
    );
    assert_eq!(
        parse_winhttp_proxy_list("socks=127.0.0.1:1080", &http_url)
            .unwrap()
            .endpoint_url()
            .as_deref()
            .map(String::as_str),
        Some("socks5h://127.0.0.1:1080")
    );
    assert_eq!(
        parse_winhttp_proxy_list("127.0.0.1:3128 127.0.0.1:3129", &http_url)
            .unwrap()
            .endpoint_url()
            .as_deref()
            .map(String::as_str),
        Some("http://127.0.0.1:3128")
    );
    assert_eq!(
        parse_winhttp_proxy_list("ftp=127.0.0.1:21", &http_url).unwrap(),
        ResolvedProxy::Direct
    );

    assert_eq!(
        parse_env_proxy(
            &https_url,
            &env_lookup(&[
                ("no_proxy", "   "),
                ("NO_PROXY", "example.com"),
                ("HTTPS_PROXY", "127.0.0.1:8080")
            ]),
        )
        .unwrap(),
        Some(ResolvedProxy::Direct)
    );
    assert_eq!(
        parse_env_proxy(
            &https_url,
            &env_lookup(&[("https_proxy", "https://127.0.0.1:8443")])
        )
        .unwrap()
        .unwrap()
        .endpoint_url()
        .as_deref()
        .map(String::as_str),
        Some("https://127.0.0.1:8443")
    );
    assert_eq!(
        parse_env_proxy(
            &http_url,
            &env_lookup(&[
                ("http_proxy", "  "),
                ("ALL_PROXY", "socks5://127.0.0.1:1080")
            ]),
        )
        .unwrap()
        .unwrap()
        .endpoint_url()
        .as_deref()
        .map(String::as_str),
        Some("socks5://127.0.0.1:1080")
    );
    assert_eq!(
        parse_env_proxy(&wss_url, &env_lookup(&[("SOCKS_SERVER", "127.0.0.1:1080")]),)
            .unwrap()
            .unwrap()
            .endpoint_url()
            .as_deref()
            .map(String::as_str),
        Some("socks5h://127.0.0.1:1080")
    );
    assert!(parse_env_proxy(&http_url, &env_lookup(&[("http_proxy", "ftp://a:2121")])).is_err());
    assert_eq!(parse_env_proxy(&http_url, &env_lookup(&[])).unwrap(), None);
}

#[test]
fn default_system_proxy_resolve_and_fingerprint() {
    let real = DefaultSystemProxy::default();
    let url = Url::parse("https://example.com/").unwrap();
    let _ = real.fingerprint();
    let _ = real.resolve(&url);
}

#[test]
fn os_system_proxy_winhttp_and_env_mock() {
    use platform_proxy::api::{SystemProxySource, WinHttpProxyConfig};

    use crate::proxy::system::OsSystemProxy;

    const TEST_ENV_KEYS: &[&str] = &[
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "NO_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "no_proxy",
        "SOCKS_SERVER",
    ];

    struct MockSystemProxySource {
        cfg: parking_lot::Mutex<Option<WinHttpProxyConfig>>,
        env: parking_lot::Mutex<AHashMap<String, String>>,
        winhttp_queries: AtomicUsize,
    }

    impl MockSystemProxySource {
        fn new(cfg: Option<WinHttpProxyConfig>, env: AHashMap<String, String>) -> Self {
            Self {
                cfg: parking_lot::Mutex::new(cfg),
                env: parking_lot::Mutex::new(env),
                winhttp_queries: AtomicUsize::new(0),
            }
        }
    }

    impl SystemProxySource for MockSystemProxySource {
        fn query_winhttp_ie_config(&self) -> Option<WinHttpProxyConfig> {
            self.winhttp_queries.fetch_add(1, Ordering::Relaxed);
            self.cfg.lock().clone()
        }

        fn env_var(&self, key: &str) -> Option<String> {
            self.env.lock().get(key).cloned()
        }

        fn fingerprint_env_keys(&self) -> &'static [&'static str] {
            TEST_ENV_KEYS
        }
    }

    let url = Url::parse("https://example.com/").unwrap();
    let http_url = Url::parse("http://example.com/").unwrap();

    let manual_source = Arc::new(MockSystemProxySource::new(
        Some(WinHttpProxyConfig {
            auto_detect: false,
            auto_config_url: None,
            proxy: Some("http=127.0.0.1:8080".to_owned()),
            proxy_bypass: Some("localhost".to_owned()),
        }),
        AHashMap::new(),
    ));
    let manual =
        OsSystemProxy::from_source(Arc::clone(&manual_source) as Arc<dyn SystemProxySource>);
    for _ in 0..100 {
        assert_eq!(
            manual
                .resolve(&url)
                .unwrap()
                .endpoint_url()
                .as_deref()
                .map(String::as_str),
            Some("http://127.0.0.1:8080")
        );
    }
    assert_eq!(manual_source.winhttp_queries.load(Ordering::Relaxed), 1);
    assert_eq!(
        manual
            .resolve(&Url::parse("http://localhost/").unwrap())
            .unwrap(),
        ResolvedProxy::Direct
    );
    assert_eq!(manual_source.winhttp_queries.load(Ordering::Relaxed), 1);

    let fp_initial = manual.fingerprint();
    {
        let mut cfg = manual_source.cfg.lock();
        let entry = cfg.as_mut().unwrap();
        entry.auto_detect = true;
        entry.auto_config_url = Some("http://wpad.local/wpad.dat".to_owned());
    }
    assert_eq!(manual.fingerprint(), fp_initial);

    {
        let mut cfg = manual_source.cfg.lock();
        cfg.as_mut().unwrap().proxy = Some("http=127.0.0.1:8081".to_owned());
    }
    assert_ne!(manual.fingerprint(), fp_initial);
    assert_eq!(
        manual
            .resolve(&url)
            .unwrap()
            .endpoint_url()
            .as_deref()
            .map(String::as_str),
        Some("http://127.0.0.1:8081")
    );

    let whitespace_proxy_env_fallback = OsSystemProxy::with_source(MockSystemProxySource::new(
        Some(WinHttpProxyConfig {
            auto_detect: false,
            auto_config_url: None,
            proxy: Some("   ".to_owned()),
            proxy_bypass: None,
        }),
        [("HTTPS_PROXY".to_owned(), "127.0.0.1:9001".to_owned())]
            .into_iter()
            .collect(),
    ));
    assert_eq!(
        whitespace_proxy_env_fallback
            .resolve(&url)
            .unwrap()
            .endpoint_url()
            .as_deref()
            .map(String::as_str),
        Some("http://127.0.0.1:9001")
    );

    let env_fallback = OsSystemProxy::with_source(MockSystemProxySource::new(
        None,
        [
            ("HTTPS_PROXY".to_owned(), "127.0.0.1:9000".to_owned()),
            ("HTTP_PROXY".to_owned(), "127.0.0.1:9002".to_owned()),
            ("NO_PROXY".to_owned(), "bypass.local".to_owned()),
        ]
        .into_iter()
        .collect(),
    ));
    assert_eq!(
        env_fallback
            .resolve(&url)
            .unwrap()
            .endpoint_url()
            .as_deref()
            .map(String::as_str),
        Some("http://127.0.0.1:9000")
    );
    assert_eq!(
        env_fallback
            .resolve(&http_url)
            .unwrap()
            .endpoint_url()
            .as_deref()
            .map(String::as_str),
        Some("http://127.0.0.1:9002")
    );
    assert_eq!(
        env_fallback
            .resolve(&Url::parse("https://bypass.local/").unwrap())
            .unwrap(),
        ResolvedProxy::Direct
    );

    let winhttp_full = OsSystemProxy::with_source(MockSystemProxySource::new(
        Some(WinHttpProxyConfig {
            auto_detect: false,
            auto_config_url: None,
            proxy: Some("https=127.0.0.1:8443;socks=127.0.0.1:1080".to_owned()),
            proxy_bypass: None,
        }),
        AHashMap::new(),
    ));
    assert_eq!(
        winhttp_full
            .resolve(&url)
            .unwrap()
            .endpoint_url()
            .as_deref()
            .map(String::as_str),
        Some("http://127.0.0.1:8443")
    );
    assert_eq!(
        winhttp_full
            .resolve(&http_url)
            .unwrap()
            .endpoint_url()
            .as_deref()
            .map(String::as_str),
        Some("socks5h://127.0.0.1:1080")
    );

    let winhttp_bare = OsSystemProxy::with_source(MockSystemProxySource::new(
        Some(WinHttpProxyConfig {
            auto_detect: false,
            auto_config_url: None,
            proxy: Some("127.0.0.1:3128".to_owned()),
            proxy_bypass: None,
        }),
        AHashMap::new(),
    ));
    assert_eq!(
        winhttp_bare
            .resolve(&url)
            .unwrap()
            .endpoint_url()
            .as_deref()
            .map(String::as_str),
        Some("http://127.0.0.1:3128")
    );

    let winhttp_ftp_only = OsSystemProxy::with_source(MockSystemProxySource::new(
        Some(WinHttpProxyConfig {
            auto_detect: false,
            auto_config_url: None,
            proxy: Some("ftp=127.0.0.1:21".to_owned()),
            proxy_bypass: None,
        }),
        AHashMap::new(),
    ));
    assert_eq!(
        winhttp_ftp_only.resolve(&url).unwrap(),
        ResolvedProxy::Direct
    );

    let env_all_and_socks = OsSystemProxy::with_source(MockSystemProxySource::new(
        None,
        [
            ("no_proxy".to_owned(), "   ".to_owned()),
            ("NO_PROXY".to_owned(), "skip.local".to_owned()),
            ("http_proxy".to_owned(), "   ".to_owned()),
            ("ALL_PROXY".to_owned(), "socks5://127.0.0.1:1080".to_owned()),
            ("SOCKS_SERVER".to_owned(), "127.0.0.1:1081".to_owned()),
        ]
        .into_iter()
        .collect(),
    ));
    assert_eq!(
        env_all_and_socks
            .resolve(&url)
            .unwrap()
            .endpoint_url()
            .as_deref()
            .map(String::as_str),
        Some("socks5://127.0.0.1:1080")
    );
    assert_eq!(
        env_all_and_socks
            .resolve(&Url::parse("https://skip.local/").unwrap())
            .unwrap(),
        ResolvedProxy::Direct
    );

    let env_http_only = OsSystemProxy::with_source(MockSystemProxySource::new(
        None,
        [("HTTP_PROXY".to_owned(), "127.0.0.1:8080".to_owned())]
            .into_iter()
            .collect(),
    ));
    assert_eq!(env_http_only.resolve(&url).unwrap(), ResolvedProxy::Direct);

    let env_bad = OsSystemProxy::with_source(MockSystemProxySource::new(
        None,
        [("HTTPS_PROXY".to_owned(), "ftp://bad:2121".to_owned())]
            .into_iter()
            .collect(),
    ));
    assert!(env_bad.resolve(&url).is_err());

    let direct = OsSystemProxy::with_source(MockSystemProxySource::new(
        Some(WinHttpProxyConfig::default()),
        AHashMap::new(),
    ));
    assert_eq!(direct.resolve(&url).unwrap(), ResolvedProxy::Direct);
}

#[test]
fn localhost_domain_matching() {
    for valid in [
        "localhost",
        "LOCALHOST",
        "localhost.",
        "LocalHost.",
        "api.localhost",
        "API.LOCALHOST",
        "api.localhost.",
        "sub.api.localhost",
        "a.b.c.localhost.",
    ] {
        assert!(is_localhost_domain(valid));
    }

    for invalid in [
        "",
        ".",
        "..",
        ".localhost",
        "..localhost",
        "localhost..",
        "foo..localhost",
        "a..b.localhost",
        "notlocalhost",
        "notlocalhost.",
        "localhost.example.com",
        "api.localhost.example.com",
        "测试域名测试域名",
        "测试.example.com",
    ] {
        assert!(!is_localhost_domain(invalid));
    }
}

#[tokio::test]
async fn localhost_dns_resolver_returns_loopback_addrs() {
    let expected = vec![
        SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)),
        SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::LOCALHOST, 0, 0, 0)),
    ];

    for host in [
        "localhost",
        "LOCALHOST.",
        "api.localhost",
        "API.LOCALHOST.",
        "sub.api.localhost",
    ] {
        let name: Name = host.parse().unwrap();
        let addrs: Vec<SocketAddr> = LocalhostDnsResolver.resolve(name).await.unwrap().collect();
        assert_eq!(addrs, expected);
    }

    let ip_name: Name = "127.0.0.1".parse().unwrap();
    let ip_addrs: Vec<SocketAddr> = LocalhostDnsResolver
        .resolve(ip_name)
        .await
        .unwrap()
        .collect();
    assert!(ip_addrs.contains(&SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))));

    let bad_name: Name = "nonexistent.invalid".parse().unwrap();
    assert!(LocalhostDnsResolver.resolve(bad_name).await.is_err());
}

#[test]
fn proxy_router_lock_free_table_swaps_and_pools() {
    let auth = ProxyAuth::new("u", "secret");
    assert_eq!(auth.username(), "u");
    assert_eq!(auth.password(), "secret");
    let auth_zero = ProxyAuth::from_zeroizing("u", Zeroizing::new("secret".to_owned()));
    assert_eq!(auth, auth_zero);
    let dbg = format!("{auth:?}");
    assert!(dbg.contains("<redacted>"));
    assert!(!dbg.contains("secret"));

    let k1 = RouteKey::new("venue:binance");
    let k2 = RouteKey::new_static("service:news");
    let k3 = RouteKey::new_static("service:https");
    assert_eq!(k1.as_str(), "venue:binance");
    assert_eq!(k2.as_str(), "service:news");
    let mut keys = AHashSet::new();
    keys.insert(k1.clone());
    keys.insert(k2.clone());
    assert_eq!(keys.len(), 2);

    let http_ep = ProxyEndpoint {
        host: SmolStr::new_static("127.0.0.1"),
        port: 8080,
        auth: Some(auth),
    };
    let https_ep = ProxyEndpoint {
        host: SmolStr::new_static("127.0.0.1"),
        port: 8443,
        auth: None,
    };
    let socks_ep = Socks5Endpoint {
        host: SmolStr::new_static("127.0.0.1"),
        port: 1080,
        auth: None,
        resolve_dns_at_remote: true,
    };

    let table = ProxyTable::default()
        .with_default(ProxyRule::System)
        .with_override(k1.clone(), ProxyRule::Http(http_ep.clone()))
        .with_override(k2.clone(), ProxyRule::Socks5(socks_ep.clone()))
        .with_override(k3.clone(), ProxyRule::Https(https_ep.clone()))
        .with_override(RouteKey::new_static("direct"), ProxyRule::Direct);

    let sys = Arc::new(FakeSystemProxy {
        result: Ok(ResolvedProxy::Direct),
        fp: AtomicU64::new(77),
    });
    let router = Arc::new(ProxyRouter::new(
        table.clone(),
        Arc::clone(&sys) as Arc<dyn SystemProxyProvider>,
    ));
    let rx = router.subscribe();
    assert_eq!(
        router.current_event(),
        ProxyRouterEvent {
            table_generation: 1,
            system_generation: 1,
        }
    );
    assert_eq!(
        *rx.borrow(),
        ProxyRouterEvent {
            table_generation: 1,
            system_generation: 1,
        }
    );
    assert!(router.current_table().uses_system());

    let url = Url::parse("https://example.com").unwrap();
    let r_sys = router
        .resolve(&RouteKey::new_static("other"), &url)
        .unwrap();
    assert_eq!(r_sys.os_fingerprint, 77);
    assert!(r_sys.rule_is_system);
    assert_eq!(r_sys.route_generation, 1);
    assert_eq!(r_sys.system_generation, 1);
    assert_eq!(router.os_fingerprint(), 77);
    sys.fp.store(88, Ordering::Relaxed);
    assert_eq!(router.os_fingerprint(), 77);
    assert!(router.refresh_system_proxy());
    assert_eq!(router.os_fingerprint(), 88);
    assert_eq!(
        router.current_event(),
        ProxyRouterEvent {
            table_generation: 1,
            system_generation: 2,
        }
    );

    let err_router = ProxyRouter::new(
        table,
        Arc::new(FakeSystemProxy {
            result: Err(TransportError::SystemProxy {
                reason: SmolStr::new_static("failed"),
            }),
            fp: AtomicU64::new(1),
        }),
    );
    assert!(matches!(
        err_router.resolve(&RouteKey::new_static("other"), &url),
        Err(TransportError::SystemProxy { .. })
    ));

    let r_http = router.resolve(&k1, &url).unwrap();
    assert_eq!(r_http.proxy, ResolvedProxy::Http(http_ep.clone()));
    let r_https = router.resolve(&k3, &url).unwrap();
    assert_eq!(r_https.proxy, ResolvedProxy::Https(https_ep.clone()));
    let r_s5 = router.resolve(&k2, &url).unwrap();
    assert_eq!(r_s5.proxy, ResolvedProxy::Socks5(socks_ep.clone()));
    let r_dir = router
        .resolve(&RouteKey::new_static("direct"), &url)
        .unwrap();
    assert_eq!(r_dir.proxy, ResolvedProxy::Direct);

    let done = Arc::new(AtomicBool::new(false));
    let start_barrier = Arc::new(std::sync::Barrier::new(5));
    let mut readers = Vec::new();
    for _ in 0..4 {
        let r = Arc::clone(&router);
        let d = Arc::clone(&done);
        let sb = Arc::clone(&start_barrier);
        let u = url.clone();
        let rk = k1.clone();
        readers.push(std::thread::spawn(move || {
            let mut last_gen = 0u64;
            let mut reads = 0usize;
            sb.wait();
            loop {
                let resolved = r.resolve(&rk, &u).unwrap();
                assert!(resolved.route_generation >= last_gen);
                last_gen = resolved.route_generation;
                assert!(matches!(
                    resolved.proxy,
                    ResolvedProxy::Direct | ResolvedProxy::Http(_) | ResolvedProxy::Socks5(_)
                ));
                reads += 1;
                if reads >= 1 && d.load(Ordering::Acquire) {
                    break;
                }
            }
            last_gen
        }));
    }

    start_barrier.wait();
    for step in 0..120 {
        let next_rule = match step % 3 {
            0 => ProxyRule::Direct,
            1 => ProxyRule::Http(http_ep.clone()),
            _ => ProxyRule::Socks5(socks_ep.clone()),
        };
        let outcome = router.update_table(ProxyTable::default().with_default(next_rule));
        assert!(outcome.changed);
        assert_eq!(outcome.table_generation, (step + 2) as u64);
    }
    done.store(true, Ordering::Release);
    for handle in readers {
        let seen = handle.join().unwrap();
        assert!(seen >= 1);
    }
    assert_eq!(rx.borrow().table_generation, 121);

    let k_dir = RouteKey::new_static("direct");
    let pool_router = ProxyRouter::new(
        ProxyTable::default()
            .with_override(k_dir.clone(), ProxyRule::Direct)
            .with_override(k1.clone(), ProxyRule::Http(http_ep.clone()))
            .with_override(k2.clone(), ProxyRule::Socks5(socks_ep)),
        Arc::clone(&sys) as Arc<dyn SystemProxyProvider>,
    );
    let p_dir = pool_router.resolve(&k_dir, &url).unwrap();
    let p_http = pool_router.resolve(&k1, &url).unwrap();
    let p_s5 = pool_router.resolve(&k2, &url).unwrap();

    let policy = TransportPolicy::default();
    assert!(!policy.allow_plaintext);
    let http_pool = HttpClientPool::with_capacity(policy.clone(), 0);
    assert!(http_pool.is_empty());
    let _c1 = http_pool
        .client(&k_dir, &p_dir, HttpProfile::api())
        .unwrap();
    assert_eq!(http_pool.len(), 1);
    let _c1_hit = http_pool
        .client(&k_dir, &p_dir, HttpProfile::api())
        .unwrap();
    let _c2 = http_pool
        .client(&k1, &p_http, HttpProfile::media())
        .unwrap();
    assert_eq!(http_pool.len(), 1);
    let _c2_reinsert = http_pool
        .client(&k1, &p_http, HttpProfile::metadata())
        .unwrap();
    let _c3 = http_pool
        .client(&k2, &p_s5, HttpProfile::download(1024))
        .unwrap();
    pool_router.update_table(ProxyTable::default());
    http_pool.evict_stale(&pool_router);
    assert!(http_pool.is_empty());

    let shared_pool = HttpClientPool::with_capacity(policy.clone(), 4);
    let _ = shared_pool
        .client(&k_dir, &p_dir, HttpProfile::api())
        .unwrap();
    let _ = shared_pool
        .client(&k_dir, &p_dir, HttpProfile::media())
        .unwrap();
    let _ = shared_pool
        .client(&k_dir, &p_dir, HttpProfile::metadata())
        .unwrap();
    let _ = shared_pool
        .client(&k_dir, &p_dir, HttpProfile::download(1024))
        .unwrap();
    let _ = shared_pool
        .client(&k_dir, &p_dir, HttpProfile::download(4096))
        .unwrap();
    assert_eq!(shared_pool.len(), 1);

    let lru_pool = HttpClientPool::with_capacity(policy.clone(), 2);
    let r_a = RouteKey::new_static("lru:a");
    let r_b = RouteKey::new_static("lru:b");
    let r_c = RouteKey::new_static("lru:c");
    let _ = lru_pool.client(&r_a, &p_dir, HttpProfile::api()).unwrap();
    let _ = lru_pool.client(&r_b, &p_dir, HttpProfile::api()).unwrap();
    let _ = lru_pool.client(&r_a, &p_dir, HttpProfile::api()).unwrap();
    let _ = lru_pool.client(&r_c, &p_dir, HttpProfile::api()).unwrap();
    assert_eq!(lru_pool.len(), 2);

    let bad_cert_policy = TransportPolicy {
        allow_plaintext: true,
        extra_root_certificates: vec![Bytes::from_static(b"not-a-der-cert")],
        user_agent: SmolStr::new_static("KytrixTest/0"),
    };
    assert!(matches!(
        build_http_client(&bad_cert_policy, &ResolvedProxy::Direct, HttpProfile::api()),
        Err(TransportError::ClientBuild { .. })
    ));
    assert!(matches!(
        build_ws_client(&bad_cert_policy, &ResolvedProxy::Direct),
        Err(TransportError::ClientBuild { .. })
    ));

    let bad_ua_policy = TransportPolicy {
        allow_plaintext: true,
        extra_root_certificates: Vec::new(),
        user_agent: SmolStr::new_static("Bad\nUA"),
    };
    assert!(matches!(
        build_http_client(&bad_ua_policy, &ResolvedProxy::Direct, HttpProfile::api()),
        Err(TransportError::ClientBuild { .. })
    ));
    assert!(matches!(
        build_ws_client(&bad_ua_policy, &ResolvedProxy::Direct),
        Err(TransportError::ClientBuild { .. })
    ));

    let bad_proxy = ResolvedProxy::Http(ProxyEndpoint {
        host: SmolStr::new_static("bad host"),
        port: 8080,
        auth: Some(ProxyAuth::new("alice", "TOP_SECRET_PROXY_PASS")),
    });
    let bad_http_err = build_http_client(&policy, &bad_proxy, HttpProfile::api()).unwrap_err();
    assert!(matches!(bad_http_err, TransportError::InvalidProxy { .. }));
    assert!(!bad_http_err.to_string().contains("TOP_SECRET_PROXY_PASS"));
    let bad_ws_err = build_ws_client(&policy, &bad_proxy).unwrap_err();
    assert!(matches!(bad_ws_err, TransportError::InvalidProxy { .. }));
    assert!(!bad_ws_err.to_string().contains("TOP_SECRET_PROXY_PASS"));
    assert!(
        build_http_client(&policy, &ResolvedProxy::Https(https_ep), HttpProfile::api()).is_ok()
    );

    let ws_pool_router = ProxyRouter::new(
        ProxyTable::default()
            .with_override(k_dir.clone(), ProxyRule::Direct)
            .with_override(k1.clone(), ProxyRule::Http(http_ep)),
        Arc::clone(&sys) as Arc<dyn SystemProxyProvider>,
    );
    let w_dir_r = ws_pool_router.resolve(&k_dir, &url).unwrap();
    let w_http_r = ws_pool_router.resolve(&k1, &url).unwrap();

    let ws_pool = WsClientPool::with_capacity(policy, 0);
    assert!(ws_pool.is_empty());
    let _w1 = ws_pool.client(&k_dir, &w_dir_r).unwrap();
    assert_eq!(ws_pool.len(), 1);
    let _w1_hit = ws_pool.client(&k_dir, &w_dir_r).unwrap();
    let _w2 = ws_pool.client(&k1, &w_http_r).unwrap();
    assert_eq!(ws_pool.len(), 1);
    ws_pool_router.update_table(ProxyTable::default());
    ws_pool.evict_stale(&ws_pool_router);
    assert!(ws_pool.is_empty());

    assert!(validate_ws_scheme(&Url::parse("wss://a.com").unwrap(), false).is_ok());
    assert!(validate_ws_scheme(&Url::parse("ws://a.com").unwrap(), true).is_ok());
    assert!(matches!(
        validate_ws_scheme(&Url::parse("ws://a.com").unwrap(), false),
        Err(TransportError::InvalidWebSocketScheme { .. })
    ));
    assert!(matches!(
        validate_ws_scheme(&Url::parse("https://a.com").unwrap(), true),
        Err(TransportError::InvalidWebSocketScheme { .. })
    ));

    assert!(is_followable_redirect(StatusCode::FOUND));
    assert!(is_followable_redirect(StatusCode::MOVED_PERMANENTLY));
    assert!(is_followable_redirect(StatusCode::SEE_OTHER));
    assert!(is_followable_redirect(StatusCode::TEMPORARY_REDIRECT));
    assert!(is_followable_redirect(StatusCode::PERMANENT_REDIRECT));
    assert!(!is_followable_redirect(StatusCode::MULTIPLE_CHOICES));
    assert!(!is_followable_redirect(StatusCode::NOT_MODIFIED));
    assert!(!is_followable_redirect(StatusCode::OK));

    let https_from = Url::parse("https://a.com/1").unwrap();
    let http_to = Url::parse("http://a.com/2").unwrap();
    let ftp_to = Url::parse("ftp://a.com/2").unwrap();
    let https_to = Url::parse("https://b.com/2").unwrap();
    assert!(matches!(
        validate_redirect_target(&https_from, &ftp_to, None),
        Err(TransportError::RedirectDisallowedScheme { .. })
    ));
    assert!(matches!(
        validate_redirect_target(&https_from, &http_to, None),
        Err(TransportError::RedirectDowngrade)
    ));
    let allow: HostAllowlist = Arc::new(|u| u.host_str() == Some("a.com"));
    assert!(matches!(
        validate_redirect_target(&https_from, &https_to, Some(&allow)),
        Err(TransportError::RedirectDisallowedHost { .. })
    ));
    assert!(validate_redirect_target(&https_from, &https_from, Some(&allow)).is_ok());

    let u1 = Utf8Bytes::from_static("hi");
    assert_eq!(u1.as_str(), "hi");
    assert_eq!(u1.as_bytes(), b"hi");
    assert_eq!(u1.len(), 2);
    assert!(!u1.is_empty());
    assert_eq!(&*u1, "hi");
    let borrowed: &str = std::borrow::Borrow::borrow(&u1);
    assert_eq!(borrowed, "hi");
    assert_eq!(u1, "hi");
    assert!(u1 == *"hi");
    assert_eq!(u1, String::from("hi"));
    assert_eq!(u1, SmolStr::new_static("hi"));
    assert_eq!(format!("{u1}"), "hi");
    assert_eq!(format!("{u1:?}"), "\"hi\"");
    let u_ref_str: &str = u1.as_ref();
    let u_ref_bytes: &[u8] = u1.as_ref();
    assert_eq!(u_ref_str, "hi");
    assert_eq!(u_ref_bytes, b"hi");
    assert_eq!(Utf8Bytes::from("hi"), u1);
    assert_eq!(Utf8Bytes::from(String::from("hi")), u1);
    assert_eq!(Utf8Bytes::from(SmolStr::new_static("hi")), u1);
    assert_eq!(Bytes::from(u1.clone()), Bytes::from_static(b"hi"));
    assert_eq!(Utf8Bytes::try_from(Bytes::from_static(b"hi")).unwrap(), u1);
    assert!(Utf8Bytes::try_from_bytes(Bytes::from_static(&[0xFF])).is_err());
    assert_eq!(u1.clone().into_bytes(), Bytes::from_static(b"hi"));
    assert!(Utf8Bytes::default().is_empty());

    assert_eq!(
        decode_frame(OpCode::Text, Bytes::from_static(b"hi")).unwrap(),
        WsMessage::Text(Utf8Bytes::from_static("hi"))
    );
    assert!(matches!(
        decode_frame(OpCode::Text, Bytes::from_static(&[0xFF])),
        Err(TransportError::WebSocketIo { .. })
    ));
    assert_eq!(
        decode_frame(OpCode::Binary, Bytes::from_static(b"bin")).unwrap(),
        WsMessage::Binary(Bytes::from_static(b"bin"))
    );
    assert_eq!(
        decode_frame(OpCode::Ping, Bytes::from_static(b"p")).unwrap(),
        WsMessage::Ping(Bytes::from_static(b"p"))
    );
    assert_eq!(
        decode_frame(OpCode::Pong, Bytes::from_static(b"q")).unwrap(),
        WsMessage::Pong(Bytes::from_static(b"q"))
    );
    assert_eq!(
        decode_frame(OpCode::Close, Bytes::new()).unwrap(),
        WsMessage::Close(None)
    );
    assert_eq!(
        decode_frame(OpCode::Close, Bytes::from_static(&[0x03, 0xE8, b'o', b'k'])).unwrap(),
        WsMessage::Close(Some(WsCloseFrame {
            code: 1000,
            reason: SmolStr::new_static("ok"),
        }))
    );
    assert!(matches!(
        decode_frame(OpCode::Close, Bytes::from_static(&[0x03])),
        Err(TransportError::WebSocketIo { .. })
    ));
    assert!(matches!(
        decode_frame(OpCode::Close, Bytes::from_static(&[0x03, 0xE8, 0xFF])),
        Err(TransportError::WebSocketIo { .. })
    ));
    assert!(matches!(
        decode_frame(OpCode::Continuation, Bytes::new()),
        Err(TransportError::WebSocketIo { .. })
    ));
}

#[tokio::test]
async fn lifecycle_barrier_deterministic_coordination() {
    let barrier = Arc::new(LifecycleBarrier::default());
    let permit = barrier.begin().unwrap();
    let token = permit.cancel_token().clone();
    assert!(!token.is_cancelled());
    let permit2 = barrier.begin().unwrap();
    assert_eq!(barrier.active_count(), 2);
    drop(permit2);
    assert_eq!(barrier.active_count(), 1);
    assert!(!barrier.shutdown_and_wait(Duration::from_millis(10)).await);

    let b_wait = Arc::clone(&barrier);
    let wait_task =
        tokio::spawn(async move { b_wait.shutdown_and_wait(Duration::from_secs(5)).await });
    while !barrier.is_cancelled() {
        tokio::task::yield_now().await;
    }
    tokio::task::yield_now().await;
    drop(permit);
    assert!(wait_task.await.unwrap());
    assert!(barrier.shutdown_and_wait(Duration::from_secs(1)).await);
    assert!(barrier.is_cancelled());
    assert!(token.is_cancelled());
    assert!(matches!(barrier.begin(), Err(TransportError::Closed)));

    let b2 = Arc::new(LifecycleBarrier::new());
    b2.cancel();
    assert!(b2.is_cancelled());

    for _ in 0..32 {
        let race_barrier = Arc::new(LifecycleBarrier::new());
        let shutdown_done = Arc::new(AtomicBool::new(false));
        let leaked = Arc::new(AtomicBool::new(false));
        let start = Arc::new(std::sync::Barrier::new(5));
        let mut threads = Vec::new();
        for _ in 0..4 {
            let b = Arc::clone(&race_barrier);
            let done = Arc::clone(&shutdown_done);
            let bad = Arc::clone(&leaked);
            let sb = Arc::clone(&start);
            threads.push(std::thread::spawn(move || {
                sb.wait();
                loop {
                    match b.begin() {
                        Ok(p) => {
                            if done.load(Ordering::Acquire) {
                                bad.store(true, Ordering::Release);
                            }
                            drop(p);
                        }
                        Err(TransportError::Closed) => break,
                        Err(_) => panic!("unexpected error"),
                    }
                }
            }));
        }
        start.wait();
        let drained = race_barrier.shutdown_and_wait(Duration::from_secs(2)).await;
        assert!(drained);
        assert_eq!(race_barrier.active_count(), 0);
        shutdown_done.store(true, Ordering::Release);
        for t in threads {
            t.join().unwrap();
        }
        assert!(!leaked.load(Ordering::Acquire));
    }
}

async fn spawn_test_http_server(
    stall_release: CancellationToken,
) -> (SocketAddr, mpsc::UnboundedReceiver<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (stall_tx, stall_rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let release = stall_release.clone();
            let tx = stall_tx.clone();
            tokio::spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |req: Request<Incoming>| {
                            let release = release.clone();
                            let tx = tx.clone();
                            async move {
                                let path = req.uri().path().to_owned();
                                let resp = match path.as_str() {
                                    "/ok" => Response::builder()
                                        .status(StatusCode::OK)
                                        .body(String::from("hello world"))
                                        .unwrap(),
                                    "/big" => Response::builder()
                                        .status(StatusCode::OK)
                                        .body("x".repeat(128))
                                        .unwrap(),
                                    "/redir-ok" => Response::builder()
                                        .status(StatusCode::FOUND)
                                        .header(LOCATION, "/ok")
                                        .body(String::new())
                                        .unwrap(),
                                    "/redir-loop" => Response::builder()
                                        .status(StatusCode::FOUND)
                                        .header(LOCATION, "/redir-loop")
                                        .body(String::new())
                                        .unwrap(),
                                    "/redir-missing" => Response::builder()
                                        .status(StatusCode::FOUND)
                                        .body(String::new())
                                        .unwrap(),
                                    "/redir-bad" => Response::builder()
                                        .status(StatusCode::FOUND)
                                        .header(LOCATION, "http://[::1")
                                        .body(String::new())
                                        .unwrap(),
                                    "/redir-ftp" => Response::builder()
                                        .status(StatusCode::FOUND)
                                        .header(LOCATION, "ftp://example.com/a")
                                        .body(String::new())
                                        .unwrap(),
                                    "/not-modified" => Response::builder()
                                        .status(StatusCode::NOT_MODIFIED)
                                        .body(String::new())
                                        .unwrap(),
                                    "/stall" => {
                                        let _ = tx.send(());
                                        release.cancelled().await;
                                        Response::builder()
                                            .status(StatusCode::OK)
                                            .body(String::from("late"))
                                            .unwrap()
                                    }
                                    _ => Response::builder()
                                        .status(StatusCode::NOT_FOUND)
                                        .body(String::new())
                                        .unwrap(),
                                };
                                Ok::<_, hyper::Error>(resp)
                            }
                        }),
                    )
                    .await;
            });
        }
    });
    (addr, stall_rx)
}

async fn spawn_raw_tcp_server(
    raw_response: &'static [u8],
    hold_release: Option<CancellationToken>,
) -> (SocketAddr, mpsc::UnboundedReceiver<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (accepted_tx, accepted_rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let release = hold_release.clone();
            let tx = accepted_tx.clone();
            tokio::spawn(async move {
                let mut scratch = [0u8; 1024];
                let _ = stream.read(&mut scratch).await;
                let _ = tx.send(());
                if !raw_response.is_empty() {
                    let _ = stream.write_all(raw_response).await;
                    let _ = stream.flush().await;
                }
                if let Some(token) = release {
                    token.cancelled().await;
                }
            });
        }
    });
    (addr, accepted_rx)
}

async fn spawn_test_ws_server(close_after_first: bool) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |mut req: Request<Incoming>| async move {
                            let (resp, fut) = yawc::WebSocket::upgrade(&mut req).unwrap();
                            tokio::spawn(async move {
                                let mut ws = fut.await.unwrap();
                                while let Some(frame) = ws.next().await {
                                    match frame.opcode() {
                                        OpCode::Text | OpCode::Binary | OpCode::Pong => {
                                            let _ = ws.send(frame).await;
                                            if close_after_first {
                                                break;
                                            }
                                        }
                                        OpCode::Ping | OpCode::Continuation => {}
                                        OpCode::Close => break,
                                    }
                                }
                            });
                            Ok::<_, hyper::Error>(resp)
                        }),
                    )
                    .with_upgrades()
                    .await;
            });
        }
    });
    addr
}

async fn spawn_unreading_ws_server(park_release: CancellationToken) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let release = park_release.clone();
            tokio::spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |mut req: Request<Incoming>| {
                            let release = release.clone();
                            async move {
                                let (resp, fut) = yawc::WebSocket::upgrade(&mut req).unwrap();
                                tokio::spawn(async move {
                                    let _ws = fut.await.unwrap();
                                    release.cancelled().await;
                                });
                                Ok::<_, hyper::Error>(resp)
                            }
                        }),
                    )
                    .with_upgrades()
                    .await;
            });
        }
    });
    addr
}

#[tokio::test]
async fn http_executor_streaming_limits_redirects_and_faults() {
    let server_release = CancellationToken::new();
    let (http_addr, mut stall_rx) = spawn_test_http_server(server_release.clone()).await;
    let (chunked_addr, _) = spawn_raw_tcp_server(
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n10\r\n0123456789abcdef\r\n0\r\n\r\n",
        None,
    )
    .await;
    let (truncated_addr, _) =
        spawn_raw_tcp_server(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nhello", None).await;
    let (tls_close_addr, _) = spawn_raw_tcp_server(b"", None).await;

    let closed_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed_addr = closed_listener.local_addr().unwrap();
    drop(closed_listener);

    let policy = TransportPolicy {
        allow_plaintext: true,
        extra_root_certificates: Vec::new(),
        user_agent: SmolStr::new_static("KytrixTest/0.1"),
    };
    let hub = TransportHub::with_system_proxy(
        policy.clone(),
        ProxyTable::default(),
        Arc::new(FakeSystemProxy {
            result: Ok(ResolvedProxy::Direct),
            fp: AtomicU64::new(1),
        }),
    );
    assert_eq!(hub.policy(), &policy);
    assert!(hub.http_pool().is_empty());
    assert!(hub.ws_pool().is_empty());

    let hub_default = TransportHub::new(policy.clone());
    assert_eq!(
        hub_default.router().current_event(),
        ProxyRouterEvent {
            table_generation: 1,
            system_generation: 1,
        }
    );

    let exec = hub.http();
    let route = RouteKey::new_static("test");
    let cancel = CancellationToken::new();

    let resp = exec
        .send(
            HttpRequest {
                route_key: route.clone(),
                method: Method::POST,
                url: Url::parse(&format!("http://{http_addr}/ok")).unwrap(),
                profile: HttpProfile::api(),
                headers: HeaderMap::new(),
                body: Some(Bytes::from_static(b"body")),
            },
            &cancel,
        )
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.content_length(), Some(11));
    assert!(resp.headers().contains_key(http::header::CONTENT_LENGTH));
    let body = resp.read_bytes_limited(64, &cancel).await.unwrap();
    assert_eq!(body.as_ref(), b"hello world");

    let mut resp_chunk = exec
        .send(
            HttpRequest::get(
                route.clone(),
                Url::parse(&format!("http://{http_addr}/ok")).unwrap(),
                HttpProfile::api(),
            ),
            &cancel,
        )
        .await
        .unwrap();
    let first = resp_chunk.next_chunk(&cancel).await.unwrap();
    assert_eq!(first.unwrap().as_ref(), b"hello world");
    drop(resp_chunk);

    let resp_stream = exec
        .get_with_redirects(
            &route,
            Url::parse(&format!("http://{http_addr}/redir-ok")).unwrap(),
            HttpProfile::metadata(),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await
        .unwrap();
    let mut collected = Vec::new();
    let count = resp_stream
        .stream_limited(64, &cancel, &mut |chunk| {
            collected.extend_from_slice(&chunk);
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(count, 11);
    assert_eq!(collected, b"hello world");

    let resp_cb_err = exec
        .send(
            HttpRequest::get(
                route.clone(),
                Url::parse(&format!("http://{http_addr}/ok")).unwrap(),
                HttpProfile::api(),
            ),
            &cancel,
        )
        .await
        .unwrap();
    assert!(matches!(
        resp_cb_err
            .stream_limited(64, &cancel, &mut |_| Err(TransportError::Cancelled))
            .await,
        Err(TransportError::Cancelled)
    ));

    let resp_big = exec
        .send(
            HttpRequest::get(
                route.clone(),
                Url::parse(&format!("http://{http_addr}/big")).unwrap(),
                HttpProfile::api(),
            ),
            &cancel,
        )
        .await
        .unwrap();
    assert!(matches!(
        resp_big.read_bytes_limited(32, &cancel).await,
        Err(TransportError::ResponseBodyTooLarge { .. })
    ));

    let resp_big_stream = exec
        .send(
            HttpRequest::get(
                route.clone(),
                Url::parse(&format!("http://{http_addr}/big")).unwrap(),
                HttpProfile::api(),
            ),
            &cancel,
        )
        .await
        .unwrap();
    assert!(matches!(
        resp_big_stream
            .stream_limited(32, &cancel, &mut |_| Ok(()))
            .await,
        Err(TransportError::ResponseBodyTooLarge { .. })
    ));

    let resp_chunked_big = exec
        .send(
            HttpRequest::get(
                route.clone(),
                Url::parse(&format!("http://{chunked_addr}/")).unwrap(),
                HttpProfile::api(),
            ),
            &cancel,
        )
        .await
        .unwrap();
    assert!(matches!(
        resp_chunked_big.read_bytes_limited(8, &cancel).await,
        Err(TransportError::ResponseBodyTooLarge { .. })
    ));

    let resp_chunked_stream_big = exec
        .send(
            HttpRequest::get(
                route.clone(),
                Url::parse(&format!("http://{chunked_addr}/")).unwrap(),
                HttpProfile::api(),
            ),
            &cancel,
        )
        .await
        .unwrap();
    assert!(matches!(
        resp_chunked_stream_big
            .stream_limited(8, &cancel, &mut |_| Ok(()))
            .await,
        Err(TransportError::ResponseBodyTooLarge { .. })
    ));

    let resp_trunc = exec
        .send(
            HttpRequest::get(
                route.clone(),
                Url::parse(&format!("http://{truncated_addr}/")).unwrap(),
                HttpProfile::api(),
            ),
            &cancel,
        )
        .await
        .unwrap();
    assert!(matches!(
        resp_trunc.read_bytes_limited(1024, &cancel).await,
        Err(TransportError::ResponseRead { .. })
    ));

    let resp_trunc_stream = exec
        .send(
            HttpRequest::get(
                route.clone(),
                Url::parse(&format!("http://{truncated_addr}/")).unwrap(),
                HttpProfile::api(),
            ),
            &cancel,
        )
        .await
        .unwrap();
    assert!(matches!(
        resp_trunc_stream
            .stream_limited(1024, &cancel, &mut |_| Ok(()))
            .await,
        Err(TransportError::ResponseRead { .. })
    ));

    let pre_cancelled = CancellationToken::new();
    pre_cancelled.cancel();

    let resp_read_cancel = exec
        .send(
            HttpRequest::get(
                route.clone(),
                Url::parse(&format!("http://{http_addr}/ok")).unwrap(),
                HttpProfile::api(),
            ),
            &cancel,
        )
        .await
        .unwrap();
    assert!(matches!(
        resp_read_cancel
            .read_bytes_limited(64, &pre_cancelled)
            .await,
        Err(TransportError::Cancelled)
    ));

    let resp_304 = exec
        .get_with_redirects(
            &route,
            Url::parse(&format!("http://{http_addr}/not-modified")).unwrap(),
            HttpProfile::metadata(),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await
        .unwrap();
    assert_eq!(resp_304.status, StatusCode::NOT_MODIFIED);
    drop(resp_304);

    assert!(matches!(
        exec.get_with_redirects(
            &route,
            Url::parse(&format!("http://{http_addr}/redir-loop")).unwrap(),
            HttpProfile {
                max_redirects: 1,
                ..HttpProfile::metadata()
            },
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await,
        Err(TransportError::RedirectLimit { limit: 1 })
    ));

    assert!(matches!(
        exec.get_with_redirects(
            &route,
            Url::parse(&format!("http://{http_addr}/redir-missing")).unwrap(),
            HttpProfile::metadata(),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await,
        Err(TransportError::RedirectMissingLocation)
    ));

    assert!(matches!(
        exec.get_with_redirects(
            &route,
            Url::parse(&format!("http://{http_addr}/redir-bad")).unwrap(),
            HttpProfile::metadata(),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await,
        Err(TransportError::RedirectMalformedLocation { .. })
    ));

    assert!(matches!(
        exec.get_with_redirects(
            &route,
            Url::parse(&format!("http://{http_addr}/redir-ftp")).unwrap(),
            HttpProfile::metadata(),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await,
        Err(TransportError::RedirectDisallowedScheme { .. })
    ));

    let deny_host: HostAllowlist = Arc::new(|_| false);
    assert!(matches!(
        exec.get_with_redirects(
            &route,
            Url::parse(&format!("http://{http_addr}/ok")).unwrap(),
            HttpProfile::metadata(),
            HeaderMap::new(),
            Some(&deny_host),
            &cancel,
        )
        .await,
        Err(TransportError::RedirectDisallowedHost { .. })
    ));

    assert!(matches!(
        exec.get_with_redirects(
            &route,
            Url::parse(&format!("http://{closed_addr}/")).unwrap(),
            HttpProfile::metadata(),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await,
        Err(TransportError::Request {
            is_connect: true,
            ..
        })
    ));

    assert!(matches!(
        exec.send(
            HttpRequest::get(
                route.clone(),
                Url::parse(&format!("http://{closed_addr}/")).unwrap(),
                HttpProfile::api(),
            ),
            &cancel,
        )
        .await,
        Err(TransportError::Request {
            is_connect: true,
            ..
        })
    ));

    let Err(secret_err) = exec
        .send(
            HttpRequest::get(
                route.clone(),
                Url::parse(&format!(
                    "http://{closed_addr}/api?api_key=TOP_SECRET_QUERY_VALUE"
                ))
                .unwrap(),
                HttpProfile::api(),
            ),
            &cancel,
        )
        .await
    else {
        panic!("expected connect error");
    };
    assert!(!secret_err.to_string().contains("TOP_SECRET_QUERY_VALUE"));

    let https_only_hub = TransportHub::new(TransportPolicy::default());
    assert!(matches!(
        https_only_hub
            .http()
            .send(
                HttpRequest::get(
                    route.clone(),
                    Url::parse(&format!("http://{http_addr}/ok")).unwrap(),
                    HttpProfile::api(),
                ),
                &cancel,
            )
            .await,
        Err(TransportError::Request { .. })
    ));
    assert!(matches!(
        https_only_hub
            .http()
            .send(
                HttpRequest::get(
                    route.clone(),
                    Url::parse(&format!("https://{tls_close_addr}/")).unwrap(),
                    HttpProfile::api(),
                ),
                &cancel,
            )
            .await,
        Err(TransportError::Request {
            is_connect: true,
            ..
        })
    ));

    let timeout_profile = HttpProfile {
        request_timeout: Some(Duration::from_millis(40)),
        ..HttpProfile::api()
    };
    assert!(matches!(
        exec.send(
            HttpRequest::get(
                route.clone(),
                Url::parse(&format!("http://{http_addr}/stall")).unwrap(),
                timeout_profile,
            ),
            &cancel,
        )
        .await,
        Err(TransportError::Request {
            is_timeout: true,
            ..
        })
    ));
    let _ = tokio::time::timeout(Duration::from_secs(2), stall_rx.recv())
        .await
        .unwrap();

    assert!(matches!(
        exec.send(
            HttpRequest::get(
                route.clone(),
                Url::parse(&format!("http://{http_addr}/stall")).unwrap(),
                HttpProfile::api(),
            ),
            &pre_cancelled,
        )
        .await,
        Err(TransportError::Cancelled)
    ));

    let mid_req_cancel = CancellationToken::new();
    let mid_req_exec = hub.http();
    let mid_req_route = route.clone();
    let mid_req_url = Url::parse(&format!("http://{http_addr}/stall")).unwrap();
    let mid_req_token = mid_req_cancel.clone();
    let mid_req_task = tokio::spawn(async move {
        mid_req_exec
            .send(
                HttpRequest::get(mid_req_route, mid_req_url, HttpProfile::api()),
                &mid_req_token,
            )
            .await
    });
    assert!(
        tokio::time::timeout(Duration::from_secs(2), stall_rx.recv())
            .await
            .unwrap()
            .is_some()
    );
    mid_req_cancel.cancel();
    assert!(matches!(
        mid_req_task.await.unwrap(),
        Err(TransportError::Cancelled)
    ));

    let bad_sys_hub = TransportHub::with_system_proxy(
        policy.clone(),
        ProxyTable::default().with_default(ProxyRule::System),
        Arc::new(FakeSystemProxy {
            result: Err(TransportError::SystemProxy {
                reason: SmolStr::new_static("nope"),
            }),
            fp: AtomicU64::new(1),
        }),
    );
    assert!(matches!(
        bad_sys_hub
            .http()
            .send(
                HttpRequest::get(
                    route.clone(),
                    Url::parse(&format!("http://{http_addr}/ok")).unwrap(),
                    HttpProfile::api(),
                ),
                &cancel,
            )
            .await,
        Err(TransportError::SystemProxy { .. })
    ));

    let bad_ua_hub = TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        extra_root_certificates: Vec::new(),
        user_agent: SmolStr::new_static("Bad\nUA"),
    });
    assert!(matches!(
        bad_ua_hub
            .http()
            .send(
                HttpRequest::get(
                    route.clone(),
                    Url::parse(&format!("http://{http_addr}/ok")).unwrap(),
                    HttpProfile::api(),
                ),
                &cancel,
            )
            .await,
        Err(TransportError::ClientBuild { .. })
    ));

    let mid_close_hub = TransportHub::new(policy);
    let mid_exec = mid_close_hub.http();
    let mid_route = route.clone();
    let mid_url = Url::parse(&format!("http://{http_addr}/stall")).unwrap();
    let mid_cancel = cancel.clone();
    let mid_task = tokio::spawn(async move {
        mid_exec
            .send(
                HttpRequest::get(mid_route, mid_url, HttpProfile::api()),
                &mid_cancel,
            )
            .await
    });
    assert!(
        tokio::time::timeout(Duration::from_secs(2), stall_rx.recv())
            .await
            .unwrap()
            .is_some()
    );
    mid_close_hub.lifecycle().cancel();
    assert!(matches!(
        mid_task.await.unwrap(),
        Err(TransportError::Closed)
    ));
    assert!(matches!(
        mid_close_hub
            .http()
            .send(
                HttpRequest::get(
                    route,
                    Url::parse(&format!("http://{http_addr}/ok")).unwrap(),
                    HttpProfile::api(),
                ),
                &cancel,
            )
            .await,
        Err(TransportError::Closed)
    ));

    server_release.cancel();
    assert!(https_only_hub.shutdown(Duration::from_secs(2)).await);
    assert!(hub.shutdown(Duration::from_secs(2)).await);
}

#[tokio::test]
async fn ws_roundtrip_and_fault_injection_matrix() {
    let server_release = CancellationToken::new();
    let (http_addr, _) = spawn_test_http_server(server_release.clone()).await;
    let ws_addr = spawn_test_ws_server(false).await;
    let ws_eof_addr = spawn_test_ws_server(true).await;
    let ws_unreading_addr = spawn_unreading_ws_server(server_release.clone()).await;
    let (stall_addr, mut stall_accepted_rx) =
        spawn_raw_tcp_server(b"", Some(server_release.clone())).await;

    let policy = TransportPolicy {
        allow_plaintext: true,
        extra_root_certificates: Vec::new(),
        user_agent: SmolStr::new_static("KytrixTest/0.1"),
    };
    let hub = TransportHub::with_system_proxy(
        policy.clone(),
        ProxyTable::default(),
        Arc::new(FakeSystemProxy {
            result: Ok(ResolvedProxy::Direct),
            fp: AtomicU64::new(1),
        }),
    );
    let route = RouteKey::new_static("ws-test");
    let cancel = CancellationToken::new();
    let pre_cancelled = CancellationToken::new();
    pre_cancelled.cancel();

    let ws_no_hdr = hub
        .ws_pool()
        .connect(
            hub.router(),
            hub.lifecycle(),
            &route,
            Url::parse(&format!("ws://{ws_addr}/ws")).unwrap(),
            HeaderMap::new(),
            &cancel,
        )
        .await
        .unwrap();
    assert_eq!(hub.ws_pool().len(), 1);
    ws_no_hdr.close().await;

    let mut headers = HeaderMap::new();
    headers.insert("x-test", HeaderValue::from_static("1"));
    let mut ws = hub
        .ws_pool()
        .connect(
            hub.router(),
            hub.lifecycle(),
            &route,
            Url::parse(&format!("ws://{ws_addr}/ws")).unwrap(),
            headers,
            &cancel,
        )
        .await
        .unwrap();
    assert_eq!(hub.ws_pool().len(), 1);
    assert_eq!(ws.route().proxy, ResolvedProxy::Direct);

    ws.send_text("ping-text", &cancel).await.unwrap();
    assert_eq!(
        ws.recv(&cancel).await.unwrap(),
        Some(WsMessage::Text(Utf8Bytes::from_static("ping-text")))
    );
    ws.send_binary(Bytes::from_static(b"abc"), &cancel)
        .await
        .unwrap();
    assert_eq!(
        ws.recv(&cancel).await.unwrap(),
        Some(WsMessage::Binary(Bytes::from_static(b"abc")))
    );
    ws.send_ping(Bytes::from_static(b"1234"), &cancel)
        .await
        .unwrap();
    assert_eq!(
        ws.recv(&cancel).await.unwrap(),
        Some(WsMessage::Pong(Bytes::from_static(b"1234")))
    );
    ws.send_pong(Bytes::from_static(b"5678"), &cancel)
        .await
        .unwrap();
    assert_eq!(
        ws.recv(&cancel).await.unwrap(),
        Some(WsMessage::Pong(Bytes::from_static(b"5678")))
    );
    assert!(matches!(
        ws.send_ping(Bytes::from(vec![b'a'; 126]), &cancel).await,
        Err(TransportError::WebSocketIo {
            is_timeout: false,
            ..
        })
    ));
    assert!(matches!(
        ws.send_pong(Bytes::from(vec![b'a'; 126]), &cancel).await,
        Err(TransportError::WebSocketIo {
            is_timeout: false,
            ..
        })
    ));
    assert!(matches!(
        ws.send_text("x", &pre_cancelled).await,
        Err(TransportError::Cancelled)
    ));
    ws.send_text("still-healthy", &cancel).await.unwrap();
    assert_eq!(
        ws.recv(&cancel).await.unwrap(),
        Some(WsMessage::Text(Utf8Bytes::from_static("still-healthy")))
    );
    assert!(matches!(
        ws.recv(&pre_cancelled).await,
        Err(TransportError::Cancelled)
    ));
    ws.close().await;

    let mut ws_eof = hub
        .ws_pool()
        .connect(
            hub.router(),
            hub.lifecycle(),
            &route,
            Url::parse(&format!("ws://{ws_eof_addr}/ws")).unwrap(),
            HeaderMap::new(),
            &cancel,
        )
        .await
        .unwrap();
    ws_eof.send_text("bye", &cancel).await.unwrap();
    let _ = ws_eof.recv(&cancel).await.unwrap();
    assert_eq!(ws_eof.recv(&cancel).await.unwrap(), None);
    let mut write_failed = false;
    for _ in 0..64 {
        if ws_eof.send_text("after-eof", &cancel).await.is_err() {
            write_failed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert!(write_failed);
    drop(ws_eof);

    let fast_ws_pool =
        WsClientPool::new(policy.clone()).with_timeouts(Duration::from_millis(50), Duration::ZERO);
    assert!(matches!(
        fast_ws_pool
            .connect(
                hub.router(),
                hub.lifecycle(),
                &route,
                Url::parse(&format!("ws://{http_addr}/ok")).unwrap(),
                HeaderMap::new(),
                &cancel,
            )
            .await,
        Err(TransportError::WebSocketConnect {
            is_timeout: false,
            ..
        })
    ));
    assert!(matches!(
        fast_ws_pool
            .connect(
                hub.router(),
                hub.lifecycle(),
                &route,
                Url::parse(&format!("ws://{stall_addr}/ws")).unwrap(),
                HeaderMap::new(),
                &cancel,
            )
            .await,
        Err(TransportError::WebSocketConnect {
            is_timeout: true,
            ..
        })
    ));
    let _ = tokio::time::timeout(Duration::from_secs(2), stall_accepted_rx.recv())
        .await
        .unwrap();
    assert!(matches!(
        fast_ws_pool
            .connect(
                hub.router(),
                hub.lifecycle(),
                &route,
                Url::parse(&format!("ws://{stall_addr}/ws")).unwrap(),
                HeaderMap::new(),
                &pre_cancelled,
            )
            .await,
        Err(TransportError::Cancelled)
    ));
    assert!(matches!(
        fast_ws_pool
            .connect(
                hub.router(),
                hub.lifecycle(),
                &route,
                Url::parse("http://not-ws").unwrap(),
                HeaderMap::new(),
                &cancel,
            )
            .await,
        Err(TransportError::InvalidWebSocketScheme { .. })
    ));

    let bad_sys_hub = TransportHub::with_system_proxy(
        policy.clone(),
        ProxyTable::default().with_default(ProxyRule::System),
        Arc::new(FakeSystemProxy {
            result: Err(TransportError::SystemProxy {
                reason: SmolStr::new_static("nope"),
            }),
            fp: AtomicU64::new(1),
        }),
    );
    assert!(matches!(
        bad_sys_hub
            .ws_pool()
            .connect(
                bad_sys_hub.router(),
                bad_sys_hub.lifecycle(),
                &route,
                Url::parse(&format!("ws://{ws_addr}/ws")).unwrap(),
                HeaderMap::new(),
                &cancel,
            )
            .await,
        Err(TransportError::SystemProxy { .. })
    ));

    let bad_ua_hub = TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        extra_root_certificates: Vec::new(),
        user_agent: SmolStr::new_static("Bad\nUA"),
    });
    assert!(matches!(
        bad_ua_hub
            .ws_pool()
            .connect(
                bad_ua_hub.router(),
                bad_ua_hub.lifecycle(),
                &route,
                Url::parse(&format!("ws://{ws_addr}/ws")).unwrap(),
                HeaderMap::new(),
                &cancel,
            )
            .await,
        Err(TransportError::ClientBuild { .. })
    ));
    let mut bad_hdrs = HeaderMap::new();
    bad_hdrs.insert("x-a", HeaderValue::from_static("1"));
    assert!(matches!(
        bad_ua_hub
            .ws_pool()
            .connect(
                bad_ua_hub.router(),
                bad_ua_hub.lifecycle(),
                &route,
                Url::parse(&format!("ws://{ws_addr}/ws")).unwrap(),
                bad_hdrs,
                &cancel,
            )
            .await,
        Err(TransportError::ClientBuild { .. })
    ));

    let zero_write_pool =
        WsClientPool::new(policy.clone()).with_timeouts(Duration::from_secs(5), Duration::ZERO);
    let mut ws_zero = zero_write_pool
        .connect(
            hub.router(),
            hub.lifecycle(),
            &route,
            Url::parse(&format!("ws://{ws_unreading_addr}/ws")).unwrap(),
            HeaderMap::new(),
            &cancel,
        )
        .await
        .unwrap();
    let big_incompressible = incompressible_payload(512 * 1024);
    let mut timed_out = false;
    for _ in 0..64 {
        if let Err(TransportError::WebSocketIo {
            reason,
            is_timeout: true,
        }) = ws_zero
            .send_binary(big_incompressible.clone(), &cancel)
            .await
            && reason.as_str().contains("timed out")
        {
            timed_out = true;
            break;
        }
    }
    assert!(timed_out);
    assert!(matches!(
        ws_zero.send_text("after-poison", &cancel).await,
        Err(TransportError::WebSocketIo {
            is_timeout: false,
            ..
        })
    ));
    ws_zero.close().await;

    let ws_close_hub = TransportHub::new(policy.clone());
    let ws_close_pool = Arc::clone(ws_close_hub.ws_pool());
    let ws_close_router = Arc::clone(ws_close_hub.router());
    let ws_close_life = Arc::clone(ws_close_hub.lifecycle());
    let ws_connect_abort = tokio::spawn(async move {
        ws_close_pool
            .connect(
                &ws_close_router,
                &ws_close_life,
                &RouteKey::new_static("t"),
                Url::parse(&format!("ws://{stall_addr}/ws")).unwrap(),
                HeaderMap::new(),
                &CancellationToken::new(),
            )
            .await
    });
    assert!(
        tokio::time::timeout(Duration::from_secs(2), stall_accepted_rx.recv())
            .await
            .unwrap()
            .is_some()
    );
    ws_close_hub.lifecycle().cancel();
    assert!(matches!(
        ws_connect_abort.await.unwrap(),
        Err(TransportError::Closed)
    ));
    assert!(matches!(
        ws_close_hub
            .ws_pool()
            .connect(
                ws_close_hub.router(),
                ws_close_hub.lifecycle(),
                &route,
                Url::parse(&format!("ws://{ws_addr}/ws")).unwrap(),
                HeaderMap::new(),
                &cancel,
            )
            .await,
        Err(TransportError::Closed)
    ));

    let ws_io_close_hub = TransportHub::new(policy);
    let mut ws_io = ws_io_close_hub
        .ws_pool()
        .connect(
            ws_io_close_hub.router(),
            ws_io_close_hub.lifecycle(),
            &route,
            Url::parse(&format!("ws://{ws_addr}/ws")).unwrap(),
            HeaderMap::new(),
            &cancel,
        )
        .await
        .unwrap();
    ws_io_close_hub.lifecycle().cancel();
    assert!(matches!(
        ws_io.send_text("x", &cancel).await,
        Err(TransportError::Closed)
    ));
    assert!(matches!(
        ws_io.recv(&cancel).await,
        Err(TransportError::Closed)
    ));
    drop(ws_io);

    server_release.cancel();
    assert!(hub.shutdown(Duration::from_secs(2)).await);
}

#[tokio::test]
async fn http_executor_resolves_localhost_subdomains_to_loopback() {
    let release = CancellationToken::new();
    let (addr, _) = spawn_test_http_server(release.clone()).await;
    let hub = TransportHub::with_system_proxy(
        TransportPolicy {
            allow_plaintext: true,
            ..TransportPolicy::default()
        },
        ProxyTable::default().with_default(ProxyRule::Direct),
        Arc::new(FakeSystemProxy {
            result: Ok(ResolvedProxy::Direct),
            fp: AtomicU64::new(1),
        }),
    );
    let cancel = CancellationToken::new();
    let route = RouteKey::new_static("service:kytrix");

    for host in ["api.localhost", "sub.api.localhost"] {
        let url = Url::parse(&format!("http://{host}:{}/ok", addr.port())).unwrap();
        let resp = hub
            .http()
            .send(
                HttpRequest::get(route.clone(), url, HttpProfile::api()),
                &cancel,
            )
            .await
            .unwrap();
        assert_eq!(resp.status, StatusCode::OK);
        let body = resp.read_bytes_limited(1024, &cancel).await.unwrap();
        assert_eq!(body, Bytes::from_static(b"hello world"));
    }

    if let Ok(v6_listener) = TcpListener::bind("[::1]:0").await {
        let v6_port = v6_listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            if let Ok((stream, _)) = v6_listener.accept().await {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(|_req: Request<Incoming>| async move {
                            Ok::<_, hyper::Error>(
                                Response::builder()
                                    .status(StatusCode::OK)
                                    .body(String::from("v6 ok"))
                                    .unwrap(),
                            )
                        }),
                    )
                    .await;
            }
        });
        let v6_url = Url::parse(&format!("http://api.localhost:{v6_port}/ok")).unwrap();
        let resp = hub
            .http()
            .send(HttpRequest::get(route, v6_url, HttpProfile::api()), &cancel)
            .await
            .unwrap();
        assert_eq!(resp.status, StatusCode::OK);
        let body = resp.read_bytes_limited(1024, &cancel).await.unwrap();
        assert_eq!(body, Bytes::from_static(b"v6 ok"));
    }

    release.cancel();
    assert!(hub.shutdown(Duration::from_secs(2)).await);
}

#[tokio::test]
async fn ws_pool_resolves_localhost_subdomains_to_loopback() {
    let ws_addr = spawn_test_ws_server(false).await;
    let hub = TransportHub::with_system_proxy(
        TransportPolicy {
            allow_plaintext: true,
            ..TransportPolicy::default()
        },
        ProxyTable::default().with_default(ProxyRule::Direct),
        Arc::new(FakeSystemProxy {
            result: Ok(ResolvedProxy::Direct),
            fp: AtomicU64::new(1),
        }),
    );
    let cancel = CancellationToken::new();
    let route = RouteKey::new_static("service:kytrix");
    let ws_url = Url::parse(&format!("ws://api.localhost:{}/ws", ws_addr.port())).unwrap();

    let mut ws = hub
        .ws_pool()
        .connect(
            hub.router(),
            hub.lifecycle(),
            &route,
            ws_url,
            HeaderMap::new(),
            &cancel,
        )
        .await
        .unwrap();
    ws.send_text("ping", &cancel).await.unwrap();
    let echoed = ws.recv(&cancel).await.unwrap();
    assert_eq!(
        echoed,
        Some(WsMessage::Text(Utf8Bytes::from_static("ping")))
    );
    ws.close().await;

    assert!(hub.shutdown(Duration::from_secs(2)).await);
}

#[tokio::test]
async fn http_redirect_header_stripping_cumulative_timeout_and_mid_body_shutdown() {
    async fn spawn_header_echo_server(
        redirect_target: Option<String>,
        hop_delay: Duration,
    ) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let target = redirect_target.clone();
                tokio::spawn(async move {
                    let io = TokioIo::new(stream);
                    let _ = http1::Builder::new()
                        .serve_connection(
                            io,
                            service_fn(move |req: Request<Incoming>| {
                                let target = target.clone();
                                async move {
                                    if !hop_delay.is_zero() {
                                        tokio::time::sleep(hop_delay).await;
                                    }
                                    let path = req.uri().path().to_owned();
                                    let resp = match path.as_str() {
                                        "/same" => Response::builder()
                                            .status(StatusCode::FOUND)
                                            .header(LOCATION, "/echo")
                                            .body(String::new())
                                            .unwrap(),
                                        "/cross" => Response::builder()
                                            .status(StatusCode::FOUND)
                                            .header(LOCATION, target.unwrap_or_default())
                                            .body(String::new())
                                            .unwrap(),
                                        "/slow1" => Response::builder()
                                            .status(StatusCode::FOUND)
                                            .header(LOCATION, "/slow2")
                                            .body(String::new())
                                            .unwrap(),
                                        "/slow2" => Response::builder()
                                            .status(StatusCode::FOUND)
                                            .header(LOCATION, "/echo")
                                            .body(String::new())
                                            .unwrap(),
                                        "/300" => Response::builder()
                                            .status(StatusCode::MULTIPLE_CHOICES)
                                            .header(LOCATION, "/echo")
                                            .body(String::from("choices"))
                                            .unwrap(),
                                        "/echo" => {
                                            let mut lines = Vec::new();
                                            for (k, v) in req.headers() {
                                                if let Ok(vs) = v.to_str() {
                                                    lines.push(format!("{}:{vs}", k.as_str()));
                                                }
                                            }
                                            lines.sort();
                                            Response::builder()
                                                .status(StatusCode::OK)
                                                .body(lines.join("\n"))
                                                .unwrap()
                                        }
                                        _ => Response::builder()
                                            .status(StatusCode::NOT_FOUND)
                                            .body(String::new())
                                            .unwrap(),
                                    };
                                    Ok::<_, hyper::Error>(resp)
                                }
                            }),
                        )
                        .await;
                });
            }
        });
        addr
    }

    let addr_b = spawn_header_echo_server(None, Duration::ZERO).await;
    let addr_a =
        spawn_header_echo_server(Some(format!("http://{addr_b}/echo")), Duration::ZERO).await;
    let slow_addr = spawn_header_echo_server(None, Duration::from_millis(45)).await;

    let policy = TransportPolicy {
        allow_plaintext: true,
        extra_root_certificates: Vec::new(),
        user_agent: SmolStr::new_static("KytrixTest/0.1"),
    };
    let hub = TransportHub::new(policy.clone());
    let exec = hub.http();
    let route = RouteKey::new_static("redir-sec");
    let cancel = CancellationToken::new();

    let mut hdrs = HeaderMap::new();
    hdrs.insert(AUTHORIZATION, HeaderValue::from_static("Bearer secret-tok"));
    hdrs.insert(
        PROXY_AUTHORIZATION,
        HeaderValue::from_static("Basic proxy-tok"),
    );
    hdrs.insert(COOKIE, HeaderValue::from_static("sid=abc123"));
    hdrs.insert(
        HeaderName::from_static("dpop"),
        HeaderValue::from_static("dpop-proof"),
    );
    let mut sensitive_val = HeaderValue::from_static("top-secret");
    sensitive_val.set_sensitive(true);
    hdrs.insert(HeaderName::from_static("x-custom-secret"), sensitive_val);
    hdrs.insert(
        HeaderName::from_static("x-trace"),
        HeaderValue::from_static("keep-me"),
    );
    hdrs.insert(HOST, HeaderValue::from_str(&addr_a.to_string()).unwrap());

    let same_resp = exec
        .get_with_redirects(
            &route,
            Url::parse(&format!("http://{addr_a}/same")).unwrap(),
            HttpProfile::metadata(),
            hdrs.clone(),
            None,
            &cancel,
        )
        .await
        .unwrap();
    let same_body = String::from_utf8(
        same_resp
            .read_bytes_limited(4096, &cancel)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(same_body.contains("authorization:Bearer secret-tok"));
    assert!(same_body.contains("cookie:sid=abc123"));
    assert!(same_body.contains("dpop:dpop-proof"));
    assert!(same_body.contains("x-custom-secret:top-secret"));
    assert!(same_body.contains("x-trace:keep-me"));

    let cross_resp = exec
        .get_with_redirects(
            &route,
            Url::parse(&format!("http://{addr_a}/cross")).unwrap(),
            HttpProfile::metadata(),
            hdrs,
            None,
            &cancel,
        )
        .await
        .unwrap();
    let cross_body = String::from_utf8(
        cross_resp
            .read_bytes_limited(4096, &cancel)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(!cross_body.contains("authorization:"));
    assert!(!cross_body.contains("proxy-authorization:"));
    assert!(!cross_body.contains("cookie:"));
    assert!(!cross_body.contains("dpop:"));
    assert!(!cross_body.contains("x-custom-secret:"));
    assert!(cross_body.contains(&format!("host:{addr_b}")));
    assert!(cross_body.contains("x-trace:keep-me"));

    let resp_300 = exec
        .get_with_redirects(
            &route,
            Url::parse(&format!("http://{addr_a}/300")).unwrap(),
            HttpProfile::metadata(),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await
        .unwrap();
    assert_eq!(resp_300.status, StatusCode::MULTIPLE_CHOICES);
    let body_300 = resp_300.read_bytes_limited(64, &cancel).await.unwrap();
    assert_eq!(body_300.as_ref(), b"choices");

    let cum_timeout = HttpProfile {
        request_timeout: Some(Duration::from_millis(75)),
        max_redirects: 5,
        ..HttpProfile::metadata()
    };
    assert!(matches!(
        exec.get_with_redirects(
            &route,
            Url::parse(&format!("http://{slow_addr}/slow1")).unwrap(),
            cum_timeout,
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await,
        Err(TransportError::Request {
            is_timeout: true,
            ..
        })
    ));

    let (empty_addr, _) =
        spawn_raw_tcp_server(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n", None).await;
    let empty_resp = exec
        .send(
            HttpRequest::get(
                route.clone(),
                Url::parse(&format!("http://{empty_addr}/")).unwrap(),
                HttpProfile::api(),
            ),
            &cancel,
        )
        .await
        .unwrap();
    assert!(
        empty_resp
            .read_bytes_limited(64, &cancel)
            .await
            .unwrap()
            .is_empty()
    );

    let multi_chunk_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let multi_chunk_addr = multi_chunk_listener.local_addr().unwrap();
    tokio::spawn(async move {
        for _ in 0..2 {
            let Ok((mut s, _)) = multi_chunk_listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 512];
                let _ = s.read(&mut buf).await;
                let _ = s
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n",
                    )
                    .await;
                let _ = s.flush().await;
                tokio::time::sleep(Duration::from_millis(15)).await;
                let _ = s.write_all(b"6\r\n world\r\n0\r\n\r\n").await;
                let _ = s.flush().await;
            });
        }
    });
    let multi_ok = exec
        .send(
            HttpRequest::get(
                route.clone(),
                Url::parse(&format!("http://{multi_chunk_addr}/")).unwrap(),
                HttpProfile::api(),
            ),
            &cancel,
        )
        .await
        .unwrap();
    assert_eq!(
        multi_ok
            .read_bytes_limited(64, &cancel)
            .await
            .unwrap()
            .as_ref(),
        b"hello world"
    );
    let multi_too_big = exec
        .send(
            HttpRequest::get(
                route.clone(),
                Url::parse(&format!("http://{multi_chunk_addr}/")).unwrap(),
                HttpProfile::api(),
            ),
            &cancel,
        )
        .await
        .unwrap();
    assert!(matches!(
        multi_too_big.read_bytes_limited(8, &cancel).await,
        Err(TransportError::ResponseBodyTooLarge {
            limit: 8,
            actual: Some(11),
        })
    ));

    let hold = CancellationToken::new();
    let (partial_addr, mut partial_rx) = spawn_raw_tcp_server(
        b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\npart",
        Some(hold.clone()),
    )
    .await;

    let close_hub_1 = TransportHub::new(policy.clone());
    let resp_close_1 = close_hub_1
        .http()
        .send(
            HttpRequest::get(
                route.clone(),
                Url::parse(&format!("http://{partial_addr}/")).unwrap(),
                HttpProfile::api(),
            ),
            &cancel,
        )
        .await
        .unwrap();
    let _ = partial_rx.recv().await;
    let c1 = cancel.clone();
    let read_task = tokio::spawn(async move { resp_close_1.read_bytes_limited(256, &c1).await });
    tokio::time::sleep(Duration::from_millis(15)).await;
    close_hub_1.lifecycle().cancel();
    assert!(matches!(
        read_task.await.unwrap(),
        Err(TransportError::Closed)
    ));

    let close_hub_2 = TransportHub::new(policy);
    let resp_close_2 = close_hub_2
        .http()
        .send(
            HttpRequest::get(
                route,
                Url::parse(&format!("http://{partial_addr}/")).unwrap(),
                HttpProfile::api(),
            ),
            &cancel,
        )
        .await
        .unwrap();
    let _ = partial_rx.recv().await;
    let c2 = cancel.clone();
    let stream_task =
        tokio::spawn(async move { resp_close_2.stream_limited(256, &c2, &mut |_| Ok(())).await });
    tokio::time::sleep(Duration::from_millis(15)).await;
    close_hub_2.lifecycle().cancel();
    assert!(matches!(
        stream_task.await.unwrap(),
        Err(TransportError::Closed)
    ));

    hold.cancel();
    assert!(hub.shutdown(Duration::from_secs(2)).await);
}

#[tokio::test]
async fn ws_upgrade_validation_custom_headers_and_protocol_error_propagation() {
    fn compute_accept(key: &str) -> String {
        use base64::Engine;
        let mut hasher = Sha1::new();
        hasher.update(key.as_bytes());
        hasher.update(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
        base64::engine::general_purpose::STANDARD.encode(hasher.finalize())
    }

    async fn spawn_raw_ws_script_server(
        mode: &'static str,
        raw_after_upgrade: &'static [u8],
    ) -> (SocketAddr, mpsc::UnboundedReceiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (req_tx, req_rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let tx = req_tx.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::with_capacity(1024);
                    let mut tmp = [0u8; 512];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        let Ok(n) = stream.read(&mut tmp).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                    }
                    let req_text = String::from_utf8_lossy(&buf).into_owned();
                    let key = req_text
                        .lines()
                        .find_map(|line| {
                            let (k, v) = line.split_once(':')?;
                            k.trim()
                                .eq_ignore_ascii_case("sec-websocket-key")
                                .then(|| v.trim().to_owned())
                        })
                        .unwrap_or_default();
                    let _ = tx.send(req_text);
                    let accept = compute_accept(&key);
                    let resp = match mode {
                        "bad_upgrade" => format!(
                            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: h2c\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
                        ),
                        "bad_connection" => format!(
                            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: keep-alive\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
                        ),
                        "bad_accept" => "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: AAAAAAAAAAAAAAAAAAAAAAAAAAAA\r\n\r\n".to_owned(),
                        "with_ext" => format!(
                            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\nSec-WebSocket-Extensions: permessage-deflate\r\n\r\n"
                        ),
                        _ => format!(
                            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: WebSocket\r\nConnection: keep-alive, Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
                        ),
                    };
                    let _ = stream.write_all(resp.as_bytes()).await;
                    if !raw_after_upgrade.is_empty() {
                        let _ = stream.write_all(raw_after_upgrade).await;
                    }
                    let _ = stream.flush().await;
                    if mode == "hold_after_payload" {
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                });
            }
        });
        (addr, req_rx)
    }

    let policy = TransportPolicy {
        allow_plaintext: true,
        extra_root_certificates: Vec::new(),
        user_agent: SmolStr::new_static("KytrixTest/0.1"),
    };
    let hub = TransportHub::new(policy);
    let route = RouteKey::new_static("ws-proto");
    let cancel = CancellationToken::new();

    for mode in ["bad_upgrade", "bad_connection", "bad_accept"] {
        let (addr, _) = spawn_raw_ws_script_server(mode, b"").await;
        assert!(matches!(
            hub.ws_pool()
                .connect(
                    hub.router(),
                    hub.lifecycle(),
                    &route,
                    Url::parse(&format!("ws://{addr}/ws")).unwrap(),
                    HeaderMap::new(),
                    &cancel,
                )
                .await,
            Err(TransportError::WebSocketConnect {
                is_timeout: false,
                ..
            })
        ));
    }

    let (rsv_addr, mut hdr_rx) =
        spawn_raw_ws_script_server("hold_after_payload", &[0xC1, 0x02, b'h', b'i']).await;
    let mut custom = HeaderMap::new();
    custom.insert(AUTHORIZATION, HeaderValue::from_static("Bearer ws-tok"));
    custom.insert(
        HeaderName::from_static("sec-websocket-protocol"),
        HeaderValue::from_static("kytrix.v1"),
    );
    let mut ws_rsv = hub
        .ws_pool()
        .connect(
            hub.router(),
            hub.lifecycle(),
            &route,
            Url::parse(&format!("ws://{rsv_addr}/ws")).unwrap(),
            custom,
            &cancel,
        )
        .await
        .unwrap();
    let seen_req = hdr_rx.recv().await.unwrap().to_ascii_lowercase();
    assert!(seen_req.contains("authorization: bearer ws-tok"));
    assert!(seen_req.contains("sec-websocket-protocol: kytrix.v1"));
    assert!(matches!(
        ws_rsv.recv(&cancel).await,
        Err(TransportError::WebSocketIo {
            is_timeout: false,
            ..
        })
    ));
    drop(ws_rsv);

    let (trunc_addr, _) =
        spawn_raw_ws_script_server("close_immediately", &[0x82, 0x0A, 0x01, 0x02]).await;
    let mut ws_trunc = hub
        .ws_pool()
        .connect(
            hub.router(),
            hub.lifecycle(),
            &route,
            Url::parse(&format!("ws://{trunc_addr}/ws")).unwrap(),
            HeaderMap::new(),
            &cancel,
        )
        .await
        .unwrap();
    assert!(matches!(
        ws_trunc.recv(&cancel).await,
        Err(TransportError::WebSocketIo {
            is_timeout: false,
            ..
        })
    ));
    drop(ws_trunc);

    let close_frame: &[u8] = &[
        0x88, 0x0C, 0x03, 0xE9, b'g', b'o', b'i', b'n', b'g', b' ', b'a', b'w', b'a', b'y',
    ];
    let (close_addr, _) = spawn_raw_ws_script_server("hold_after_payload", close_frame).await;
    let mut ws_close = hub
        .ws_pool()
        .connect(
            hub.router(),
            hub.lifecycle(),
            &route,
            Url::parse(&format!("ws://{close_addr}/ws")).unwrap(),
            HeaderMap::new(),
            &cancel,
        )
        .await
        .unwrap();
    assert_eq!(
        ws_close.recv(&cancel).await.unwrap(),
        Some(WsMessage::Close(Some(WsCloseFrame {
            code: 1001,
            reason: SmolStr::new_static("going away"),
        })))
    );
    drop(ws_close);

    let (ext_addr, _) = spawn_raw_ws_script_server("with_ext", close_frame).await;
    let mut ws_ext = hub
        .ws_pool()
        .connect(
            hub.router(),
            hub.lifecycle(),
            &route,
            Url::parse(&format!("ws://{ext_addr}/ws")).unwrap(),
            HeaderMap::new(),
            &cancel,
        )
        .await
        .unwrap();
    assert!(matches!(
        ws_ext.recv(&cancel).await.unwrap(),
        Some(WsMessage::Close(Some(_)))
    ));
    drop(ws_ext);

    let closed_ws_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed_ws_addr = closed_ws_listener.local_addr().unwrap();
    drop(closed_ws_listener);
    assert!(matches!(
        hub.ws_pool()
            .connect(
                hub.router(),
                hub.lifecycle(),
                &route,
                Url::parse(&format!("wss://{closed_ws_addr}/ws")).unwrap(),
                HeaderMap::new(),
                &cancel,
            )
            .await,
        Err(TransportError::WebSocketConnect { .. })
    ));

    let fast_ws = WsClientPool::new(TransportPolicy {
        allow_plaintext: true,
        extra_root_certificates: Vec::new(),
        user_agent: SmolStr::new_static("KytrixTest/0.1"),
    })
    .with_timeouts(Duration::from_millis(50), Duration::from_secs(1));
    assert!(matches!(
        fast_ws
            .connect(
                hub.router(),
                hub.lifecycle(),
                &route,
                Url::parse("wss://127.0.0.1/ws").unwrap(),
                HeaderMap::new(),
                &cancel,
            )
            .await,
        Err(TransportError::WebSocketConnect { .. })
    ));

    assert!(hub.shutdown(Duration::from_secs(2)).await);
}

fn dns_label_strategy() -> impl Strategy<Value = String> {
    "[a-zA-Z0-9][a-zA-Z0-9-]{0,7}"
}

fn proxy_auth_strategy() -> impl Strategy<Value = Option<ProxyAuth>> {
    prop_oneof![
        Just(None),
        ("[a-zA-Z0-9._%:=@-]{1,10}", "[a-zA-Z0-9!@$%:=@/_-]{0,10}")
            .prop_map(|(u, p)| Some(ProxyAuth::new(u, p))),
    ]
}

fn proxy_port_strategy() -> impl Strategy<Value = u16> {
    prop_oneof![Just(80u16), Just(443u16), Just(1080u16), 1u16..=65535u16,]
}

fn proxy_host_strategy() -> impl Strategy<Value = SmolStr> {
    prop_oneof![
        prop::collection::vec("[a-zA-Z][a-zA-Z0-9]{0,5}", 1..3)
            .prop_map(|labels| SmolStr::new(labels.join(".").to_ascii_lowercase())),
        any::<[u8; 4]>().prop_map(|o| SmolStr::new(Ipv4Addr::from(o).to_string())),
        any::<[u16; 8]>().prop_map(|s| SmolStr::new(Ipv6Addr::from(s).to_string())),
    ]
}

proptest! {
    #[test]
    fn proptest_localhost_domain_invariants(
        labels in prop::collection::vec(dns_label_strategy(), 1..4),
        trailing_dot in any::<bool>(),
        upper_tld in any::<bool>(),
    ) {
        let tld = if upper_tld { "LOCALHOST" } else { "localhost" };
        let suffix = if trailing_dot { "." } else { "" };
        let fqdn = format!("{}.{tld}{suffix}", labels.join("."));
        prop_assert!(is_localhost_domain(&fqdn));

        let non_local = format!("{}.example{suffix}", labels.join("."));
        prop_assert!(!is_localhost_domain(&non_local));

        let empty_label = format!("{}..{tld}", labels.join("."));
        prop_assert!(!is_localhost_domain(&empty_label));
    }

    #[test]
    fn proptest_normalize_host_and_glob_invariants(
        labels in prop::collection::vec("[a-zA-Z0-9-]{1,8}", 1..4),
        v6_segs in any::<[u16; 8]>(),
        bracketed_v6 in any::<bool>(),
        bad_char in prop_oneof![Just(' '), Just('/'), Just('@'), Just('\r'), Just('\n')],
        plain in "[a-z0-9]{1,16}",
    ) {
        let raw_domain = labels.join(".");
        let input = format!("  {raw_domain}  ");
        let norm1 = normalize_host(&input).unwrap();
        let norm2 = normalize_host(norm1.as_str()).unwrap();
        prop_assert_eq!(&norm1, &norm2);
        prop_assert_eq!(norm1.as_str(), raw_domain.to_ascii_lowercase());
        let bracketed_domain = format!("[{raw_domain}]");
        prop_assert!(normalize_host(&bracketed_domain).is_err());

        let v6 = Ipv6Addr::from(v6_segs);
        let v6_input = if bracketed_v6 {
            format!("  [{v6}]  ")
        } else {
            format!("  {v6}  ")
        };
        let v6_norm = normalize_host(&v6_input).unwrap();
        prop_assert_eq!(v6_norm.as_str(), v6.to_string());

        let bad_input = format!("{}{bad_char}host", labels[0]);
        let bad_is_invalid_proxy = matches!(
            normalize_host(&bad_input),
            Err(TransportError::InvalidProxy { .. })
        );
        prop_assert!(bad_is_invalid_proxy);

        let all_q = "?".repeat(plain.len());
        let plain_plus_x = format!("{plain}x");
        prop_assert!(glob_match(&plain, "*"));
        prop_assert!(glob_match(&plain, &all_q));
        prop_assert!(glob_match(&plain, &plain));
        prop_assert!(!glob_match(&plain_plus_x, &plain));
    }

    #[test]
    fn proptest_bypass_matching_invariants(
        octets in any::<[u8; 4]>(),
        v4_prefix in 0u8..=32u8,
        v6_segs in any::<[u16; 8]>(),
        v6_prefix in 0u8..=128u8,
        port in 1u16..=65535,
        sub in "[a-z]{1,8}",
        domain in "[a-z]{2,8}\\.[a-z]{2,5}",
    ) {
        let ip = Ipv4Addr::from(octets);
        let ip_url = Url::parse(&format!("http://{ip}:{port}/")).unwrap();
        let mapped_url = Url::parse(&format!("http://[::ffff:{ip}]:{port}/")).unwrap();
        let ip_cidr_exact = format!("{ip}/32");
        let ip_cidr_prefix = format!("{ip}/{v4_prefix}");
        let flipped = Ipv4Addr::new(octets[0] ^ 1, octets[1], octets[2], octets[3]);
        let ip_cidr_flipped = format!("{flipped}/32");
        prop_assert!(should_bypass(&ip_url, "*"));
        prop_assert!(should_bypass(&ip_url, "0.0.0.0/0"));
        prop_assert!(should_bypass(&ip_url, &ip_cidr_exact));
        prop_assert!(should_bypass(&ip_url, &ip_cidr_prefix));
        prop_assert!(should_bypass(&mapped_url, &ip_cidr_prefix));
        prop_assert!(!should_bypass(&ip_url, &ip_cidr_flipped));
        prop_assert_eq!(
            CompiledBypassTable::compile(&ip_cidr_prefix).matches(&ip_url),
            should_bypass(&ip_url, &ip_cidr_prefix)
        );
        prop_assert_eq!(
            CompiledBypassTable::compile(&ip_cidr_prefix).matches(&mapped_url),
            should_bypass(&mapped_url, &ip_cidr_prefix)
        );

        let v6 = Ipv6Addr::from(v6_segs);
        let v6_url = Url::parse(&format!("http://[{v6}]:{port}/")).unwrap();
        let v6_cidr = format!("{v6}/{v6_prefix}");
        prop_assert!(should_bypass(&v6_url, &v6_cidr));
        prop_assert!(CompiledBypassTable::compile(&v6_cidr).matches(&v6_url));

        let host_url = Url::parse(&format!("http://{sub}.{domain}:{port}/path")).unwrap();
        let dot_domain = format!(".{domain}");
        let host_port_rule = format!("{sub}.{domain}:{port}");
        let other_port = if port == u16::MAX { port - 1 } else { port + 1 };
        let other_port_rule = format!("{sub}.{domain}:{other_port}");
        let not_domain = format!("not{domain}");
        let mixed_rules = format!("{domain},{dot_domain},{host_port_rule},{ip_cidr_prefix},{v6_cidr}");
        let compiled = CompiledBypassTable::compile(&mixed_rules);
        prop_assert!(should_bypass(&host_url, &domain));
        prop_assert!(should_bypass(&host_url, &dot_domain));
        prop_assert!(should_bypass(&host_url, &host_port_rule));
        prop_assert!(!should_bypass(&host_url, &other_port_rule));
        prop_assert!(!should_bypass(&host_url, &not_domain));
        prop_assert_eq!(compiled.matches(&host_url), should_bypass(&host_url, &mixed_rules));
        prop_assert_eq!(compiled.matches(&ip_url), should_bypass(&ip_url, &mixed_rules));
        prop_assert_eq!(compiled.matches(&v6_url), should_bypass(&v6_url, &mixed_rules));
    }

    #[test]
    fn proptest_proxy_url_roundtrip(
        kind in 0u8..4,
        host in proxy_host_strategy(),
        port in proxy_port_strategy(),
        auth in proxy_auth_strategy(),
    ) {
        let proxy = match kind {
            0 => ResolvedProxy::Http(ProxyEndpoint {
                host,
                port,
                auth,
            }),
            1 => ResolvedProxy::Https(ProxyEndpoint {
                host,
                port,
                auth,
            }),
            2 => ResolvedProxy::Socks5(Socks5Endpoint {
                host,
                port,
                auth,
                resolve_dns_at_remote: false,
            }),
            _ => ResolvedProxy::Socks5(Socks5Endpoint {
                host,
                port,
                auth,
                resolve_dns_at_remote: true,
            }),
        };
        let encoded = proxy.endpoint_url().unwrap();
        let decoded = parse_proxy_url(&encoded, "http").unwrap();
        prop_assert_eq!(decoded, proxy);
    }
}

struct CountingSystemProxy {
    state: parking_lot::Mutex<Result<ResolvedProxy, TransportError>>,
    fp: AtomicU64,
    resolve_calls: AtomicUsize,
    fingerprint_calls: AtomicUsize,
}

impl CountingSystemProxy {
    fn new(initial: Result<ResolvedProxy, TransportError>, fp: u64) -> Self {
        Self {
            state: parking_lot::Mutex::new(initial),
            fp: AtomicU64::new(fp),
            resolve_calls: AtomicUsize::new(0),
            fingerprint_calls: AtomicUsize::new(0),
        }
    }

    fn counts(&self) -> (usize, usize) {
        (
            self.resolve_calls.load(Ordering::Acquire),
            self.fingerprint_calls.load(Ordering::Acquire),
        )
    }
}

impl SystemProxyProvider for CountingSystemProxy {
    fn resolve(&self, _target: &Url) -> Result<ResolvedProxy, TransportError> {
        self.resolve_calls.fetch_add(1, Ordering::AcqRel);
        self.state.lock().clone()
    }

    fn fingerprint(&self) -> u64 {
        self.fingerprint_calls.fetch_add(1, Ordering::AcqRel);
        self.fp.load(Ordering::Acquire)
    }
}

#[test]
fn proxy_router_per_route_isolation_and_zero_os_fast_path() {
    let k_okx = RouteKey::new_static("venue:okx");
    let k_binance = RouteKey::new_static("venue:binance");
    let k_direct = RouteKey::new_static("venue:direct");
    let k_http = RouteKey::new_static("venue:http");
    let k_s5 = RouteKey::new_static("venue:s5");

    let http_ep = ProxyEndpoint {
        host: SmolStr::new_static("127.0.0.1"),
        port: 8080,
        auth: None,
    };
    let s5_ep = Socks5Endpoint {
        host: SmolStr::new_static("127.0.0.1"),
        port: 1080,
        auth: None,
        resolve_dns_at_remote: true,
    };

    assert!(!ProxyTable::default().uses_system());
    assert!(
        ProxyTable::default()
            .with_default(ProxyRule::System)
            .uses_system()
    );
    assert!(
        ProxyTable::default()
            .with_override(k_okx.clone(), ProxyRule::System)
            .uses_system()
    );

    let sys = Arc::new(CountingSystemProxy::new(Ok(ResolvedProxy::Direct), 10));
    let initial = ProxyTable::default()
        .with_override(k_okx.clone(), ProxyRule::System)
        .with_override(k_binance.clone(), ProxyRule::System)
        .with_override(k_direct.clone(), ProxyRule::Direct)
        .with_override(k_http.clone(), ProxyRule::Http(http_ep.clone()))
        .with_override(k_s5.clone(), ProxyRule::Socks5(s5_ep));
    let router = ProxyRouter::new(
        initial.clone(),
        Arc::clone(&sys) as Arc<dyn SystemProxyProvider>,
    );
    let mut rx = router.subscribe();
    let url = Url::parse("https://example.com/ws").unwrap();

    let active_okx = router.resolve(&k_okx, &url).unwrap();
    let active_binance = router.resolve(&k_binance, &url).unwrap();
    let active_direct = router.resolve(&k_direct, &url).unwrap();
    let active_http = router.resolve(&k_http, &url).unwrap();
    let active_s5 = router.resolve(&k_s5, &url).unwrap();
    assert_eq!(sys.counts(), (2, 1));

    let noop = router.update_table(initial.clone());
    assert!(!noop.changed);
    assert!(!noop.default_changed);
    assert!(noop.changed_routes.is_empty());
    assert_eq!(noop.table_generation, 1);
    assert!(!rx.has_changed().unwrap());

    let mut next = initial;
    next.overrides.insert(k_binance.clone(), ProxyRule::Direct);
    let out1 = router.update_table(next);
    assert!(out1.changed);
    assert!(!out1.default_changed);
    assert_eq!(out1.table_generation, 2);
    assert_eq!(
        out1.changed_routes.as_ref(),
        std::slice::from_ref(&k_binance)
    );
    assert!(rx.has_changed().unwrap());
    let _ = rx.borrow_and_update();

    let before = sys.counts();
    assert_eq!(
        router.check_route(&k_okx, &url, &active_okx),
        RouteCheck::Unchanged
    );
    assert_eq!(
        router.check_route(&k_direct, &url, &active_direct),
        RouteCheck::Unchanged
    );
    assert_eq!(
        router.check_route(&k_http, &url, &active_http),
        RouteCheck::Unchanged
    );
    assert_eq!(
        router.check_route(&k_s5, &url, &active_s5),
        RouteCheck::Unchanged
    );
    assert_eq!(sys.counts(), before);

    let binance_check = router.check_route(&k_binance, &url, &active_binance);
    let RouteCheck::MetadataUpdated(active_binance) = binance_check else {
        panic!("expected MetadataUpdated for System->Direct with same proxy");
    };
    assert!(!active_binance.rule_is_system);
    assert_eq!(active_binance.route_generation, 2);

    assert!(!router.refresh_system_proxy());
    assert!(!rx.has_changed().unwrap());

    sys.fp.store(20, Ordering::Release);
    assert!(router.refresh_system_proxy());
    assert!(rx.has_changed().unwrap());
    let _ = rx.borrow_and_update();

    let before_direct = sys.counts();
    assert_eq!(
        router.check_route(&k_binance, &url, &active_binance),
        RouteCheck::Unchanged
    );
    assert_eq!(
        router.check_route(&k_direct, &url, &active_direct),
        RouteCheck::Unchanged
    );
    assert_eq!(sys.counts(), before_direct);

    let okx_meta = router.check_route(&k_okx, &url, &active_okx);
    let RouteCheck::MetadataUpdated(active_okx) = okx_meta else {
        panic!("expected MetadataUpdated when OS resolved proxy remains Direct");
    };
    assert_eq!(active_okx.system_generation, 2);

    *sys.state.lock() = Ok(ResolvedProxy::Http(http_ep.clone()));
    sys.fp.store(30, Ordering::Release);
    assert!(router.refresh_system_proxy());
    assert_eq!(
        router.check_route(&k_okx, &url, &active_okx),
        RouteCheck::Changed
    );
    let active_okx = router.resolve(&k_okx, &url).unwrap();
    assert_eq!(active_okx.proxy, ResolvedProxy::Http(http_ep));

    *sys.state.lock() = Err(TransportError::SystemProxy {
        reason: SmolStr::new_static("down"),
    });
    sys.fp.store(40, Ordering::Release);
    assert!(router.refresh_system_proxy());
    assert_eq!(
        router.check_route(&k_okx, &url, &active_okx),
        RouteCheck::Changed
    );

    *sys.state.lock() = Ok(ResolvedProxy::Direct);
    sys.fp.store(50, Ordering::Release);
    router.expire_os_cache_for_test();
    assert_eq!(router.os_fingerprint(), 50);
    assert_eq!(router.current_event().system_generation, 5);
    router.expire_os_cache_for_test();
    assert_eq!(router.os_fingerprint(), 50);
    assert_eq!(router.current_event().system_generation, 5);

    let no_sys_sys = Arc::new(CountingSystemProxy::new(Ok(ResolvedProxy::Direct), 1));
    let no_sys_router = ProxyRouter::new(
        ProxyTable::default(),
        Arc::clone(&no_sys_sys) as Arc<dyn SystemProxyProvider>,
    );
    let no_sys_rx = no_sys_router.subscribe();
    assert!(!no_sys_router.refresh_system_proxy());
    no_sys_sys.fp.store(2, Ordering::Release);
    assert!(!no_sys_router.refresh_system_proxy());
    assert!(!no_sys_rx.has_changed().unwrap());
    assert_eq!(no_sys_router.current_event().system_generation, 2);
}

#[test]
fn http_and_ws_pools_per_route_isolation_and_stale_watermark() {
    let k_okx = RouteKey::new_static("venue:okx");
    let k_binance = RouteKey::new_static("venue:binance");
    let k_news = RouteKey::new_static("service:news");
    let http_ep = ProxyEndpoint {
        host: SmolStr::new_static("127.0.0.1"),
        port: 18080,
        auth: None,
    };
    let sys = Arc::new(CountingSystemProxy::new(Ok(ResolvedProxy::Direct), 1));
    let router = ProxyRouter::new(
        ProxyTable::default()
            .with_override(k_okx.clone(), ProxyRule::System)
            .with_override(k_binance.clone(), ProxyRule::System)
            .with_override(k_news.clone(), ProxyRule::System),
        Arc::clone(&sys) as Arc<dyn SystemProxyProvider>,
    );
    let url = Url::parse("https://example.com/").unwrap();

    let r_okx = router.resolve(&k_okx, &url).unwrap();
    let r_binance = router.resolve(&k_binance, &url).unwrap();

    let policy = TransportPolicy::default();
    let http_pool = HttpClientPool::with_capacity(policy.clone(), 8);
    let ws_pool = WsClientPool::with_capacity(policy, 8);

    let _ = http_pool
        .client(&k_okx, &r_okx, HttpProfile::api())
        .unwrap();
    let _ = http_pool
        .client(&k_binance, &r_binance, HttpProfile::api())
        .unwrap();
    assert_eq!(http_pool.len(), 2);

    let _ = ws_pool.client(&k_okx, &r_okx).unwrap();
    let _ = ws_pool.client(&k_binance, &r_binance).unwrap();
    assert_eq!(ws_pool.len(), 2);

    let t2 = ProxyTable::default()
        .with_override(k_okx.clone(), ProxyRule::System)
        .with_override(k_binance.clone(), ProxyRule::Http(http_ep))
        .with_override(k_news.clone(), ProxyRule::System);
    assert!(router.update_table(t2).changed);
    http_pool.evict_stale(&router);
    ws_pool.evict_stale(&router);
    assert_eq!(http_pool.len(), 1);
    assert_eq!(ws_pool.len(), 1);

    let t3 = ProxyTable::default()
        .with_override(k_okx.clone(), ProxyRule::Direct)
        .with_override(k_binance.clone(), ProxyRule::Direct)
        .with_override(k_news.clone(), ProxyRule::System);
    assert!(router.update_table(t3).changed);
    http_pool.evict_stale(&router);
    ws_pool.evict_stale(&router);
    assert_eq!(http_pool.len(), 1);
    assert_eq!(ws_pool.len(), 1);

    let r_news = router.resolve(&k_news, &url).unwrap();
    let _ = http_pool
        .client(&k_news, &r_news, HttpProfile::api())
        .unwrap();
    let _ = ws_pool.client(&k_news, &r_news).unwrap();
    assert_eq!(http_pool.len(), 2);
    assert_eq!(ws_pool.len(), 2);

    sys.fp.store(2, Ordering::Release);
    assert!(router.refresh_system_proxy());
    http_pool.evict_stale(&router);
    ws_pool.evict_stale(&router);
    assert_eq!(http_pool.len(), 1);
    assert_eq!(ws_pool.len(), 1);

    let r_okx_now = router.resolve(&k_okx, &url).unwrap();
    let _ = http_pool
        .client(&k_okx, &r_okx_now, HttpProfile::api())
        .unwrap();
    let _ = ws_pool.client(&k_okx, &r_okx_now).unwrap();
    assert_eq!(http_pool.len(), 1);
    assert_eq!(ws_pool.len(), 1);

    assert!(
        http_pool
            .client(&k_binance, &r_binance, HttpProfile::api())
            .is_ok()
    );
    assert!(ws_pool.client(&k_binance, &r_binance).is_ok());
    assert_eq!(http_pool.len(), 1);
    assert_eq!(ws_pool.len(), 1);

    assert!(
        http_pool
            .client(&k_news, &r_news, HttpProfile::api())
            .is_ok()
    );
    assert!(ws_pool.client(&k_news, &r_news).is_ok());
    assert_eq!(http_pool.len(), 1);
    assert_eq!(ws_pool.len(), 1);
}

#[derive(Clone, Debug)]
enum RouterOp {
    UpdateTable {
        default_kind: u8,
        overrides: [(usize, Option<u8>); 4],
    },
    RefreshSystem {
        fp: u64,
        proxy_kind: u8,
    },
    ExpireAndResolveSystem,
}

fn rule_from_kind(kind: u8) -> ProxyRule {
    match kind % 4 {
        0 => ProxyRule::Direct,
        1 => ProxyRule::System,
        2 => ProxyRule::Http(ProxyEndpoint {
            host: SmolStr::new_static("127.0.0.1"),
            port: 8080,
            auth: None,
        }),
        _ => ProxyRule::Socks5(Socks5Endpoint {
            host: SmolStr::new_static("127.0.0.1"),
            port: 1080,
            auth: None,
            resolve_dns_at_remote: true,
        }),
    }
}

fn proxy_from_kind(kind: u8) -> ResolvedProxy {
    match kind % 3 {
        0 => ResolvedProxy::Direct,
        1 => ResolvedProxy::Http(ProxyEndpoint {
            host: SmolStr::new_static("127.0.0.1"),
            port: 18080,
            auth: None,
        }),
        _ => ResolvedProxy::Socks5(Socks5Endpoint {
            host: SmolStr::new_static("127.0.0.1"),
            port: 11080,
            auth: None,
            resolve_dns_at_remote: false,
        }),
    }
}

fn router_op_strategy() -> impl Strategy<Value = RouterOp> {
    prop_oneof![
        (
            0u8..4,
            prop::array::uniform4((0usize..4, prop::option::of(0u8..4)))
        )
            .prop_map(|(default_kind, overrides)| RouterOp::UpdateTable {
                default_kind,
                overrides,
            }),
        (1u64..6, 0u8..3).prop_map(|(fp, proxy_kind)| RouterOp::RefreshSystem { fp, proxy_kind }),
        Just(RouterOp::ExpireAndResolveSystem),
    ]
}

proptest! {
    #[test]
    fn proptest_proxy_router_state_machine(ops in prop::collection::vec(router_op_strategy(), 1..40)) {
        let keys = [
            RouteKey::new_static("r0"),
            RouteKey::new_static("r1"),
            RouteKey::new_static("r2"),
            RouteKey::new_static("r3"),
        ];
        let sys = Arc::new(CountingSystemProxy::new(Ok(ResolvedProxy::Direct), 1));
        let router = ProxyRouter::new(
            ProxyTable::default(),
            Arc::clone(&sys) as Arc<dyn SystemProxyProvider>,
        );
        let mut rx = router.subscribe();
        let url = Url::parse("https://example.com/").unwrap();

        let mut ref_table = ProxyTable::default();
        let mut ref_table_gen = 1u64;
        let mut ref_default_gen = 1u64;
        let mut ref_route_gens = [1u64; 4];
        let mut ref_sys_gen = 1u64;
        let mut ref_cached_fp: Option<u64> = None;
        let mut last_resolved: [Option<ResolvedRoute>; 4] = [None, None, None, None];

        for op in ops {
            match op {
                RouterOp::UpdateTable { default_kind, overrides } => {
                    let mut next = ProxyTable::default().with_default(rule_from_kind(default_kind));
                    for (idx, maybe_kind) in overrides {
                        if let Some(kind) = maybe_kind {
                            next.overrides.insert(keys[idx].clone(), rule_from_kind(kind));
                        }
                    }

                    let (_, _, prev_route_map, _) = router.pool_generations();
                    let default_changed = ref_table.default != next.default;
                    let mut changed_flags = [false; 4];
                    let mut expected_changed_routes = Vec::new();
                    for i in 0..4 {
                        if ref_table.rule_for(&keys[i]) != next.rule_for(&keys[i]) {
                            changed_flags[i] = true;
                            if prev_route_map.contains_key(&keys[i])
                                || ref_table.overrides.contains_key(&keys[i])
                                || next.overrides.contains_key(&keys[i])
                            {
                                expected_changed_routes.push(keys[i].clone());
                            }
                        }
                    }

                    let outcome = router.update_table(next.clone());
                    if !default_changed && expected_changed_routes.is_empty() {
                        prop_assert!(!outcome.changed);
                        prop_assert!(!outcome.default_changed);
                        prop_assert!(outcome.changed_routes.is_empty());
                        prop_assert_eq!(outcome.table_generation, ref_table_gen);
                        prop_assert!(!rx.has_changed().unwrap());
                    } else {
                        ref_table_gen += 1;
                        if default_changed {
                            ref_default_gen = ref_table_gen;
                        }
                        for i in 0..4 {
                            if changed_flags[i] {
                                ref_route_gens[i] = ref_table_gen;
                            }
                        }
                        prop_assert!(outcome.changed);
                        prop_assert_eq!(outcome.default_changed, default_changed);
                        prop_assert_eq!(outcome.table_generation, ref_table_gen);
                        prop_assert_eq!(outcome.changed_routes.len(), expected_changed_routes.len());
                        for expected_key in &expected_changed_routes {
                            prop_assert!(outcome.changed_routes.contains(expected_key));
                        }
                        prop_assert!(rx.has_changed().unwrap());
                        let ev = *rx.borrow_and_update();
                        prop_assert_eq!(ev.table_generation, ref_table_gen);
                        prop_assert_eq!(ev.system_generation, ref_sys_gen);
                        ref_table = next;
                    }
                }
                RouterOp::RefreshSystem { fp, proxy_kind } => {
                    *sys.state.lock() = Ok(proxy_from_kind(proxy_kind));
                    sys.fp.store(fp, Ordering::Release);
                    let notified = router.refresh_system_proxy();
                    let changed_from_prior = ref_cached_fp.is_some_and(|prev| prev != fp);
                    ref_cached_fp = Some(fp);
                    if changed_from_prior {
                        ref_sys_gen += 1;
                        prop_assert_eq!(notified, ref_table.uses_system());
                        prop_assert_eq!(rx.has_changed().unwrap(), ref_table.uses_system());
                        if notified {
                            let ev = *rx.borrow_and_update();
                            prop_assert_eq!(ev.system_generation, ref_sys_gen);
                        }
                    } else {
                        prop_assert!(!notified);
                        prop_assert!(!rx.has_changed().unwrap());
                    }
                }
                RouterOp::ExpireAndResolveSystem => {
                    router.expire_os_cache_for_test();
                    let fp = sys.fp.load(Ordering::Acquire);
                    let got = router.os_fingerprint();
                    prop_assert_eq!(got, fp);
                    let changed_from_prior = ref_cached_fp.is_some_and(|prev| prev != fp);
                    ref_cached_fp = Some(fp);
                    if changed_from_prior {
                        ref_sys_gen += 1;
                        if ref_table.uses_system() {
                            prop_assert!(rx.has_changed().unwrap());
                            let _ = rx.borrow_and_update();
                        }
                    }
                }
            }

            let (t_gen, d_gen, route_map, s_gen) = router.pool_generations();
            prop_assert_eq!(t_gen, ref_table_gen);
            prop_assert_eq!(d_gen, ref_default_gen);
            prop_assert_eq!(s_gen, ref_sys_gen);
            prop_assert!(route_map.len() <= 4);
            for gen_val in route_map.values() {
                prop_assert_ne!(*gen_val, ref_default_gen);
            }

            for i in 0..4 {
                if let Some(active) = &last_resolved[i] {
                    let rule_matches_gen = active.route_generation == ref_route_gens[i];
                    let sys_matches = !active.rule_is_system || active.system_generation == ref_sys_gen;
                    if rule_matches_gen && sys_matches {
                        let before = sys.counts();
                        prop_assert_eq!(
                            router.check_route(&keys[i], &url, active),
                            RouteCheck::Unchanged
                        );
                        prop_assert_eq!(sys.counts(), before);
                    }
                }

                let resolved = router.resolve(&keys[i], &url).unwrap();
                prop_assert_eq!(resolved.route_generation, ref_route_gens[i]);
                prop_assert_eq!(resolved.system_generation, ref_sys_gen);
                if matches!(ref_table.rule_for(&keys[i]), ProxyRule::System) {
                    prop_assert!(resolved.rule_is_system);
                    let fp = sys.fp.load(Ordering::Acquire);
                    ref_cached_fp = Some(fp);
                } else {
                    prop_assert!(!resolved.rule_is_system);
                }
                if let Some(prev) = &last_resolved[i] {
                    prop_assert!(resolved.route_generation >= prev.route_generation);
                    prop_assert!(resolved.system_generation >= prev.system_generation);
                }
                last_resolved[i] = Some(resolved);
            }
        }
    }
}

#[test]
fn proxy_router_and_pools_concurrent_races_stress() {
    let k_stable = RouteKey::new_static("venue:okx");
    let k_churn = RouteKey::new_static("venue:binance");
    let url = Url::parse("https://example.com/ws").unwrap();
    let http_ep1 = ProxyEndpoint {
        host: SmolStr::new_static("127.0.0.1"),
        port: 18091,
        auth: None,
    };
    let http_ep2 = ProxyEndpoint {
        host: SmolStr::new_static("127.0.0.1"),
        port: 18092,
        auth: None,
    };

    let sys = Arc::new(CountingSystemProxy::new(Ok(ResolvedProxy::Direct), 1));
    let router = Arc::new(ProxyRouter::new(
        ProxyTable::default()
            .with_default(ProxyRule::System)
            .with_override(k_stable.clone(), ProxyRule::Direct),
        Arc::clone(&sys) as Arc<dyn SystemProxyProvider>,
    ));
    let http_pool = Arc::new(HttpClientPool::with_capacity(
        TransportPolicy::default(),
        16,
    ));
    let ws_pool = Arc::new(WsClientPool::with_capacity(TransportPolicy::default(), 16));

    let stop = Arc::new(AtomicBool::new(false));
    let barrier = Arc::new(std::sync::Barrier::new(5));

    std::thread::scope(|scope| {
        for _ in 0..2 {
            let r = Arc::clone(&router);
            let s = Arc::clone(&stop);
            let b = Arc::clone(&barrier);
            let ks = k_stable.clone();
            let kc = k_churn.clone();
            let u = url.clone();
            let hp = Arc::clone(&http_pool);
            let wp = Arc::clone(&ws_pool);
            scope.spawn(move || {
                b.wait();
                let mut prev_stable_gen = 0u64;
                let mut prev_churn_gen = 0u64;
                let mut prev_sys_gen = 0u64;
                let stable_initial = r.resolve(&ks, &u).unwrap();
                while !s.load(Ordering::Acquire) {
                    let rs = r.resolve(&ks, &u).unwrap();
                    assert!(rs.route_generation >= prev_stable_gen);
                    assert_eq!(rs.proxy, ResolvedProxy::Direct);
                    prev_stable_gen = rs.route_generation;
                    assert_eq!(
                        r.check_route(&ks, &u, &stable_initial),
                        RouteCheck::Unchanged
                    );
                    let _ = hp.client(&ks, &rs, HttpProfile::api()).unwrap();
                    let _ = wp.client(&ks, &rs).unwrap();

                    let rc = r.resolve(&kc, &u).unwrap();
                    assert!(rc.route_generation >= prev_churn_gen);
                    assert!(rc.system_generation >= prev_sys_gen);
                    prev_churn_gen = rc.route_generation;
                    prev_sys_gen = rc.system_generation;
                    let _ = hp.client(&kc, &rc, HttpProfile::api()).unwrap();
                    let _ = wp.client(&kc, &rc).unwrap();
                    let _ = r.os_fingerprint();
                }
            });
        }

        {
            let r = Arc::clone(&router);
            let s = Arc::clone(&stop);
            let b = Arc::clone(&barrier);
            let sys_ref = Arc::clone(&sys);
            scope.spawn(move || {
                b.wait();
                for step in 2u64..120 {
                    *sys_ref.state.lock() = Ok(if step % 2 == 0 {
                        ResolvedProxy::Direct
                    } else {
                        ResolvedProxy::Http(http_ep2.clone())
                    });
                    sys_ref.fp.store(step, Ordering::Release);
                    if step % 3 == 0 {
                        r.expire_os_cache_for_test();
                        let _ = r.os_fingerprint();
                    } else {
                        let _ = r.refresh_system_proxy();
                    }
                    std::thread::yield_now();
                }
                s.store(true, Ordering::Release);
            });
        }

        {
            let r = Arc::clone(&router);
            let s = Arc::clone(&stop);
            let b = Arc::clone(&barrier);
            let hp = Arc::clone(&http_pool);
            let wp = Arc::clone(&ws_pool);
            scope.spawn(move || {
                b.wait();
                while !s.load(Ordering::Acquire) {
                    hp.evict_stale(&r);
                    wp.evict_stale(&r);
                    std::thread::yield_now();
                }
            });
        }

        barrier.wait();
        for step in 0..120usize {
            let next = match step % 3 {
                0 => ProxyTable::default()
                    .with_default(ProxyRule::System)
                    .with_override(k_stable.clone(), ProxyRule::Direct)
                    .with_override(k_churn.clone(), ProxyRule::Http(http_ep1.clone())),
                1 => ProxyTable::default()
                    .with_default(ProxyRule::System)
                    .with_override(k_stable.clone(), ProxyRule::Direct),
                _ => ProxyTable::default()
                    .with_default(ProxyRule::Direct)
                    .with_override(k_stable.clone(), ProxyRule::Direct)
                    .with_override(k_churn.clone(), ProxyRule::Direct),
            };
            let _ = router.update_table(next);
            std::thread::yield_now();
        }
        stop.store(true, Ordering::Release);
    });

    let final_table = ProxyTable::default()
        .with_default(ProxyRule::System)
        .with_override(k_stable.clone(), ProxyRule::Direct)
        .with_override(k_churn.clone(), ProxyRule::Http(http_ep1));
    let _ = router.update_table(final_table);
    http_pool.evict_stale(&router);
    ws_pool.evict_stale(&router);

    let stable_resolved = router.resolve(&k_stable, &url).unwrap();
    let _ = http_pool
        .client(&k_stable, &stable_resolved, HttpProfile::api())
        .unwrap();
    let _ = ws_pool.client(&k_stable, &stable_resolved).unwrap();

    let stale_churn = ResolvedRoute {
        proxy: ResolvedProxy::Direct,
        rule_is_system: false,
        route_generation: 1,
        system_generation: 1,
        os_fingerprint: 0,
    };
    let len_http_before = http_pool.len();
    let len_ws_before = ws_pool.len();
    let _ = http_pool
        .client(&k_churn, &stale_churn, HttpProfile::api())
        .unwrap();
    let _ = ws_pool.client(&k_churn, &stale_churn).unwrap();
    assert_eq!(http_pool.len(), len_http_before);
    assert_eq!(ws_pool.len(), len_ws_before);
}

#[test]
fn proxy_router_route_generations_promotion_and_hub_evict() {
    let sys = Arc::new(CountingSystemProxy::new(Ok(ResolvedProxy::Direct), 1));
    let hub = TransportHub::with_system_proxy(
        TransportPolicy::default(),
        ProxyTable::default(),
        Arc::clone(&sys) as Arc<dyn SystemProxyProvider>,
    );
    let router = hub.router();
    let url = Url::parse("https://example.com/").unwrap();
    let ep = ProxyEndpoint {
        host: SmolStr::new_static("127.0.0.1"),
        port: 18080,
        auth: None,
    };

    let mut table = ProxyTable::default();
    let keys: Vec<RouteKey> = (0..20)
        .map(|i| RouteKey::new(format!("venue:promo-{i}")))
        .collect();
    for key in &keys {
        table
            .overrides
            .insert(key.clone(), ProxyRule::Http(ep.clone()));
        let out = router.update_table(table.clone());
        assert!(out.changed);
        hub.evict_stale();
        hub.evict_stale();
    }

    let (_, _, map_gens, _) = router.pool_generations();
    assert_eq!(map_gens.len(), 20);
    for (idx, key) in keys.iter().enumerate() {
        let resolved = router.resolve(key, &url).unwrap();
        assert_eq!(resolved.route_generation, (idx + 2) as u64);
    }

    let mut drop_one = table.clone();
    drop_one.overrides.remove(&keys[0]);
    let out_drop = router.update_table(drop_one);
    assert!(out_drop.changed);
    assert_eq!(out_drop.changed_routes.as_ref(), &[keys[0].clone()]);

    let out_default = router.update_table(ProxyTable::default().with_default(ProxyRule::System));
    assert!(out_default.changed);
    assert!(out_default.default_changed);
    assert_eq!(out_default.changed_routes.len(), 20);
    hub.evict_stale();
}
