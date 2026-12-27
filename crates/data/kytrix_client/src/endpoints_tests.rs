use proptest::prelude::*;
use url::Url;

use crate::endpoints::{CLIENT_ID, KytrixEndpoints, SCOPE};

#[test]
fn production_endpoints_match_expected_urls() {
    let ep = KytrixEndpoints::for_environment(true);
    assert_eq!(ep.account_portal_url(), "https://account.kytrix.xyz");
    assert_eq!(
        ep.oauth_token_url().as_str(),
        "https://api.kytrix.xyz/oauth/token"
    );
    assert_eq!(
        ep.oauth_revoke_url().as_str(),
        "https://api.kytrix.xyz/oauth/revoke"
    );
    assert_eq!(
        ep.dashboard_handoff_url().as_str(),
        "https://api.kytrix.xyz/v1/account/dashboard-handoff"
    );
    assert_eq!(
        ep.dashboard_url_with_code("handoff-123").as_str(),
        "https://account.kytrix.xyz/account#handoff-123"
    );
    assert_eq!(ep.ws_url.as_str(), "wss://api.kytrix.xyz/ws");
    assert_eq!(ep.ws_dpop_htu().as_str(), "https://api.kytrix.xyz/ws");
    assert_eq!(ep.static_origin.as_str(), "https://static.kytrix.xyz/");
    assert_eq!(
        ep.market_calendar_url().as_str(),
        "https://static.kytrix.xyz/calendar/v1/calendar.json"
    );
}

#[test]
fn development_endpoints_use_localhost_defaults_and_honor_overrides() {
    let dev = KytrixEndpoints::development_with_overrides(None, None, None, None);
    assert_eq!(dev.account_portal_url(), "http://localhost:8080");
    assert_eq!(
        dev.oauth_token_url().as_str(),
        "http://localhost:8080/oauth/token"
    );
    assert_eq!(
        dev.oauth_revoke_url().as_str(),
        "http://localhost:8080/oauth/revoke"
    );
    assert_eq!(
        dev.dashboard_handoff_url().as_str(),
        "http://localhost:8080/v1/account/dashboard-handoff"
    );
    assert_eq!(
        dev.dashboard_url_with_code("abc").as_str(),
        "http://localhost:8080/account#abc"
    );
    assert_eq!(dev.ws_url.as_str(), "ws://localhost:8080/ws");
    assert_eq!(dev.ws_dpop_htu().as_str(), "http://localhost:8080/ws");
    assert_eq!(
        dev.market_calendar_url().as_str(),
        "http://localhost:8080/calendar/v1/calendar.json"
    );

    let overridden = KytrixEndpoints::development_with_overrides(
        Some("https://portal.dev.local:9443"),
        Some("https://api.dev.local:9443"),
        Some("wss://api.dev.local:9443/ws"),
        Some("https://static.dev.local:9443"),
    );
    assert_eq!(
        overridden.account_portal_url(),
        "https://portal.dev.local:9443"
    );
    assert_eq!(
        overridden.oauth_token_url().as_str(),
        "https://api.dev.local:9443/oauth/token"
    );
    assert_eq!(
        overridden.ws_dpop_htu().as_str(),
        "https://api.dev.local:9443/ws"
    );
    assert_eq!(
        overridden.market_calendar_url().as_str(),
        "https://static.dev.local:9443/calendar/v1/calendar.json"
    );

    let fallback = KytrixEndpoints::development_with_overrides(
        Some("   "),
        Some("not-a-valid-url"),
        Some(""),
        Some("not-a-url"),
    );
    assert_eq!(fallback, dev);

    let non_base = KytrixEndpoints::development_with_overrides(
        Some("data:text/plain,hello"),
        Some("mailto:user@example.com"),
        Some("http://localhost:8080/ws"),
        Some("ftp://static.example.com"),
    );
    assert_eq!(non_base, dev);
    assert_eq!(
        non_base.oauth_token_url().as_str(),
        "http://localhost:8080/oauth/token"
    );
    assert_eq!(
        non_base.market_calendar_url().as_str(),
        "http://localhost:8080/calendar/v1/calendar.json"
    );
}

#[test]
fn default_for_build_matches_feature_gate() {
    let ep = KytrixEndpoints::default_for_build();
    let expected = KytrixEndpoints::for_environment(cfg!(feature = "production"));
    assert_eq!(ep, expected);
}

