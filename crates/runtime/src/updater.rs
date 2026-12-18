use crate::http::{blocking_client, execute_with_retries, expect_success};
use anyhow::{bail, Context, Result};
use lyrics_core::release_update::{
    current_platform_key, download_integrity_matches, infer_release_asset, parse_sha256_checksums,
    select_newer_release_version, select_update_asset, update_asset_file_name_is_safe,
};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use url::Url;

pub const GITHUB_REPOSITORY: &str = "Junxiao-Liao/lyrics-generator";

pub use lyrics_core::release_update::{
    AvailableUpdate, ReleaseAsset as UpdateAsset, ReleaseUpdateManifest as UpdateManifest,
    UpdateDistribution,
};

pub fn detect_current_distribution(portable_mode: bool) -> UpdateDistribution {
    if portable_mode {
        return UpdateDistribution::Portable;
    }
    if cfg!(target_os = "linux")
        && std::env::var_os("APPIMAGE").is_some_and(|path| Path::new(&path).exists())
    {
        return UpdateDistribution::AppImage;
    }
    if cfg!(target_os = "windows") {
        UpdateDistribution::Installer
    } else if cfg!(target_os = "macos") {
        UpdateDistribution::Dmg
    } else {
        UpdateDistribution::Deb
    }
}

#[derive(Clone, Debug)]
pub struct VerifiedUpdateDownload {
    pub version: Version,
    pub file_path: PathBuf,
    pub release_url: String,
}

#[derive(Clone, Debug)]
pub enum UpdateInstallOutcome {
    InstallerStarted(PathBuf),
    PortableReplacementScheduled { script_path: PathBuf },
    ManualDownloadReady(PathBuf),
}

pub fn check_for_updates(
    current_version: &str,
    include_prereleases: bool,
    skipped_version: Option<&str>,
    current_distribution: UpdateDistribution,
) -> Result<Option<AvailableUpdate>> {
    let releases_url =
        format!("https://api.github.com/repos/{GITHUB_REPOSITORY}/releases?per_page=20");
    check_for_updates_from_release_api(
        &releases_url,
        current_version,
        include_prereleases,
        skipped_version,
        current_distribution,
        UpdateUrlPolicy::GithubHttps,
    )
}

#[doc(hidden)]
pub fn check_for_updates_with_loopback_urls_for_testing(
    releases_url: &str,
    current_version: &str,
    include_prereleases: bool,
    skipped_version: Option<&str>,
    current_distribution: UpdateDistribution,
) -> Result<Option<AvailableUpdate>> {
    check_for_updates_from_release_api(
        releases_url,
        current_version,
        include_prereleases,
        skipped_version,
        current_distribution,
        UpdateUrlPolicy::GithubHttpsOrLoopbackHttp,
    )
}

fn check_for_updates_from_release_api(
    releases_url: &str,
    current_version: &str,
    include_prereleases: bool,
    skipped_version: Option<&str>,
    current_distribution: UpdateDistribution,
    url_policy: UpdateUrlPolicy,
) -> Result<Option<AvailableUpdate>> {
    let current = Version::parse(current_version.trim_start_matches('v'))
        .with_context(|| format!("invalid current version {current_version}"))?;
    let client = blocking_client(30)?;
    let response = execute_with_retries(None, || {
        client
            .get(releases_url)
            .header("Accept", "application/vnd.github+json")
    })?;
    let releases = expect_success(response, "GitHub release lookup")?
        .json::<Vec<GitHubRelease>>()
        .context("failed to parse GitHub release list")?;
    let mut candidates = Vec::new();
    for release in releases {
        if release.draft {
            continue;
        }
        let version_text = release.tag_name.trim_start_matches('v');
        let Some(version) = select_newer_release_version(
            &current,
            version_text,
            release.prerelease,
            include_prereleases,
            skipped_version,
        ) else {
            continue;
        };
        candidates.push((version, release));
    }
    candidates.sort_by(|left, right| right.0.cmp(&left.0));
    for (version, release) in candidates {
        let Some(manifest) = download_update_manifest(&client, &version, &release, url_policy)?
        else {
            continue;
        };
        let platform = current_platform_key();
        let asset = select_update_asset(&manifest, platform, current_distribution);
        return Ok(Some(AvailableUpdate {
            version,
            prerelease: manifest.prerelease,
            published_at: manifest.published_at.clone(),
            release_url: manifest.release_url.clone(),
            notes: manifest.notes.or(release.body),
            asset,
        }));
    }
    Ok(None)
}

