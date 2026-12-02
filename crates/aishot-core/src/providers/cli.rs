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
/// Longest stdout line accepted from a CLI (a whole answer in one JSON event fits easily).
const MAX_LINE_BYTES: usize = 4 * 1024 * 1024;
/// Total answer text kept; anything beyond is dropped with a note.
const MAX_ANSWER_BYTES: usize = 2 * 1024 * 1024;
const MAX_STDERR_BYTES: u64 = 64 * 1024;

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

/// Flags that let an agent CLI act without asking. AIShot only asks questions, so these must
/// never appear in an invocation (enforced by a test).
pub const FORBIDDEN_FLAGS: &[&str] = &[
    "--dangerously-skip-permissions",
    "--dangerously-bypass-approvals-and-sandbox",
    "--yolo",
    "--full-auto",
    "--approve-for-me",
    "--allow-all-tools",
    "--always-approve",
    "--allow-all",
    "--trust-all-tools",
    "--trust",
    "bypassPermissions",
    "danger-full-access",
    "workspace-write",
];

/// The OpenCode agent AIShot runs as.
pub const OPENCODE_AGENT: &str = "aishot";

/// Project config written to the CLI scratch dir. OpenCode appends agent rules after global and
/// project rules and the last match wins, so this deny-all is final: no shell, file reads,
/// edits, web access, MCP tools, subagents, or Code Mode.
pub const OPENCODE_CONFIG: &str = r#"{
  "$schema": "https://opencode.ai/config.json",
  "agents": {
    "aishot": {
      "mode": "primary",
      "description": "AIShot answers from the context it is given. No tools.",
      "permissions": [{ "action": "*", "resource": "*", "effect": "deny" }]
    }
  }
}
"#;

/// The empty working dir agent CLIs run in, with AIShot's tool restrictions written into it.
pub fn prepare_scratch_dir() -> PathBuf {
    let scratch = std::env::temp_dir().join("aishot-cli");
    let _ = std::fs::create_dir_all(&scratch);
    let cfg = scratch.join("opencode.json");
    if std::fs::read_to_string(&cfg).ok().as_deref() != Some(OPENCODE_CONFIG) {
        if let Err(e) = std::fs::write(&cfg, OPENCODE_CONFIG) {
            tracing::warn!("couldn't write the OpenCode restriction config: {e}");
        }
    }
    scratch
}

/// True if `arg` is a forbidden flag, either alone or as `--flag=value` / `value` form.
#[cfg_attr(not(test), allow(dead_code))]
fn is_forbidden(arg: &str) -> bool {
    FORBIDDEN_FLAGS.iter().any(|f| {
        arg == *f
            || arg.starts_with(&format!("{f}="))
            || arg.ends_with(&format!("={f}"))
            || arg.contains("yolo")
    })
}

