//! llama.cpp: a lighter local engine than Ollama (no background service, one process per model).
//!
//! AIShot installs `llama-server` with the official package manager route (docs/install.md in
//! ggml-org/llama.cpp), downloads GGUF files itself from Hugging Face with a SHA-256 check, and
//! starts `llama-server -m model.gguf --mmproj mmproj.gguf` on a random localhost port with a
//! random API key. Answers go through its OpenAI-compatible `/v1/chat/completions`, which accepts
//! images when an mmproj file is loaded (docs/multimodal.md).

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use futures_util::StreamExt;
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;

use crate::cli_registry::{InstallMethod, Os};
use crate::error::{AiError, AiResult, ErrorKind};
use crate::process;
use crate::providers::Cancel;

use super::ollama::PullProgress;

/// Official install routes (llama.cpp docs/install.md, checked 2026-12-02).
pub const INSTALL_WINDOWS: &[InstallMethod] = &[InstallMethod {
    label: "winget",
    requires: "winget",
    argv: &[
        "winget",
        "install",
        "--id",
        "ggml.llamacpp",
        "-e",
        "--accept-source-agreements",
        "--accept-package-agreements",
    ],
}];
pub const INSTALL_MACOS: &[InstallMethod] = &[InstallMethod {
    label: "Homebrew",
    requires: "brew",
    argv: &["brew", "install", "llama.cpp"],
}];
pub const INSTALL_LINUX: &[InstallMethod] = &[InstallMethod {
    label: "Homebrew",
    requires: "brew",
    argv: &["brew", "install", "llama.cpp"],
}];

pub fn install_methods(os: Os) -> &'static [InstallMethod] {
    match os {
        Os::Windows => INSTALL_WINDOWS,
        Os::MacOs => INSTALL_MACOS,
        Os::Linux => INSTALL_LINUX,
    }
}

/// One GGUF file on Hugging Face, pinned by its SHA-256 (the LFS object id).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct GgufFile {
    pub file: &'static str,
    pub sha256: &'static str,
    pub bytes: u64,
}

/// A vision model for llama.cpp: weights plus the multimodal projector.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct GgufModel {
    pub id: &'static str,
    pub name: &'static str,
    /// Hugging Face repository (only `ggml-org`, the llama.cpp maintainers).
    pub repo: &'static str,
    pub weights: GgufFile,
    pub mmproj: GgufFile,
    pub note: &'static str,
}

impl GgufModel {
    pub fn download_bytes(&self) -> u64 {
        self.weights.bytes + self.mmproj.bytes
    }

    /// Memory needed to run: both files plus about 1.5 GB for context and the image encoder.
    pub fn needs_mb(&self) -> u64 {
        self.download_bytes() / (1024 * 1024) + 1_536
    }
}

