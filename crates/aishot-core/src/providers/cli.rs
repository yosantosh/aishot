//! CLI-agent providers. One generic runner; per-CLI differences are argv builders + line parsers.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use super::stream::{self, LineResult};
use super::{Cancel, EventSink, ModelInfo, Provider, TurnEvent, TurnOutput, TurnRequest};
use crate::cli_registry::{spec, CliId};
use crate::error::{AiError, AiResult, ErrorKind};
use crate::process;

/// No output at all for this long = the CLI is stuck (login prompt, update prompt, ...)
const IDLE_TIMEOUT: Duration = Duration::from_secs(90);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(600);

pub struct CliProvider {
    pub id: CliId,
}

impl CliProvider {
    pub fn new(id: CliId) -> Self {
        Self { id }
    }

    fn binary(&self) -> AiResult<PathBuf> {
        let s = spec(self.id);
        process::find_binary(s.binaries, s.extra_dirs).ok_or_else(|| {
            AiError::new(
                ErrorKind::NotInstalled,
                format!("{} is not installed.", s.display_name),
                "Click Install in Settings → Providers.",
            )
        })
    }
}

/// argv (without the program) + optional stdin payload for one turn.
pub fn build_invocation(id: CliId, req: &TurnRequest) -> (Vec<String>, Option<String>) {
    let images: Vec<&PathBuf> = req.images.iter().filter(|p| p.is_file()).collect();
    let image_note = if images.is_empty() {
        String::new()
    } else {
        let lines: Vec<String> = images
            .iter()
            .enumerate()
            .map(|(i, p)| {
                format!(
                    "- Image {} ({}): {}",
                    i + 1,
                    if i == 0 {
                        "Full Screen"
                    } else {
                        "Selected Area"
                    },
                    p.display()
                )
            })
            .collect();
        format!(
            "First view these image files with your file viewer tool:\n{}\n\n",
            lines.join("\n")
        )
    };
    let mut a: Vec<String> = Vec::new();
    let push = |a: &mut Vec<String>, xs: &[&str]| a.extend(xs.iter().map(|x| x.to_string()));
    match id {
        CliId::ClaudeCode => {
            push(
                &mut a,
                &[
                    "--print",
                    "--input-format",
                    "stream-json",
                    "--output-format",
                    "stream-json",
                    "--verbose",
                    "--include-partial-messages",
                    "--tools",
                    "",
                    "--strict-mcp-config",
                ],
            );
            if !req.model.is_empty() {
                push(&mut a, &["--model", &req.model]);
            }
            push(
                &mut a,
                &[
                    "--system-prompt",
                    if req.system.is_empty() {
                        "You are AIShot, a fast on-screen study assistant. Answer directly and concisely."
                    } else {
                        &req.system
                    },
                ],
            );
            if req.fast {
                push(&mut a, &["--effort", "low"]);
            }
            if !req.resume_id.is_empty() {
                push(&mut a, &["--resume", &req.resume_id]);
            }
            // Images inline as base64 content blocks
            let mut blocks = Vec::new();
            for (i, p) in images.iter().enumerate() {
                if let Ok(bytes) = std::fs::read(p) {
                    blocks.push(json!({"type":"text","text": if i == 0 { "Image 1 (Full Screen):" } else { "Image 2 (Selected Area):" }}));
                    blocks.push(json!({"type":"image","source":{"type":"base64","media_type": mime(p),"data": base64::engine::general_purpose::STANDARD.encode(bytes)}}));
                }
            }
            blocks.push(json!({"type":"text","text": req.prompt}));
            let payload = json!({"type":"user","message":{"role":"user","content": blocks}})
                .to_string()
                + "\n";
            (a, Some(payload))
        }
        CliId::Codex => {
            push(&mut a, &["exec"]);
            if !req.resume_id.is_empty() {
                push(&mut a, &["resume"]);
            }
            if req.fast {
                push(
                    &mut a,
                    &[
                        "--ignore-user-config",
                        "-c",
                        "model_reasoning_effort=\"low\"",
                    ],
                );
            }
            push(&mut a, &["--skip-git-repo-check", "--json"]);
            if req.resume_id.is_empty() {
                push(&mut a, &["-s", "read-only"]);
            }
            if !req.model.is_empty() {
                push(&mut a, &["-m", &req.model]);
            }
            for p in &images {
                a.push("-i".into());
                a.push(p.display().to_string());
            }
            a.push("--".into());
            a.push(if req.resume_id.is_empty() {
                "-".into()
            } else {
                req.resume_id.clone()
            });
            (a, Some(req.prompt.clone()))
        }
        CliId::Antigravity => {
            if !req.model.is_empty() {
                a.push(format!("--model={}", req.model));
            }
            push(
                &mut a,
                &[
                    "--input-format=stream-json",
                    "--output-format=stream-json",
                    "--dangerously-skip-permissions",
                    "--disable-slash-commands",
                ],
            );
            let mut dirs: Vec<String> = Vec::new();
            for p in &images {
                if let Some(d) = p.parent() {
                    let d = d.display().to_string();
                    if !dirs.contains(&d) {
                        a.push(format!("--add-dir={d}"));
                        dirs.push(d);
                    }
                }
            }
            if !req.resume_id.is_empty() {
                a.push(format!("--conversation={}", req.resume_id));
            }
            let text = format!("{image_note}{}", req.prompt);
            let payload = json!({"event":"user","message":{"role":"user","content":[{"type":"text","text": text}]}}).to_string() + "\n";
            (a, Some(payload))
        }
        CliId::OpenCode => {
            push(&mut a, &["run", "--format", "json"]);
            if !req.model.is_empty() {
                push(&mut a, &["--model", &req.model]);
            }
            if !req.resume_id.is_empty() {
                push(&mut a, &["--session", &req.resume_id]);
            }
            for p in &images {
                a.push("--file".into());
                a.push(p.display().to_string());
            }
            // Prompt as the final positional argument (opencode run has no stdin prompt mode)
            a.push(req.prompt.clone());
            (a, None)
        }
        CliId::Grok => {
            push(
                &mut a,
                &[
                    "--output-format",
                    "streaming-messages-json",
                    "--include-partial-messages",
                ],
            );
            if !req.model.is_empty() {
                push(&mut a, &["-m", &req.model]);
            }
            for p in &images {
                if let Some(d) = p.parent() {
                    push(&mut a, &["--add-dir", &d.display().to_string()]);
                }
            }
            a.push("-p".into());
            a.push(format!("{image_note}{}", req.prompt));
            (a, None)
        }
        CliId::Copilot => {
            push(&mut a, &["--output-format", "json", "-s", "--no-color"]);
            if !req.model.is_empty() {
                push(&mut a, &["--model", &req.model]);
            }
            for p in &images {
                if let Some(d) = p.parent() {
                    push(&mut a, &["--add-dir", &d.display().to_string()]);
                }
            }
            a.push("-p".into());
            a.push(format!("{image_note}{}", req.prompt));
            (a, None)
        }
    }
}