/// A prompt passed as an argv value must not start with `-`, or the CLI parses it as a flag.
fn argv_prompt(text: String) -> String {
    if text.starts_with('-') {
        format!(" {text}")
    } else {
        text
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
    // Explicit choice wins; otherwise "fast" means low effort. Only CLIs that support an effort
    // flag get one (see `caps::cli_capabilities`).
    let wanted = req
        .effort
        .or(req.fast.then_some(crate::config::Effort::Low));
    let effort =
        wanted.and_then(|e| super::caps::effort_for(&super::caps::cli_capabilities(id), e));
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
            if let Some(e) = effort {
                push(&mut a, &["--effort", e.as_str()]);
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
            // `codex exec [options] [resume <id>] -`: options belong to `exec` and must come
            // before the `resume` subcommand, so the read-only sandbox applies to every turn.
            push(&mut a, &["exec"]);
            if req.fast {
                push(&mut a, &["--ignore-user-config"]);
            }
            if let Some(e) = effort {
                push(
                    &mut a,
                    &["-c", &format!("model_reasoning_effort=\"{}\"", e.as_str())],
                );
            }
            push(
                &mut a,
                &["--skip-git-repo-check", "--json", "-s", "read-only"],
            );
            if !req.model.is_empty() {
                push(&mut a, &["-m", &req.model]);
            }
            // Per the Codex docs, `--sandbox` must come before `resume` and images after it.
            if !req.resume_id.is_empty() {
                push(&mut a, &["resume", &req.resume_id]);
            }
            // `--image=PATH` (one per image): plain `-i` takes several values and would swallow
            // the following `-` as an image path.
            for p in &images {
                a.push(format!("--image={}", p.display()));
            }
            // `--` ends options; `-` = read the prompt from stdin (no argv length limit).
            push(&mut a, &["--", "-"]);
            (a, Some(req.prompt.clone()))
        }
        CliId::Antigravity => {
            if !req.model.is_empty() {
                a.push(format!("--model={}", req.model));
            }
            if let Some(e) = effort {
                a.push(format!("--effort={}", e.as_str()));
            }
            push(
                &mut a,
                // No permission bypass: in headless mode agy soft-denies any tool that needs
                // approval, so the agent can read the added image dir but cannot run commands
                // or write files.
                &[
                    "--input-format=stream-json",
                    "--output-format=stream-json",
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
            // OpenCode's default `build` agent may run shell commands and read any file. AIShot
            // runs its own `aishot` agent (defined in the scratch dir's `opencode.json`, see
            // `OPENCODE_CONFIG`) that denies every tool. Attachments still reach the model.
            push(
                &mut a,
                &["run", "--format", "json", "--agent", OPENCODE_AGENT],
            );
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
            a.push(argv_prompt(req.prompt.clone()));
            (a, None)
        }
        CliId::Grok => {
            // docs.x.ai/build/cli/headless-scripting: `-p` prompt, `--output-format streaming-json`
            // (newline-delimited events), `-r` resume, `--cwd`, `--no-auto-update` for scripts.
            // `--always-approve` is never passed, so tools that need approval are refused.
            push(
                &mut a,
                &[
                    "--no-auto-update",
                    "--no-alt-screen",
                    "--output-format",
                    "streaming-json",
                ],
            );
            if !req.model.is_empty() {
                push(&mut a, &["-m", &req.model]);
            }
            if !req.resume_id.is_empty() {
                push(&mut a, &["-r", &req.resume_id]);
            }
            // Images live in the per-ask capture folder; the prompt names them by path and the
            // working directory is that folder, so the agent can read them and nothing else.
            if let Some(dir) = images.first().and_then(|p| p.parent()) {
                push(&mut a, &["--cwd", &dir.display().to_string()]);
            }
            a.push("-p".into());
            a.push(argv_prompt(format!("{image_note}{}", req.prompt)));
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
            a.push(argv_prompt(format!("{image_note}{}", req.prompt)));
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
        // Agent CLIs pick their workspace and project config from the cwd: an empty scratch
        // dir holding AIShot's no-tools agent config.
        let scratch = prepare_scratch_dir();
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
        let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
            let _ = child.kill().await;
            return Err(AiError::new(
                ErrorKind::Internal,
                format!("{} could not be started.", s.display_name),
                "Try again.",
            ));
        };
        // Keep the first 64 KB of stderr for error messages and discard the rest, so a chatty
        // CLI can neither fill memory nor block on a full pipe.
        let stderr_task = tokio::spawn(async move {
            let mut stderr = stderr;
            let mut kept = Vec::new();
            let _ = (&mut stderr)
                .take(MAX_STDERR_BYTES)
                .read_to_end(&mut kept)
                .await;
            let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
            String::from_utf8_lossy(&kept).into_owned()
        });
        let mut lines = BufReader::new(stdout).lines();

        let parse = parser(self.id);
        let mut out = TurnOutput {
            resume_id: req.resume_id.clone(),
            ..Default::default()
        };
        let mut streamed = String::new();
        let mut final_text: Option<String> = None;
        let mut error: Option<String> = None;

        let deadline = tokio::time::Instant::now() + TOTAL_TIMEOUT;
        loop {
            tokio::select! {
                _ = cancel.cancelled() => {
                    let _ = child.kill().await;
                    return Err(AiError::cancelled());
                }
                _ = tokio::time::sleep_until(deadline) => {
                    let _ = child.kill().await;
                    return Err(AiError::new(
                        ErrorKind::Timeout,
                        format!("{} took too long.", s.display_name),
                        "Try again or pick a faster model.",
                    ));
                }
                next = tokio::time::timeout(IDLE_TIMEOUT, lines.next_line()) => {
                    match next {
                        Err(_) => {
                            let _ = child.kill().await;
                            return Err(AiError::new(ErrorKind::Timeout, format!("{} stopped responding.", s.display_name), format!("It may be waiting for sign-in; run `{}` once, then retry.", s.login_hint)));
                        }
                        Ok(Ok(Some(line))) => {
                            if line.len() > MAX_LINE_BYTES || streamed.len() > MAX_ANSWER_BYTES {
                                let _ = child.kill().await;
                                error = Some(format!("{} sent more output than AIShot accepts.", s.display_name));
                                break;
                            }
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

        let (a, _) = build_invocation(CliId::Grok, &req("grok-4.7"));
        let fmt = a.iter().position(|x| x == "--output-format").unwrap();
        assert_eq!(a[fmt + 1], "streaming-json");
        assert!(a.contains(&"--no-auto-update".to_string()));
        assert!(!a.iter().any(|x| x == "--always-approve"));
        assert_eq!(a.last().unwrap(), "explain");
    }

    #[test]
    fn no_cli_gets_a_permission_bypass_flag() {
        for id in CliId::ALL {
            for resume in ["", "sess-1"] {
                let mut r = req("m");
                r.resume_id = resume.into();
                let (a, _) = build_invocation(id, &r);
                // The prompt (last argument) is user text and is not checked; flags and their
                // values are.
                for arg in &a[..a.len().saturating_sub(1)] {
                    assert!(!is_forbidden(arg), "{id:?} uses {arg}");
                }
            }
        }
    }

    #[test]
    fn opencode_always_runs_the_no_tools_agent() {
        for resume in ["", "ses_1"] {
            let mut r = req("opencode/big-pickle");
            r.resume_id = resume.into();
            let (a, _) = build_invocation(CliId::OpenCode, &r);
            let agent = a.iter().position(|x| x == "--agent").expect("--agent");
            assert_eq!(a[agent + 1], OPENCODE_AGENT);
            assert!(!a.iter().any(|x| x == "--auto"), "--auto approves tools");
        }
        // The agent's rules deny every tool, and nothing re-allows one.
        let cfg: serde_json::Value = serde_json::from_str(OPENCODE_CONFIG).unwrap();
        let rules = cfg["agents"][OPENCODE_AGENT]["permissions"]
            .as_array()
            .unwrap();
        assert_eq!(
            rules.last().unwrap(),
            &json!({"action": "*", "resource": "*", "effect": "deny"})
        );
        assert!(rules.iter().all(|r| r["effect"] == "deny"));
    }

    #[test]
    fn scratch_dir_holds_the_restriction_config() {
        let dir = prepare_scratch_dir();
        assert_eq!(
            std::fs::read_to_string(dir.join("opencode.json")).unwrap(),
            OPENCODE_CONFIG
        );
    }

    #[test]
    fn codex_resume_keeps_read_only_sandbox_and_reads_prompt_from_stdin() {
        let mut r = req("gpt-5.6-terra");
        r.resume_id = "abc123".into();
        let (a, stdin) = build_invocation(CliId::Codex, &r);
        let sandbox = a.iter().position(|x| x == "-s").unwrap();
        assert_eq!(a[sandbox + 1], "read-only");
        let resume = a.iter().position(|x| x == "resume").unwrap();
        assert!(sandbox < resume, "exec options must come before resume");
        assert_eq!(a[resume + 1], "abc123");
        assert_eq!(a[a.len() - 2..], ["--".to_string(), "-".to_string()]);
        assert_eq!(stdin.as_deref(), Some("explain"));
    }

    #[test]
    fn codex_images_cannot_swallow_the_prompt_sentinel() {
        let d = tempfile::tempdir().unwrap();
        let img = d.path().join("shot.jpg");
        std::fs::write(&img, b"x").unwrap();
        let mut r = req("");
        r.images = vec![img.clone()];
        r.resume_id = "abc".into();
        let (a, _) = build_invocation(CliId::Codex, &r);
        assert!(!a.iter().any(|x| x == "-i"));
        let image = a.iter().position(|x| x.starts_with("--image=")).unwrap();
        let resume = a.iter().position(|x| x == "resume").unwrap();
        assert!(resume < image, "images go after resume");
        assert_eq!(a[a.len() - 2..], ["--".to_string(), "-".to_string()]);
    }

    #[test]
    fn effort_reaches_clis_that_support_it_only() {
        let mut r = req("m");
        r.fast = false;
        r.effort = Some(crate::config::Effort::High);
        let (a, _) = build_invocation(CliId::ClaudeCode, &r);
        let i = a.iter().position(|x| x == "--effort").unwrap();
        assert_eq!(a[i + 1], "high");
        let (a, _) = build_invocation(CliId::Codex, &r);
        assert!(a.iter().any(|x| x == "model_reasoning_effort=\"high\""));
        let (a, _) = build_invocation(CliId::Antigravity, &r);
        assert!(a.contains(&"--effort=high".to_string()));
        let (a, _) = build_invocation(CliId::Grok, &r);
        assert!(!a.iter().any(|x| x.contains("effort")));
    }

    #[test]
    fn prompt_starting_with_dash_is_not_parsed_as_a_flag() {
        let mut r = req("");
        r.prompt = "--help me understand this".into();
        for id in [CliId::OpenCode, CliId::Grok, CliId::Copilot] {
            let (a, _) = build_invocation(id, &r);
            assert!(!a.last().unwrap().starts_with('-'), "{id:?}");
        }
    }
}
