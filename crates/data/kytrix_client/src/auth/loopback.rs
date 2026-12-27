use std::{sync::Arc, time::Duration};

use bytes::Bytes;
use kytrix_model::error::KytrixError;
use smol_str::{SmolStr, format_smolstr};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    runtime::Handle,
    sync::{Semaphore, mpsc},
};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use crate::auth::dpop::{constant_time_eq, is_canonical_b64url_32};

pub const DEFAULT_ATTEMPT_TTL: Duration = Duration::from_secs(300);
pub const DEFAULT_CONN_READ_TIMEOUT: Duration = Duration::from_secs(5);
pub const MAX_CALLBACK_REQUEST_BYTES: usize = 8_192;
const MAX_CONCURRENT_CONNS: usize = 16;
const ACCEPT_ERROR_BACKOFF: Duration = Duration::from_millis(50);
const MAX_OAUTH_ERROR_CODE_LEN: usize = 64;

const SUCCESS_HTML: &str = "<!doctype html><html><head><meta charset=\"utf-8\"><title>Kytrix Sign-In Complete</title><style>body{font-family:sans-serif;text-align:center;padding:48px;}</style></head><body><h1>Sign-in complete</h1><p>You may close this window and return to Kytrix.</p></body></html>";
const ERROR_HTML: &str = "<!doctype html><html><head><meta charset=\"utf-8\"><title>Kytrix Sign-In Error</title><style>body{font-family:sans-serif;text-align:center;padding:48px;}</style></head><body><h1>Invalid callback</h1><p>The sign-in callback request was invalid.</p></body></html>";
const DENIED_HTML: &str = "<!doctype html><html><head><meta charset=\"utf-8\"><title>Kytrix Sign-In Cancelled</title><style>body{font-family:sans-serif;text-align:center;padding:48px;}</style></head><body><h1>Sign-in cancelled</h1><p>You may close this window and return to Kytrix.</p></body></html>";

const _: () = assert!(SUCCESS_HTML.len() == 268);
const _: () = assert!(ERROR_HTML.len() == 259);
const _: () = assert!(DENIED_HTML.len() == 270);

const SUCCESS_RESPONSE: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: 268\r\nCache-Control: no-store\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n<!doctype html><html><head><meta charset=\"utf-8\"><title>Kytrix Sign-In Complete</title><style>body{font-family:sans-serif;text-align:center;padding:48px;}</style></head><body><h1>Sign-in complete</h1><p>You may close this window and return to Kytrix.</p></body></html>";
const ERROR_RESPONSE: &[u8] = b"HTTP/1.1 400 Bad Request\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: 259\r\nCache-Control: no-store\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n<!doctype html><html><head><meta charset=\"utf-8\"><title>Kytrix Sign-In Error</title><style>body{font-family:sans-serif;text-align:center;padding:48px;}</style></head><body><h1>Invalid callback</h1><p>The sign-in callback request was invalid.</p></body></html>";
const DENIED_RESPONSE: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: 270\r\nCache-Control: no-store\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n<!doctype html><html><head><meta charset=\"utf-8\"><title>Kytrix Sign-In Cancelled</title><style>body{font-family:sans-serif;text-align:center;padding:48px;}</style></head><body><h1>Sign-in cancelled</h1><p>You may close this window and return to Kytrix.</p></body></html>";

#[derive(Debug, Eq, PartialEq)]
pub enum CallbackOutcome {
    Code(Zeroizing<String>),
    OAuthError(SmolStr),
}

pub struct LoopbackCallbackServer {
    listener: TcpListener,
    port: u16,
    attempt_ttl: Duration,
    conn_read_timeout: Duration,
    max_concurrent_conns: usize,
    runtime: Handle,
}

impl LoopbackCallbackServer {
    pub async fn bind(runtime: Handle) -> Result<Self, KytrixError> {
        Self::bind_addr("127.0.0.1:0", runtime).await
    }

    pub(crate) async fn bind_addr(addr: &str, runtime: Handle) -> Result<Self, KytrixError> {
        let listener = TcpListener::bind(addr)
            .await
            .map_err(|err| KytrixError::Network {
                reason: SmolStr::new(err.to_string()),
            })?;
        let port = listener
            .local_addr()
            .expect("bound loopback listener has local addr")
            .port();
        Ok(Self {
            listener,
            port,
            attempt_ttl: DEFAULT_ATTEMPT_TTL,
            conn_read_timeout: DEFAULT_CONN_READ_TIMEOUT,
            max_concurrent_conns: MAX_CONCURRENT_CONNS,
            runtime,
        })
    }

