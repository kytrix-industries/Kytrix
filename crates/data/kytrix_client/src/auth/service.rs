use std::{sync::Arc, time::Duration};

use bytes::Bytes;
use config::secret::{SecretKey, SecretStore};
use data_core::download::BoxFuture;
use http::{
    HeaderMap, HeaderName, HeaderValue, Method, StatusCode,
    header::{AUTHORIZATION, CONTENT_TYPE, WWW_AUTHENTICATE},
};
use kytrix_model::{
    error::KytrixError,
    ports::{KytrixAuthService, LoginCompletion},
    session::{AccountIdentity, AuthSessionState, LinkedIdentity, LoginFlowStarted, PlanCode},
};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use smol_str::{SmolStr, format_smolstr};
use tokio::{
    runtime::Handle,
    sync::{Mutex, oneshot, watch},
};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    http::{HttpProfile, HttpRequest},
    hub::TransportHub,
};
use url::form_urlencoded;
use zeroize::Zeroizing;

use crate::{
    auth::{
        dpop::{B64URL_32_LEN, DpopKey, PkceChallenge, unix_now_secs},
        loopback::{DEFAULT_ATTEMPT_TTL, DEFAULT_CONN_READ_TIMEOUT, LoopbackCallbackServer},
    },
    endpoints::{CLIENT_ID, KytrixEndpoints, ROUTE_KEY_KYTRIX, SCOPE},
    wire::schema::{MAX_DISPLAY_HANDLE_LEN, MAX_DISPLAY_NAME_LEN, MAX_LINKED_IDENTITIES},
};

pub const MAX_OAUTH_BODY_BYTES: usize = 16_384;
pub const MAX_OAUTH_SECRET_BYTES: usize = 2_560;
pub const DEFAULT_EARLY_REFRESH_SECS: u64 = 30;
pub const WS_RENEWAL_EARLY_REFRESH_SECS: u64 = 90;
pub const DEFAULT_REVOKE_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_DPOP_NONCE_LEN: usize = 256;
const HEADER_DPOP: HeaderName = HeaderName::from_static("dpop");
const HEADER_DPOP_NONCE: HeaderName = HeaderName::from_static("dpop-nonce");

pub type ClockFn = Arc<dyn Fn() -> i64 + Send + Sync>;

#[derive(Clone)]
pub struct AuthClientOptions {
    pub clock: ClockFn,
    pub attempt_ttl: Duration,
    pub conn_read_timeout: Duration,
    pub revoke_timeout: Duration,
    pub bind_addr: SmolStr,
}

impl Default for AuthClientOptions {
    fn default() -> Self {
        Self {
            clock: Arc::new(unix_now_secs),
            attempt_ttl: DEFAULT_ATTEMPT_TTL,
            conn_read_timeout: DEFAULT_CONN_READ_TIMEOUT,
            revoke_timeout: DEFAULT_REVOKE_TIMEOUT,
            bind_addr: SmolStr::new_static("127.0.0.1:0"),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "state")]
enum PersistedAuthRecord {
    #[serde(rename = "active")]
    Active {
        user_id: SmolStr,
        #[serde(with = "super::zeroizing_string")]
        refresh_token: Zeroizing<String>,
        #[serde(with = "super::zeroizing_string")]
        private_key: Zeroizing<String>,
    },
    #[serde(rename = "refresh_outcome_unknown")]
    RefreshOutcomeUnknown,
    #[serde(rename = "invalidated")]
    Invalidated,
}

#[derive(Deserialize)]
struct TokenResponseDto {
    #[serde(with = "super::zeroizing_string")]
    access_token: Zeroizing<String>,
    token_type: SmolStr,
    expires_in: u64,
    #[serde(with = "super::zeroizing_string")]
    refresh_token: Zeroizing<String>,
    scope: SmolStr,
    kytrix_user_id: SmolStr,
    kytrix_display_name: SmolStr,
    kytrix_plan_code: PlanCode,
    kytrix_identities: Vec<LinkedIdentity>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ParsedApiError {
    Envelope { error: ApiErrorDetail },
    FlatOAuth { error: SmolStr },
}

#[derive(Deserialize)]
struct ApiErrorDetail {
    code: SmolStr,
    #[serde(default)]
    message: SmolStr,
}

impl ParsedApiError {
    fn is_invalidation(&self) -> bool {
        match self {
            Self::Envelope { error } => matches!(
                error.code.as_str(),
                "INVALID_GRANT" | "TOKEN_REUSE_DETECTED" | "USER_DISABLED"
            ),
            Self::FlatOAuth { error } => matches!(
                error.as_str(),
                "invalid_grant" | "INVALID_GRANT" | "TOKEN_REUSE_DETECTED" | "USER_DISABLED"
            ),
        }
    }

    fn is_use_dpop_nonce(&self) -> bool {
        match self {
            Self::Envelope { error } => error.code.eq_ignore_ascii_case("use_dpop_nonce"),
            Self::FlatOAuth { error } => error.eq_ignore_ascii_case("use_dpop_nonce"),
        }
    }

