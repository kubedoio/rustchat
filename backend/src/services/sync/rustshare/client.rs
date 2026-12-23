//! RustShare API client
//!
//! The base URL comes from a tenant-admin-controlled sync source, so every
//! request goes through [`crate::services::outbound_http::guarded_client`].

use serde::Deserialize;
use std::time::Duration;

use crate::services::outbound_http::{self, OutboundPolicy, OutboundUrlError};

/// Hard cap on a single downloaded file's size.
///
/// Downloads are buffered fully in memory before streaming to S3; without a
/// cap, a remote listing a huge file (or a compromised server) OOMs the
/// backend. The orchestrator skips larger files with a logged warning.
pub const MAX_DOWNLOAD_BYTES: i64 = 100 * 1024 * 1024;

/// Upper bound on how much of an upstream error body is kept for logs.
const MAX_ERROR_BODY_BYTES: usize = 1024;

const LIST_TIMEOUT: Duration = Duration::from_secs(30);
// Generous because legitimate large downloads take a while; the size cap in
// `download_file` bounds memory, this bounds time.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone)]
pub struct RustShareClient {
    base_url: reqwest::Url,
    auth_token: String,
    policy: OutboundPolicy,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RustShareFile {
    pub id: String,
    pub name: String,
    pub mime_type: String,
    pub size_bytes: i64,
    pub etag: String,
    pub modified_at: String, // ISO 8601
    pub download_url: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RustShareFileList {
    pub files: Vec<RustShareFile>,
    pub next_page_token: Option<String>,
}

/// Validate a sync source base URL against the outbound policy.
///
/// Query strings and fragments are rejected: the client appends API paths, and
/// a `?` or `#` would let the caller truncate them and aim the request
/// anywhere on the host.
pub fn validate_base_url(
    base_url: &str,
    policy: &OutboundPolicy,
) -> Result<reqwest::Url, RustShareError> {
    let parsed = outbound_http::validate_destination(base_url.trim(), policy)?;
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(RustShareError::Outbound(OutboundUrlError::Invalid));
    }
    Ok(parsed)
}

impl RustShareClient {
    pub fn new(
        base_url: &str,
        auth_token: String,
        policy: OutboundPolicy,
    ) -> Result<Self, RustShareError> {
        let base_url = validate_base_url(base_url, &policy)?;
        Ok(Self {
            base_url,
            auth_token,
            policy,
        })
    }

    /// Append path segments to the base URL. Each segment is percent-encoded,
    /// so remote-supplied IDs cannot add path components or a query.
    fn endpoint(&self, segments: &[&str]) -> reqwest::Url {
        let mut url = self.base_url.clone();
        url.path_segments_mut()
            .expect("validated http(s) base URL")
            .pop_if_empty()
            .extend(segments);
        url
    }

    async fn get(
        &self,
        url: reqwest::Url,
        timeout: Duration,
    ) -> Result<reqwest::Response, RustShareError> {
        let (http, url) =
            outbound_http::guarded_client(url.as_str(), &self.policy, timeout).await?;
        let response = http.get(url).bearer_auth(&self.auth_token).send().await?;
        if response.status().is_success() {
            return Ok(response);
        }
        // Redirects are not followed, so a 3xx lands here too.
        let status = response.status().as_u16();
        let mut body = response.text().await.unwrap_or_default();
        if body.len() > MAX_ERROR_BODY_BYTES {
            let mut end = MAX_ERROR_BODY_BYTES;
            while !body.is_char_boundary(end) {
                end -= 1;
            }
            body.truncate(end);
        }
        Err(RustShareError::ApiError { status, body })
    }

    /// List files in a folder, optionally filtered by modification time.
    pub async fn list_files(
        &self,
        folder_id: &str,
        modified_since: Option<&str>,
        page_token: Option<&str>,
    ) -> Result<RustShareFileList, RustShareError> {
        let mut url = self.endpoint(&["api", "v1", "folders", folder_id, "files"]);
        {
            let mut query = url.query_pairs_mut();
            if let Some(since) = modified_since {
                query.append_pair("modified_since", since);
            }
            if let Some(token) = page_token {
                query.append_pair("page_token", token);
            }
        }
        if url.query() == Some("") {
            url.set_query(None);
        }

        let response = self.get(url, LIST_TIMEOUT).await?;
        let list: RustShareFileList = response.json().await?;
        Ok(list)
    }