fn mime(p: &Path) -> &'static str {
    match p
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        _ => "image/png",
    }
}

fn parser(id: CliId) -> fn(&str) -> LineResult {
    match id {
        CliId::ClaudeCode => stream::claude,
        CliId::Codex => stream::codex,
        CliId::Antigravity => stream::antigravity,
        CliId::OpenCode => stream::opencode,
        CliId::Grok => stream::grok,
        CliId::Copilot => stream::copilot,
    }
}

#[async_trait::async_trait]
impl Provider for CliProvider {
    fn id(&self) -> &str {
        self.id.key()
    }

    fn display_name(&self) -> &str {
        spec(self.id).display_name
    }

    async fn list_models(&self) -> AiResult<Vec<ModelInfo>> {
        crate::models::list_cli_models(self.id, &self.binary()?).await
    }

    async fn run_turn(
        &self,
        req: TurnRequest,
        events: EventSink,
        mut cancel: Cancel,
    ) -> AiResult<TurnOutput> {
        let s = spec(self.id);
        let bin = self.binary()?;
        let (args, stdin_payload) = build_invocation(self.id, &req);
        let _ = events.send(TurnEvent::Status(format!(
            "{}{}",
            s.display_name,
            if req.model.is_empty() {
                String::new()
            } else {
                format!(": {}", req.model)
            }
        )));

        let mut cmd = process::command(&bin);
        cmd.args(&args);
        cmd.stdin(if stdin_payload.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());
        // Agent CLIs pick their workspace from the cwd; use an empty scratch dir
        let scratch = std::env::temp_dir().join("aishot-cli");
        let _ = std::fs::create_dir_all(&scratch);
        cmd.current_dir(&scratch);

        let t0 = Instant::now();
        let mut child = cmd.spawn().map_err(|e| {
            AiError::new(
                ErrorKind::NotInstalled,
                format!("{} could not be started.", s.display_name),
                "Reinstall it with Install.",
            )
            .with_detail(e.to_string())
        })?;
        if let (Some(payload), Some(mut pipe)) = (stdin_payload, child.stdin.take()) {
            tokio::spawn(async move {
                let _ = pipe.write_all(payload.as_bytes()).await;
                let _ = pipe.shutdown().await;
            });
        }
        let mut stderr = child.stderr.take().expect("piped");
        let stderr_task = tokio::spawn(async move {
            let mut buf = String::new();
            let _ = stderr.read_to_string(&mut buf).await;
            buf
        });
        let stdout = child.stdout.take().expect("piped");
        let mut lines = BufReader::new(stdout).lines();

        let parse = parser(self.id);
        let mut out = TurnOutput {
            resume_id: req.resume_id.clone(),
            ..Default::default()
        };
        let mut streamed = String::new();
        let mut final_text: Option<String> = None;
        let mut error: Option<String> = None;

        loop {
            if t0.elapsed() > TOTAL_TIMEOUT {
                let _ = child.kill().await;
                return Err(AiError::new(
                    ErrorKind::Timeout,
                    format!("{} took too long.", s.display_name),
                    "Try again or pick a faster model.",
                ));
            }
            tokio::select! {
                _ = cancel.cancelled() => {
                    let _ = child.kill().await;
                    return Err(AiError::cancelled());
                }
                next = tokio::time::timeout(IDLE_TIMEOUT, lines.next_line()) => {
                    match next {
                        Err(_) => {
                            let _ = child.kill().await;
                            return Err(AiError::new(ErrorKind::Timeout, format!("{} stopped responding.", s.display_name), format!("It may be waiting for sign-in; run `{}` once, then retry.", s.login_hint)));
                        }
                        Ok(Ok(Some(line))) => {
                            let line = line.trim();
                            if line.is_empty() { continue; }
                            let r = parse(line);
                            if let Some(id) = r.resume_id { if out.resume_id.is_empty() { out.resume_id = id; } }
                            if let Some(st) = r.status { let _ = events.send(TurnEvent::Status(st)); }
                            if let Some(d) = r.delta {
                                if out.first_token_ms.is_none() { out.first_token_ms = Some(t0.elapsed().as_millis() as u64); }
                                streamed.push_str(&d);
                                let _ = events.send(TurnEvent::Delta(d));
                            }
                            if let Some(t) = r.final_text { final_text = Some(t); }
                            if let Some(e) = r.error {
                                error = Some(e);
                                // auth failures retry forever inside some CLIs: stop now
                                let _ = child.kill().await;
                                break;
                            }
                        }
                        Ok(Ok(None)) => break,
                        Ok(Err(e)) => { error = Some(e.to_string()); break; }
                    }
                }
            }
        }
        let status = child.wait().await.ok();
        let stderr_text = stderr_task.await.unwrap_or_default();
        out.total_ms = t0.elapsed().as_millis() as u64;

        if let Some(e) = error {
            return Err(AiError::classify(
                s.display_name,
                s.login_hint,
                &format!("{e}\n{stderr_text}"),
            ));
        }
        // CLIs that only send the full answer at the end: emit it as one delta
        if streamed.trim().is_empty() {
            if let Some(t) = &final_text {
                if out.first_token_ms.is_none() {
                    out.first_token_ms = Some(out.total_ms);
                }
                let _ = events.send(TurnEvent::Delta(t.clone()));
            }
        }
        out.text = if streamed.trim().is_empty() {
            final_text.unwrap_or_default()
        } else {
            streamed
        };
        out.text = out.text.trim().to_string();
        if out.text.is_empty() {
            let code_ok = status.map(|s| s.success()).unwrap_or(false);
            let raw = if stderr_text.trim().is_empty() {
                format!("no output (exit ok = {code_ok})")
            } else {
                stderr_text
            };
            return Err(AiError::classify(s.display_name, s.login_hint, &raw));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(model: &str) -> TurnRequest {
        TurnRequest {
            model: model.into(),
            prompt: "explain".into(),
            fast: true,
            ..Default::default()
        }
    }

    #[test]
    fn argv_builders() {
        let (a, stdin) = build_invocation(CliId::Codex, &req("gpt-5.6-terra"));
        assert!(a.contains(&"--ignore-user-config".to_string()));
        assert_eq!(a[a.len() - 2..], ["--".to_string(), "-".to_string()]);
        assert_eq!(stdin.as_deref(), Some("explain"));

        let (a, stdin) = build_invocation(CliId::ClaudeCode, &req("haiku"));
        assert!(a.contains(&"--include-partial-messages".to_string()));
        let i = a.iter().position(|x| x == "--tools").unwrap();
        assert_eq!(a[i + 1], "");
        assert!(stdin.unwrap().contains("\"type\":\"user\""));

        let (a, stdin) = build_invocation(CliId::Antigravity, &req("gemini-3.8-flash-low"));
        assert!(a.contains(&"--model=gemini-3.8-flash-low".to_string()));
        assert!(!a.iter().any(|x| x.starts_with("--print=")));
        let payload: serde_json::Value = serde_json::from_str(stdin.unwrap().trim()).unwrap();
        assert!(payload["message"]["content"]
            .as_array()
            .unwrap()
            .iter()
            .all(|b| b["type"] == "text"));

        let (a, _) = build_invocation(CliId::Grok, &req("grok-4.6"));
        assert!(a.contains(&"streaming-messages-json".to_string()));
        assert_eq!(a.last().unwrap(), "explain");
    }
}
