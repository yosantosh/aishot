//! AIShot core engine, shared by the Windows and macOS apps (and later the Linux daemon).
//!
//! Phase 1 contents:
//! - `cli_registry` / `cli_manager`: detect, install (latest), update, and sign in to CLI providers
//! - `providers`: streaming turns for CLI agents and OpenAI-compatible APIs, one error type
//! - `prompt`: answer-format rules and the selection/quick/screenshot prompts
//! - `doc_context`: PDF/DOCX/XLSX/PPTX/EPUB/text extraction, locating a selection, size budgets
//! - `db`: SQLite history (same schema as the Linux daemon), settings, provider configs
//! - `images`: fast JPEG preparation for vision models

pub mod cli_manager;
pub mod cli_registry;
pub mod config;
pub mod context;
pub mod db;
pub mod doc_context;
pub mod engine;
pub mod error;
pub mod history;
pub mod images;
pub mod layout;
pub mod local;
pub mod logging;
pub mod models;
pub mod planner;
pub mod process;
pub mod prompt;
pub mod providers;
pub mod secrets;
pub mod security;
pub mod setup;

pub use error::{AiError, AiResult, ErrorKind};
