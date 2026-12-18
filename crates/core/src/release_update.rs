use semver::Version;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateDistribution {
    Installer,
    Portable,
    AppImage,
    Deb,
    Dmg,
}

impl UpdateDistribution {
    pub fn asset_key(self) -> &'static str {
        match self {
            Self::Installer => "installer",
            Self::Portable => "portable",
            Self::AppImage => "appimage",
            Self::Deb => "deb",
            Self::Dmg => "dmg",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReleaseUpdateManifest {
    pub version: String,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub published_at: Option<String>,
    pub release_url: String,
    pub notes: Option<String>,
    pub assets: Vec<ReleaseAsset>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReleaseAsset {
    pub platform: String,
    pub arch: String,
    pub distribution: String,
    pub file_name: String,
    pub download_url: String,
    pub sha256: String,
    pub size_bytes: u64,
}

#[derive(Clone, Debug)]
pub struct AvailableUpdate {
    pub version: Version,
    pub prerelease: bool,
    pub published_at: Option<String>,
    pub release_url: String,
    pub notes: Option<String>,
    pub asset: Option<ReleaseAsset>,
}

pub fn parse_release_version(version: &str) -> Option<Version> {
    Version::parse(version.trim_start_matches('v')).ok()
}

pub fn select_newer_release_version(
    current_version: &Version,
    candidate_version: &str,
    candidate_is_prerelease: bool,
    include_prereleases: bool,
    skipped_version: Option<&str>,
) -> Option<Version> {
    if candidate_is_prerelease && !include_prereleases {
        return None;
    }
    let normalized_candidate = candidate_version.trim_start_matches('v');
    if skipped_version.map(|version| version.trim_start_matches('v')) == Some(normalized_candidate)
    {
        return None;
    }
    let version = parse_release_version(candidate_version)?;
    (version > *current_version).then_some(version)
}

pub fn select_update_asset(
    manifest: &ReleaseUpdateManifest,
    platform: &str,
    current_distribution: UpdateDistribution,
) -> Option<ReleaseAsset> {
    manifest
        .assets
        .iter()
        .find(|asset| {
            format!("{}-{}", asset.platform, normalize_architecture(&asset.arch)) == platform
                && asset.distribution == current_distribution.asset_key()
        })
        .map(|asset| (*asset).clone())
}

pub fn normalize_architecture(architecture: &str) -> &str {
    match architecture {
        "x64" | "amd64" | "x86_64" => "x86_64",
        "arm64" | "aarch64" => "aarch64",
        other => other,
    }
}

pub fn current_platform_key() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows-x86_64"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "macos-aarch64"
    } else if cfg!(target_os = "macos") {
        "macos-x86_64"
    } else {
        "linux-x86_64"
    }
}

pub fn update_asset_file_name_is_safe(file_name: &str) -> bool {
    file_name.len() <= 180
        && file_name
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && file_name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
}

pub fn download_integrity_matches(
    downloaded_size: u64,
    expected_size: u64,
    actual_sha256: &str,
    expected_sha256: &str,
) -> bool {
    downloaded_size == expected_size && actual_sha256.eq_ignore_ascii_case(expected_sha256)
}

pub fn parse_sha256_checksums(input: &str) -> HashMap<String, String> {
    input
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let hash = parts.next()?;
            let file_name = parts.next()?.trim_start_matches('*');
            if hash.len() != 64
                || !hash.bytes().all(|byte| byte.is_ascii_hexdigit())
                || file_name.is_empty()
            {
                return None;
            }
            Some((file_name.to_string(), hash.to_ascii_lowercase()))
        })
        .collect()
}

pub fn infer_release_asset(
    file_name: &str,
    download_url: &str,
    sha256: &str,
    size_bytes: u64,
) -> Option<ReleaseAsset> {
    if !update_asset_file_name_is_safe(file_name)
        || sha256.len() != 64
        || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
        || size_bytes == 0
    {
        return None;
    }
    let (platform, architecture, distribution) = infer_release_asset_metadata(file_name)?;
    Some(ReleaseAsset {
        platform,
        arch: architecture,
        distribution,
        file_name: file_name.to_string(),
        download_url: download_url.to_string(),
        sha256: sha256.to_ascii_lowercase(),
        size_bytes,
    })
}

fn infer_release_asset_metadata(file_name: &str) -> Option<(String, String, String)> {
    let normalized_name = file_name.to_ascii_lowercase();
    let (platform, platform_index) =
        ["windows", "linux", "macos"]
            .into_iter()
            .find_map(|platform| {
                normalized_name
                    .find(&format!("-{platform}-"))
                    .map(|index| (platform, index))
            })?;
    let architecture_start = platform_index + platform.len() + 2;
    let architecture_text = &normalized_name[architecture_start..];
    let architecture_end = architecture_text
        .find(['-', '.'])
        .unwrap_or(architecture_text.len());
    let architecture = &architecture_text[..architecture_end];
    if architecture.is_empty() {
        return None;
    }
    let distribution = if normalized_name.ends_with(".appimage") {
        "appimage"
    } else if normalized_name.ends_with(".deb") {
        "deb"
    } else if normalized_name.ends_with(".dmg") {
        "dmg"
    } else if normalized_name.contains("portable")
        && (normalized_name.ends_with(".zip") || normalized_name.ends_with(".tar.gz"))
    {
        "portable"
    } else if normalized_name.ends_with(".exe") {
        "installer"
    } else {
        return None;
    };
    Some((
        platform.to_string(),
        normalize_architecture(architecture).to_string(),
        distribution.to_string(),
    ))
}
