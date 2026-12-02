//! Local models: detect what this machine can run, then run vision models with either engine:
//! - Ollama: a background service with its own model library (`ollama.rs`).
//! - llama.cpp: no service; AIShot downloads GGUF files and starts `llama-server` (`llamacpp.rs`).

pub mod catalog;
pub mod hardware;
pub mod llamacpp;
pub mod ollama;

pub use catalog::{recommend, LocalModel, Recommendation, CATALOG};
pub use hardware::{probe, Gpu, GpuVendor, Hardware};
pub use ollama::{Ollama, PullProgress};