#[test]
fn authorize_url_omits_legacy_resource_param_and_includes_oauth_fields() {
    let ep = KytrixEndpoints::for_environment(true);
    let url_str = ep.authorize_url(
        "http://127.0.0.1:43123/callback",
        "state-xyz",
        "challenge-123",
        "thumb-456",
    );
    let parsed = Url::parse(&url_str).expect("valid authorize url");
    assert_eq!(parsed.path(), "/login");
    let pairs: Vec<(String, String)> = parsed
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    assert!(pairs.contains(&("mode".to_owned(), "oauth".to_owned())));
    assert!(pairs.contains(&("client_id".to_owned(), CLIENT_ID.to_owned())));
    assert!(pairs.contains(&("response_type".to_owned(), "code".to_owned())));
    assert!(pairs.contains(&(
        "redirect_uri".to_owned(),
        "http://127.0.0.1:43123/callback".to_owned()
    )));
    assert!(pairs.contains(&("state".to_owned(), "state-xyz".to_owned())));
    assert!(pairs.contains(&("code_challenge".to_owned(), "challenge-123".to_owned())));
    assert!(pairs.contains(&("code_challenge_method".to_owned(), "S256".to_owned())));
    assert!(pairs.contains(&("scope".to_owned(), SCOPE.to_owned())));
    assert!(pairs.contains(&("dpop_jkt".to_owned(), "thumb-456".to_owned())));
    assert_eq!(pairs.len(), 9);
}

#[test]
fn ws_dpop_htu_maps_schemes_and_strips_userinfo_query_and_fragment() {
    let mut ep = KytrixEndpoints::for_environment(false);
    ep.ws_url = Url::parse("ws://user:secret@127.0.0.1:9000/ws?foo=bar#frag").expect("ws url");
    assert_eq!(ep.ws_dpop_htu().as_str(), "http://127.0.0.1:9000/ws");

    ep.ws_url = Url::parse("wss://tok@api.kytrix.xyz/ws?x=1#y").expect("wss url");
    assert_eq!(ep.ws_dpop_htu().as_str(), "https://api.kytrix.xyz/ws");

    ep.ws_url = Url::parse("https://api.kytrix.xyz/ws?foo=bar").expect("https url");
    assert_eq!(ep.ws_dpop_htu().as_str(), "https://api.kytrix.xyz/ws");
}

proptest! {
    #[test]
    fn proptest_dev_override_never_panics_on_join(
        acc in ".*",
        api in ".*",
        ws in ".*",
        stat in ".*",
    ) {
        let ep = KytrixEndpoints::development_with_overrides(
            Some(acc.as_str()),
            Some(api.as_str()),
            Some(ws.as_str()),
            Some(stat.as_str()),
        );
        let _ = ep.oauth_token_url();
        let _ = ep.oauth_revoke_url();
        let _ = ep.dashboard_handoff_url();
        let _ = ep.dashboard_url_with_code("abc");
        let _ = ep.authorize_url("http://127.0.0.1:1/oauth/callback", "s", "c", "j");
        let _ = ep.market_calendar_url();
        let htu = ep.ws_dpop_htu();
        prop_assert!(!htu.contains('?'));
        prop_assert!(!htu.contains('#'));
    }

    #[test]
    fn proptest_ws_dpop_htu_canonicalization(
        scheme in prop_oneof![Just("ws"), Just("wss")],
        userinfo in prop_oneof![Just(""), Just("u@"), Just("u:p@")],
        host in "[a-z][a-z0-9]{0,8}\\.example",
        port in prop_oneof![Just(""), Just(":8443"), Just(":9000")],
        path in "/[a-z0-9/_-]{1,16}",
        query in prop_oneof![Just(""), Just("?a=1&b=2")],
        frag in prop_oneof![Just(""), Just("#section")],
    ) {
        let raw = format!("{scheme}://{userinfo}{host}{port}{path}{query}{frag}");
        let mut ep = KytrixEndpoints::for_environment(false);
        ep.ws_url = Url::parse(&raw).unwrap();
        let htu = ep.ws_dpop_htu();
        let parsed = Url::parse(htu.as_str()).unwrap();
        let expected_scheme = if scheme == "ws" { "http" } else { "https" };
        prop_assert_eq!(parsed.scheme(), expected_scheme);
        prop_assert_eq!(parsed.username(), "");
        prop_assert_eq!(parsed.password(), None);
        prop_assert_eq!(parsed.query(), None);
        prop_assert_eq!(parsed.fragment(), None);
    }
}
