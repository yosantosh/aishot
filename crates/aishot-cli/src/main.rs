//! Command-line & Chrome Native Messaging front end to AIShot core.

use std::io::{self, BufReader, BufWriter, Write};
use std::sync::Arc;

use aishot_context::ipc;
use aishot_context::web_store::{caller_is_allowed, read_native_message, write_native_message};
use aishot_core::db::Db;
use aishot_core::engine::Engine;
use aishot_core::providers::{Cancel, TurnEvent, TurnRequest};

const USAGE: &str = "Usage: aishot <command>
  status                 provider status (Synced / Install / Sign in)
  models [provider]      models a provider offers
  local                  this PC's GPU/RAM and the local models that fit (Ollama, llama.cpp)
  install-plan <cli>     the exact install command for a CLI provider, without running it
  history [query]        recent asks (with app and screenshot thumbnail)
  history usage          screenshot storage used and schema version
  history delete <id>    delete one ask and its screenshots
  history clear --yes    delete all history and screenshots
  ask <prompt>           ask the default provider
  mail-context <app> <text>  show the email + thread context for a selection
  a11y-dump <title> [text]   what AIShot reads from a window (structure only; --text shows content)";

#[tokio::main]
async fn main() {
    aishot_core::logging::init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--native-host")
        || args.iter().any(|a| a.starts_with("chrome-extension://"))
    {
        run_native_host(&args);
        return;
    }

    let db = match Db::open_default() {
        Ok(db) => Arc::new(db),
        Err(e) => {
            eprintln!("Failed to open AIShot database: {e}");
            std::process::exit(1);
        }
    };
    let engine = Engine::new(db);

    match args.first().map(String::as_str) {
        Some("status") | None => {
            let rows = engine.provider_rows().await;
            println!(
                "{}",
                serde_json::to_string_pretty(&rows).unwrap_or_default()
            );
        }
        Some("models") => {
            let pid = args
                .get(1)
                .cloned()
                .unwrap_or_else(|| engine.default_provider().0);
            match engine.models(&pid).await {
                Ok(m) => println!("{}", serde_json::to_string_pretty(&m).unwrap_or_default()),
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
            }
        }
        Some("a11y-dump") => {
            // What the accessibility reader sees in a window, for the coverage report and for
            // debugging. By default prints structure and sizes only (no content), so the output
            // is safe to paste into a bug report; `--text` adds the extracted context.
            let show_text = args.iter().any(|a| a == "--text");
            let rest: Vec<&String> = args[1..].iter().filter(|a| !a.starts_with("--")).collect();
            let Some(title_part) = rest.first() else {
                eprintln!("usage: aishot a11y-dump <window title part> [selected text] [--text]");
                std::process::exit(2);
            };
            let selected = rest[1..]
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            let needle = title_part.to_lowercase();
            let Some(win) = aishot_platform::windows::list_windows()
                .into_iter()
                .find(|w| w.title.to_lowercase().contains(&needle))
            else {
                eprintln!("no window title contains \"{title_part}\"");
                std::process::exit(1);
            };
            // Titles often hold an email subject or document name: shown only with --text.
            if show_text {
                println!("window: {} (app {}, pid {})", win.title, win.app, win.pid);
            } else {
                println!(
                    "window: app {}, pid {}, title {} chars",
                    win.app,
                    win.pid,
                    win.title.chars().count()
                );
            }
            let t0 = std::time::Instant::now();
            #[cfg(windows)]
            if args.iter().any(|a| a == "--msaa") {
                match aishot_context::a11y::debug_msaa_snapshot(&win) {
                    Some(s) => println!("MSAA only: {}", aishot_context::a11y_tree::describe(&s)),
                    None => println!("MSAA only: no tree"),
                }
            }
            let Some(snap) = aishot_context::a11y::window_snapshot(&win) else {
                println!("no accessibility tree (reader unavailable or access refused)");
                std::process::exit(1);
            };
            let ms = t0.elapsed().as_millis();
            println!("{}", aishot_context::a11y_tree::describe(&snap));
            println!("read in {ms} ms");
            let t1 = std::time::Instant::now();
            let ctx =
                aishot_context::a11y_tree::context_from_snapshot(&snap, Some(&win), &selected);
            match &ctx {
                Some(c) => println!(
                    "context: {} chars, scope: {} ({} ms)",
                    c.text.chars().count(),
                    c.scope_desc,
                    t1.elapsed().as_millis()
                ),
                None => println!("context: none beyond the selection"),
            }
            if show_text {
                if let Some(c) = ctx {
                    println!("---\n{}", c.text);
                }
            }
        }
        Some("mail-context") => {
            // Show the email context AIShot would send for a selection, without asking a model.
            let app = args.get(1).cloned().unwrap_or_default();
            let selected = args[2.min(args.len())..].join(" ");
            if app.is_empty() || selected.trim().is_empty() {
                eprintln!(
                    "usage: aishot mail-context <thunderbird|apple_mail|outlook> <selected text>"
                );
                std::process::exit(2);
            }
            let finder = aishot_context::mail::MailContextFinder::default();
            let t0 = std::time::Instant::now();
            match finder.find(&selected, &app, std::time::Duration::from_millis(1500)) {
                Some(hit) => {
                    let ctx = aishot_context::mail::build_mail_context(&hit, None);
                    println!(
                        "found in {} ms, {} thread messages",
                        t0.elapsed().as_millis(),
                        hit.thread.len()
                    );
                    println!("{}", ctx.location);
                    println!("{}", ctx.text);
                }
                None => {
                    eprintln!("not found ({} ms)", t0.elapsed().as_millis());
                    std::process::exit(1);
                }
            }
        }
        Some("history") => {
            let data_dir = aishot_core::db::data_dir();
            let store = aishot_core::history::HistoryStore::new(Arc::clone(&engine.db), &data_dir);
            match args.get(1).map(String::as_str) {
                Some("usage") => {
                    let out = serde_json::json!({
                        "screenshots_mb": (store.usage_bytes() as f64 / 1_048_576.0 * 10.0).round() / 10.0,
                        "schema_version": engine.db.schema_version(),
                        "apps": engine.db.history_apps(),
                    });
                    println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
                }
                Some("delete") => {
                    let Some(id) = args.get(2) else {
                        eprintln!("Usage: aishot history delete <session-id>");
                        std::process::exit(2);
                    };
                    if let Err(e) = store.delete(id) {
                        eprintln!("{e}");
                        std::process::exit(1);
                    }
                    println!("Deleted {id}.");
                }
                Some("clear") => {
                    if args.get(2).map(String::as_str) != Some("--yes") {
                        eprintln!("This deletes all history and screenshots. Run `aishot history clear --yes` to confirm.");
                        std::process::exit(2);
                    }
                    if let Err(e) = store.delete_all() {
                        eprintln!("{e}");
                        std::process::exit(1);
                    }
                    println!("History cleared.");
                }
                _ => {
                    let query = args[1..].join(" ");
                    let items = engine.db.history(&aishot_core::db::HistoryFilter {
                        query,
                        limit: 20,
                        ..Default::default()
                    });
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&items).unwrap_or_default()
                    );
                }
            }
        }
        Some("ask") => {
            let prompt = args[1..].join(" ");
            if prompt.trim().is_empty() {
                eprintln!("Usage: aishot ask <prompt>");
                std::process::exit(2);
            }
            let (pid, model) = engine.default_provider();
            let sid = uuid::Uuid::new_v4().to_string();
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let printer = tokio::spawn(async move {
                while let Some(ev) = rx.recv().await {
                    if let TurnEvent::Delta(chunk) = ev {
                        print!("{chunk}");
                        let _ = io::stdout().flush();
                    }
                }
                println!();
            });
            let req = TurnRequest {
                model,
                prompt: prompt.clone(),
                fast: true,
                ..Default::default()
            };
            let t0 = std::time::Instant::now();
            let res = engine
                .ask(&sid, &pid, req, &prompt, tx, Cancel::never())
                .await;
            let _ = printer.await;
            match res {
                Ok(out) => eprintln!(
                    "[{pid}] first token {} ms, total {} ms",
                    out.first_token_ms.map_or("-".into(), |m| m.to_string()),
                    t0.elapsed().as_millis()
                ),
                Err(e) => {
                    eprintln!("\nError: {e}");
                    std::process::exit(1);
                }
            }
        }
        Some("local") => {
            // Hardware probe + which local vision models fit, for Ollama and llama.cpp.
            let hw = aishot_core::local::probe().await;
            let data_dir = aishot_core::db::data_dir();
            let ollama = aishot_core::local::Ollama::default();
            let (ollama_state, ollama_err) = aishot_core::setup::ollama_state(&ollama, &hw).await;
            let budget = hw.model_budget_mb();
            let llama_models: Vec<_> = aishot_core::local::llamacpp::fitting(budget)
                .into_iter()
                .map(|m| {
                    serde_json::json!({
                        "id": m.id,
                        "name": m.name,
                        "download_gb": (m.download_bytes() as f64 / 1e9 * 10.0).round() / 10.0,
                        "downloaded": aishot_core::local::llamacpp::is_downloaded(&data_dir, m),
                    })
                })
                .collect();
            let out = serde_json::json!({
                "hardware": hw,
                "model_budget_gb": (budget as f64 / 1024.0 * 10.0).round() / 10.0,
                "ollama": {
                    "state": ollama_state.label(),
                    "error": ollama_err.map(|e| e.to_string()),
                    "install": aishot_core::setup::local_install_plan(aishot_core::setup::LocalEngine::Ollama),
                    "recommended": aishot_core::local::recommend(&hw),
                },
                "llama_cpp": {
                    "state": aishot_core::setup::llamacpp_state(&data_dir, &hw, false).label(),
                    "install": aishot_core::setup::local_install_plan(aishot_core::setup::LocalEngine::LlamaCpp),
                    "models_that_fit": llama_models,
                },
            });
            println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
        }
        Some("install-plan") => {
            // What Install would run for a CLI provider, without running it.
            let Some(id) = args
                .get(1)
                .and_then(|k| aishot_core::cli_registry::CliId::from_key(k))
            else {
                eprintln!(
                    "Usage: aishot install-plan <opencode|claude|codex|antigravity|grok|copilot>"
                );
                std::process::exit(2);
            };
            let spec = aishot_core::cli_registry::spec(id);
            let plan = aishot_core::setup::install_plan(
                spec.install_methods(aishot_core::cli_registry::Os::current()),
            );
            println!(
                "{}",
                serde_json::to_string_pretty(&plan).unwrap_or_default()
            );
        }
        Some("--help") | Some("-h") | Some("help") => {
            println!("{USAGE}");
        }
        Some(other) => {
            eprintln!("Unknown command '{other}'.\n{USAGE}");
            std::process::exit(2);
        }
    }
}

/// Browser native-messaging host: forwards page context from our extension to the desktop app.
/// Refuses to run for any other extension.
fn run_native_host(args: &[String]) {
    if !caller_is_allowed(args) {
        eprintln!("AIShot native host: caller is not the AIShot extension; exiting.");
        std::process::exit(3);
    }
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = BufReader::new(stdin.lock());
    let mut writer = BufWriter::new(stdout.lock());
    let data_dir = aishot_core::db::data_dir();
    while let Ok(Some(msg)) = read_native_message(&mut reader) {
        // Re-read each time: the desktop app writes a new port and token on every start.
        let ok = ipc::read_info(&data_dir)
            .and_then(|info| ipc::send(&info, &msg))
            .is_ok();
        if write_native_message(&mut writer, ok).is_err() {
            break;
        }
    }
}
