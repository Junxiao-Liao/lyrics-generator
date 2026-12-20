use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageMode {
    Installed,
    Portable,
}

#[derive(Clone, Debug)]
pub struct AppPaths {
    pub storage_mode: StorageMode,
    pub config_dir: PathBuf,
    pub state_dir: PathBuf,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub temp_audio_dir: PathBuf,
    pub updates_dir: PathBuf,
}

impl AppPaths {
    pub fn resolve() -> Result<Self> {
        let portable_root = portable_data_root();
        let storage_mode = if portable_root.is_some() {
            StorageMode::Portable
        } else {
            StorageMode::Installed
        };
        let config_dir = configured_path("LYRICS_CONFIG_DIR")
            .or_else(|| portable_root.clone())
            .unwrap_or_else(default_config_dir);
        let state_dir = configured_path("LYRICS_STATE_DIR")
            .or_else(|| portable_root.clone())
            .unwrap_or_else(default_state_dir);
        let data_dir = configured_path("LYRICS_DATA_DIR")
            .or_else(|| portable_root.clone())
            .unwrap_or_else(default_data_dir);
        let cache_dir = configured_path("LYRICS_CACHE_DIR")
            .or_else(|| portable_root.as_ref().map(|root| root.join("cache")))
            .unwrap_or_else(default_cache_dir);
        let logs_dir = if let Some(root) = portable_root {
            root.join("logs")
        } else {
            default_logs_dir(&state_dir)
        };
        Ok(Self {
            storage_mode,
            config_dir,
            state_dir,
            data_dir,
            cache_dir: cache_dir.clone(),
            logs_dir,
            temp_audio_dir: cache_dir.join("prepared-audio"),
            updates_dir: cache_dir.join("updates"),
        })
    }

    pub fn settings_file(&self) -> PathBuf {
        self.config_dir.join("settings.json")
    }

    pub fn log_file(&self) -> PathBuf {
        self.logs_dir.join("lyrics-generator.log")
    }

    pub fn ensure_directories(&self) -> Result<()> {
        for directory in [
            &self.config_dir,
            &self.state_dir,
            &self.data_dir,
            &self.cache_dir,
            &self.logs_dir,
            &self.temp_audio_dir,
            &self.updates_dir,
        ] {
            std::fs::create_dir_all(directory)
                .with_context(|| format!("failed to create {}", directory.display()))?;
        }
        mark_backup_excluded(&self.cache_dir);
        Ok(())
    }
}

pub fn configure_background_command(_command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        _command.creation_flags(CREATE_NO_WINDOW);
    }
}

pub fn open_in_file_manager(path: &Path) -> Result<()> {
    if !path.exists() {
        anyhow::bail!("path does not exist: {}", path.display());
    }
    let canonical_path = path
        .canonicalize()
        .with_context(|| format!("failed to canonicalize {}", path.display()))?;
    if !canonical_path.is_dir() {
        anyhow::bail!("path is not a directory: {}", canonical_path.display());
    }
    #[cfg(target_os = "windows")]
    {
        open_directory_with_windows_shell(&canonical_path)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let launcher = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        let mut command = Command::new(launcher);
        command.arg(&canonical_path);
        configure_background_command(&mut command);
        let child = command.spawn().with_context(|| {
            format!(
                "failed to start {launcher} for {}",
                canonical_path.display()
            )
        })?;
        observe_desktop_launcher(child, &canonical_path)
    }
}

