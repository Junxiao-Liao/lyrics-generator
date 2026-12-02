use crate::api::HuggingFaceClient;
use anyhow::{Context, Result, bail};
use lyrics_core::model::ModelPackage;
use reqwest::StatusCode;
use reqwest::header::RANGE;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

#[derive(Clone)]
pub struct DownloadManager {
    client: HuggingFaceClient,
    cache_root: PathBuf,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum DownloadState {
    Running,
    Completed,
    Cancelled,
    Failed(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DownloadSnapshot {
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub current_file: String,
    pub state: DownloadState,
}

pub struct DownloadHandle {
    downloaded_bytes: Arc<AtomicU64>,
    total_bytes: u64,
    current_file: Arc<Mutex<String>>,
    state: Arc<Mutex<DownloadState>>,
    cancel: Arc<AtomicBool>,
    join: Option<JoinHandle<Result<()>>>,
}

impl DownloadHandle {
    pub fn snapshot(&self) -> DownloadSnapshot {
        DownloadSnapshot {
            downloaded_bytes: self.downloaded_bytes.load(Ordering::Relaxed),
            total_bytes: self.total_bytes,
            current_file: self.current_file.lock().map(|value| value.clone()).unwrap_or_default(),
            state: self.state.lock().map(|value| value.clone()).unwrap_or(DownloadState::Failed("state lock poisoned".to_string())),
        }
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn finish(mut self) -> Result<()> {
        if let Some(join) = self.join.take() {
            match join.join() {
                Ok(result) => result,
                Err(_) => bail!("download worker panicked"),
            }
        } else {
            Ok(())
        }
    }
}

impl DownloadManager {
    pub fn new(client: HuggingFaceClient, cache_root: PathBuf) -> Self {
        Self { client, cache_root }
    }

    pub fn package_directory(&self, package: &ModelPackage) -> PathBuf {
        self.cache_root
            .join(package.repository.replace('/', "__"))
            .join(&package.revision)
    }

    pub fn start_download(&self, package: ModelPackage) -> DownloadHandle {
        let downloaded_bytes = Arc::new(AtomicU64::new(0));
        let current_file = Arc::new(Mutex::new(String::new()));
        let state = Arc::new(Mutex::new(DownloadState::Running));
        let cancel = Arc::new(AtomicBool::new(false));
        let total_bytes = package.total_size_bytes();
        let client = self.client.clone();
        let directory = self.package_directory(&package);
        let worker_state = Arc::clone(&state);
        let worker_downloaded = Arc::clone(&downloaded_bytes);
        let worker_file = Arc::clone(&current_file);
        let worker_cancel = Arc::clone(&cancel);
        let join = std::thread::spawn(move || {
            let result = download_package_files(
                &client,
                &package,
                &directory,
                worker_downloaded,
                worker_file,
                worker_cancel,
            );
            let next_state = match &result {
                Ok(()) => DownloadState::Completed,
                Err(error) if error.to_string() == "download cancelled" => DownloadState::Cancelled,
                Err(error) => DownloadState::Failed(error.to_string()),
            };
            if let Ok(mut state) = worker_state.lock() {
                *state = next_state;
            }
            result
        });
        DownloadHandle {
            downloaded_bytes,
            total_bytes,
            current_file,
            state,
            cancel,
            join: Some(join),
        }
    }
}

fn download_package_files(
    client: &HuggingFaceClient,
    package: &ModelPackage,
    directory: &Path,
    downloaded_bytes: Arc<AtomicU64>,
    current_file: Arc<Mutex<String>>,
    cancel: Arc<AtomicBool>,
) -> Result<()> {
    std::fs::create_dir_all(directory)?;
    for file in package.files.iter().filter(|file| file.required) {
        if cancel.load(Ordering::Relaxed) {
            bail!("download cancelled");
        }
        if let Ok(mut current) = current_file.lock() {
            *current = file.path.clone();
        }
        let target = directory.join(&file.path);
        download_file(
            client,
            package,
            file.path.as_str(),
            file.size_bytes,
            &target,
            Arc::clone(&downloaded_bytes),
            Arc::clone(&cancel),
        )?;
        if let Some(expected_hash) = &file.sha256 {
            let actual_hash = sha256_file(&target)?;
            if !actual_hash.eq_ignore_ascii_case(expected_hash) {
                bail!("sha256 mismatch for {}", file.path);
            }
        }
    }
    write_manifest(directory, package)?;
    Ok(())
}

fn download_file(
    client: &HuggingFaceClient,
    package: &ModelPackage,
    file_path: &str,
    _expected_size: u64,
    target: &Path,
    downloaded_bytes: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
) -> Result<()> {
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if target.exists() && completion_marker(target).exists() {
        let size = std::fs::metadata(target)?.len();
        downloaded_bytes.fetch_add(size, Ordering::Relaxed);
        return Ok(());
    }
    let existing_bytes = if target.exists() {
        std::fs::metadata(target)?.len()
    } else {
        0
    };
    let url = client.resolve_url(&package.repository, &package.revision, file_path);
    let mut request = client.get(&url);
    if existing_bytes > 0 {
        request = request.header(RANGE, format!("bytes={}-", existing_bytes));
    }
    let mut response = request
        .send()
        .with_context(|| format!("failed to download {}", file_path))?
        .error_for_status()
        .with_context(|| format!("download failed for {}", file_path))?;
    let append = existing_bytes > 0 && response.status() == StatusCode::PARTIAL_CONTENT;
    let mut output = if append {
        std::fs::OpenOptions::new().append(true).open(target)?
    } else {
        std::fs::File::create(target)?
    };
    let mut written = if append { existing_bytes } else { 0 };
    if append {
        downloaded_bytes.fetch_add(existing_bytes, Ordering::Relaxed);
    }
    let mut buffer = [0u8; 131_072];
    loop {
        if cancel.load(Ordering::Relaxed) {
            bail!("download cancelled");
        }
        let read = response.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        output.write_all(&buffer[..read])?;
        written += read as u64;
        downloaded_bytes.fetch_add(read as u64, Ordering::Relaxed);
    }
    output.flush()?;
    let transfer_size = response.content_length().map(|remaining| {
        if append {
            existing_bytes + remaining
        } else {
            remaining
        }
    });
    if let Some(transfer_size) = transfer_size {
        if written != transfer_size {
            bail!(
                "downloaded size mismatch for {}: expected {}, received {}",
                file_path,
                transfer_size,
                written
            );
        }
    }
    std::fs::write(completion_marker(target), b"complete\n")?;
    Ok(())
}

fn completion_marker(target: &Path) -> PathBuf {
    let mut name = target.as_os_str().to_os_string();
    name.push(".complete");
    PathBuf::from(name)
}

fn sha256_file(path: &Path) -> Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}

fn write_manifest(directory: &Path, package: &ModelPackage) -> Result<()> {
    let manifest_path = directory.join("lyrics-model-manifest.json");
    let content = serde_json::to_string_pretty(package)?;
    std::fs::write(manifest_path, content)?;
    Ok(())
}
