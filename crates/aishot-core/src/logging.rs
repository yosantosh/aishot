//! One tracing setup for every AIShot binary.
//!
//! Default level is `info` for AIShot crates and `warn` for dependencies. `AISHOT_LOG` (same
//! syntax as `RUST_LOG`) overrides it. Logs go to stderr so stdout stays free for CLI output and
//! native messaging. Never log selected text, context, prompts, or keys at `info` or above.

use tracing_subscriber::EnvFilter;

const DEFAULT_FILTER: &str = "warn,aishot=info,aishot_core=info,aishot_context=info,aishot_platform=info,aishot_desktop=info,aishot_cli=info";

/// Install the global subscriber. Safe to call more than once; later calls do nothing.
pub fn init() {
    let filter = std::env::var("AISHOT_LOG")
        .ok()
        .and_then(|v| EnvFilter::try_new(v).ok())
        .unwrap_or_else(|| EnvFilter::new(DEFAULT_FILTER));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_target(false)
        .try_init();
}
