use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use base64::Engine;
use bytes::Bytes;
use rustls_pki_types::ServerName;
use smol_str::SmolStr;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf},
    net::TcpStream,
};
use tokio_rustls::{TlsConnector, client::TlsStream};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use crate::{
    dns,
    error::TransportError,
    proxy::{
        parse::strip_brackets,
        router::{ProxyEndpoint, ResolvedProxy, Socks5Endpoint},
    },
};

const MAX_CONNECT_RESPONSE_BYTES: usize = 16 * 1024;

pub(crate) enum BaseStream {
    Plain(TcpStream),
    ProxyTls(Box<TlsStream<TcpStream>>),
}

impl AsyncRead for BaseStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match &mut *self {
            Self::Plain(stream) => Pin::new(stream).poll_read(cx, buf),
            Self::ProxyTls(stream) => Pin::new(&mut **stream).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for BaseStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match &mut *self {
            Self::Plain(stream) => Pin::new(stream).poll_write(cx, buf),
            Self::ProxyTls(stream) => Pin::new(&mut **stream).poll_write(cx, buf),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut *self {
            Self::Plain(stream) => Pin::new(stream).poll_flush(cx),
            Self::ProxyTls(stream) => Pin::new(&mut **stream).poll_flush(cx),
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut *self {
            Self::Plain(stream) => Pin::new(stream).poll_shutdown(cx),
            Self::ProxyTls(stream) => Pin::new(&mut **stream).poll_shutdown(cx),
        }
    }
}

pub(crate) struct PrefixedStream {
    prefix: Bytes,
    inner: BaseStream,
}

impl PrefixedStream {
    fn plain(stream: TcpStream) -> Self {
        Self {
            prefix: Bytes::new(),
            inner: BaseStream::Plain(stream),
        }
    }

    fn with_prefix(inner: BaseStream, prefix: Bytes) -> Self {
        Self { prefix, inner }
    }
}

impl AsyncRead for PrefixedStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if !self.prefix.is_empty() {
            let take = self.prefix.len().min(buf.remaining());
            let head = self.prefix.split_to(take);
            buf.put_slice(&head);
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for PrefixedStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

pub(crate) enum ProbeIo {
    Tls(Box<TlsStream<PrefixedStream>>),
    Plain(PrefixedStream),
}

impl AsyncRead for ProbeIo {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match &mut *self {
            Self::Tls(stream) => Pin::new(&mut **stream).poll_read(cx, buf),
            Self::Plain(stream) => Pin::new(stream).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for ProbeIo {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match &mut *self {
            Self::Tls(stream) => Pin::new(&mut **stream).poll_write(cx, buf),
            Self::Plain(stream) => Pin::new(stream).poll_write(cx, buf),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut *self {
            Self::Tls(stream) => Pin::new(&mut **stream).poll_flush(cx),
            Self::Plain(stream) => Pin::new(stream).poll_flush(cx),
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut *self {
            Self::Tls(stream) => Pin::new(&mut **stream).poll_shutdown(cx),
            Self::Plain(stream) => Pin::new(stream).poll_shutdown(cx),
        }
    }
}

pub(crate) struct ConnectedProbeTransport {
    pub io: ProbeIo,
    pub is_h2: bool,
}

pub(crate) async fn connect_probe_stream(
    proxy: &ResolvedProxy,
    target_host: &str,
    target_port: u16,
    use_tls: bool,
    tls_config: &Arc<rustls::ClientConfig>,
    connect_timeout: Duration,
    cancel: &CancellationToken,
) -> Result<ConnectedProbeTransport, TransportError> {
    let connect_fut = connect_probe_inner(proxy, target_host, target_port, use_tls, tls_config);
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(TransportError::Closed),
        res = tokio::time::timeout(connect_timeout, connect_fut) => match res {
            Ok(inner) => inner,
            Err(_) => Err(TransportError::Probe {
                reason: SmolStr::new_static("probe connect timed out"),
                is_timeout: true,
            }),
        }
    }
}

async fn connect_probe_inner(
    proxy: &ResolvedProxy,
    target_host: &str,
    target_port: u16,
    use_tls: bool,
    tls_config: &Arc<rustls::ClientConfig>,
) -> Result<ConnectedProbeTransport, TransportError> {
    let tunnel = match proxy {
        ResolvedProxy::Direct => {
            PrefixedStream::plain(connect_tcp_host(target_host, target_port).await?)
        }
        ResolvedProxy::Http(ep) => tunnel_http_connect(ep, target_host, target_port, None).await?,
        ResolvedProxy::Https(ep) => {
            tunnel_http_connect(ep, target_host, target_port, Some(tls_config)).await?
        }
        ResolvedProxy::Socks5(ep) => {
            PrefixedStream::plain(tunnel_socks5(ep, target_host, target_port).await?)
        }
    };

    if use_tls {
        let server_name = make_server_name(target_host)?;
        let tls = TlsConnector::from(Arc::clone(tls_config))
            .connect(server_name, tunnel)
            .await
            .map_err(|err| map_io_err("tls handshake", err))?;
        let is_h2 = tls.get_ref().1.alpn_protocol() == Some(b"h2");
        Ok(ConnectedProbeTransport {
            io: ProbeIo::Tls(Box::new(tls)),
            is_h2,
        })
    } else {
        Ok(ConnectedProbeTransport {
            io: ProbeIo::Plain(tunnel),
            is_h2: false,
        })
    }
}

fn make_server_name(host: &str) -> Result<ServerName<'static>, TransportError> {
    let clean = strip_brackets(host);
    if let Ok(ip) = clean.parse::<IpAddr>() {
        return Ok(ServerName::from(ip));
    }
    ServerName::try_from(clean.to_owned()).map_err(|err| TransportError::Probe {
        reason: SmolStr::new(err.to_string()),
        is_timeout: false,
    })
}

async fn connect_tcp_host(host: &str, port: u16) -> Result<TcpStream, TransportError> {
    let clean_host = strip_brackets(host);
    let stream = if let Ok(ip) = clean_host.parse::<IpAddr>() {
        TcpStream::connect(SocketAddr::new(ip, port)).await
    } else if dns::is_localhost_domain(clean_host) {
        let addrs = [
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)),
            SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::LOCALHOST, port, 0, 0)),
        ];
        TcpStream::connect(&addrs[..]).await
    } else {
        TcpStream::connect((clean_host, port)).await
    }
    .map_err(|err| map_io_err("tcp connect", err))?;
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