    fn into_protocol_reason(self) -> SmolStr {
        match self {
            Self::Envelope { error } => {
                if error.message.is_empty() {
                    error.code
                } else {
                    format_smolstr!("{}: {}", error.code, error.message)
                }
            }
            Self::FlatOAuth { error } => error,
        }
    }
}

#[derive(Deserialize)]
struct DashboardHandoffResponseDto {
    code: SmolStr,
}

struct ValidatedToken {
    access_token: Zeroizing<String>,
    expires_in: u64,
    refresh_token: Zeroizing<String>,
    identity: AccountIdentity,
}

struct CachedAccessToken {
    access_token: Zeroizing<String>,
    expires_at_secs: i64,
}

struct ActiveCredentials {
    user_id: SmolStr,
    refresh_token: Zeroizing<String>,
    dpop_key: DpopKey,
    access: Option<CachedAccessToken>,
}

enum InnerState {
    SignedOut,
    Active(Box<ActiveCredentials>),
    RefreshOutcomeUnknown,
    Invalidated,
}

#[derive(Default)]
struct PendingLoginSlot {
    next_id: u64,
    active: Option<(u64, CancellationToken)>,
}

#[derive(Default)]
struct DpopNonceCache {
    token_endpoint: Option<SmolStr>,
    api_endpoint: Option<SmolStr>,
}

struct AuthShared {
    endpoints: KytrixEndpoints,
    transport: Arc<TransportHub>,
    secrets: Arc<dyn SecretStore>,
    runtime: Handle,
    clock: ClockFn,
    attempt_ttl: Duration,
    conn_read_timeout: Duration,
    revoke_timeout: Duration,
    bind_addr: SmolStr,
    state: RwLock<InnerState>,
    session_tx: watch::Sender<AuthSessionState>,
    refresh_gate: Mutex<()>,
    pending_login: parking_lot::Mutex<PendingLoginSlot>,
    dpop_nonces: parking_lot::Mutex<DpopNonceCache>,
}

#[derive(Clone)]
pub struct AuthClient {
    shared: Arc<AuthShared>,
}

impl AuthClient {
    pub fn new(
        endpoints: KytrixEndpoints,
        transport: Arc<TransportHub>,
        secrets: Arc<dyn SecretStore>,
        runtime: Handle,
    ) -> Self {
        Self::with_options(
            endpoints,
            transport,
            secrets,
            runtime,
            AuthClientOptions::default(),
        )
    }

    pub fn with_options(
        endpoints: KytrixEndpoints,
        transport: Arc<TransportHub>,
        secrets: Arc<dyn SecretStore>,
        runtime: Handle,
        options: AuthClientOptions,
    ) -> Self {
        let (session_tx, _) = watch::channel(AuthSessionState::SignedOut);
        Self {
            shared: Arc::new(AuthShared {
                endpoints,
                transport,
                secrets,
                runtime,
                clock: options.clock,
                attempt_ttl: options.attempt_ttl,
                conn_read_timeout: options.conn_read_timeout,
                revoke_timeout: options.revoke_timeout,
                bind_addr: options.bind_addr,
                state: RwLock::new(InnerState::SignedOut),
                session_tx,
                refresh_gate: Mutex::new(()),
                pending_login: parking_lot::Mutex::new(PendingLoginSlot::default()),
                dpop_nonces: parking_lot::Mutex::new(DpopNonceCache::default()),
            }),
        }
    }

    pub fn endpoints(&self) -> &KytrixEndpoints {
        &self.shared.endpoints
    }

    pub fn current_user_id(&self) -> Option<SmolStr> {
        match &*self.shared.state.read() {
            InnerState::Active(creds) => Some(creds.user_id.clone()),
            _ => None,
        }
    }

    pub fn cancel_pending_login(&self) {
        if let Some((_, cancel)) = self.shared.pending_login.lock().active.take() {
            cancel.cancel();
        }
    }

    pub async fn restore_session(&self) -> Result<AuthSessionState, KytrixError> {
        let _guard = self.shared.refresh_gate.lock().await;
        let stored = self
            .shared
            .secrets
            .get(&SecretKey::KytrixOAuth)
            .await
            .map_err(|_| KytrixError::Authentication)?;

        let Some(raw) = stored else {
            self.shared
                .set_terminal_state(InnerState::SignedOut, AuthSessionState::SignedOut);
            return Ok(AuthSessionState::SignedOut);
        };

        let Some(record) = decode_persisted_record(raw.as_str()) else {
            let _ = self
                .shared
                .persist_record(&PersistedAuthRecord::Invalidated)
                .await;
            self.shared
                .set_terminal_state(InnerState::Invalidated, AuthSessionState::Invalidated);
            return Ok(AuthSessionState::Invalidated);
        };

        match record {
            PersistedAuthRecord::RefreshOutcomeUnknown => {
                self.shared.set_terminal_state(
                    InnerState::RefreshOutcomeUnknown,
                    AuthSessionState::RefreshOutcomeUnknown,
                );
                Ok(AuthSessionState::RefreshOutcomeUnknown)
            }
            PersistedAuthRecord::Invalidated => {
                self.shared
                    .set_terminal_state(InnerState::Invalidated, AuthSessionState::Invalidated);
                Ok(AuthSessionState::Invalidated)
            }
            PersistedAuthRecord::Active {
                user_id,
                refresh_token,
                private_key,
            } => {
                let valid_user = is_valid_lowercase_uuid(user_id.as_str());
                let valid_rt = !refresh_token.is_empty();
                let dpop_key = DpopKey::from_scalar_b64(private_key.as_str());
                let (true, true, Ok(dpop_key)) = (valid_user, valid_rt, dpop_key) else {
                    let _ = self
                        .shared
                        .persist_record(&PersistedAuthRecord::Invalidated)
                        .await;
                    self.shared
                        .set_terminal_state(InnerState::Invalidated, AuthSessionState::Invalidated);
                    return Ok(AuthSessionState::Invalidated);
                };

                *self.shared.state.write() = InnerState::Active(Box::new(ActiveCredentials {
                    user_id: user_id.clone(),
                    refresh_token: refresh_token.clone(),
                    dpop_key: dpop_key.clone(),
                    access: None,
                }));
                let _ = self
                    .shared
                    .refresh_locked(user_id, refresh_token, dpop_key)
                    .await?;
                Ok(self.shared.session_tx.borrow().clone())
            }
        }
    }

