use std::{
    borrow::Cow,
    net::{IpAddr, Ipv6Addr},
};

use smol_str::SmolStr;
use url::Url;
use zeroize::Zeroizing;

use crate::{
    dns::is_localhost_domain,
    error::TransportError,
    proxy::router::{ProxyAuth, ProxyEndpoint, ResolvedProxy, Socks5Endpoint},
};

pub fn normalize_host(raw: &str) -> Result<SmolStr, TransportError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(TransportError::InvalidProxy {
            reason: SmolStr::new_static("empty proxy host"),
        });
    }
    if trimmed.starts_with('[') || trimmed.ends_with(']') {
        let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else {
            return Err(TransportError::InvalidProxy {
                reason: SmolStr::new_static("unmatched brackets in proxy host"),
            });
        };
        let ipv6 = inner
            .parse::<Ipv6Addr>()
            .map_err(|_| TransportError::InvalidProxy {
                reason: SmolStr::new_static("invalid bracketed ipv6 proxy host"),
            })?;
        return Ok(SmolStr::new(ipv6.to_string()));
    }
    if trimmed.bytes().any(|b| {
        b.is_ascii_control() || b.is_ascii_whitespace() || matches!(b, b'/' | b'@' | b'[' | b']')
    }) {
        return Err(TransportError::InvalidProxy {
            reason: SmolStr::new_static("malformed proxy host"),
        });
    }
    if trimmed.contains(':') {
        let ipv6 = trimmed
            .parse::<Ipv6Addr>()
            .map_err(|_| TransportError::InvalidProxy {
                reason: SmolStr::new_static("invalid ipv6 proxy host"),
            })?;
        return Ok(SmolStr::new(ipv6.to_string()));
    }
    Ok(lowercase_ascii_smol(trimmed))
}

fn lowercase_ascii_smol(input: &str) -> SmolStr {
    if !input.bytes().any(|b| b.is_ascii_uppercase()) {
        return SmolStr::new(input);
    }
    if input.len() <= 256 {
        let mut buf = [0u8; 256];
        for (dst, &src) in buf.iter_mut().zip(input.as_bytes()) {
            *dst = src.to_ascii_lowercase();
        }
        if let Ok(lower) = std::str::from_utf8(&buf[..input.len()]) {
            return SmolStr::new(lower);
        }
    }
    SmolStr::new(input.to_ascii_lowercase())
}

pub(crate) fn strip_brackets(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host)
}

pub(crate) fn canonical_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        IpAddr::V4(_) => ip,
    }
}

pub fn should_bypass(url: &Url, rules: &str) -> bool {
    let Some(host_raw) = url.host_str() else {
        return false;
    };
    let host_unbracketed = strip_brackets(host_raw);
    let host_ip = host_unbracketed.parse::<IpAddr>().ok().map(canonical_ip);
    let host_domain = host_unbracketed
        .strip_suffix('.')
        .unwrap_or(host_unbracketed);
    let target_scheme = url.scheme();
    let target_port = url.port_or_known_default();

    for token in rules.split([',', ';']) {
        let rule = token.trim();
        if rule.is_empty() {
            continue;
        }
        if rule == "*" {
            return true;
        }
        if rule.eq_ignore_ascii_case("<local>") {
            if is_local_host(host_domain, host_ip) {
                return true;
            }
            continue;
        }

        let rule_rest = if let Some((rule_scheme, rest)) = rule.split_once("://") {
            if rule_scheme.is_empty()
                || !rule_scheme
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
            {
                continue;
            }
            if !rule_scheme.eq_ignore_ascii_case(target_scheme) {
                continue;
            }
            rest.split('/').next().unwrap_or("")
        } else {
            rule
        };
        if rule_rest.is_empty() {
            continue;
        }

        if rule_rest.contains('/') {
            if let Some(ip) = host_ip
                && let Some(matched) = match_cidr(ip, rule_rest)
                && matched
            {
                return true;
            }
            continue;
        }

        let Some((rule_host, rule_port)) = split_rule_host_port(rule_rest) else {
            continue;
        };
        if let Some(expected_port) = rule_port
            && target_port != Some(expected_port)
        {
            continue;
        }

        if let Some(ip) = host_ip {
            if rule_host.contains('*') || rule_host.contains('?') {
                if glob_match_ascii_icase(host_unbracketed, rule_host) {
                    return true;
                }
                continue;
            }
            if let Ok(rule_ip) = rule_host.parse::<IpAddr>()
                && canonical_ip(rule_ip) == ip
            {
                return true;
            }
            continue;
        }

        let rule_domain = rule_host.strip_suffix('.').unwrap_or(rule_host);
        if rule_domain.is_empty() {
            continue;
        }
        if rule_domain.contains('*') || rule_domain.contains('?') {
            if glob_match_ascii_icase(host_domain, rule_domain) {
                return true;
            }
            continue;
        }
        if let Some(suffix) = rule_domain.strip_prefix('.') {
            if !suffix.is_empty()
                && (host_domain.eq_ignore_ascii_case(suffix)
                    || ends_with_dot_label_icase(host_domain, suffix))
            {
                return true;
            }
        } else if host_domain.eq_ignore_ascii_case(rule_domain)
            || ends_with_dot_label_icase(host_domain, rule_domain)
        {
            return true;
        }
    }
    false
}