fn validate_connect_host(host: &str) -> Result<(), TransportError> {
    if host.is_empty()
        || host
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(TransportError::Probe {
            reason: SmolStr::new_static("http connect invalid target host"),
            is_timeout: false,
        });
    }
    Ok(())
}

async fn tunnel_http_connect(
    ep: &ProxyEndpoint,
    target_host: &str,
    target_port: u16,
    proxy_tls: Option<&Arc<rustls::ClientConfig>>,
) -> Result<PrefixedStream, TransportError> {
    validate_connect_host(target_host)?;
    let tcp = connect_tcp_host(ep.host.as_str(), ep.port).await?;
    let mut base = if let Some(tls_cfg) = proxy_tls {
        let mut h1_cfg = (**tls_cfg).clone();
        h1_cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
        let proxy_sni = make_server_name(ep.host.as_str())?;
        let tls = TlsConnector::from(Arc::new(h1_cfg))
            .connect(proxy_sni, tcp)
            .await
            .map_err(|err| map_io_err("https proxy tls handshake", err))?;
        BaseStream::ProxyTls(Box::new(tls))
    } else {
        BaseStream::Plain(tcp)
    };

    let authority = format_authority(target_host, target_port);
    let mut req = Zeroizing::new(format!(
        "CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n"
    ));
    if let Some(auth) = &ep.auth {
        if auth.username().contains(':') {
            return Err(TransportError::InvalidProxy {
                reason: SmolStr::new_static("http proxy username cannot contain ':'"),
            });
        }
        let creds = Zeroizing::new(format!("{}:{}", auth.username(), auth.password()));
        let encoded =
            Zeroizing::new(base64::engine::general_purpose::STANDARD.encode(creds.as_bytes()));
        req.push_str("Proxy-Authorization: Basic ");
        req.push_str(encoded.as_str());
        req.push_str("\r\n");
    }
    req.push_str("\r\n");

    write_and_flush_base(&mut base, req.as_bytes())
        .await
        .map_err(|err| map_io_err("http connect write", err))?;

    let mut resp = Vec::with_capacity(512);
    let mut chunk = [0u8; 1024];
    let header_end = loop {
        let n = base
            .read(&mut chunk)
            .await
            .map_err(|err| map_io_err("http connect read", err))?;
        if n == 0 {
            return Err(TransportError::Probe {
                reason: SmolStr::new_static("http connect closed before response headers"),
                is_timeout: false,
            });
        }
        if resp.len() + n > MAX_CONNECT_RESPONSE_BYTES {
            return Err(TransportError::Probe {
                reason: SmolStr::new_static("http connect response headers exceed limit"),
                is_timeout: false,
            });
        }
        let prev_len = resp.len();
        resp.extend_from_slice(&chunk[..n]);
        let scan_start = prev_len.saturating_sub(3);
        if let Some(rel) = resp[scan_start..].windows(4).position(|w| w == b"\r\n\r\n") {
            break scan_start + rel;
        }
    };

    let status = parse_connect_status(&resp[..header_end])?;
    if !(200..=299).contains(&status) {
        return Err(TransportError::Probe {
            reason: SmolStr::new(format!("http connect rejected with status {status}")),
            is_timeout: false,
        });
    }
    let body_start = header_end + 4;
    let trailing = if body_start < resp.len() {
        Bytes::copy_from_slice(&resp[body_start..])
    } else {
        Bytes::new()
    };
    Ok(PrefixedStream::with_prefix(base, trailing))
}

