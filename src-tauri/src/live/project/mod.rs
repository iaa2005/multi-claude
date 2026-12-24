//! Pure-function projectors: provider row -> target values of the key fields and exclusive fields
//! in client files.
//!
//! Projectors neither read nor write disk. They only state "which keys this provider requires to
//! have which values", which is then turned into a patch of the corresponding format and handed to
//! the engine to rewrite on top of the existing file.

pub mod claude;
pub mod codex;
pub mod gemini;
pub mod grok;
