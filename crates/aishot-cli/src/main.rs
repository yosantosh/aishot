//! Command-line & Chrome Native Messaging front end to AIShot core.

use std::io::{self, BufReader, BufWriter, Write};
use std::net::TcpStream;
use std::sync::Arc;

use aishot_context::web_store::{read_native_message, write_native_message, NATIVE_IPC_ADDR};
use aishot_core::db::Db;
use aishot_core::engine::Engine;
use aishot_core::providers::{Cancel, TurnEvent, TurnRequest};

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(io::stderr)
        .init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--native-host")
        || args.iter().any(|a| a.starts_with("chrome-extension://"))
    {
        run_native_host();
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
        Some("history") => {
            let query = args.get(1).map(String::as_str).unwrap_or("");
            let items = engine.db.list_session_summaries(query, 20);
            println!(
                "{}",
                serde_json::to_string_pretty(&items).unwrap_or_default()
            );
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
            let res = engine
                .ask(&sid, &pid, req, &prompt, tx, Cancel::never())
                .await;
            let _ = printer.await;
            if let Err(e) = res {
                eprintln!("\nError: {e}");
                std::process::exit(1);
            }
        }
        Some(other) => {
            eprintln!("Unknown command '{other}'. Try: status | models [provider] | history [query] | ask <prompt>");
            std::process::exit(2);
        }
    }
}

fn run_native_host() {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = BufReader::new(stdin.lock());
    let mut writer = BufWriter::new(stdout.lock());
    while let Ok(Some(msg)) = read_native_message(&mut reader) {
        let ok = if let Ok(mut stream) = TcpStream::connect(NATIVE_IPC_ADDR) {
            serde_json::to_writer(&mut stream, &msg).is_ok()
        } else {
            false
        };
        if write_native_message(&mut writer, ok).is_err() {
            break;
        }
    }
}