#[derive(Clone, Debug)]
enum CompiledDomainMatcher {
    Domain(SmolStr),
    Glob(SmolStr),
}

#[derive(Clone, Debug)]
struct CompiledDomainRule {
    scheme: Option<SmolStr>,
    port: Option<u16>,
    matcher: CompiledDomainMatcher,
}

#[derive(Clone, Debug)]
struct CompiledIpRule {
    scheme: Option<SmolStr>,
    ip: IpAddr,
    port: Option<u16>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct CompiledBypassTable {
    match_all: bool,
    match_local: bool,
    v4_cidrs: Vec<(u32, u32)>,
    v6_cidrs: Vec<(u128, u128)>,
    exact_ips: Vec<CompiledIpRule>,
    domain_rules: Vec<CompiledDomainRule>,
}

impl CompiledBypassTable {
    pub(crate) fn compile(rules: &str) -> Self {
        let mut table = Self::default();
        for token in rules.split([',', ';']) {
            let rule = token.trim();
            if rule.is_empty() {
                continue;
            }
            if rule == "*" {
                table.match_all = true;
                return table;
            }
            if rule.eq_ignore_ascii_case("<local>") {
                table.match_local = true;
                continue;
            }

            let (scheme, rule_rest) = if let Some((rule_scheme, rest)) = rule.split_once("://") {
                if rule_scheme.is_empty()
                    || !rule_scheme
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
                {
                    continue;
                }
                (
                    Some(lowercase_ascii_smol(rule_scheme)),
                    rest.split('/').next().unwrap_or(""),
                )
            } else {
                (None, rule)
            };
            if rule_rest.is_empty() {
                continue;
            }

            if rule_rest.contains('/') {
                if scheme.is_none()
                    && let Some(cidr) = parse_cidr(rule_rest)
                {
                    match cidr {
                        ParsedCidr::V4(net, mask) => table.v4_cidrs.push((net, mask)),
                        ParsedCidr::V6(net, mask) => table.v6_cidrs.push((net, mask)),
                    }
                }
                continue;
            }

            let Some((rule_host, port)) = split_rule_host_port(rule_rest) else {
                continue;
            };
            if rule_host.contains('*') || rule_host.contains('?') {
                let pat = rule_host.strip_suffix('.').unwrap_or(rule_host);
                if !pat.is_empty() {
                    table.domain_rules.push(CompiledDomainRule {
                        scheme,
                        port,
                        matcher: CompiledDomainMatcher::Glob(lowercase_ascii_smol(pat)),
                    });
                }
                continue;
            }

            if let Ok(rule_ip) = rule_host.parse::<IpAddr>() {
                table.exact_ips.push(CompiledIpRule {
                    scheme,
                    ip: canonical_ip(rule_ip),
                    port,
                });
                continue;
            }

            let trimmed_domain = rule_host.strip_suffix('.').unwrap_or(rule_host);
            let suffix = trimmed_domain.strip_prefix('.').unwrap_or(trimmed_domain);
            if !suffix.is_empty() {
                table.domain_rules.push(CompiledDomainRule {
                    scheme,
                    port,
                    matcher: CompiledDomainMatcher::Domain(lowercase_ascii_smol(suffix)),
                });
            }
        }
        table
    }