    pub async fn access_token(
        &self,
        early_margin_secs: u64,
    ) -> Result<(Zeroizing<String>, DpopKey), KytrixError> {
        let (tok, key, _) = self.access_token_with_user(early_margin_secs).await?;
        Ok((tok, key))
    }

    pub(crate) async fn access_token_with_user(
        &self,
        early_margin_secs: u64,
    ) -> Result<(Zeroizing<String>, DpopKey, SmolStr), KytrixError> {
        let now = (self.shared.clock)();
        if let Some(triple) = self.shared.cached_token_if_fresh(now, early_margin_secs) {
            return Ok(triple);
        }

        let _guard = self.shared.refresh_gate.lock().await;
        let now = (self.shared.clock)();
        if let Some(triple) = self.shared.cached_token_if_fresh(now, early_margin_secs) {
            return Ok(triple);
        }

        let (user_id, refresh_token, dpop_key) = match &*self.shared.state.read() {
            InnerState::SignedOut => return Err(KytrixError::NotSignedIn),
            InnerState::RefreshOutcomeUnknown | InnerState::Invalidated => {
                return Err(KytrixError::Authentication);
            }
            InnerState::Active(creds) => (
                creds.user_id.clone(),
                creds.refresh_token.clone(),
                creds.dpop_key.clone(),
            ),
        };

        self.shared
            .refresh_locked(user_id, refresh_token, dpop_key)
            .await
    }

    pub fn apply_live_identity(&self, identity: AccountIdentity) {
        let is_active_user = matches!(
            &*self.shared.state.read(),
            InnerState::Active(creds) if creds.user_id == identity.user_id
        );
        if !is_active_user {
            return;
        }
        self.shared.session_tx.send_if_modified(|current| {
            let next = AuthSessionState::SignedIn(identity);
            if *current == next {
                false
            } else {
                *current = next;
                true
            }
        });
    }

    pub async fn invalidate_session(&self) {
        let _guard = self.shared.refresh_gate.lock().await;
        let _ = self
            .shared
            .persist_record(&PersistedAuthRecord::Invalidated)
            .await;
        self.shared
            .set_terminal_state(InnerState::Invalidated, AuthSessionState::Invalidated);
    }

    pub async fn invalidate_session_for_user(&self, expected_user_id: &str) -> bool {
        let _guard = self.shared.refresh_gate.lock().await;
        let matches = matches!(
            &*self.shared.state.read(),
            InnerState::Active(creds) if creds.user_id == expected_user_id
        );
        if !matches {
            return false;
        }
        let _ = self
            .shared
            .persist_record(&PersistedAuthRecord::Invalidated)
            .await;
        self.shared
            .set_terminal_state(InnerState::Invalidated, AuthSessionState::Invalidated);
        true
    }

    pub(crate) fn clear_cached_access_token(&self) {
        if let InnerState::Active(creds) = &mut *self.shared.state.write() {
            creds.access = None;
        }
    }
}

impl AuthShared {
    fn cached_token_if_fresh(
        &self,
        now_secs: i64,
        early_margin_secs: u64,
    ) -> Option<(Zeroizing<String>, DpopKey, SmolStr)> {
        let guard = self.state.read();
        let InnerState::Active(creds) = &*guard else {
            return None;
        };
        let access = creds.access.as_ref()?;
        let deadline =
            now_secs.saturating_add(i64::try_from(early_margin_secs).unwrap_or(i64::MAX));
        if deadline < access.expires_at_secs {
            Some((
                access.access_token.clone(),
                creds.dpop_key.clone(),
                creds.user_id.clone(),
            ))
        } else {
            None
        }
    }

    fn set_terminal_state(&self, inner: InnerState, session: AuthSessionState) {
        *self.state.write() = inner;
        let _ = self.session_tx.send_replace(session);
    }

    fn token_dpop_nonce(&self) -> Option<SmolStr> {
        self.dpop_nonces.lock().token_endpoint.clone()
    }