async fn write_and_flush_base(base: &mut BaseStream, bytes: &[u8]) -> io::Result<()> {
    base.write_all(bytes).await?;
    if matches!(base, BaseStream::ProxyTls(_)) {
        base.flush().await?;
    }
    Ok(())
}

async fn tunnel_socks5(
    ep: &Socks5Endpoint,
    target_host: &str,
    target_port: u16,
) -> Result<TcpStream, TransportError> {
    let mut tcp = connect_tcp_host(ep.host.as_str(), ep.port).await?;
    let greeting: &[u8] = if ep.auth.is_some() {
        &[0x05, 0x02, 0x00, 0x02]
    } else {
        &[0x05, 0x01, 0x00]
    };
    let method_choice = socks5_exchange_greeting(&mut tcp, greeting)
        .await
        .map_err(|err| map_io_err("socks5 greeting", err))?;
    if method_choice[0] != 0x05 {
        return Err(TransportError::Probe {
            reason: SmolStr::new_static("socks5 invalid version in greeting"),
            is_timeout: false,
        });
    }

    match method_choice[1] {
        0x00 => {}
        0x02 => {
            let auth = ep.auth.as_ref().ok_or_else(|| TransportError::Probe {
                reason: SmolStr::new_static("socks5 server requested auth without credentials"),
                is_timeout: false,
            })?;
            let user = auth.username().as_bytes();
            let pass = auth.password().as_bytes();
            if user.len() > 255 || pass.len() > 255 {
                return Err(TransportError::InvalidProxy {
                    reason: SmolStr::new_static("socks5 credentials exceed 255 bytes"),
                });
            }
            let mut auth_req = Zeroizing::new(Vec::with_capacity(3 + user.len() + pass.len()));
            auth_req.push(0x01);
            auth_req.push(user.len() as u8);
            auth_req.extend_from_slice(user);
            auth_req.push(pass.len() as u8);
            auth_req.extend_from_slice(pass);
            let auth_resp = socks5_exchange_pair(&mut tcp, &auth_req)
                .await
                .map_err(|err| map_io_err("socks5 auth", err))?;
            if auth_resp[0] != 0x01 || auth_resp[1] != 0x00 {
                return Err(TransportError::Probe {
                    reason: SmolStr::new_static("socks5 authentication failed"),
                    is_timeout: false,
                });
            }
        }
        method => {
            return Err(TransportError::Probe {
                reason: SmolStr::new(format!("socks5 unsupported auth method 0x{method:02x}")),
                is_timeout: false,
            });
        }
    }

    let mut connect_req = Vec::with_capacity(7 + target_host.len());
    connect_req.extend_from_slice(&[0x05, 0x01, 0x00]);
    let clean_target = strip_brackets(target_host);
    if let Ok(ip) = clean_target.parse::<IpAddr>() {
        push_socks5_ip(&mut connect_req, ip);
    } else if ep.resolve_dns_at_remote {
        let host_bytes = clean_target.as_bytes();
        if host_bytes.len() > 255 {
            return Err(TransportError::Probe {
                reason: SmolStr::new_static("socks5 target hostname exceeds 255 bytes"),
                is_timeout: false,
            });
        }
        connect_req.push(0x03);
        connect_req.push(host_bytes.len() as u8);
        connect_req.extend_from_slice(host_bytes);
    } else {
        let ip = resolve_local_ip(clean_target, target_port).await?;
        push_socks5_ip(&mut connect_req, ip);
    }
    connect_req.extend_from_slice(&target_port.to_be_bytes());

    let reply = socks5_send_connect(&mut tcp, &connect_req)
        .await
        .map_err(|err| map_io_err("socks5 connect", err))?;
    if reply[0] != 0x05 {
        return Err(TransportError::Probe {
            reason: SmolStr::new_static("socks5 invalid version in connect reply"),
            is_timeout: false,
        });
    }
    if reply[1] != 0x00 {
        return Err(TransportError::Probe {
            reason: SmolStr::new(format!(
                "socks5 connect failed with code 0x{:02x}",
                reply[1]
            )),
            is_timeout: false,
        });
    }

    drain_socks5_bind_addr(&mut tcp, reply[3]).await?;
    Ok(tcp)
}

async fn socks5_exchange_greeting(tcp: &mut TcpStream, req: &[u8]) -> io::Result<[u8; 2]> {
    tcp.write_all(req).await?;
    let mut resp = [0u8; 2];
    tcp.read_exact(&mut resp).await?;
    Ok(resp)
}