pub fn verify_download_integrity(
    downloaded_size: u64,
    expected_size: u64,
    actual_sha256: &str,
    expected_sha256: &str,
) -> Result<()> {
    if downloaded_size != expected_size {
        bail!(
            "update download size mismatch: expected {} bytes, received {} bytes",
            expected_size,
            downloaded_size
        );
    }
    if !download_integrity_matches(
        downloaded_size,
        expected_size,
        actual_sha256,
        expected_sha256,
    ) {
        bail!("update checksum mismatch");
    }
    Ok(())
}

pub fn download_and_verify_update(
    update: &AvailableUpdate,
    updates_dir: &Path,
    progress: impl FnMut(u64, u64),
) -> Result<VerifiedUpdateDownload> {
    let cancellation = std::sync::atomic::AtomicBool::new(false);
    download_and_verify_update_cancellable(update, updates_dir, progress, &cancellation)
}

#[doc(hidden)]
pub fn download_and_verify_update_with_loopback_urls_for_testing(
    update: &AvailableUpdate,
    updates_dir: &Path,
    progress: impl FnMut(u64, u64),
) -> Result<VerifiedUpdateDownload> {
    download_and_verify_update_with_policy(
        update,
        updates_dir,
        progress,
        &std::sync::atomic::AtomicBool::new(false),
        UpdateUrlPolicy::GithubHttpsOrLoopbackHttp,
    )
}

pub fn download_and_verify_update_cancellable(
    update: &AvailableUpdate,
    updates_dir: &Path,
    progress: impl FnMut(u64, u64),
    cancellation: &std::sync::atomic::AtomicBool,
) -> Result<VerifiedUpdateDownload> {
    download_and_verify_update_with_policy(
        update,
        updates_dir,
        progress,
        cancellation,
        UpdateUrlPolicy::GithubHttps,
    )
}

fn download_and_verify_update_with_policy(
    update: &AvailableUpdate,
    updates_dir: &Path,
    mut progress: impl FnMut(u64, u64),
    cancellation: &std::sync::atomic::AtomicBool,
    url_policy: UpdateUrlPolicy,
) -> Result<VerifiedUpdateDownload> {
    let asset = update
        .asset
        .as_ref()
        .context("update has no compatible downloadable asset")?;
    validate_download_url(&asset.download_url, url_policy)?;
    validate_update_file_name(&asset.file_name)?;
    let version_updates_dir = updates_dir.join(update.version.to_string());
    std::fs::create_dir_all(&version_updates_dir)
        .with_context(|| format!("failed to create {}", version_updates_dir.display()))?;
    let client = blocking_client(asset.size_bytes.div_ceil(1024 * 1024).max(30) * 10)?;
    let mut response = execute_with_retries(None, || client.get(&asset.download_url))?;
    response = expect_success(response, "update download")?;
    let final_path = version_updates_dir.join(&asset.file_name);
    let partial_path = version_updates_dir.join(format!("{}.part", asset.file_name));
    let download_result = (|| -> Result<()> {
        let mut file = std::fs::File::create(&partial_path)
            .with_context(|| format!("failed to create {}", partial_path.display()))?;
        let mut hasher = Sha256::new();
        let mut downloaded = 0u64;
        let mut buffer = [0u8; 64 * 1024];
        loop {
            if cancellation.load(std::sync::atomic::Ordering::Relaxed) {
                bail!("update download cancelled");
            }
            let count = response
                .read(&mut buffer)
                .context("failed while reading update download")?;
            if count == 0 {
                break;
            }
            file.write_all(&buffer[..count])
                .with_context(|| format!("failed to write {}", partial_path.display()))?;
            hasher.update(&buffer[..count]);
            downloaded += count as u64;
            progress(downloaded, asset.size_bytes);
        }
        file.sync_all()?;
        let actual_hash = hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        verify_download_integrity(downloaded, asset.size_bytes, &actual_hash, &asset.sha256)?;
        lyrics_storage::atomic_file::replace_file_atomically(&partial_path, &final_path)?;
        Ok(())
    })();
    if download_result.is_err() {
        let _ = std::fs::remove_file(&partial_path);
    }
    download_result?;
    Ok(VerifiedUpdateDownload {
        version: update.version.clone(),
        file_path: final_path,
        release_url: update.release_url.clone(),
    })
}

