use crate::app_paths::AppPaths;
use anyhow::{Context, Result};
use std::fs::OpenOptions;
use std::io::Write;
use std::sync::Mutex;
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

const MAX_APPLICATION_LOG_BYTES: u64 = 1024 * 1024;
const MAX_LOG_MESSAGE_CHARACTERS: usize = 4_000;

static APPLICATION_LOG_LOCK: Mutex<()> = Mutex::new(());

pub fn install_panic_log_hook(paths: AppPaths) {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic_info| {
        let thread_name = std::thread::current()
            .name()
            .unwrap_or("unnamed")
            .to_string();
        let location = panic_info
            .location()
            .map(|location| {
                format!(
                    "{}:{}:{}",
                    location.file(),
                    location.line(),
                    location.column()
                )
            })
            .unwrap_or_else(|| "unknown location".to_string());
        append_application_log(
            &paths,
            "panic",
            &format!("panic in thread {thread_name} at {location}"),
        );
        default_hook(panic_info);
    }));
}

pub fn redact_application_log_message(message: &str, secrets: &[String]) -> String {
    let mut redacted_message = message.to_string();
    let mut secrets = secrets.to_vec();
    secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
    for secret in secrets.into_iter().filter(|secret| !secret.is_empty()) {
        redacted_message = redacted_message.replace(&secret, "<redacted>");
    }
    redacted_message
}

pub fn append_application_log(paths: &AppPaths, level: &str, message: &str) {
    if let Err(error) = try_append_application_log(paths, level, message) {
        eprintln!("failed to write application log: {error:#}");
    }
}

fn try_append_application_log(paths: &AppPaths, level: &str, message: &str) -> Result<()> {
    let _guard = APPLICATION_LOG_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    std::fs::create_dir_all(&paths.logs_dir)
        .with_context(|| format!("failed to create {}", paths.logs_dir.display()))?;
    rotate_application_log_if_needed(paths)?;
    let timestamp = OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .context("failed to format application log timestamp")?;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(paths.log_file())
        .with_context(|| format!("failed to open {}", paths.log_file().display()))?;
    let truncated_message = message
        .chars()
        .take(MAX_LOG_MESSAGE_CHARACTERS)
        .collect::<String>();
    if truncated_message.is_empty() {
        writeln!(file, "{timestamp} [{level}]")?;
    } else {
        for line in truncated_message.lines() {
            writeln!(file, "{timestamp} [{level}] {line}")?;
        }
    }
    file.flush()?;
    Ok(())
}

fn rotate_application_log_if_needed(paths: &AppPaths) -> Result<()> {
    let log_path = paths.log_file();
    let size = std::fs::metadata(&log_path)
        .map(|metadata| metadata.len())
        .unwrap_or(0);
    if size < MAX_APPLICATION_LOG_BYTES {
        return Ok(());
    }
    let rotated_path = paths.logs_dir.join("lyrics-generator.1.log");
    if rotated_path.exists() {
        std::fs::remove_file(&rotated_path).with_context(|| {
            format!(
                "failed to remove old rotated log {}",
                rotated_path.display()
            )
        })?;
    }
    std::fs::rename(&log_path, &rotated_path).with_context(|| {
        format!(
            "failed to rotate {} to {}",
            log_path.display(),
            rotated_path.display()
        )
    })?;
    Ok(())
}