async fn socks5_exchange_pair(tcp: &mut TcpStream, req: &[u8]) -> io::Result<[u8; 2]> {
    tcp.write_all(req).await?;
    let mut resp = [0u8; 2];
    tcp.read_exact(&mut resp).await?;
    Ok(resp)
}

async fn socks5_send_connect(tcp: &mut TcpStream, req: &[u8]) -> io::Result<[u8; 4]> {
    tcp.write_all(req).await?;
    let mut reply = [0u8; 4];
    tcp.read_exact(&mut reply).await?;
    Ok(reply)
}

async fn drain_socks5_bind_addr(tcp: &mut TcpStream, atyp: u8) -> Result<(), TransportError> {
    let mut stack_buf = [0u8; 257];
    match atyp {
        0x01 => {
            tcp.read_exact(&mut stack_buf[..6])
                .await
                .map_err(|err| map_io_err("socks5 bind addr read", err))?;
        }
        0x04 => {
            tcp.read_exact(&mut stack_buf[..18])
                .await
                .map_err(|err| map_io_err("socks5 bind addr6 read", err))?;
        }
        0x03 => {
            let mut len = [0u8; 1];
            tcp.read_exact(&mut len)
                .await
                .map_err(|err| map_io_err("socks5 bind domain len read", err))?;
            let drain_len = usize::from(len[0]) + 2;
            tcp.read_exact(&mut stack_buf[..drain_len])
                .await
                .map_err(|err| map_io_err("socks5 bind domain read", err))?;
        }
        other => {
            return Err(TransportError::Probe {
                reason: SmolStr::new(format!("socks5 unknown bind atyp 0x{other:02x}")),
                is_timeout: false,
            });
        }
    }
    Ok(())
}

fn push_socks5_ip(buf: &mut Vec<u8>, ip: IpAddr) {
    match ip {
        IpAddr::V4(v4) => {
            buf.push(0x01);
            buf.extend_from_slice(&v4.octets());
        }
        IpAddr::V6(v6) => {
            buf.push(0x04);
            buf.extend_from_slice(&v6.octets());
        }
    }
}

pub(crate) async fn resolve_local_ip(host: &str, port: u16) -> Result<IpAddr, TransportError> {
    if dns::is_localhost_domain(host) {
        return Ok(IpAddr::V4(Ipv4Addr::LOCALHOST));
    }
    let addrs = tokio::net::lookup_host((host, port))
        .await
        .map_err(|err| map_io_err("socks5 local dns lookup", err))?;
    let mut first = None;
    for addr in addrs {
        if addr.is_ipv4() {
            return Ok(addr.ip());
        }
        if first.is_none() {
            first = Some(addr.ip());
        }
    }
    first.ok_or_else(|| TransportError::Probe {
        reason: SmolStr::new_static("socks5 local dns returned no addresses"),
        is_timeout: false,
    })
}

fn format_authority(host: &str, port: u16) -> String {
    let bare = strip_brackets(host);
    if bare.contains(':') {
        format!("[{bare}]:{port}")
    } else {
        format!("{bare}:{port}")
    }
}

pub(crate) fn parse_connect_status(header_bytes: &[u8]) -> Result<u16, TransportError> {
    let line_end = header_bytes
        .windows(2)
        .position(|w| w == b"\r\n")
        .unwrap_or(header_bytes.len());
    let line = &header_bytes[..line_end];
    let rest = line
        .strip_prefix(b"HTTP/1.1 ")
        .or_else(|| line.strip_prefix(b"HTTP/1.0 "))
        .ok_or_else(|| TransportError::Probe {
            reason: SmolStr::new_static("http connect invalid status line"),
            is_timeout: false,
        })?;
    let trimmed = trim_ascii_start(rest);
    let code_bytes = trimmed
        .split(|b| b.is_ascii_whitespace())
        .next()
        .unwrap_or(b"");
    if code_bytes.len() != 3 || !code_bytes.iter().all(|b| b.is_ascii_digit()) {
        return Err(TransportError::Probe {
            reason: SmolStr::new_static("http connect invalid status code"),
            is_timeout: false,
        });
    }
    let d0 = u16::from(code_bytes[0] - b'0');
    let d1 = u16::from(code_bytes[1] - b'0');
    let d2 = u16::from(code_bytes[2] - b'0');
    Ok(d0 * 100 + d1 * 10 + d2)
}

fn trim_ascii_start(mut bytes: &[u8]) -> &[u8] {
    while let Some((&first, rest)) = bytes.split_first() {
        if first.is_ascii_whitespace() {
            bytes = rest;
        } else {
            break;
        }
    }
    bytes
}

fn map_io_err(context: &str, err: io::Error) -> TransportError {
    TransportError::Probe {
        reason: SmolStr::new(format!("{context}: {err}")),
        is_timeout: false,
    }
}