pub fn install_verified_update(
    download: &VerifiedUpdateDownload,
    portable_mode: bool,
) -> Result<UpdateInstallOutcome> {
    if portable_mode && is_portable_archive(&download.file_path) {
        return schedule_portable_replacement(download);
    }
    if cfg!(target_os = "linux") && is_running_app_image() && is_app_image(&download.file_path) {
        return schedule_app_image_replacement(download);
    }
    mark_executable_on_unix(&download.file_path)?;
    if start_installer(&download.file_path).is_ok() {
        return Ok(UpdateInstallOutcome::InstallerStarted(
            download.file_path.clone(),
        ));
    }
    Ok(UpdateInstallOutcome::ManualDownloadReady(
        download.file_path.clone(),
    ))
}

#[cfg(unix)]
fn mark_executable_on_unix(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = std::fs::metadata(path)?.permissions();
    permissions.set_mode(permissions.mode() | 0o111);
    std::fs::set_permissions(path, permissions)?;
    Ok(())
}

#[cfg(not(unix))]
fn mark_executable_on_unix(_path: &Path) -> Result<()> {
    Ok(())
}

fn download_update_manifest(
    client: &reqwest::blocking::Client,
    version: &Version,
    release: &GitHubRelease,
    url_policy: UpdateUrlPolicy,
) -> Result<Option<UpdateManifest>> {
    if let Some(manifest_asset) = release
        .assets
        .iter()
        .find(|asset| asset.name == "latest.json")
    {
        let manifest = download_manifest(client, &manifest_asset.browser_download_url, url_policy)?;
        if manifest.version.trim_start_matches('v') != version.to_string() {
            bail!("update manifest version does not match its GitHub release");
        }
        return Ok(Some(manifest));
    }
    let Some(checksums_asset) = release
        .assets
        .iter()
        .find(|asset| asset.name == "SHA256SUMS.txt")
    else {
        return Ok(None);
    };
    let checksums_text = download_text_file(
        client,
        &checksums_asset.browser_download_url,
        url_policy,
        "update checksum download",
    )?;
    let checksums = parse_sha256_checksums(&checksums_text);
    let release_url = release
        .html_url
        .as_ref()
        .filter(|url| !url.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| {
            format!(
                "https://github.com/{GITHUB_REPOSITORY}/releases/tag/{}",
                release.tag_name
            )
        });
    let manifest = UpdateManifest {
        version: version.to_string(),
        prerelease: release.prerelease,
        published_at: release.published_at.clone(),
        release_url,
        notes: release.body.clone(),
        assets: release
            .assets
            .iter()
            .filter_map(|asset| {
                let sha256 = checksums.get(&asset.name)?;
                infer_release_asset(&asset.name, &asset.browser_download_url, sha256, asset.size)
            })
            .collect(),
    };
    validate_update_manifest(&manifest, url_policy)?;
    Ok(Some(manifest))
}

fn download_manifest(
    client: &reqwest::blocking::Client,
    manifest_url: &str,
    url_policy: UpdateUrlPolicy,
) -> Result<UpdateManifest> {
    validate_download_url(manifest_url, url_policy)?;
    let response = execute_with_retries(None, || client.get(manifest_url))?;
    let manifest = expect_success(response, "update manifest download")?
        .json::<UpdateManifest>()
        .context("failed to parse update manifest")?;
    validate_update_manifest(&manifest, url_policy)?;
    Ok(manifest)
}

fn download_text_file(
    client: &reqwest::blocking::Client,
    url: &str,
    url_policy: UpdateUrlPolicy,
    action: &str,
) -> Result<String> {
    validate_download_url(url, url_policy)?;
    let response = execute_with_retries(None, || client.get(url))?;
    expect_success(response, action)?
        .text()
        .with_context(|| format!("failed to read {action} response"))
}

fn validate_update_manifest(manifest: &UpdateManifest, url_policy: UpdateUrlPolicy) -> Result<()> {
    validate_download_url(&manifest.release_url, url_policy)?;
    for asset in &manifest.assets {
        validate_update_file_name(&asset.file_name)?;
        validate_download_url(&asset.download_url, url_policy)?;
    }
    Ok(())
}