/// Vision models from the ggml-org multimodal collection, smallest first.
/// Sizes and SHA-256 hashes (LFS object ids) from the Hugging Face API, checked 2026-12-02.
/// Every file is pinned; a download that doesn't match is deleted.
pub const CATALOG: &[GgufModel] = &[
    GgufModel {
        id: "smolvlm2-2.2b",
        name: "SmolVLM2 2.2B",
        repo: "ggml-org/SmolVLM2-2.2B-Instruct-GGUF",
        weights: GgufFile {
            file: "SmolVLM2-2.2B-Instruct-Q4_K_M.gguf",
            sha256: "0cf76814555b8665149075b74ab6b5c1d428ea1d3d01c1918c12012e8d7c9f58",
            bytes: 1_112_602_656,
        },
        mmproj: GgufFile {
            file: "mmproj-SmolVLM2-2.2B-Instruct-Q8_0.gguf",
            sha256: "ae07ea1facd07dd3230c4483b63e8cda96c6944ad2481f33d531f79e892dd024",
            bytes: 592_523_200,
        },
        note: "Smallest. Runs on almost any PC, good for words and short questions.",
    },
    GgufModel {
        id: "gemma-4-e2b",
        name: "Gemma 4 E2B",
        repo: "ggml-org/gemma-4-E2B-it-GGUF",
        weights: GgufFile {
            file: "gemma-4-E2B-it-Q4_0.gguf",
            sha256: "8e30dff3ac4c8434c49a7036fa15564bdbb6044e42bf04550bf1a096ad7e6a52",
            bytes: 2_841_481_184,
        },
        mmproj: GgufFile {
            file: "mmproj-gemma-4-E2B-it-Q8_0.gguf",
            sha256: "042cc2561806cd3b5cb5efb25cab76911e3100c43cc09d854904f921924b1429",
            bytes: 557_368_096,
        },
        note: "Good quality for its size. Fine on laptops.",
    },
    GgufModel {
        id: "gemma-4-e4b",
        name: "Gemma 4 E4B",
        repo: "ggml-org/gemma-4-E4B-it-GGUF",
        weights: GgufFile {
            file: "gemma-4-E4B-it-Q4_0.gguf",
            sha256: "a555b900214b477d8880e7832e0b8925e139b0159640036b09fe472b6f2097f2",
            bytes: 4_590_807_392,
        },
        mmproj: GgufFile {
            file: "mmproj-gemma-4-E4B-it-Q8_0.gguf",
            sha256: "9257f21a0f5358204b4a612cff83fad2e56412f4f607f0049331ce60c0cf9d34",
            bytes: 559_874_848,
        },
        note: "Clear step up in quality. Needs about 6 GB of GPU memory.",
    },
    GgufModel {
        id: "qwen2.5-vl-7b",
        name: "Qwen2.5-VL 7B",
        repo: "ggml-org/Qwen2.5-VL-7B-Instruct-GGUF",
        weights: GgufFile {
            file: "Qwen2.5-VL-7B-Instruct-Q4_K_M.gguf",
            sha256: "9258bf05b12686d097ff3b6b18d968ab393649780aa2b3cd67fec43d50554392",
            bytes: 4_683_072_032,
        },
        mmproj: GgufFile {
            file: "mmproj-Qwen2.5-VL-7B-Instruct-Q8_0.gguf",
            sha256: "2ddb555391bae966e412deab9e07b58afa18bcc06930ba0f1c78a3695ab9e506",
            bytes: 853_119_712,
        },
        note: "Strong at reading text, tables, and charts in screenshots.",
    },
    GgufModel {
        id: "gemma-4-26b-a4b",
        name: "Gemma 4 26B A4B",
        repo: "ggml-org/gemma-4-26B-A4B-it-GGUF",
        weights: GgufFile {
            file: "gemma-4-26B-A4B-it-Q4_0.gguf",
            sha256: "d208665ab1cd3a69f7a9a4bc59430e8448c8093d9b06334f566ac59d6d504a03",
            bytes: 14_618_145_824,
        },
        mmproj: GgufFile {
            file: "mmproj-gemma-4-26B-A4B-it-Q8_0.gguf",
            sha256: "cc4e855736da450bf1e162d8cccfe0ad685727d0c9e04ef7dd8d884f3121039b",
            bytes: 806_408_320,
        },
        note: "Best quality here that still answers quickly. Needs a 16 GB GPU or a 24 GB Mac.",
    },
];

pub fn find(id: &str) -> Option<&'static GgufModel> {
    CATALOG.iter().find(|m| m.id == id)
}

/// Catalog models that fit `budget_mb` (see `Hardware::model_budget_mb`), smallest first.
pub fn fitting(budget_mb: u64) -> Vec<&'static GgufModel> {
    CATALOG
        .iter()
        .filter(|m| m.needs_mb() <= budget_mb)
        .collect()
}

/// Where AIShot keeps llama.cpp models: `<data dir>/models/llamacpp/<id>/`.
pub fn models_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("models").join("llamacpp")
}

