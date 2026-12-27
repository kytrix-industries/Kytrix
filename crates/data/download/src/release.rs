use std::{path::PathBuf, sync::Arc, time::Duration};

use data_core::download::{
    BoxFuture, DownloadId, DownloadRequest, ReleaseFetchError, ReleaseFetcher, ReleaseManifest,
    ReleasePlatformAsset,
};
use http::{HeaderMap, HeaderValue, StatusCode, header::ACCEPT};
use semver::Version;
use smol_str::{SmolStr, format_smolstr};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    http::{HostAllowlist, HttpProfile},
    hub::TransportHub,
    proxy::router::RouteKey,
};
use url::Url;

use crate::{provider::DownloadRetryPolicy, range::parse_retry_after};

pub const DEFAULT_MANIFEST_URL: &str =
    "https://github.com/kytrix-industries/kytrix/releases/latest/download/latest.json";
pub const DEFAULT_RELEASES_PAGE_URL: &str =
    "https://github.com/kytrix-industries/kytrix/releases/latest";

const DEFAULT_ALLOWED_RELEASE_HOSTS: &[&str] = &[
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "github-releases.githubusercontent.com",
];
const MAX_RELEASE_RETRY_AFTER: Duration = Duration::from_secs(30);

pub fn default_release_host_allowlist() -> HostAllowlist {
    Arc::new(|url: &Url| {
        url.host_str().is_some_and(|host| {
            DEFAULT_ALLOWED_RELEASE_HOSTS
                .iter()
                .any(|allowed| host.eq_ignore_ascii_case(allowed))
        })
    })
}

pub fn download_request_for_asset(
    id: DownloadId,
    asset: &ReleasePlatformAsset,
    destination: PathBuf,
    route_key: impl Into<SmolStr>,
    max_bytes: u64,
) -> DownloadRequest {
    DownloadRequest {
        id,
        url: asset.url.clone(),
        destination,
        route_key: route_key.into(),
        expected_size: None,
        expected_sha256: asset.sha256,
        max_bytes,
    }
}

pub struct HttpReleaseFetcher {
    transport: Arc<TransportHub>,
    manifest_url: Url,
    route_key: RouteKey,
    platform: SmolStr,
    allow_host: Option<HostAllowlist>,
    retry_policy: DownloadRetryPolicy,
}

impl HttpReleaseFetcher {
    pub fn new(
        transport: Arc<TransportHub>,
        manifest_url: Url,
        route_key: RouteKey,
        platform: impl Into<SmolStr>,
    ) -> Self {
        Self {
            transport,
            manifest_url,
            route_key,
            platform: platform.into(),
            allow_host: None,
            retry_policy: DownloadRetryPolicy::none(),
        }
    }

    pub fn with_default_url(transport: Arc<TransportHub>, route_key: RouteKey) -> Self {
        let manifest_url = Url::parse(DEFAULT_MANIFEST_URL).expect("valid default manifest url");
        let platform = format_smolstr!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
        Self::new(transport, manifest_url, route_key, platform)
            .with_host_allowlist(default_release_host_allowlist())
            .with_retry_policy(DownloadRetryPolicy {
                max_retries: 2,
                initial_delay: Duration::from_millis(250),
                max_delay: Duration::from_secs(2),
                max_retry_after: MAX_RELEASE_RETRY_AFTER,
            })
    }

    pub fn with_host_allowlist(mut self, allow_host: HostAllowlist) -> Self {
        self.allow_host = Some(allow_host);
        self
    }

    pub fn with_retry_policy(mut self, retry_policy: DownloadRetryPolicy) -> Self {
        self.retry_policy = retry_policy;
        self
    }
}