    fn set_token_dpop_nonce(&self, nonce: SmolStr) {
        self.dpop_nonces.lock().token_endpoint = Some(nonce);
    }

    fn api_dpop_nonce(&self) -> Option<SmolStr> {
        self.dpop_nonces.lock().api_endpoint.clone()
    }

    fn set_api_dpop_nonce(&self, nonce: SmolStr) {
        self.dpop_nonces.lock().api_endpoint = Some(nonce);
    }

    fn clear_dpop_nonces(&self) {
        let mut guard = self.dpop_nonces.lock();
        guard.token_endpoint = None;
        guard.api_endpoint = None;
    }

    fn clear_pending_login_if_matches(&self, attempt_id: u64) {
        let mut slot = self.pending_login.lock();
        if matches!(slot.active, Some((id, _)) if id == attempt_id) {
            slot.active = None;
        }
    }

    async fn persist_record(&self, record: &PersistedAuthRecord) -> Result<(), KytrixError> {
        let json = Zeroizing::new(
            serde_json::to_string(record).expect("valid persisted auth record json"),
        );
        if json.len() > MAX_OAUTH_SECRET_BYTES {
            return Err(KytrixError::Authentication);
        }
        self.secrets
            .set(&SecretKey::KytrixOAuth, json)
            .await
            .map_err(|_| KytrixError::Authentication)
    }

    async fn exchange_authorization_code(
        &self,
        code: Zeroizing<String>,
        redirect_uri: SmolStr,
        code_verifier: Zeroizing<String>,
        dpop_key: DpopKey,
        cancel: CancellationToken,
    ) -> Result<AccountIdentity, KytrixError> {
        if cancel.is_cancelled() {
            return Err(KytrixError::Cancelled);
        }
        let _guard = self.refresh_gate.lock().await;
        if cancel.is_cancelled() {
            return Err(KytrixError::Cancelled);
        }

        let token_url = self.endpoints.oauth_token_url();
        let form_body = Zeroizing::new(
            form_urlencoded::Serializer::new(String::new())
                .append_pair("grant_type", "authorization_code")
                .append_pair("client_id", CLIENT_ID)
                .append_pair("code", code.as_str())
                .append_pair("redirect_uri", redirect_uri.as_str())
                .append_pair("code_verifier", code_verifier.as_str())
                .finish(),
        );

        let mut nonce = self.token_dpop_nonce();
        let mut retried_nonce = false;
        let (validated, request_started_at) = loop {
            if cancel.is_cancelled() {
                return Err(KytrixError::Cancelled);
            }
            let request_started_at = (self.clock)();
            let dpop_proof = dpop_key.sign_proof(
                "POST",
                token_url.as_str(),
                None,
                nonce.as_deref(),
                request_started_at,
            );

            let mut headers = HeaderMap::new();
            headers.insert(
                CONTENT_TYPE,
                HeaderValue::from_static("application/x-www-form-urlencoded"),
            );
            headers.insert(HEADER_DPOP, sensitive_header_value(&dpop_proof));

            let response = self
                .transport
                .http()
                .send(
                    HttpRequest {
                        route_key: ROUTE_KEY_KYTRIX,
                        method: Method::POST,
                        url: token_url.clone(),
                        profile: HttpProfile::api(),
                        headers,
                        body: Some(Bytes::copy_from_slice(form_body.as_bytes())),
                    },
                    &cancel,
                )
                .await
                .map_err(map_transport_error)?;

            let status = response.status;
            let next_nonce = extract_dpop_nonce(response.headers());
            let www_auth_nonce = header_requests_dpop_nonce(response.headers());
            if let Some(ref fresh) = next_nonce {
                self.set_token_dpop_nonce(fresh.clone());
            }

            let body = response
                .read_bytes_limited(MAX_OAUTH_BODY_BYTES, &cancel)
                .await
                .map_err(map_transport_error)?;

            if status == StatusCode::OK {
                break (parse_token_response(&body)?, request_started_at);
            }

            let parsed_err = parse_api_error(&body);
            let is_nonce_challenge = !retried_nonce
                && (status == StatusCode::BAD_REQUEST || status == StatusCode::UNAUTHORIZED)
                && (www_auth_nonce
                    || parsed_err
                        .as_ref()
                        .is_some_and(ParsedApiError::is_use_dpop_nonce));
            if is_nonce_challenge && let Some(fresh) = next_nonce {
                nonce = Some(fresh);
                retried_nonce = true;
                continue;
            }
            return Err(map_api_error_status(status, parsed_err));
        };

        if cancel.is_cancelled() {
            return Err(KytrixError::Cancelled);
        }

        let record = PersistedAuthRecord::Active {
            user_id: validated.identity.user_id.clone(),
            refresh_token: validated.refresh_token.clone(),
            private_key: dpop_key.export_scalar_b64(),
        };
        self.persist_record(&record).await?;

        let expires_at_secs = request_started_at
            .saturating_add(i64::try_from(validated.expires_in).unwrap_or(i64::MAX));
        let identity = validated.identity;
        *self.state.write() = InnerState::Active(Box::new(ActiveCredentials {
            user_id: identity.user_id.clone(),
            refresh_token: validated.refresh_token,
            dpop_key,
            access: Some(CachedAccessToken {
                access_token: validated.access_token,
                expires_at_secs,
            }),
        }));
        let _ = self
            .session_tx
            .send_replace(AuthSessionState::SignedIn(identity.clone()));
        Ok(identity)
    }

