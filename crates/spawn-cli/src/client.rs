//! HTTPS client for the orchestrator API: TLS 1.3, the orchestrator's key
//! pinned by fingerprint, and a bearer token. HUMAN-EYES PATH.

use std::time::Duration;

use reqwest::{
    Method, StatusCode,
    blocking::{Client, Response},
};
use serde::{Serialize, de::DeserializeOwned};
use spawn_api::{ApiError, ErrorCode};
use spawn_core::identity::Fingerprint;

/// Per-request timeout.
const TIMEOUT: Duration = Duration::from_secs(30);

/// Where and how to reach the orchestrator.
#[derive(Clone)]
pub struct Api {
    client: Client,
    base: String,
    token: String,
}

impl Api {
    /// A client for `base` (e.g. `https://10.0.0.5:8443`) pinned to
    /// `fingerprint`, authenticating with `token`.
    ///
    /// # Errors
    /// An envelope if the TLS client cannot be built.
    pub fn new(base: &str, fingerprint: Fingerprint, token: String) -> Result<Self, ApiError> {
        let tls = spawn_core::tls::https_client_config(fingerprint)
            .map_err(|err| local(ErrorCode::Internal, format!("TLS setup failed: {err}")))?;
        let client = Client::builder()
            .tls_backend_preconfigured(tls)
            .timeout(TIMEOUT)
            .user_agent(concat!("spawn-cli/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|err| {
                local(
                    ErrorCode::Internal,
                    format!("HTTP client setup failed: {err}"),
                )
            })?;
        Ok(Self {
            client,
            base: base.trim_end_matches('/').to_owned(),
            token,
        })
    }

    /// `GET path`.
    ///
    /// # Errors
    /// The server's error envelope, or a local one if it cannot be reached.
    pub fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, ApiError> {
        self.send(Method::GET, path, None::<&()>)
    }

    /// `POST path` with a JSON body.
    ///
    /// # Errors
    /// As [`Api::get`].
    pub fn post<B: Serialize, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T, ApiError> {
        self.send(Method::POST, path, Some(body))
    }

    /// `POST path` whose answer is a stream of lines (e.g. `/exec`); waits
    /// up to `timeout` in total.
    ///
    /// # Errors
    /// The server's error envelope if the request is refused before the
    /// stream starts, or a local one if it cannot be reached.
    pub fn post_lines<B: Serialize>(
        &self,
        path: &str,
        body: &B,
        timeout: Duration,
    ) -> Result<std::io::BufReader<Response>, ApiError> {
        let url = format!("{}/api/v1{path}", self.base);
        let response = self
            .client
            .post(&url)
            .bearer_auth(&self.token)
            .timeout(timeout)
            .json(body)
            .send()
            .map_err(|err| unreachable_error(&self.base, &err))?;
        if response.status().is_success() {
            Ok(std::io::BufReader::new(response))
        } else {
            Err(decode::<serde_json::Value>(response)
                .err()
                .unwrap_or_else(|| local(ErrorCode::Internal, "unexpected answer".into())))
        }
    }

    /// `GET path` whose answer is a stream of lines (e.g. following a
    /// job's output); waits up to `timeout` in total.
    ///
    /// # Errors
    /// As [`Api::post_lines`].
    pub fn get_lines(
        &self,
        path: &str,
        timeout: Duration,
    ) -> Result<std::io::BufReader<Response>, ApiError> {
        let url = format!("{}/api/v1{path}", self.base);
        let response = self
            .client
            .get(&url)
            .bearer_auth(&self.token)
            .timeout(timeout)
            .send()
            .map_err(|err| unreachable_error(&self.base, &err))?;
        if response.status().is_success() {
            Ok(std::io::BufReader::new(response))
        } else {
            Err(decode::<serde_json::Value>(response)
                .err()
                .unwrap_or_else(|| local(ErrorCode::Internal, "unexpected answer".into())))
        }
    }

    fn send<B: Serialize, T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
    ) -> Result<T, ApiError> {
        let url = format!("{}/api/v1{path}", self.base);
        let mut request = self.client.request(method, &url).bearer_auth(&self.token);
        if let Some(body) = body {
            request = request.json(body);
        }
        let response = request
            .send()
            .map_err(|err| unreachable_error(&self.base, &err))?;
        decode(response)
    }
}

fn decode<T: DeserializeOwned>(response: Response) -> Result<T, ApiError> {
    let status = response.status();
    let bytes = response.bytes().map_err(|err| {
        local(
            ErrorCode::Unavailable,
            format!("reading the response failed: {err}"),
        )
    })?;
    if status.is_success() {
        return serde_json::from_slice(&bytes).map_err(|_| {
            local(
                ErrorCode::Internal,
                "the orchestrator sent a response this CLI does not understand".into(),
            )
        });
    }
    Err(serde_json::from_slice::<ApiError>(&bytes).unwrap_or_else(|_| fallback(status)))
}

/// An error for a non-envelope failure response (e.g. from a proxy).
fn fallback(status: StatusCode) -> ApiError {
    let code = match status.as_u16() {
        401 => ErrorCode::Unauthorized,
        403 => ErrorCode::Forbidden,
        404 => ErrorCode::NotFound,
        429 => ErrorCode::RateLimited,
        503 => ErrorCode::Unavailable,
        _ => ErrorCode::Internal,
    };
    local(code, format!("the orchestrator answered HTTP {status}"))
}

fn local(code: ErrorCode, message: String) -> ApiError {
    ApiError::new(code, message)
}

/// Explains a transport failure, with a hint for the likely cause.
fn unreachable_error(base: &str, err: &reqwest::Error) -> ApiError {
    let mut chain = err.to_string();
    let mut source = std::error::Error::source(err);
    while let Some(inner) = source {
        chain.push_str(": ");
        chain.push_str(&inner.to_string());
        source = inner.source();
    }
    let hint = if chain.contains("certificate") || chain.contains("Certificate") {
        " (the server's key does not match SPAWN_FINGERPRINT, or it is not a Spawn orchestrator)"
    } else if err.is_timeout() {
        " (timed out)"
    } else {
        ""
    };
    local(
        ErrorCode::Unavailable,
        format!("cannot reach the orchestrator at {base}{hint}: {chain}"),
    )
}