    pub fn with_timeouts(mut self, attempt_ttl: Duration, conn_read_timeout: Duration) -> Self {
        self.attempt_ttl = attempt_ttl;
        self.conn_read_timeout = conn_read_timeout;
        self
    }

    pub fn with_max_concurrent_conns(mut self, max_concurrent_conns: usize) -> Self {
        self.max_concurrent_conns = max_concurrent_conns;
        self
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn redirect_uri(&self) -> SmolStr {
        format_smolstr!("http://127.0.0.1:{}/oauth/callback", self.port)
    }

    pub async fn wait_for_callback(
        self,
        expected_state: SmolStr,
        cancel: CancellationToken,
    ) -> Result<Zeroizing<String>, KytrixError> {
        let expected_host = format_smolstr!("127.0.0.1:{}", self.port);
        let (outcome_tx, mut outcome_rx) = mpsc::channel::<CallbackOutcome>(1);
        let conn_cancel = cancel.child_token();
        let semaphore = Arc::new(Semaphore::new(self.max_concurrent_conns));
        let deadline = tokio::time::sleep(self.attempt_ttl);
        tokio::pin!(deadline);

        let result = loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => break Err(KytrixError::Cancelled),
                outcome = outcome_rx.recv() => {
                    break match outcome.expect("outcome sender alive in wait_for_callback") {
                        CallbackOutcome::Code(code) => Ok(code),
                        CallbackOutcome::OAuthError(err) if err.as_str() == "access_denied" => {
                            Err(KytrixError::Cancelled)
                        }
                        CallbackOutcome::OAuthError(_) => Err(KytrixError::Authentication),
                    };
                }
                _ = &mut deadline => break Err(KytrixError::Timeout),
                accepted = self.listener.accept() => {
                    match accepted {
                        Ok((stream, _)) => {
                            let Ok(permit) = Arc::clone(&semaphore).try_acquire_owned() else {
                                drop(stream);
                                continue;
                            };
                            let host = expected_host.clone();
                            let state = expected_state.clone();
                            let tx = outcome_tx.clone();
                            let read_timeout = self.conn_read_timeout;
                            let task_cancel = conn_cancel.clone();
                            self.runtime.spawn(async move {
                                let _permit = permit;
                                handle_connection(stream, host, state, read_timeout, task_cancel, tx).await;
                            });
                        }
                        Err(_) => {
                            tokio::select! {
                                biased;
                                _ = cancel.cancelled() => break Err(KytrixError::Cancelled),
                                _ = &mut deadline => break Err(KytrixError::Timeout),
                                _ = tokio::time::sleep(ACCEPT_ERROR_BACKOFF) => {}
                            }
                        }
                    }
                }
            }
        };

        conn_cancel.cancel();
        result
    }
}

async fn handle_connection(
    mut stream: TcpStream,
    expected_host: SmolStr,
    expected_state: SmolStr,
    read_timeout: Duration,
    cancel: CancellationToken,
    outcome_tx: mpsc::Sender<CallbackOutcome>,
) {
    let raw = read_http_request(&mut stream, read_timeout, &cancel).await;
    let parsed = raw.as_deref().and_then(|buf| {
        parse_callback_request(buf, expected_host.as_str(), expected_state.as_str())
    });

    match parsed {
        Some(CallbackOutcome::Code(code)) => {
            write_response_bounded(
                &mut stream,
                format_callback_response(true),
                read_timeout,
                &cancel,
            )
            .await;
            let _ = outcome_tx.try_send(CallbackOutcome::Code(code));
        }
        Some(CallbackOutcome::OAuthError(err)) => {
            write_response_bounded(
                &mut stream,
                Bytes::from_static(DENIED_RESPONSE),
                read_timeout,
                &cancel,
            )
            .await;
            let _ = outcome_tx.try_send(CallbackOutcome::OAuthError(err));
        }
        None => {
            if !cancel.is_cancelled() {
                write_response_bounded(
                    &mut stream,
                    format_callback_response(false),
                    read_timeout,
                    &cancel,
                )
                .await;
            }
        }
    }
}

async fn write_response_bounded(
    stream: &mut TcpStream,
    response: Bytes,
    write_timeout: Duration,
    cancel: &CancellationToken,
) {
    let _ = tokio::select! {
        biased;
        _ = cancel.cancelled() => Ok(Ok(())),
        res = tokio::time::timeout(write_timeout, async {
            stream.write_all(&response).await?;
            stream.shutdown().await
        }) => res,
    };
}