pub fn model_paths(data_dir: &Path, m: &GgufModel) -> (PathBuf, PathBuf) {
    let dir = models_dir(data_dir).join(m.id);
    (dir.join(m.weights.file), dir.join(m.mmproj.file))
}

pub fn is_downloaded(data_dir: &Path, m: &GgufModel) -> bool {
    let (w, p) = model_paths(data_dir, m);
    let size_ok = |path: &Path, f: &GgufFile| {
        std::fs::metadata(path)
            .is_ok_and(|md| f.bytes == 0 || within_one_percent(md.len(), f.bytes))
    };
    size_ok(&w, &m.weights) && size_ok(&p, &m.mmproj)
}

fn within_one_percent(actual: u64, expected: u64) -> bool {
    let diff = actual.abs_diff(expected);
    diff <= expected / 100
}

pub fn server_binary() -> Option<PathBuf> {
    process::find_binary(
        &["llama-server"],
        &["AppData/Local/Microsoft/WinGet/Links", ".local/bin"],
    )
}

/// Download one model (weights then projector) into the AIShot models folder. Files are written
/// to `*.part`, checked (SHA-256 when pinned, size otherwise), then renamed, so a failed or
/// cancelled download never leaves a half file that looks complete.
pub async fn download(
    data_dir: &Path,
    m: &GgufModel,
    progress: mpsc::UnboundedSender<PullProgress>,
    cancel: Cancel,
) -> AiResult<()> {
    if !m.repo.starts_with("ggml-org/") {
        return Err(AiError::new(
            ErrorKind::Config,
            "Only models published by the llama.cpp team are offered.",
            "",
        ));
    }
    let (w, p) = model_paths(data_dir, m);
    if let Some(dir) = w.parent() {
        crate::security::fs::create_private_dir(dir).map_err(io_err)?;
    }
    let total = m.download_bytes();
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .https_only(true)
        .build()
        .map_err(|e| {
            AiError::new(ErrorKind::Internal, "Couldn't start the download.", "")
                .with_detail(e.to_string())
        })?;
    let mut done_before = 0;
    for (file, dest) in [(&m.weights, &w), (&m.mmproj, &p)] {
        if dest.exists()
            && within_one_percent(
                std::fs::metadata(dest).map(|md| md.len()).unwrap_or(0),
                file.bytes,
            )
        {
            done_before += file.bytes;
            continue;
        }
        let url = format!(
            "https://huggingface.co/{}/resolve/main/{}",
            m.repo, file.file
        );
        fetch_file(
            &client,
            &url,
            file,
            dest,
            done_before,
            total,
            &progress,
            cancel.clone(),
        )
        .await?;
        done_before += file.bytes;
    }
    let _ = progress.send(PullProgress {
        status: "success".into(),
        completed: total,
        total,
        done: true,
    });
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn fetch_file(
    client: &reqwest::Client,
    url: &str,
    file: &GgufFile,
    dest: &Path,
    offset: u64,
    total: u64,
    progress: &mpsc::UnboundedSender<PullProgress>,
    mut cancel: Cancel,
) -> AiResult<()> {
    let part = dest.with_extension("gguf.part");
    let resp = client.get(url).send().await.map_err(net_err)?;
    if !resp.status().is_success() {
        return Err(AiError::new(
            ErrorKind::ModelUnavailable,
            format!("Couldn't download {}.", file.file),
            "Check your connection and try again.",
        )
        .with_detail(format!("HTTP {}", resp.status().as_u16())));
    }
    let mut out = tokio::fs::File::create(&part).await.map_err(io_err)?;
    let mut hasher = Sha256::new();
    let mut written: u64 = 0;
    // Hard stop at 10% over the expected size, so a wrong or hostile file can't fill the disk.
    let cap = file.bytes + file.bytes / 10 + 1024 * 1024;
    let mut stream = resp.bytes_stream();
    loop {
        let next = tokio::select! {
            _ = cancel.cancelled() => {
                drop(out);
                let _ = tokio::fs::remove_file(&part).await;
                return Err(AiError::cancelled());
            }
            n = tokio::time::timeout(Duration::from_secs(60), stream.next()) => n,
        };
        let chunk = match next {
            Err(_) => {
                return Err(AiError::new(
                    ErrorKind::Timeout,
                    "The download stalled.",
                    "Check your connection and retry.",
                ))
            }
            Ok(None) => break,
            Ok(Some(Err(e))) => return Err(net_err(e)),
            Ok(Some(Ok(c))) => c,
        };
        written += chunk.len() as u64;
        if written > cap {
            drop(out);
            let _ = tokio::fs::remove_file(&part).await;
            return Err(AiError::new(
                ErrorKind::InvalidResponse,
                "The download is larger than expected.",
                "Try again later.",
            ));
        }
        hasher.update(&chunk);
        out.write_all(&chunk).await.map_err(io_err)?;
        let _ = progress.send(PullProgress {
            status: format!("downloading {}", file.file),
            completed: offset + written,
            total,
            done: false,
        });
    }
    out.flush().await.map_err(io_err)?;
    drop(out);
    let digest = hex::encode(hasher.finalize());
    let size_ok = file.bytes == 0 || within_one_percent(written, file.bytes);
    let hash_ok = file.sha256.is_empty() || digest.eq_ignore_ascii_case(file.sha256);
    if !size_ok || !hash_ok {
        let _ = tokio::fs::remove_file(&part).await;
        return Err(AiError::new(
            ErrorKind::InvalidResponse,
            format!("{} didn't match its checksum.", file.file),
            "The file was removed. Try the download again.",
        ));
    }
    tokio::fs::rename(&part, dest).await.map_err(io_err)
}

/// Delete a downloaded model's folder.
pub fn delete(data_dir: &Path, m: &GgufModel) -> AiResult<()> {
    let dir = models_dir(data_dir).join(m.id);
    match std::fs::remove_dir_all(&dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io_err(e)),
    }
}

