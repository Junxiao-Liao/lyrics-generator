use anyhow::{bail, Context, Result};
use reqwest::blocking::Response;
use reqwest::{StatusCode, Url};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread::sleep;
use std::time::{Duration, SystemTime};

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug)]
pub struct OperationCancelled;

impl std::fmt::Display for OperationCancelled {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("operation cancelled")
    }
}

impl std::error::Error for OperationCancelled {}

pub fn ensure_operation_not_cancelled(cancellation: Option<&AtomicBool>) -> Result<()> {
    if cancellation.is_some_and(|token| token.load(Ordering::Relaxed)) {
        return Err(OperationCancelled.into());
    }
    Ok(())
}

pub fn blocking_client(timeout_seconds: u64) -> Result<reqwest::blocking::Client> {
    static CLIENTS: OnceLock<Mutex<HashMap<u64, reqwest::blocking::Client>>> = OnceLock::new();
    let timeout_seconds = timeout_seconds.max(5);
    let clients = CLIENTS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut clients = clients
        .lock()
        .map_err(|_| anyhow::anyhow!("HTTP client cache lock was poisoned"))?;
    if let Some(client) = clients.get(&timeout_seconds) {
        return Ok(client.clone());
    }
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(Duration::from_secs(timeout_seconds))
        .user_agent(concat!("lyrics-generator/", env!("CARGO_PKG_VERSION")))
        .build()
        .context("failed to create HTTP client")?;
    clients.insert(timeout_seconds, client.clone());
    Ok(client)
}

pub fn normalize_base_url(base_url: &str) -> Result<Url> {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        bail!("base URL cannot be empty");
    }
    let mut url = Url::parse(trimmed).context("invalid base URL")?;
    if !url.username().is_empty() || url.password().is_some() {
        bail!("base URLs must not include credentials");
    }
    url.set_query(None);
    url.set_fragment(None);
    Ok(url)
}

pub fn endpoint_url(base_url: &str, path: &str) -> Result<Url> {
    let base_url = normalize_base_url(base_url)?;
    let base_path = base_url.path().trim_end_matches('/');
    let endpoint_path = format!("{base_path}/{}", path.trim_start_matches('/'));
    let mut endpoint = base_url;
    endpoint.set_path(&endpoint_path);
    endpoint.set_query(None);
    endpoint.set_fragment(None);
    validate_endpoint_security(&endpoint, true)?;
    Ok(endpoint)
}

pub fn validate_endpoint_security(url: &Url, sends_api_key: bool) -> Result<()> {
    match url.scheme() {
        "https" => Ok(()),
        "http" if is_loopback_url(url) => Ok(()),
        "http" if !sends_api_key => Ok(()),
        "http" => bail!("API keys are blocked for non-loopback HTTP endpoints"),
        scheme => bail!("unsupported endpoint URL scheme {scheme}"),
    }
}

pub fn is_loopback_url(url: &Url) -> bool {
    match url.host_str() {
        Some("localhost") | Some("127.0.0.1") | Some("::1") => true,
        Some(host) => host
            .parse::<IpAddr>()
            .map(|address| address.is_loopback())
            .unwrap_or(false),
        None => false,
    }
}

pub fn execute_with_retries<F>(mut build_request: F) -> Result<Response>
where
    F: FnMut() -> reqwest::blocking::RequestBuilder,
{
    let max_attempts = 3;
    for attempt in 1..=max_attempts {
        match build_request().send() {
            Ok(response)
                if response.status() == StatusCode::TOO_MANY_REQUESTS
                    || response.status().is_server_error() =>
            {
                if attempt == max_attempts {
                    return Ok(response);
                }
                let delay = retry_delay(
                    response.headers().get(reqwest::header::RETRY_AFTER),
                    attempt,
                );
                sleep(delay);
            }
            result => return result.context("HTTP request failed"),
        }
    }
    unreachable!()
}

pub fn response_error(response: Response, action: &str) -> anyhow::Error {
    let status = response.status();
    let body = response.text().unwrap_or_else(|_| String::new());
    let sanitized_body = body.chars().take(600).collect::<String>();
    anyhow::anyhow!("{action} failed with HTTP {status}: {sanitized_body}")
}

pub fn expect_success(response: Response, action: &str) -> Result<Response> {
    if response.status().is_success() {
        Ok(response)
    } else {
        Err(response_error(response, action))
    }
}

fn retry_delay(retry_after: Option<&reqwest::header::HeaderValue>, attempt: usize) -> Duration {
    if let Some(seconds) = retry_after
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
    {
        return Duration::from_secs(seconds.min(30));
    }
    let jitter_milliseconds = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|duration| duration.subsec_nanos() % 250)
        .unwrap_or(0) as u64;
    Duration::from_millis(300 * attempt as u64 + jitter_milliseconds)
}