    async fn refresh_locked(
        &self,
        prior_user_id: SmolStr,
        prior_refresh_token: Zeroizing<String>,
        dpop_key: DpopKey,
    ) -> Result<(Zeroizing<String>, DpopKey, SmolStr), KytrixError> {
        let cancel = self.transport.lifecycle().token();
        if cancel.is_cancelled() {
            return Err(KytrixError::Closed);
        }

        let prior_record = PersistedAuthRecord::Active {
            user_id: prior_user_id.clone(),
            refresh_token: prior_refresh_token.clone(),
            private_key: dpop_key.export_scalar_b64(),
        };

        self.persist_record(&PersistedAuthRecord::RefreshOutcomeUnknown)
            .await?;

        let token_url = self.endpoints.oauth_token_url();
        let form_body = Zeroizing::new(
            form_urlencoded::Serializer::new(String::new())
                .append_pair("grant_type", "refresh_token")
                .append_pair("client_id", CLIENT_ID)
                .append_pair("refresh_token", prior_refresh_token.as_str())
                .finish(),
        );

        let mut nonce = self.token_dpop_nonce();
        let mut retried_nonce = false;
        let (status, body, request_started_at) = loop {
            let request_started_at = (self.clock)();
            let dpop_proof = dpop_key.sign_proof(
                "POST",
                token_url.as_str(),
                None,
                nonce.as_deref(),
                request_started_at,
            );

            let mut headers = HeaderMap::new();
            headers.insert(
                CONTENT_TYPE,
                HeaderValue::from_static("application/x-www-form-urlencoded"),
            );
            headers.insert(HEADER_DPOP, sensitive_header_value(&dpop_proof));

            let send_res = self
                .transport
                .http()
                .send(
                    HttpRequest {
                        route_key: ROUTE_KEY_KYTRIX,
                        method: Method::POST,
                        url: token_url.clone(),
                        profile: HttpProfile::api(),
                        headers,
                        body: Some(Bytes::copy_from_slice(form_body.as_bytes())),
                    },
                    &cancel,
                )
                .await;

            let response = match send_res {
                Ok(resp) => resp,
                Err(err) => {
                    if is_replay_safe_transport_error(&err)
                        && self.persist_record(&prior_record).await.is_ok()
                    {
                        return Err(map_transport_error(err));
                    }
                    self.set_terminal_state(
                        InnerState::RefreshOutcomeUnknown,
                        AuthSessionState::RefreshOutcomeUnknown,
                    );
                    return Err(KytrixError::Authentication);
                }
            };

            let status = response.status;
            let next_nonce = extract_dpop_nonce(response.headers());
            let www_auth_nonce = header_requests_dpop_nonce(response.headers());
            if let Some(ref fresh) = next_nonce {
                self.set_token_dpop_nonce(fresh.clone());
            }

            let Ok(body) = response
                .read_bytes_limited(MAX_OAUTH_BODY_BYTES, &cancel)
                .await
            else {
                self.set_terminal_state(
                    InnerState::RefreshOutcomeUnknown,
                    AuthSessionState::RefreshOutcomeUnknown,
                );
                return Err(KytrixError::Authentication);
            };

            if status == StatusCode::OK {
                break (status, body, request_started_at);
            }

            if !retried_nonce
                && (status == StatusCode::BAD_REQUEST || status == StatusCode::UNAUTHORIZED)
                && let Some(fresh) = next_nonce
            {
                let parsed_err = parse_api_error(&body);
                if www_auth_nonce
                    || parsed_err
                        .as_ref()
                        .is_some_and(ParsedApiError::is_use_dpop_nonce)
                {
                    nonce = Some(fresh);
                    retried_nonce = true;
                    continue;
                }
            }

            break (status, body, request_started_at);
        };

        if status == StatusCode::OK {
            let Ok(validated) = parse_token_response(&body) else {
                self.set_terminal_state(
                    InnerState::RefreshOutcomeUnknown,
                    AuthSessionState::RefreshOutcomeUnknown,
                );
                return Err(KytrixError::Authentication);
            };
            if validated.identity.user_id != prior_user_id {
                self.set_terminal_state(
                    InnerState::RefreshOutcomeUnknown,
                    AuthSessionState::RefreshOutcomeUnknown,
                );
                return Err(KytrixError::Authentication);
            }

            let next_record = PersistedAuthRecord::Active {
                user_id: validated.identity.user_id.clone(),
                refresh_token: validated.refresh_token.clone(),
                private_key: dpop_key.export_scalar_b64(),
            };
            if self.persist_record(&next_record).await.is_err() {
                let _ = self.persist_record(&PersistedAuthRecord::Invalidated).await;
                self.set_terminal_state(InnerState::Invalidated, AuthSessionState::Invalidated);
                return Err(KytrixError::Authentication);
            }

            let expires_at_secs = request_started_at
                .saturating_add(i64::try_from(validated.expires_in).unwrap_or(i64::MAX));
            let access_token = validated.access_token.clone();
            let identity = validated.identity;
            *self.state.write() = InnerState::Active(Box::new(ActiveCredentials {
                user_id: identity.user_id.clone(),
                refresh_token: validated.refresh_token,
                dpop_key: dpop_key.clone(),
                access: Some(CachedAccessToken {
                    access_token: validated.access_token,
                    expires_at_secs,
                }),
            }));
            let user_id = identity.user_id.clone();
            let _ = self
                .session_tx
                .send_replace(AuthSessionState::SignedIn(identity));
            return Ok((access_token, dpop_key, user_id));
        }

        if status.is_server_error() {
            self.set_terminal_state(
                InnerState::RefreshOutcomeUnknown,
                AuthSessionState::RefreshOutcomeUnknown,
            );
            return Err(KytrixError::Authentication);
        }

        let parsed_err = parse_api_error(&body);
        if parsed_err
            .as_ref()
            .is_some_and(ParsedApiError::is_invalidation)
        {
            let _ = self.persist_record(&PersistedAuthRecord::Invalidated).await;
            self.set_terminal_state(InnerState::Invalidated, AuthSessionState::Invalidated);
            return Err(KytrixError::Authentication);
        }

        if self.persist_record(&prior_record).await.is_ok() {
            return Err(map_api_error_status(status, parsed_err));
        }

        self.set_terminal_state(
            InnerState::RefreshOutcomeUnknown,
            AuthSessionState::RefreshOutcomeUnknown,
        );
        Err(KytrixError::Authentication)
    }