/// A running `llama-server`. Stopping or dropping it kills the process.
pub struct Server {
    child: tokio::process::Child,
    pub port: u16,
    /// Random key the server requires; pass it as the API key of the OpenAI-compatible provider.
    pub api_key: String,
    pub model_id: &'static str,
}

impl Server {
    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}/v1", self.port)
    }

    pub async fn stop(mut self) {
        let _ = self.child.kill().await;
    }
}

/// argv for `llama-server` (without the program). Listens on loopback only, requires a key,
/// never downloads anything itself (`--offline`).
pub fn server_args(weights: &Path, mmproj: &Path, port: u16, api_key: &str) -> Vec<String> {
    vec![
        "-m".into(),
        weights.display().to_string(),
        "--mmproj".into(),
        mmproj.display().to_string(),
        "--host".into(),
        "127.0.0.1".into(),
        "--port".into(),
        port.to_string(),
        "--api-key".into(),
        api_key.into(),
        "--offline".into(),
        "-ngl".into(),
        "auto".into(),
        "-c".into(),
        "8192".into(),
    ]
}

/// Start `llama-server` for a downloaded model and wait until it reports healthy (up to 90 s,
/// since large models take a while to load).
pub async fn start(data_dir: &Path, m: &'static GgufModel) -> AiResult<Server> {
    let bin = server_binary().ok_or_else(|| {
        AiError::new(
            ErrorKind::NotInstalled,
            "llama.cpp is not installed.",
            "Click Install next to llama.cpp.",
        )
    })?;
    if !is_downloaded(data_dir, m) {
        return Err(AiError::new(
            ErrorKind::ModelUnavailable,
            format!("{} is not downloaded yet.", m.name),
            "Click Download next to the model.",
        ));
    }
    let (w, p) = model_paths(data_dir, m);
    let port = free_port().map_err(io_err)?;
    let api_key = format!("{}", uuid::Uuid::new_v4().simple());
    let mut cmd = process::command(&bin);
    cmd.args(server_args(&w, &p, port, &api_key))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let child = cmd.spawn().map_err(|e| {
        AiError::new(
            ErrorKind::Internal,
            "Couldn't start llama.cpp.",
            "Reinstall llama.cpp, then retry.",
        )
        .with_detail(e.to_string())
    })?;
    let server = Server {
        child,
        port,
        api_key,
        model_id: m.id,
    };
    let health = format!("http://127.0.0.1:{port}/health");
    let client = reqwest::Client::new();
    for _ in 0..180 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        if let Ok(r) = client
            .get(&health)
            .timeout(Duration::from_secs(2))
            .send()
            .await
        {
            if r.status().is_success() {
                return Ok(server);
            }
        }
    }
    server.stop().await;
    Err(AiError::new(
        ErrorKind::Timeout,
        format!("{} took too long to load.", m.name),
        "Pick a smaller model, or close other apps using the GPU.",
    ))
}