#[cfg(not(target_os = "windows"))]
fn observe_desktop_launcher(mut child: std::process::Child, path: &Path) -> Result<()> {
    for _ in 0..200 {
        if let Some(status) = child.try_wait().with_context(|| {
            format!(
                "failed to observe the file manager launcher for {}",
                path.display()
            )
        })? {
            if status.success() {
                return Ok(());
            }
            anyhow::bail!(
                "file manager launcher for {} exited with {status}",
                path.display()
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(target_os = "windows")]
fn open_directory_with_windows_shell(path: &Path) -> Result<()> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let shell_path = windows_shell_compatible_path(path);
    let operation = "open\0".encode_utf16().collect::<Vec<_>>();
    let target = shell_path
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if result as isize <= 32 {
        anyhow::bail!(
            "Windows shell could not open {} (ShellExecute result {})",
            path.display(),
            result as isize
        );
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn windows_shell_compatible_path(path: &Path) -> String {
    let path = path.display().to_string().replace('/', "\\");
    if let Some(unc) = path.strip_prefix("\\\\?\\UNC\\") {
        format!("\\\\{unc}")
    } else if let Some(local) = path.strip_prefix("\\\\?\\") {
        local.to_string()
    } else {
        path
    }
}

pub fn directory_size(path: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    entries
        .filter_map(|entry| entry.ok())
        .map(|entry| {
            let path = entry.path();
            let Ok(metadata) = entry.metadata() else {
                return 0;
            };
            if metadata.is_dir() {
                directory_size(&path)
            } else if metadata.is_file() {
                metadata.len()
            } else {
                0
            }
        })
        .sum()
}

pub fn clear_directory_contents(path: &Path) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    for entry in std::fs::read_dir(path)? {
        let path = entry?.path();
        if path.is_dir() {
            std::fs::remove_dir_all(&path)?;
        } else {
            std::fs::remove_file(&path)?;
        }
    }
    Ok(())
}

pub fn portable_marker_exists_next_to_executable() -> bool {
    portable_data_root().is_some()
}

pub fn portable_data_root_for_executable(executable: &Path) -> Option<PathBuf> {
    let directory = executable.parent()?;
    directory
        .join("portable")
        .is_file()
        .then(|| directory.join("data"))
}

fn portable_data_root() -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?;
    portable_data_root_for_executable(&executable)
}

fn configured_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
}

fn default_config_dir() -> PathBuf {
    if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home_directory().join("AppData").join("Roaming"))
            .join("lyrics-generator")
    } else if cfg!(target_os = "macos") {
        home_directory()
            .join("Library")
            .join("Application Support")
            .join("lyrics-generator")
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home_directory().join(".config"))
            .join("lyrics-generator")
    }
}

fn default_state_dir() -> PathBuf {
    if cfg!(target_os = "windows") {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home_directory().join("AppData").join("Local"))
            .join("lyrics-generator")
    } else if cfg!(target_os = "macos") {
        home_directory()
            .join("Library")
            .join("Application Support")
            .join("lyrics-generator")
    } else {
        std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home_directory().join(".local").join("state"))
            .join("lyrics-generator")
    }
}

fn default_data_dir() -> PathBuf {
    if cfg!(target_os = "windows") {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home_directory().join("AppData").join("Local"))
            .join("lyrics-generator")
    } else if cfg!(target_os = "macos") {
        home_directory()
            .join("Library")
            .join("Application Support")
            .join("lyrics-generator")
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home_directory().join(".local").join("share"))
            .join("lyrics-generator")
    }
}

fn default_cache_dir() -> PathBuf {
    if cfg!(target_os = "windows") {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home_directory().join("AppData").join("Local"))
            .join("lyrics-generator")
            .join("cache")
    } else if cfg!(target_os = "macos") {
        home_directory()
            .join("Library")
            .join("Caches")
            .join("lyrics-generator")
    } else {
        std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home_directory().join(".cache"))
            .join("lyrics-generator")
    }
}

fn default_logs_dir(state_dir: &Path) -> PathBuf {
    if cfg!(target_os = "windows") {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home_directory().join("AppData").join("Local"))
            .join("lyrics-generator")
            .join("logs")
    } else if cfg!(target_os = "macos") {
        home_directory()
            .join("Library")
            .join("Logs")
            .join("lyrics-generator")
    } else {
        state_dir.join("logs")
    }
}

fn home_directory() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn mark_backup_excluded(path: &Path) {
    let marker = path.join("CACHEDIR.TAG");
    if !marker.exists() {
        let _ = std::fs::write(
            marker,
            "Signature: 8a477f597d28d172789f06886806bc55\n# This directory contains application cache data that can be restored.\n",
        );
    }
    #[cfg(target_os = "macos")]
    {
        let binary_plist_hex = "62706c69737430305f1011636f6d2e6170706c652e6261636b75706408000000000000010100000000000000010000000000000000000000000000001c";
        let _ = std::process::Command::new("xattr")
            .arg("-wx")
            .arg("com.apple.metadata:com_apple_backup_excludeItem")
            .arg(binary_plist_hex)
            .arg(path)
            .status();
    }
}

pub fn open_url(url: &str) -> Result<()> {
    let mut command = if cfg!(target_os = "macos") {
        let mut command = Command::new("open");
        command.arg(url);
        command
    } else if cfg!(target_os = "windows") {
        let mut command = Command::new("rundll32");
        command.args(["url.dll,FileProtocolHandler", url]);
        command
    } else {
        let mut command = Command::new("xdg-open");
        command.arg(url);
        command
    };
    configure_background_command(&mut command);
    command
        .spawn()
        .map(|_| ())
        .with_context(|| format!("failed to open URL {url}"))
}