    async fn revoke_refresh_token(&self, token: Zeroizing<String>) {
        let revoke_url = self.endpoints.oauth_revoke_url();
        let form_body = Zeroizing::new(
            form_urlencoded::Serializer::new(String::new())
                .append_pair("token", token.as_str())
                .append_pair("token_type_hint", "refresh_token")
                .append_pair("client_id", CLIENT_ID)
                .finish(),
        );
        let mut headers = HeaderMap::new();
        headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_static("application/x-www-form-urlencoded"),
        );
        let cancel = self.transport.lifecycle().token();
        let profile = HttpProfile {
            request_timeout: Some(self.revoke_timeout),
            ..HttpProfile::api()
        };
        let _ = self
            .transport
            .http()
            .send(
                HttpRequest {
                    route_key: ROUTE_KEY_KYTRIX,
                    method: Method::POST,
                    url: revoke_url,
                    profile,
                    headers,
                    body: Some(Bytes::copy_from_slice(form_body.as_bytes())),
                },
                &cancel,
            )
            .await;
    }
}

impl KytrixAuthService for AuthClient {
    fn session_state(&self) -> AuthSessionState {
        self.shared.session_tx.borrow().clone()
    }

    fn subscribe_session(&self) -> watch::Receiver<AuthSessionState> {
        self.shared.session_tx.subscribe()
    }

    fn account_portal_url(&self) -> &str {
        self.shared.endpoints.account_portal_url()
    }

    fn start_browser_login(
        &self,
    ) -> BoxFuture<'_, Result<(LoginFlowStarted, LoginCompletion), KytrixError>> {
        Box::pin(async move {
            self.cancel_pending_login();
            let dpop_key = DpopKey::generate();
            let pkce = PkceChallenge::generate();
            let loopback = LoopbackCallbackServer::bind_addr(
                self.shared.bind_addr.as_str(),
                self.shared.runtime.clone(),
            )
            .await?
            .with_timeouts(self.shared.attempt_ttl, self.shared.conn_read_timeout);
            let redirect_uri = loopback.redirect_uri();
            let authorize_url = self.shared.endpoints.authorize_url(
                redirect_uri.as_str(),
                pkce.state.as_str(),
                pkce.code_challenge.as_str(),
                dpop_key.thumbprint(),
            );

            let cancel = self.shared.transport.lifecycle().token().child_token();
            let attempt_id = {
                let mut slot = self.shared.pending_login.lock();
                slot.next_id = slot.next_id.wrapping_add(1);
                let id = slot.next_id;
                slot.active = Some((id, cancel.clone()));
                id
            };

            let shared = Arc::clone(&self.shared);
            let state = pkce.state;
            let code_verifier = pkce.code_verifier;
            let (tx, rx) = oneshot::channel();
            self.shared.runtime.spawn(async move {
                let outcome = match loopback.wait_for_callback(state, cancel.clone()).await {
                    Ok(code) => {
                        shared
                            .exchange_authorization_code(
                                code,
                                redirect_uri,
                                code_verifier,
                                dpop_key,
                                cancel,
                            )
                            .await
                    }
                    Err(err) => Err(err),
                };
                shared.clear_pending_login_if_matches(attempt_id);
                let _ = tx.send(outcome);
            });
            let completion: LoginCompletion =
                Box::pin(async move { rx.await.unwrap_or(Err(KytrixError::Cancelled)) });

            Ok((LoginFlowStarted { authorize_url }, completion))
        })
    }

