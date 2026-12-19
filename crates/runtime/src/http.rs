use anyhow::{bail, Context, Result};
use reqwest::blocking::Response;
use reqwest::{StatusCode, Url};
use std::collections::HashMap;
use std::future::Future;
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
    cached_client(clients, timeout_seconds, || {
        reqwest::blocking::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(Duration::from_secs(timeout_seconds))
            .user_agent(concat!("lyrics-generator/", env!("CARGO_PKG_VERSION")))
            .build()
            .context("failed to create HTTP client")
    })
}

pub fn streaming_client(idle_timeout_seconds: u64) -> Result<reqwest::Client> {
    static CLIENTS: OnceLock<Mutex<HashMap<u64, reqwest::Client>>> = OnceLock::new();
    let idle_timeout_seconds = idle_timeout_seconds.max(15);
    let clients = CLIENTS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut clients = clients
        .lock()
        .map_err(|_| anyhow::anyhow!("streaming HTTP client cache lock was poisoned"))?;
    if let Some(client) = clients.get(&idle_timeout_seconds) {
        return Ok(client.clone());
    }
    let client = reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(Duration::from_secs(idle_timeout_seconds))
        .user_agent(concat!("lyrics-generator/", env!("CARGO_PKG_VERSION")))
        .build()
        .context("failed to create streaming HTTP client")?;
    clients.insert(idle_timeout_seconds, client.clone());
    Ok(client)
}

pub fn run_streaming_future<F>(future: F) -> Result<F::Output>
where
    F: Future,
{
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("failed to create streaming runtime")?;
    Ok(runtime.block_on(future))
}

fn cached_client(
    clients: &Mutex<HashMap<u64, reqwest::blocking::Client>>,
    timeout_seconds: u64,
    build: impl FnOnce() -> Result<reqwest::blocking::Client>,
) -> Result<reqwest::blocking::Client> {
    let mut clients = clients
        .lock()
        .map_err(|_| anyhow::anyhow!("HTTP client cache lock was poisoned"))?;
    if let Some(client) = clients.get(&timeout_seconds) {
        return Ok(client.clone());
    }
    let client = build()?;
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

pub fn execute_with_retries<F>(
    cancellation: Option<&AtomicBool>,
    mut build_request: F,
) -> Result<Response>
where
    F: FnMut() -> reqwest::blocking::RequestBuilder,
{
    let max_attempts = 3;
    for attempt in 1..=max_attempts {
        ensure_operation_not_cancelled(cancellation)?;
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
                sleep_with_cancellation(delay, cancellation)?;
            }
            Err(error) if attempt < max_attempts && (error.is_connect() || error.is_timeout()) => {
                sleep_with_cancellation(retry_delay(None, attempt), cancellation)?;
            }
            result => return result.context("HTTP request failed"),
        }
    }
    unreachable!()
}

fn sleep_with_cancellation(duration: Duration, cancellation: Option<&AtomicBool>) -> Result<()> {
    let mut remaining = duration;
    while !remaining.is_zero() {
        ensure_operation_not_cancelled(cancellation)?;
        let step = remaining.min(Duration::from_millis(100));
        sleep(step);
        remaining = remaining.saturating_sub(step);
    }
    ensure_operation_not_cancelled(cancellation)
}

pub async fn execute_async_with_retries<F>(
    cancellation: Option<&AtomicBool>,
    mut build_request: F,
) -> Result<reqwest::Response>
where
    F: FnMut() -> reqwest::RequestBuilder,
{
    let max_attempts = 3;
    for attempt in 1..=max_attempts {
        ensure_operation_not_cancelled(cancellation)?;
        let send_result =
            match send_async_request_with_cancellation(build_request(), cancellation).await {
                AsyncSendOutcome::Completed(result) => result,
                AsyncSendOutcome::Cancelled => return Err(OperationCancelled.into()),
            };
        match send_result {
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
                async_sleep_with_cancellation(delay, cancellation).await?;
            }
            Err(error) if attempt < max_attempts && (error.is_connect() || error.is_timeout()) => {
                async_sleep_with_cancellation(retry_delay(None, attempt), cancellation).await?;
            }
            result => return result.context("HTTP request failed"),
        }
    }
    unreachable!()
}

enum AsyncSendOutcome {
    Completed(std::result::Result<reqwest::Response, reqwest::Error>),
    Cancelled,
}

async fn send_async_request_with_cancellation(
    request: reqwest::RequestBuilder,
    cancellation: Option<&AtomicBool>,
) -> AsyncSendOutcome {
    if cancellation.is_none() {
        return AsyncSendOutcome::Completed(request.send().await);
    }
    let send = request.send();
    tokio::pin!(send);
    loop {
        if cancellation.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return AsyncSendOutcome::Cancelled;
        }
        tokio::select! {
            response = &mut send => return AsyncSendOutcome::Completed(response),
            _ = tokio::time::sleep(Duration::from_millis(100)) => {}
        }
    }
}

async fn async_sleep_with_cancellation(
    duration: Duration,
    cancellation: Option<&AtomicBool>,
) -> Result<()> {
    let mut remaining = duration;
    while !remaining.is_zero() {
        ensure_operation_not_cancelled(cancellation)?;
        let step = remaining.min(Duration::from_millis(100));
        tokio::time::sleep(step).await;
        remaining = remaining.saturating_sub(step);
    }
    ensure_operation_not_cancelled(cancellation)
}

pub async fn async_response_error(response: reqwest::Response, action: &str) -> anyhow::Error {
    let status = response.status();
    let body = response.text().await.unwrap_or_else(|_| String::new());
    let sanitized_body = body.chars().take(600).collect::<String>();
    anyhow::anyhow!("{action} failed with HTTP {status}: {sanitized_body}")
}

pub async fn expect_async_success(
    response: reqwest::Response,
    action: &str,
) -> Result<reqwest::Response> {
    if response.status().is_success() {
        Ok(response)
    } else {
        Err(async_response_error(response, action).await)
    }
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
