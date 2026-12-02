use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JsonSidecarSpec {
    pub executable: PathBuf,
    pub arguments: Vec<String>,
    pub working_directory: Option<PathBuf>,
}

impl JsonSidecarSpec {
    pub fn invoke(&self, input: &serde_json::Value) -> Result<serde_json::Value> {
        let mut command = Command::new(&self.executable);
        command
            .args(&self.arguments)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(directory) = &self.working_directory {
            command.current_dir(directory);
        }
        let mut child = command
            .spawn()
            .with_context(|| format!("failed to start sidecar {}", self.executable.display()))?;
        let input_bytes = serde_json::to_vec(input)?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(&input_bytes)?;
        }
        let output = child.wait_with_output()?;
        if !output.status.success() {
            bail!(
                "sidecar exited with {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            );
        }
        serde_json::from_slice(&output.stdout).context("sidecar did not return valid JSON")
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum HardwareBackend {
    VulkanGpu,
    MetalGpu,
    DirectXGpu,
    Cpu,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HardwareProfile {
    pub preferred_backend: HardwareBackend,
    pub gpu_name: Option<String>,
    pub system_memory_bytes: Option<u64>,
}

pub fn detect_hardware() -> HardwareProfile {
    let backend = if std::env::var_os("CUDA_VISIBLE_DEVICES").is_some() || PathBuf::from("/dev/dri").exists() {
        if cfg!(target_os = "macos") {
            HardwareBackend::MetalGpu
        } else if cfg!(target_os = "windows") {
            HardwareBackend::DirectXGpu
        } else {
            HardwareBackend::VulkanGpu
        }
    } else {
        HardwareBackend::Cpu
    };
    HardwareProfile {
        preferred_backend: backend,
        gpu_name: std::env::var("LYRICS_GPU_NAME").ok(),
        system_memory_bytes: None,
    }
}