fn validate_update_file_name(file_name: &str) -> Result<()> {
    if !update_asset_file_name_is_safe(file_name) {
        bail!("update asset file name is not a safe portable file name");
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UpdateUrlPolicy {
    GithubHttps,
    GithubHttpsOrLoopbackHttp,
}

fn validate_download_url(url: &str, url_policy: UpdateUrlPolicy) -> Result<()> {
    let url = Url::parse(url).context("invalid update URL")?;
    let Some(host) = url.host_str() else {
        bail!("update URL has no host");
    };
    if url_policy == UpdateUrlPolicy::GithubHttpsOrLoopbackHttp
        && url.scheme() == "http"
        && crate::http::is_loopback_url(&url)
    {
        return Ok(());
    }
    if url.scheme() != "https" {
        bail!("update downloads require HTTPS");
    }
    if matches!(
        host,
        "github.com" | "api.github.com" | "objects.githubusercontent.com"
    ) || host.ends_with(".githubusercontent.com")
    {
        return Ok(());
    }
    bail!("update URL host is not an expected GitHub host")
}

fn is_portable_archive(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    name.contains("portable") && (name.ends_with(".zip") || name.ends_with(".tar.gz"))
}

fn schedule_portable_replacement(
    download: &VerifiedUpdateDownload,
) -> Result<UpdateInstallOutcome> {
    let staging_dir = download
        .file_path
        .parent()
        .context("update download has no parent directory")?
        .join(format!("{}-extracted", download.version));
    if staging_dir.exists() {
        std::fs::remove_dir_all(&staging_dir)?;
    }
    std::fs::create_dir_all(&staging_dir)?;
    extract_archive(&download.file_path, &staging_dir)?;
    let binary_name = if cfg!(windows) {
        "lyrics-generator.exe"
    } else {
        "lyrics-generator"
    };
    let new_binary = find_file_recursively(&staging_dir, binary_name)
        .context("portable update archive did not contain the application binary")?;
    let current_binary = std::env::current_exe().context("failed to resolve current executable")?;
    let script_path = if cfg!(windows) {
        write_windows_replacement_script(&new_binary, &current_binary, &staging_dir)?
    } else {
        write_unix_replacement_script(&new_binary, &current_binary, &staging_dir)?
    };
    spawn_replacement_script(&script_path)?;
    Ok(UpdateInstallOutcome::PortableReplacementScheduled { script_path })
}

fn is_running_app_image() -> bool {
    std::env::var_os("APPIMAGE").is_some_and(|path| Path::new(&path).exists())
}

fn is_app_image(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(".AppImage"))
}

#[cfg(not(windows))]
fn schedule_app_image_replacement(
    download: &VerifiedUpdateDownload,
) -> Result<UpdateInstallOutcome> {
    let app_image = std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .context("APPIMAGE environment variable is missing")?;
    let staging_dir = download
        .file_path
        .parent()
        .context("update download has no parent directory")?
        .join(format!("{}-appimage-update", download.version));
    std::fs::create_dir_all(&staging_dir)?;
    let script_path = write_unix_replacement_script(&download.file_path, &app_image, &staging_dir)?;
    spawn_replacement_script(&script_path)?;
    Ok(UpdateInstallOutcome::PortableReplacementScheduled { script_path })
}

#[cfg(windows)]
fn schedule_app_image_replacement(
    _download: &VerifiedUpdateDownload,
) -> Result<UpdateInstallOutcome> {
    bail!("AppImage replacement is only supported on Linux")
}

fn extract_archive(archive_path: &Path, target_dir: &Path) -> Result<()> {
    let name = archive_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if name.ends_with(".zip") {
        let file = std::fs::File::open(archive_path)?;
        let mut archive =
            zip::ZipArchive::new(file).context("failed to read update zip archive")?;
        archive.extract(target_dir)?;
        return Ok(());
    }
    if name.ends_with(".tar.gz") {
        let file = std::fs::File::open(archive_path)?;
        let decoder = flate2::read::GzDecoder::new(file);
        let mut archive = tar::Archive::new(decoder);
        archive.unpack(target_dir)?;
        return Ok(());
    }
    bail!("unsupported portable update archive format")
}

fn find_file_recursively(directory: &Path, file_name: &str) -> Option<PathBuf> {
    for entry in std::fs::read_dir(directory).ok()? {
        let path = entry.ok()?.path();
        if path.is_dir() {
            if let Some(found) = find_file_recursively(&path, file_name) {
                return Some(found);
            }
        } else if path.file_name().and_then(|name| name.to_str()) == Some(file_name) {
            return Some(path);
        }
    }
    None
}

#[cfg(windows)]
fn write_windows_replacement_script(
    new_binary: &Path,
    current_binary: &Path,
    staging_dir: &Path,
) -> Result<PathBuf> {
    let script_path = staging_dir.join("apply-update.cmd");
    let process_id = std::process::id();
    let script = format!(
        "@echo off\r\n:wait\r\ntasklist /FI \"PID eq {process_id}\" | find \"{process_id}\" >nul\r\nif not errorlevel 1 (\r\n timeout /t 1 /nobreak >nul\r\n goto wait\r\n)\r\ncopy /y \"{}\" \"{}\" >nul\r\nstart \"\" \"{}\"\r\n",
        new_binary.display(),
        current_binary.display(),
        current_binary.display()
    );
    std::fs::write(&script_path, script)?;
    Ok(script_path)
}

#[cfg(not(windows))]
fn write_windows_replacement_script(
    _new_binary: &Path,
    _current_binary: &Path,
    _staging_dir: &Path,
) -> Result<PathBuf> {
    bail!("Windows replacement scripts are only supported on Windows")
}

#[cfg(not(windows))]
fn write_unix_replacement_script(
    new_binary: &Path,
    current_binary: &Path,
    staging_dir: &Path,
) -> Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let script_path = staging_dir.join("apply-update.sh");
    let process_id = std::process::id();
    let staged_replacement = temporary_replacement_path(current_binary);
    let script = format!(
        "#!/bin/sh\nset -e\nwhile kill -0 {process_id} 2>/dev/null; do\n  sleep 1\ndone\ncp {} {}\nchmod +x {}\nmv -f {} {}\nnohup {} >/dev/null 2>&1 &\n",
        shell_quote_path(new_binary),
        shell_quote_path(&staged_replacement),
        shell_quote_path(&staged_replacement),
        shell_quote_path(&staged_replacement),
        shell_quote_path(current_binary),
        shell_quote_path(current_binary)
    );
    std::fs::write(&script_path, script)?;
    let mut permissions = std::fs::metadata(&script_path)?.permissions();
    permissions.set_mode(0o700);
    std::fs::set_permissions(&script_path, permissions)?;
    Ok(script_path)
}