pub(crate) async fn read_http_request(
    stream: &mut (dyn AsyncRead + Unpin + Send),
    read_timeout: Duration,
    cancel: &CancellationToken,
) -> Option<Zeroizing<Vec<u8>>> {
    let mut buf = Zeroizing::new(Vec::with_capacity(1024));
    let mut scratch = Zeroizing::new([0u8; 1024]);
    let sleep = tokio::time::sleep(read_timeout);
    tokio::pin!(sleep);

    loop {
        let n = tokio::select! {
            biased;
            _ = cancel.cancelled() => return None,
            _ = &mut sleep => return None,
            res = stream.read(scratch.as_mut()) => match res {
                Ok(n) => n,
                Err(_) => return None,
            },
        };
        if n == 0 {
            return None;
        }
        if buf.len().saturating_add(n) > MAX_CALLBACK_REQUEST_BYTES {
            return None;
        }
        let prev_len = buf.len();
        buf.extend_from_slice(&scratch[..n]);
        let scan_from = prev_len.saturating_sub(3);
        if find_header_end(&buf[scan_from..]).is_some() {
            return Some(buf);
        }
    }
}

pub(crate) fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

pub fn parse_callback_request(
    raw: &[u8],
    expected_host: &str,
    expected_state: &str,
) -> Option<CallbackOutcome> {
    let header_end = find_header_end(raw)?;
    if raw.len() != header_end + 4 {
        return None;
    }
    let header_text = std::str::from_utf8(&raw[..header_end]).ok()?;
    let mut lines = header_text.split("\r\n");
    let request_line = lines.next().expect("split yields first line");
    let mut parts = request_line.split(' ');
    let method = parts.next().expect("split yields first token");
    let target = parts.next()?;
    let version = parts.next()?;
    if parts.next().is_some() || method != "GET" || version != "HTTP/1.1" {
        return None;
    }

    let mut host_count = 0usize;
    for line in lines {
        let (name, value) = line.split_once(':')?;
        let trimmed = value.trim();
        if name.eq_ignore_ascii_case("host") {
            host_count += 1;
            if trimmed != expected_host {
                return None;
            }
        } else if name.eq_ignore_ascii_case("transfer-encoding")
            || (name.eq_ignore_ascii_case("content-length") && trimmed != "0")
        {
            return None;
        }
    }
    if host_count != 1 {
        return None;
    }

    if target.contains('#') {
        return None;
    }
    let query = target.strip_prefix("/oauth/callback?")?;
    let mut code: Option<&str> = None;
    let mut state: Option<&str> = None;
    let mut error: Option<&str> = None;
    let mut has_error_description = false;
    let mut has_error_uri = false;

    for pair in query.split('&') {
        let (key, value) = pair.split_once('=')?;
        match key {
            "code" => {
                if code.is_some() || error.is_some() {
                    return None;
                }
                code = Some(value);
            }
            "state" => {
                if state.is_some() {
                    return None;
                }
                state = Some(value);
            }
            "error" => {
                if error.is_some() || code.is_some() {
                    return None;
                }
                if value.is_empty()
                    || value.len() > MAX_OAUTH_ERROR_CODE_LEN
                    || !value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                {
                    return None;
                }
                error = Some(value);
            }
            "error_description" => {
                if has_error_description {
                    return None;
                }
                has_error_description = true;
            }
            "error_uri" => {
                if has_error_uri {
                    return None;
                }
                has_error_uri = true;
            }
            _ => return None,
        }
    }

    let state = state?;
    if !is_canonical_b64url_32(state) {
        return None;
    }
    if !constant_time_eq(state.as_bytes(), expected_state.as_bytes()) {
        return None;
    }

    if let Some(err) = error {
        return Some(CallbackOutcome::OAuthError(SmolStr::new(err)));
    }
    if has_error_description || has_error_uri {
        return None;
    }

    let code = code?;
    if !is_canonical_b64url_32(code) {
        return None;
    }
    Some(CallbackOutcome::Code(Zeroizing::new(code.to_owned())))
}

pub(crate) fn format_callback_response(ok: bool) -> Bytes {
    if ok {
        Bytes::from_static(SUCCESS_RESPONSE)
    } else {
        Bytes::from_static(ERROR_RESPONSE)
    }
}