    pub(crate) fn matches(&self, url: &Url) -> bool {
        let Some(host_raw) = url.host_str() else {
            return false;
        };
        if self.match_all {
            return true;
        }
        let host_unbracketed = strip_brackets(host_raw);
        let host_ip = host_unbracketed.parse::<IpAddr>().ok().map(canonical_ip);
        let host_domain = host_unbracketed
            .strip_suffix('.')
            .unwrap_or(host_unbracketed);

        if self.match_local && is_local_host(host_domain, host_ip) {
            return true;
        }

        let target_scheme = url.scheme();
        let target_port = url.port_or_known_default();

        if let Some(ip) = host_ip {
            match ip {
                IpAddr::V4(v4) => {
                    let bits = u32::from(v4);
                    if self
                        .v4_cidrs
                        .iter()
                        .any(|&(net, mask)| (bits & mask) == net)
                    {
                        return true;
                    }
                }
                IpAddr::V6(v6) => {
                    let bits = u128::from(v6);
                    if self
                        .v6_cidrs
                        .iter()
                        .any(|&(net, mask)| (bits & mask) == net)
                    {
                        return true;
                    }
                }
            }
            for rule in &self.exact_ips {
                if rule
                    .scheme
                    .as_deref()
                    .is_some_and(|s| !s.eq_ignore_ascii_case(target_scheme))
                {
                    continue;
                }
                if rule.port.is_some_and(|p| target_port != Some(p)) {
                    continue;
                }
                if rule.ip == ip {
                    return true;
                }
            }
            for rule in &self.domain_rules {
                let CompiledDomainMatcher::Glob(pat) = &rule.matcher else {
                    continue;
                };
                if rule
                    .scheme
                    .as_deref()
                    .is_some_and(|s| !s.eq_ignore_ascii_case(target_scheme))
                {
                    continue;
                }
                if rule.port.is_some_and(|p| target_port != Some(p)) {
                    continue;
                }
                if glob_match_ascii_icase(host_unbracketed, pat.as_str()) {
                    return true;
                }
            }
            return false;
        }

        for rule in &self.domain_rules {
            if rule
                .scheme
                .as_deref()
                .is_some_and(|s| !s.eq_ignore_ascii_case(target_scheme))
            {
                continue;
            }
            if rule.port.is_some_and(|p| target_port != Some(p)) {
                continue;
            }
            match &rule.matcher {
                CompiledDomainMatcher::Glob(pat) => {
                    if glob_match_ascii_icase(host_domain, pat.as_str()) {
                        return true;
                    }
                }
                CompiledDomainMatcher::Domain(suffix) => {
                    if host_domain.eq_ignore_ascii_case(suffix.as_str())
                        || ends_with_dot_label_icase(host_domain, suffix.as_str())
                    {
                        return true;
                    }
                }
            }
        }
        false
    }
}

fn ends_with_dot_label_icase(host: &str, suffix: &str) -> bool {
    let h = host.as_bytes();
    let s = suffix.as_bytes();
    h.len() > s.len()
        && h[h.len() - s.len() - 1] == b'.'
        && h[h.len() - s.len()..].eq_ignore_ascii_case(s)
}

fn is_local_host(host: &str, ip: Option<IpAddr>) -> bool {
    if let Some(addr) = ip {
        return addr.is_loopback();
    }
    !host.contains('.') || is_localhost_domain(host)
}

fn split_rule_host_port(rule: &str) -> Option<(&str, Option<u16>)> {
    if let Some(rest) = rule.strip_prefix('[') {
        let end = rest.find(']')?;
        let host = &rest[..end];
        if host.is_empty() || host.contains('[') {
            return None;
        }
        let tail = &rest[end + 1..];
        if tail.is_empty() {
            return Some((host, None));
        }
        let port_str = tail.strip_prefix(':')?;
        let port = port_str.parse::<u16>().ok()?;
        return Some((host, Some(port)));
    }
    if rule.contains('[') || rule.contains(']') {
        return None;
    }
    match rule.bytes().filter(|&b| b == b':').count() {
        0 => Some((rule, None)),
        1 => {
            let (host, port_str) = rule.split_once(':')?;
            let port = port_str.parse::<u16>().ok()?;
            Some((host, Some(port)))
        }
        _ => Some((rule, None)),
    }
}

enum ParsedCidr {
    V4(u32, u32),
    V6(u128, u128),
}

fn parse_cidr(rule: &str) -> Option<ParsedCidr> {
    let (net_str, prefix_str) = rule.split_once('/')?;
    let net: IpAddr = strip_brackets(net_str).parse().ok()?;
    let prefix: u8 = prefix_str.parse().ok()?;
    match net {
        IpAddr::V4(b) if prefix <= 32 => {
            let mask = if prefix == 0 {
                0u32
            } else {
                !0u32 << (32 - prefix)
            };
            Some(ParsedCidr::V4(u32::from(b) & mask, mask))
        }
        IpAddr::V6(b) if prefix <= 128 => {
            if let Some(v4) = b.to_ipv4_mapped()
                && prefix >= 96
            {
                let v4_prefix = prefix - 96;
                let mask = if v4_prefix == 0 {
                    0u32
                } else {
                    !0u32 << (32 - v4_prefix)
                };
                return Some(ParsedCidr::V4(u32::from(v4) & mask, mask));
            }
            let mask = if prefix == 0 {
                0u128
            } else {
                !0u128 << (128 - prefix)
            };
            Some(ParsedCidr::V6(u128::from(b) & mask, mask))
        }
        _ => None,
    }
}

fn match_cidr(ip: IpAddr, rule: &str) -> Option<bool> {
    let cidr = parse_cidr(rule)?;
    match (ip, cidr) {
        (IpAddr::V4(a), ParsedCidr::V4(net, mask)) => Some((u32::from(a) & mask) == net),
        (IpAddr::V6(a), ParsedCidr::V6(net, mask)) => Some((u128::from(a) & mask) == net),
        _ => Some(false),
    }
}

pub fn glob_match(text: &str, pattern: &str) -> bool {
    let t = text.as_bytes();
    let p = pattern.as_bytes();
    let (mut ti, mut pi) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == b'?' || p[pi] == t[ti]) {
            ti += 1;
            pi += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star_p = Some(pi);
            pi += 1;
            star_t = ti;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

fn glob_match_ascii_icase(text: &str, pattern: &str) -> bool {
    let t = text.as_bytes();
    let p = pattern.as_bytes();
    let (mut ti, mut pi) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == b'?' || p[pi].eq_ignore_ascii_case(&t[ti])) {
            ti += 1;
            pi += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star_p = Some(pi);
            pi += 1;
            star_t = ti;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

fn has_explicit_port(candidate: &str) -> bool {
    let Some((_, after_scheme)) = candidate.split_once("://") else {
        return false;
    };
    let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, rest)| rest);
    if let Some(after_bracket) = host_port.strip_prefix('[') {
        after_bracket
            .split_once(']')
            .is_some_and(|(_, tail)| tail.starts_with(':') && tail.len() > 1)
    } else {
        host_port
            .split_once(':')
            .is_some_and(|(_, port)| !port.is_empty())
    }
}

pub fn parse_proxy_url(raw: &str, default_scheme: &str) -> Result<ResolvedProxy, TransportError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(TransportError::InvalidProxy {
            reason: SmolStr::new_static("empty proxy url"),
        });
    }
    let candidate: Cow<'_, str> = if trimmed.contains("://") {
        Cow::Borrowed(trimmed)
    } else {
        Cow::Owned(format!("{default_scheme}://{trimmed}"))
    };
    let parsed = Url::parse(candidate.as_ref()).map_err(|_| TransportError::InvalidProxy {
        reason: SmolStr::new_static("invalid proxy url syntax"),
    })?;
    let host_raw = parsed
        .host_str()
        .ok_or_else(|| TransportError::InvalidProxy {
            reason: SmolStr::new_static("proxy url missing host"),
        })?;
    let host = lowercase_ascii_smol(strip_brackets(host_raw));
    let port = parsed
        .port()
        .or_else(|| {
            has_explicit_port(candidate.as_ref())
                .then(|| parsed.port_or_known_default())
                .flatten()
        })
        .ok_or_else(|| TransportError::InvalidProxy {
            reason: SmolStr::new_static("proxy url missing port"),
        })?;
    if port == 0 {
        return Err(TransportError::InvalidProxy {
            reason: SmolStr::new_static("proxy url port must be non-zero"),
        });
    }
    let auth = if parsed.username().is_empty() && parsed.password().is_none() {
        None
    } else {
        let user = percent_encoding::percent_decode_str(parsed.username())
            .decode_utf8()
            .map_err(|_| TransportError::InvalidProxy {
                reason: SmolStr::new_static("proxy username contains invalid utf-8"),
            })?;
        let pass = match parsed.password() {
            Some(p) => {
                let decoded = percent_encoding::percent_decode_str(p)
                    .decode_utf8()
                    .map_err(|_| TransportError::InvalidProxy {
                        reason: SmolStr::new_static("proxy password contains invalid utf-8"),
                    })?;
                Zeroizing::new(decoded.into_owned())
            }
            None => Zeroizing::new(String::new()),
        };
        Some(ProxyAuth::from_zeroizing(SmolStr::new(user.as_ref()), pass))
    };

    match parsed.scheme() {
        "http" => Ok(ResolvedProxy::Http(ProxyEndpoint { host, port, auth })),
        "https" => Ok(ResolvedProxy::Https(ProxyEndpoint { host, port, auth })),
        "socks" | "socks5" => Ok(ResolvedProxy::Socks5(Socks5Endpoint {
            host,
            port,
            auth,
            resolve_dns_at_remote: false,
        })),
        "socks5h" => Ok(ResolvedProxy::Socks5(Socks5Endpoint {
            host,
            port,
            auth,
            resolve_dns_at_remote: true,
        })),
        _ => Err(TransportError::InvalidProxy {
            reason: SmolStr::new_static("unsupported proxy scheme"),
        }),
    }
}