    fn cancel_pending_login(&self) {
        AuthClient::cancel_pending_login(self);
    }

    fn restore_session(&self) -> BoxFuture<'_, Result<AuthSessionState, KytrixError>> {
        Box::pin(AuthClient::restore_session(self))
    }

    fn dashboard_handoff_url(&self) -> BoxFuture<'_, Result<SmolStr, KytrixError>> {
        Box::pin(async move {
            let url = self.shared.endpoints.dashboard_handoff_url();
            let cancel = self.shared.transport.lifecycle().token();
            let mut nonce = self.shared.api_dpop_nonce();
            let mut retried_nonce = false;
            let mut retried_refresh = false;

            loop {
                let (access_token, dpop_key, user_id) = self
                    .access_token_with_user(DEFAULT_EARLY_REFRESH_SECS)
                    .await?;
                let now = (self.shared.clock)();
                let proof = dpop_key.sign_proof(
                    "POST",
                    url.as_str(),
                    Some(access_token.as_str()),
                    nonce.as_deref(),
                    now,
                );
                let auth_header = Zeroizing::new(format!("DPoP {}", access_token.as_str()));

                let mut headers = HeaderMap::new();
                headers.insert(AUTHORIZATION, sensitive_header_value(auth_header.as_str()));
                headers.insert(HEADER_DPOP, sensitive_header_value(&proof));

                let response = self
                    .shared
                    .transport
                    .http()
                    .send(
                        HttpRequest {
                            route_key: ROUTE_KEY_KYTRIX,
                            method: Method::POST,
                            url: url.clone(),
                            profile: HttpProfile::api(),
                            headers,
                            body: None,
                        },
                        &cancel,
                    )
                    .await
                    .map_err(map_transport_error)?;

                let status = response.status;
                let next_nonce = extract_dpop_nonce(response.headers());
                let www_auth_nonce = header_requests_dpop_nonce(response.headers());
                if let Some(ref fresh) = next_nonce {
                    self.shared.set_api_dpop_nonce(fresh.clone());
                }

                let body = response
                    .read_bytes_limited(MAX_OAUTH_BODY_BYTES, &cancel)
                    .await
                    .map_err(map_transport_error)?;

                if status == StatusCode::OK {
                    let dto: DashboardHandoffResponseDto =
                        serde_json::from_slice(&body).map_err(|_| KytrixError::Protocol {
                            reason: SmolStr::new_static("invalid dashboard handoff response"),
                        })?;

                    if !is_valid_handoff_code(dto.code.as_str()) {
                        return Err(KytrixError::Protocol {
                            reason: SmolStr::new_static("invalid dashboard handoff code"),
                        });
                    }

                    return Ok(self
                        .shared
                        .endpoints
                        .dashboard_url_with_code(dto.code.as_str()));
                }

                let parsed_err = parse_api_error(&body);
                if parsed_err
                    .as_ref()
                    .is_some_and(ParsedApiError::is_invalidation)
                {
                    let _ = self.invalidate_session_for_user(user_id.as_str()).await;
                    return Err(KytrixError::Authentication);
                }

                if !retried_nonce
                    && (status == StatusCode::UNAUTHORIZED || status == StatusCode::BAD_REQUEST)
                    && (www_auth_nonce
                        || parsed_err
                            .as_ref()
                            .is_some_and(ParsedApiError::is_use_dpop_nonce))
                    && let Some(fresh) = next_nonce
                {
                    nonce = Some(fresh);
                    retried_nonce = true;
                    continue;
                }

                if status == StatusCode::UNAUTHORIZED && !retried_refresh {
                    self.clear_cached_access_token();
                    retried_refresh = true;
                    continue;
                }

                return Err(map_api_error_status(status, parsed_err));
            }
        })
    }

    fn sign_out(&self) -> BoxFuture<'_, Result<(), KytrixError>> {
        Box::pin(async move {
            self.cancel_pending_login();
            let prior_token = {
                let _guard = self.shared.refresh_gate.lock().await;
                let prior_token = match &*self.shared.state.read() {
                    InnerState::Active(creds) => Some(creds.refresh_token.clone()),
                    _ => None,
                };
                self.shared.clear_dpop_nonces();
                self.shared
                    .set_terminal_state(InnerState::SignedOut, AuthSessionState::SignedOut);
                self.shared
                    .secrets
                    .delete(&SecretKey::KytrixOAuth)
                    .await
                    .map_err(|_| KytrixError::Authentication)?;
                prior_token
            };
            if let Some(token) = prior_token {
                let shared = Arc::clone(&self.shared);
                self.shared.runtime.spawn(async move {
                    shared.revoke_refresh_token(token).await;
                });
            }
            Ok(())
        })
    }
}

pub(crate) fn sensitive_header_value(raw: &str) -> HeaderValue {
    let mut val = HeaderValue::from_str(raw).expect("valid ascii auth header");
    val.set_sensitive(true);
    val
}