fn free_port() -> std::io::Result<u16> {
    Ok(std::net::TcpListener::bind(("127.0.0.1", 0))?
        .local_addr()?
        .port())
}

fn io_err(e: std::io::Error) -> AiError {
    AiError::new(
        ErrorKind::Internal,
        "Couldn't write the model file.",
        "Check free disk space.",
    )
    .with_detail(e.to_string())
}

fn net_err(e: reqwest::Error) -> AiError {
    AiError::new(
        ErrorKind::Network,
        "The download failed.",
        "Check your connection and retry.",
    )
    .with_detail(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_is_sorted_and_only_from_ggml_org() {
        assert!(CATALOG
            .windows(2)
            .all(|w| w[0].download_bytes() <= w[1].download_bytes()));
        assert!(CATALOG.iter().all(|m| m.repo.starts_with("ggml-org/")));
        assert!(CATALOG.iter().all(|m| m.mmproj.file.starts_with("mmproj-")));
    }

    #[test]
    fn fitting_respects_memory_budget() {
        assert!(fitting(1_000).is_empty());
        let small = fitting(4_000);
        assert_eq!(small.first().unwrap().id, "smolvlm2-2.2b");
        assert!(fitting(32_000).iter().any(|m| m.id == "gemma-4-26b-a4b"));
    }

    #[test]
    fn server_listens_on_loopback_with_a_key_and_offline() {
        let a = server_args(Path::new("w.gguf"), Path::new("p.gguf"), 4000, "k");
        let host = a.iter().position(|x| x == "--host").unwrap();
        assert_eq!(a[host + 1], "127.0.0.1");
        assert!(a.contains(&"--api-key".to_string()));
        assert!(a.contains(&"--offline".to_string()));
        assert!(a.contains(&"--mmproj".to_string()));
    }

    #[test]
    fn download_state_is_based_on_file_sizes() {
        let d = tempfile::tempdir().unwrap();
        let m = GgufModel {
            id: "t",
            name: "T",
            repo: "ggml-org/t",
            weights: GgufFile {
                file: "w.gguf",
                sha256: "",
                bytes: 100,
            },
            mmproj: GgufFile {
                file: "mmproj-w.gguf",
                sha256: "",
                bytes: 10,
            },
            note: "",
        };
        assert!(!is_downloaded(d.path(), &m));
        let (w, p) = model_paths(d.path(), &m);
        std::fs::create_dir_all(w.parent().unwrap()).unwrap();
        std::fs::write(&w, vec![0; 100]).unwrap();
        std::fs::write(&p, vec![0; 10]).unwrap();
        assert!(is_downloaded(d.path(), &m));
        delete(d.path(), &m).unwrap();
        assert!(!is_downloaded(d.path(), &m));
    }

    #[test]
    fn every_os_has_an_installer() {
        for os in [Os::Windows, Os::MacOs, Os::Linux] {
            assert!(!install_methods(os).is_empty());
        }
    }
}