pub(crate) struct WinHttpProxyParts<'a> {
    pub http: Option<&'a str>,
    pub https: Option<&'a str>,
    pub bare: Option<&'a str>,
    pub socks: Option<&'a str>,
}

pub(crate) fn split_winhttp_proxy_list(list: &str) -> WinHttpProxyParts<'_> {
    let mut parts = WinHttpProxyParts {
        http: None,
        https: None,
        bare: None,
        socks: None,
    };
    for entry in list.trim().split([';', ' ']) {
        let item = entry.trim();
        if item.is_empty() {
            continue;
        }
        if let Some((proto, addr)) = item.split_once('=')
            && !proto.is_empty()
            && proto.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            if proto.eq_ignore_ascii_case("https") {
                if parts.https.is_none() {
                    parts.https = Some(addr);
                }
            } else if proto.eq_ignore_ascii_case("http") {
                if parts.http.is_none() {
                    parts.http = Some(addr);
                }
            } else if proto.eq_ignore_ascii_case("socks") && parts.socks.is_none() {
                parts.socks = Some(addr);
            }
        } else if parts.bare.is_none() {
            parts.bare = Some(item);
        }
    }
    parts
}

pub fn parse_winhttp_proxy_list(list: &str, target: &Url) -> Result<ResolvedProxy, TransportError> {
    let trimmed = list.trim();
    if trimmed.is_empty() {
        return Ok(ResolvedProxy::Direct);
    }
    let parts = split_winhttp_proxy_list(trimmed);
    let is_secure = matches!(target.scheme(), "https" | "wss");
    let exact = if is_secure { parts.https } else { parts.http };

    if let Some(addr) = exact.or(parts.http).or(parts.bare) {
        return parse_proxy_url(addr, "http");
    }
    if let Some(addr) = parts.socks {
        return parse_proxy_url(addr, "socks5h");
    }
    Ok(ResolvedProxy::Direct)
}

pub fn parse_env_proxy(
    url: &Url,
    get_env: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<ResolvedProxy>, TransportError> {
    let no_proxy = get_env("no_proxy")
        .filter(|v| !v.trim().is_empty())
        .or_else(|| get_env("NO_PROXY").filter(|v| !v.trim().is_empty()));
    if let Some(rules) = no_proxy
        && should_bypass(url, &rules)
    {
        return Ok(Some(ResolvedProxy::Direct));
    }

    let is_secure = matches!(url.scheme(), "https" | "wss");
    let candidates: &[(&str, &str)] = if is_secure {
        &[
            ("https_proxy", "http"),
            ("HTTPS_PROXY", "http"),
            ("all_proxy", "http"),
            ("ALL_PROXY", "http"),
            ("SOCKS_SERVER", "socks5h"),
        ]
    } else {
        &[
            ("http_proxy", "http"),
            ("HTTP_PROXY", "http"),
            ("all_proxy", "http"),
            ("ALL_PROXY", "http"),
            ("SOCKS_SERVER", "socks5h"),
        ]
    };

    for (var, default_scheme) in candidates {
        if let Some(val) = get_env(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Ok(Some(parse_proxy_url(trimmed, default_scheme)?));
            }
        }
    }
    Ok(None)
}