fn extract_dpop_nonce(headers: &HeaderMap) -> Option<SmolStr> {
    let raw = headers.get(&HEADER_DPOP_NONCE)?.to_str().ok()?.trim();
    if raw.is_empty()
        || raw.len() > MAX_DPOP_NONCE_LEN
        || !raw.bytes().all(|b| b.is_ascii_graphic())
    {
        return None;
    }
    Some(SmolStr::new(raw))
}

fn header_requests_dpop_nonce(headers: &HeaderMap) -> bool {
    headers.get_all(WWW_AUTHENTICATE).iter().any(|val| {
        val.to_str().ok().is_some_and(|s| {
            let lower = s.to_ascii_lowercase();
            lower.contains("dpop") && lower.contains("use_dpop_nonce")
        })
    })
}

fn parse_api_error(body: &[u8]) -> Option<ParsedApiError> {
    serde_json::from_slice::<ParsedApiError>(body).ok()
}

fn decode_persisted_record(raw: &str) -> Option<PersistedAuthRecord> {
    if raw.len() > MAX_OAUTH_SECRET_BYTES {
        return None;
    }
    serde_json::from_str(raw).ok()
}

pub(crate) fn is_valid_lowercase_uuid(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (idx, &b) in bytes.iter().enumerate() {
        if matches!(idx, 8 | 13 | 18 | 23) {
            if b != b'-' {
                return false;
            }
        } else if !matches!(b, b'0'..=b'9' | b'a'..=b'f') {
            return false;
        }
    }
    true
}

pub(crate) fn is_valid_handoff_code(raw: &str) -> bool {
    raw.len() == B64URL_32_LEN
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn parse_token_response(body: &[u8]) -> Result<ValidatedToken, KytrixError> {
    let dto: TokenResponseDto =
        serde_json::from_slice(body).map_err(|_| KytrixError::Protocol {
            reason: SmolStr::new_static("invalid oauth token response json"),
        })?;

    let display_name = dto.kytrix_display_name.trim();
    if dto.access_token.is_empty()
        || !dto.access_token.bytes().all(|b| b.is_ascii_graphic())
        || dto.refresh_token.is_empty()
        || dto.token_type.as_str() != "DPoP"
        || dto.expires_in == 0
        || dto.scope.as_str() != SCOPE
        || !is_valid_lowercase_uuid(dto.kytrix_user_id.as_str())
        || display_name.is_empty()
        || display_name.len() > MAX_DISPLAY_NAME_LEN
        || display_name.chars().any(char::is_control)
        || dto.kytrix_identities.len() > MAX_LINKED_IDENTITIES
    {
        return Err(KytrixError::Protocol {
            reason: SmolStr::new_static("invalid oauth token response fields"),
        });
    }

    for linked in &dto.kytrix_identities {
        if let Some(handle) = &linked.display_handle
            && (handle.len() > MAX_DISPLAY_HANDLE_LEN || handle.chars().any(char::is_control))
        {
            return Err(KytrixError::Protocol {
                reason: SmolStr::new_static("invalid oauth linked identity"),
            });
        }
        if let Some(url) = &linked.avatar_url
            && !crate::ws::codec::validate_http_or_https_url(url)
        {
            return Err(KytrixError::Protocol {
                reason: SmolStr::new_static("invalid oauth linked avatar url"),
            });
        }
    }

    Ok(ValidatedToken {
        access_token: dto.access_token,
        expires_in: dto.expires_in,
        refresh_token: dto.refresh_token,
        identity: AccountIdentity {
            user_id: dto.kytrix_user_id,
            display_name: SmolStr::new(display_name),
            plan: dto.kytrix_plan_code,
            identities: dto.kytrix_identities,
        },
    })
}

pub(crate) fn is_replay_safe_transport_error(err: &TransportError) -> bool {
    err.is_connect_only()
}

fn map_api_error_status(status: StatusCode, parsed: Option<ParsedApiError>) -> KytrixError {
    if let Some(env) = parsed {
        if env.is_invalidation() {
            return KytrixError::Authentication;
        }
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            return KytrixError::Authentication;
        }
        if status == StatusCode::TOO_MANY_REQUESTS {
            return KytrixError::RateLimited;
        }
        if status.is_server_error() {
            return KytrixError::UpstreamUnavailable;
        }
        return KytrixError::Protocol {
            reason: env.into_protocol_reason(),
        };
    }
    map_non_ok_status(status)
}

pub(crate) fn map_non_ok_status(status: StatusCode) -> KytrixError {
    if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
        KytrixError::Authentication
    } else if status == StatusCode::TOO_MANY_REQUESTS {
        KytrixError::RateLimited
    } else if status.is_server_error() {
        KytrixError::UpstreamUnavailable
    } else {
        KytrixError::Protocol {
            reason: format_smolstr!("unexpected http status {}", status.as_u16()),
        }
    }
}

pub(crate) fn map_transport_error(err: TransportError) -> KytrixError {
    match err {
        TransportError::Cancelled => KytrixError::Cancelled,
        TransportError::Closed => KytrixError::Closed,
        other if other.is_timeout() => KytrixError::Timeout,
        other => KytrixError::Network {
            reason: SmolStr::new(other.to_string()),
        },
    }
}
