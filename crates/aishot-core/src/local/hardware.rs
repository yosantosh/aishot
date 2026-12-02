//! What this machine can run locally: GPU vendor and memory, system RAM, Apple Silicon.
//!
//! Every probe has a short timeout and fails soft: an unknown value means "assume small".

use std::time::Duration;

use serde::Serialize;

use crate::process;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
    Apple,
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Gpu {
    pub vendor: GpuVendor,
    pub name: String,
    /// Dedicated memory in MB (0 if unknown or shared).
    pub vram_mb: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Hardware {
    pub ram_mb: u64,
    pub gpus: Vec<Gpu>,
    /// Apple Silicon: the GPU shares system RAM, so most of it is usable for models.
    pub unified_memory: bool,
}

impl Hardware {
    /// Memory a model can use, in MB. Discrete GPU: its VRAM. Apple Silicon: about two thirds of
    /// RAM (macOS keeps the rest for the system). CPU only: half of RAM, so the PC stays usable.
    pub fn model_budget_mb(&self) -> u64 {
        if self.unified_memory {
            return self.ram_mb * 2 / 3;
        }
        let best_vram = self
            .gpus
            .iter()
            .filter(|g| matches!(g.vendor, GpuVendor::Nvidia | GpuVendor::Amd))
            .map(|g| g.vram_mb)
            .max()
            .unwrap_or(0);
        if best_vram >= 4_000 {
            best_vram
        } else {
            self.ram_mb / 2
        }
    }

    /// True if answers will come from the CPU, which is slow for vision models.
    pub fn cpu_only(&self) -> bool {
        !self.unified_memory
            && !self.gpus.iter().any(|g| {
                matches!(g.vendor, GpuVendor::Nvidia | GpuVendor::Amd) && g.vram_mb >= 4_000
            })
    }
}

const PROBE_TIMEOUT: Duration = Duration::from_secs(4);

/// Probe the current machine. Takes well under a second on a normal PC.
pub async fn probe() -> Hardware {
    let ram_mb = ram_mb().await;
    let unified_memory = cfg!(all(target_os = "macos", target_arch = "aarch64"));
    let mut gpus = nvidia_gpus().await;
    if gpus.is_empty() {
        gpus = os_gpus().await;
    }
    if unified_memory {
        gpus.retain(|g| g.vendor != GpuVendor::Apple);
        gpus.push(Gpu {
            vendor: GpuVendor::Apple,
            name: "Apple Silicon".into(),
            vram_mb: 0,
        });
    }
    Hardware {
        ram_mb,
        gpus,
        unified_memory,
    }
}

/// `nvidia-smi` gives exact VRAM for NVIDIA cards on every OS.
async fn nvidia_gpus() -> Vec<Gpu> {
    let Some(bin) = process::find_binary(&["nvidia-smi"], &[]) else {
        return Vec::new();
    };
    let Ok(out) = process::run_argv(
        &bin,
        &[
            "--query-gpu=name,memory.total",
            "--format=csv,noheader,nounits",
        ],
        PROBE_TIMEOUT,
    )
    .await
    else {
        return Vec::new();
    };
    if !out.ok() {
        return Vec::new();
    }
    parse_nvidia_smi(&out.stdout)
}

pub fn parse_nvidia_smi(text: &str) -> Vec<Gpu> {
    text.lines()
        .filter_map(|l| {
            let (name, mem) = l.rsplit_once(',')?;
            Some(Gpu {
                vendor: GpuVendor::Nvidia,
                name: name.trim().to_string(),
                vram_mb: mem.trim().parse().ok()?,
            })
        })
        .collect()
}

fn vendor_of(name: &str) -> GpuVendor {
    let n = name.to_lowercase();
    if n.contains("nvidia") || n.contains("geforce") || n.contains("rtx") || n.contains("quadro") {
        GpuVendor::Nvidia
    } else if n.contains("amd") || n.contains("radeon") {
        GpuVendor::Amd
    } else if n.contains("intel") {
        GpuVendor::Intel
    } else if n.contains("apple") {
        GpuVendor::Apple
    } else {
        GpuVendor::Other
    }
}

#[cfg(windows)]
async fn os_gpus() -> Vec<Gpu> {
    // AdapterRAM is a 32-bit field and caps at 4 GB, so it is only a lower bound for AMD cards.
    let Ok(out) = process::run_tool(
        &[
            "powershell",
            "-NoProfile",
            "-Command",
            "Get-CimInstance Win32_VideoController | ForEach-Object { \"$($_.Name)|$($_.AdapterRAM)\" }",
        ],
        PROBE_TIMEOUT,
    )
    .await
    else {
        return Vec::new();
    };
    parse_name_bytes(&out.stdout)
}

#[cfg(target_os = "macos")]
async fn os_gpus() -> Vec<Gpu> {
    let Ok(out) =
        process::run_tool(&["system_profiler", "SPDisplaysDataType"], PROBE_TIMEOUT).await
    else {
        return Vec::new();
    };
    out.stdout
        .lines()
        .filter_map(|l| l.trim().strip_prefix("Chipset Model:"))
        .map(|name| Gpu {
            vendor: vendor_of(name),
            name: name.trim().to_string(),
            vram_mb: 0,
        })
        .collect()
}

#[cfg(all(unix, not(target_os = "macos")))]
async fn os_gpus() -> Vec<Gpu> {
    Vec::new()
}

/// Lines of `name|bytes` (Windows video controller list).
pub fn parse_name_bytes(text: &str) -> Vec<Gpu> {
    text.lines()
        .filter_map(|l| {
            let (name, bytes) = l.trim().rsplit_once('|')?;
            let name = name.trim();
            if name.is_empty() {
                return None;
            }
            Some(Gpu {
                vendor: vendor_of(name),
                name: name.to_string(),
                vram_mb: bytes.trim().parse::<u64>().unwrap_or(0) / (1024 * 1024),
            })
        })
        .collect()
}

#[cfg(windows)]
async fn ram_mb() -> u64 {
    let out = process::run_tool(
        &[
            "powershell",
            "-NoProfile",
            "-Command",
            "(Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory",
        ],
        PROBE_TIMEOUT,
    )
    .await;
    out.ok()
        .and_then(|o| o.stdout.trim().parse::<u64>().ok())
        .map(|b| b / (1024 * 1024))
        .unwrap_or(0)
}

#[cfg(target_os = "macos")]
async fn ram_mb() -> u64 {
    let out = process::run_tool(&["sysctl", "-n", "hw.memsize"], PROBE_TIMEOUT).await;
    out.ok()
        .and_then(|o| o.stdout.trim().parse::<u64>().ok())
        .map(|b| b / (1024 * 1024))
        .unwrap_or(0)
}

#[cfg(all(unix, not(target_os = "macos")))]
async fn ram_mb() -> u64 {
    std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|t| {
            t.lines()
                .find_map(|l| l.strip_prefix("MemTotal:"))
                .and_then(|v| v.split_whitespace().next()?.parse::<u64>().ok())
        })
        .map(|kb| kb / 1024)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nvidia_smi() {
        let gpus = parse_nvidia_smi("NVIDIA GeForce RTX 4070, 12282\nNVIDIA A100, 81920\n");
        assert_eq!(gpus.len(), 2);
        assert_eq!(gpus[0].vram_mb, 12282);
        assert_eq!(gpus[0].vendor, GpuVendor::Nvidia);
    }

    #[test]
    fn parses_windows_video_controllers() {
        let gpus = parse_name_bytes(
            "Intel(R) UHD Graphics|1073741824\nAMD Radeon RX 7800 XT|4293918720\n",
        );
        assert_eq!(gpus[0].vendor, GpuVendor::Intel);
        assert_eq!(gpus[1].vendor, GpuVendor::Amd);
        assert_eq!(gpus[1].vram_mb, 4095);
    }

    #[test]
    fn budget_uses_vram_then_unified_memory_then_half_ram() {
        let gpu = Hardware {
            ram_mb: 16_000,
            gpus: vec![Gpu {
                vendor: GpuVendor::Nvidia,
                name: "RTX".into(),
                vram_mb: 12_000,
            }],
            unified_memory: false,
        };
        assert_eq!(gpu.model_budget_mb(), 12_000);
        assert!(!gpu.cpu_only());
        let mac = Hardware {
            ram_mb: 24_000,
            gpus: vec![],
            unified_memory: true,
        };
        assert_eq!(mac.model_budget_mb(), 16_000);
        let laptop = Hardware {
            ram_mb: 8_000,
            gpus: vec![Gpu {
                vendor: GpuVendor::Intel,
                name: "UHD".into(),
                vram_mb: 1_000,
            }],
            unified_memory: false,
        };
        assert_eq!(laptop.model_budget_mb(), 4_000);
        assert!(laptop.cpu_only());
    }
}
