//! Curated local vision models offered in Settings, and which of them fit this machine.
//!
//! Sizes are the Ollama download sizes from ollama.com/library (checked 2026-12-02). A model needs
//! roughly its file size plus about 1.5 GB for the context and image encoder.

use serde::Serialize;

use super::hardware::Hardware;

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct LocalModel {
    /// Ollama model name with tag, e.g. `lfm3-vl:2b`.
    pub id: &'static str,
    pub name: &'static str,
    pub download_gb: f32,
    /// Short reason shown in Settings.
    pub note: &'static str,
}

impl LocalModel {
    pub fn needs_mb(&self) -> u64 {
        (self.download_gb * 1024.0) as u64 + 1_536
    }
}

/// Ordered from smallest to largest. All read images.
pub const CATALOG: &[LocalModel] = &[
    LocalModel {
        id: "lfm3-vl:2b",
        name: "LFM3-VL 2B",
        download_gb: 1.5,
        note: "Smallest. Fast on almost any PC, good for words and short questions.",
    },
    LocalModel {
        id: "bonsai-2:9b",
        name: "Bonsai 2 9B",
        download_gb: 3.2,
        note: "Small download for its size. Good balance on laptops.",
    },
    LocalModel {
        id: "mimo-v2.6:9b",
        name: "MiMo V2.6 9B",
        download_gb: 6.6,
        note: "Strong at code and errors on screen. Needs an 8 GB GPU.",
    },
    LocalModel {
        id: "inkling-2-mini:26b-a5b",
        name: "Inkling 2 Mini",
        download_gb: 9.0,
        note: "Best quality that still answers quickly. Needs a 12 GB GPU or a 16 GB Mac.",
    },
    LocalModel {
        id: "qwen3.8:27b",
        name: "Qwen 3.8 27B",
        download_gb: 18.0,
        note: "Highest quality. Needs a 24 GB GPU or a 32 GB Mac.",
    },
];

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Recommendation {
    /// Models that fit, smallest first; the last one is the best fit.
    pub fits: Vec<LocalModel>,
    pub best: Option<LocalModel>,
    /// Why local models are hidden or slow, if they are.
    pub warning: Option<String>,
}

/// Which catalog models this machine can run.
pub fn recommend(hw: &Hardware) -> Recommendation {
    let budget = hw.model_budget_mb();
    let fits: Vec<LocalModel> = CATALOG
        .iter()
        .copied()
        .filter(|m| m.needs_mb() <= budget)
        .collect();
    let best = fits.last().copied();
    let warning = if fits.is_empty() {
        Some(format!(
            "This PC has about {:.1} GB available for models, which is not enough for a local vision model. Use a cloud provider instead.",
            budget as f32 / 1024.0
        ))
    } else if hw.cpu_only() {
        Some("No supported GPU found. Local models will run on the CPU and answers may take 10 seconds or more.".into())
    } else {
        None
    };
    Recommendation {
        fits,
        best,
        warning,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::hardware::{Gpu, GpuVendor};

    fn nvidia(vram_mb: u64) -> Hardware {
        Hardware {
            ram_mb: 32_000,
            gpus: vec![Gpu {
                vendor: GpuVendor::Nvidia,
                name: "RTX".into(),
                vram_mb,
            }],
            unified_memory: false,
        }
    }

    #[test]
    fn catalog_is_sorted_by_size() {
        assert!(CATALOG
            .windows(2)
            .all(|w| w[0].download_gb <= w[1].download_gb));
    }

    #[test]
    fn bigger_gpu_gets_bigger_best_model() {
        let small = recommend(&nvidia(8_192)).best.unwrap();
        let big = recommend(&nvidia(24_576)).best.unwrap();
        assert!(big.download_gb > small.download_gb);
        assert_eq!(big.id, "qwen3.8:27b");
        assert!(recommend(&nvidia(24_576)).warning.is_none());
    }

    #[test]
    fn weak_pc_gets_a_clear_warning() {
        let hw = Hardware {
            ram_mb: 4_000,
            gpus: vec![],
            unified_memory: false,
        };
        let r = recommend(&hw);
        assert!(r.fits.is_empty() && r.best.is_none());
        assert!(r.warning.unwrap().contains("cloud provider"));
    }

    #[test]
    fn cpu_only_pc_is_warned_about_speed() {
        let hw = Hardware {
            ram_mb: 16_000,
            gpus: vec![],
            unified_memory: false,
        };
        let r = recommend(&hw);
        assert!(!r.fits.is_empty());
        assert!(r.warning.unwrap().contains("CPU"));
    }
}