#[cfg(not(windows))]
fn temporary_replacement_path(current_binary: &Path) -> PathBuf {
    let file_name = current_binary
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("application");
    current_binary.with_file_name(format!(".{file_name}.update-tmp"))
}

#[cfg(not(windows))]
fn shell_quote_path(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
}

#[cfg(windows)]
fn write_unix_replacement_script(
    _new_binary: &Path,
    _current_binary: &Path,
    _staging_dir: &Path,
) -> Result<PathBuf> {
    bail!("Unix replacement scripts are only supported on Unix")
}

fn spawn_replacement_script(script_path: &Path) -> Result<()> {
    let mut command = if cfg!(windows) {
        let mut command = std::process::Command::new("cmd");
        command
            .arg("/c")
            .arg(format!("call \"{}\"", script_path.display()));
        command
    } else {
        std::process::Command::new(script_path)
    };
    lyrics_storage::app_paths::configure_background_command(&mut command);
    command
        .spawn()
        .context("failed to start update replacement script")?;
    Ok(())
}

fn start_installer(path: &Path) -> Result<()> {
    let mut command = if cfg!(target_os = "macos") {
        let mut command = std::process::Command::new("open");
        command.arg(path);
        command
    } else if cfg!(target_os = "windows") {
        if path.extension().and_then(|extension| extension.to_str()) == Some("exe") {
            std::process::Command::new(path)
        } else {
            let mut command = std::process::Command::new("explorer");
            command.arg(path);
            command
        }
    } else if path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(".AppImage"))
    {
        std::process::Command::new(path)
    } else {
        let mut command = std::process::Command::new("xdg-open");
        command.arg(path);
        command
    };
    lyrics_storage::app_paths::configure_background_command(&mut command);
    command
        .spawn()
        .map(|_| ())
        .context("failed to open update installer")
}

#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,
    prerelease: bool,
    draft: bool,
    body: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
    assets: Vec<GitHubReleaseAsset>,
}

#[derive(Deserialize)]
struct GitHubReleaseAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}