impl ReleaseFetcher for HttpReleaseFetcher {
    fn fetch_latest<'a>(
        &'a self,
        current_version: &'a Version,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<ReleaseManifest>, ReleaseFetchError>> {
        Box::pin(async move {
            let profile = HttpProfile::metadata();
            let mut headers = HeaderMap::new();
            headers.insert(ACCEPT, HeaderValue::from_static("application/json"));

            let mut attempt: u32 = 0;
            let response = loop {
                let resp = self
                    .transport
                    .http()
                    .get_with_redirects(
                        &self.route_key,
                        self.manifest_url.clone(),
                        profile,
                        headers.clone(),
                        self.allow_host.as_ref(),
                        cancel,
                    )
                    .await
                    .map_err(map_release_transport_error)?;

                let status_code = resp.status.as_u16();
                let retryable_status = matches!(status_code, 429 | 500 | 502 | 503 | 504);
                if retryable_status && attempt < self.retry_policy.max_retries {
                    let retry_after =
                        parse_retry_after(resp.headers(), self.retry_policy.max_retry_after);
                    let delay = self.retry_policy.delay_for_attempt(attempt, retry_after);
                    attempt = attempt.saturating_add(1);
                    if !delay.is_zero() {
                        tokio::select! {
                            biased;
                            _ = cancel.cancelled() => return Err(ReleaseFetchError::Cancelled),
                            _ = tokio::time::sleep(delay) => {}
                        }
                    }
                    continue;
                }
                break resp;
            };

            if response.status == StatusCode::NO_CONTENT {
                return Ok(None);
            }
            if response.status != StatusCode::OK {
                return Err(ReleaseFetchError::HttpStatus(response.status.as_u16()));
            }

            let body = response
                .read_bytes_limited(profile.max_body_bytes, cancel)
                .await
                .map_err(map_release_transport_error)?;

            let manifest: ReleaseManifest = serde_json::from_slice(&body).map_err(|err| {
                ReleaseFetchError::InvalidManifest {
                    reason: SmolStr::new(err.to_string()),
                }
            })?;

            if manifest.version <= *current_version
                || (current_version.pre.is_empty() && !manifest.version.pre.is_empty())
            {
                return Ok(None);
            }

            let Some(asset) = manifest.asset_for(self.platform.as_str()) else {
                return Err(ReleaseFetchError::UnsupportedPlatform {
                    platform: self.platform.clone(),
                });
            };

            validate_release_asset(&self.manifest_url, asset, self.allow_host.as_ref())?;

            Ok(Some(manifest))
        })
    }
}

pub(crate) fn validate_release_asset(
    manifest_url: &Url,
    asset: &ReleasePlatformAsset,
    allow_host: Option<&HostAllowlist>,
) -> Result<(), ReleaseFetchError> {
    if !matches!(asset.url.scheme(), "http" | "https") {
        return Err(ReleaseFetchError::InvalidManifest {
            reason: SmolStr::new_static("unsupported asset url scheme"),
        });
    }
    if manifest_url.scheme() == "https" && asset.url.scheme() != "https" {
        return Err(ReleaseFetchError::InvalidManifest {
            reason: SmolStr::new_static("asset url must use https"),
        });
    }
    if asset.url.host_str().is_none_or(str::is_empty) {
        return Err(ReleaseFetchError::InvalidManifest {
            reason: SmolStr::new_static("asset url missing host"),
        });
    }
    if !asset.url.username().is_empty() || asset.url.password().is_some() {
        return Err(ReleaseFetchError::InvalidManifest {
            reason: SmolStr::new_static("asset url must not contain credentials"),
        });
    }
    if let Some(check) = allow_host
        && !check(&asset.url)
    {
        return Err(ReleaseFetchError::InvalidManifest {
            reason: SmolStr::new_static("asset url host is not allowed"),
        });
    }
    if asset.sha256 == Some([0u8; 32]) {
        return Err(ReleaseFetchError::InvalidManifest {
            reason: SmolStr::new_static("asset sha256 digest must not be all zeros"),
        });
    }
    Ok(())
}

fn map_release_transport_error(err: TransportError) -> ReleaseFetchError {
    match err {
        TransportError::Cancelled | TransportError::Closed => ReleaseFetchError::Cancelled,
        TransportError::ResponseBodyTooLarge { .. } => ReleaseFetchError::InvalidManifest {
            reason: SmolStr::new(err.to_string()),
        },
        other => ReleaseFetchError::Transport {
            reason: SmolStr::new(other.to_string()),
        },
    }
}
