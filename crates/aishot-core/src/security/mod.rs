//! Security foundation: redaction before anything leaves the machine, protected-app rules,
//! untrusted-data wrapping for prompts, and safe file-name handling.
//!
//! Threat model and the full list of rules: `docs/security.md`.

pub mod denylist;
pub mod fs;
pub mod redact;
pub mod untrusted;

pub use denylist::{Denylist, Protection};
pub use redact::{redact, Redaction, RedactionKind};
pub use untrusted::{wrap_untrusted, UNTRUSTED_DATA_RULE};