    /// Download a file's content.
    ///
    /// Fails with [`RustShareError::FileTooLarge`] when the response declares
    /// (or streams) more than [`MAX_DOWNLOAD_BYTES`]; the body is never
    /// buffered beyond that cap.
    pub async fn download_file(&self, file_id: &str) -> Result<Vec<u8>, RustShareError> {
        let url = self.endpoint(&["api", "v1", "files", file_id, "download"]);
        let response = self.get(url, DOWNLOAD_TIMEOUT).await?;

        // Pre-check declared size, then bound the actual read: a lying or
        // chunked response must not be able to OOM the process either.
        if let Some(len) = response.content_length() {
            if len as i64 > MAX_DOWNLOAD_BYTES {
                return Err(RustShareError::FileTooLarge {
                    declared: len as i64,
                    limit: MAX_DOWNLOAD_BYTES,
                });
            }
        }

        let mut data: Vec<u8> = Vec::new();
        let mut stream = response;
        while let Some(chunk) = stream.chunk().await? {
            if (data.len() + chunk.len()) as i64 > MAX_DOWNLOAD_BYTES {
                return Err(RustShareError::FileTooLarge {
                    declared: -1, // unknown; exceeded while streaming
                    limit: MAX_DOWNLOAD_BYTES,
                });
            }
            data.extend_from_slice(&chunk);
        }
        Ok(data)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RustShareError {
    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("API error {status}: {body}")]
    ApiError { status: u16, body: String },
    #[error("Serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("file too large: declared {declared} bytes, limit {limit}")]
    FileTooLarge { declared: i64, limit: i64 },
    #[error("sync source URL rejected: {0}")]
    Outbound(#[from] OutboundUrlError),
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        extract::Path,
        http::{header, StatusCode},
        response::IntoResponse,
        routing::get,
        Router,
    };

    #[test]
    fn rejects_disallowed_base_urls() {
        let policy = OutboundPolicy::public_only();
        for base_url in [
            "http://127.0.0.1",
            "http://169.254.169.254/latest/meta-data/",
            "http://localhost",
            "http://10.0.0.1",
            "http://example.com:8080",
            "file:///etc/passwd",
        ] {
            assert!(
                RustShareClient::new(base_url, "tok".into(), policy.clone()).is_err(),
                "{base_url} must be rejected"
            );
        }
    }

    #[test]
    fn rejects_query_and_fragment_suffix_tricks() {
        let policy = OutboundPolicy::public_only();
        for base_url in [
            "https://share.example.com/#",
            "https://share.example.com/?x=",
            "https://share.example.com/latest/meta-data/#",
        ] {
            assert!(
                matches!(
                    validate_base_url(base_url, &policy),
                    Err(RustShareError::Outbound(OutboundUrlError::Invalid))
                ),
                "{base_url} must be rejected"
            );
        }
    }

    #[test]
    fn endpoint_encodes_remote_ids() {
        let client = RustShareClient::new(
            "https://share.example.com/prefix/",
            "tok".into(),
            OutboundPolicy::public_only(),
        )
        .unwrap();
        assert_eq!(
            client
                .endpoint(&["api", "v1", "files", "../../x?y#z", "download"])
                .as_str(),
            "https://share.example.com/prefix/api/v1/files/..%2F..%2Fx%3Fy%23z/download"
        );
    }

    async fn serve(router: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        format!("127.0.0.1:{}", addr.port())
    }

    #[tokio::test]
    async fn trusted_host_can_sync_and_redirects_are_not_followed() {
        let router = Router::new()
            .route(
                "/api/v1/folders/{folder}/files",
                get(|Path(folder): Path<String>| async move {
                    axum::Json(serde_json::json!({
                        "files": [{
                            "id": format!("{folder}-1"), "name": "a.txt",
                            "mime_type": "text/plain", "size_bytes": 2, "etag": "e",
                            "modified_at": "2026-01-01T00:00:00Z", "download_url": ""
                        }],
                        "next_page_token": null
                    }))
                }),
            )
            .route(
                "/api/v1/files/{id}/download",
                get(|Path(id): Path<String>| async move {
                    if id == "redirect" {
                        (
                            StatusCode::FOUND,
                            [(header::LOCATION, "http://169.254.169.254/latest/")],
                        )
                            .into_response()
                    } else {
                        "ok".into_response()
                    }
                }),
            );
        let host = serve(router).await;
        let policy = OutboundPolicy::with_trusted_hosts(&[host.as_str()]).unwrap();
        let client = RustShareClient::new(&format!("http://{host}"), "tok".into(), policy).unwrap();

        let list = client.list_files("f", None, None).await.unwrap();
        assert_eq!(list.files[0].id, "f-1");
        assert_eq!(client.download_file("f-1").await.unwrap(), b"ok");

        match client.download_file("redirect").await {
            Err(RustShareError::ApiError { status: 302, .. }) => {}
            other => panic!("redirect must not be followed, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn untrusted_loopback_server_is_unreachable() {
        let host = serve(Router::new().route("/{*rest}", get(|| async { "secret" }))).await;
        let result = RustShareClient::new(
            &format!("http://{host}"),
            "tok".into(),
            OutboundPolicy::public_only(),
        );
        assert!(matches!(
            result,
            Err(RustShareError::Outbound(OutboundUrlError::Disallowed))
        ));
    }

    #[tokio::test]
    async fn error_bodies_are_truncated() {
        let big = "x".repeat(10 * MAX_ERROR_BODY_BYTES);
        let host = serve(Router::new().route(
            "/{*rest}",
            get(move || async move { (StatusCode::INTERNAL_SERVER_ERROR, big) }),
        ))
        .await;
        let policy = OutboundPolicy::with_trusted_hosts(&[host.as_str()]).unwrap();
        let client = RustShareClient::new(&format!("http://{host}"), "tok".into(), policy).unwrap();
        match client.list_files("f", None, None).await {
            Err(RustShareError::ApiError { status: 500, body }) => {
                assert_eq!(body.len(), MAX_ERROR_BODY_BYTES)
            }
            other => panic!("expected ApiError, got {other:?}"),
        }
    }
}
