//! Ownership layer: MultiClaude owns only the key fields in client configs and does not touch the
//! other bytes.
//!
//! - `floor`: each app's key fields and provider exclusive fields (pure predicates and constant
//!   lists);
//! - `project`: pure projector, provider row → target values of key fields and exclusive fields;
//! - `patch`: order-preserving rewriting per format (JSON, TOML, `.env`), stops if it cannot
//!   parse;
//! - `residue`: cleanup of leftovers from the compatibility period (a frozen list of key-value
//!   pairs);
//! - `engine`: write lock, plan, temporary file, first-write backup, reread and compare.

pub mod engine;
pub mod floor;
pub mod patch;
pub mod project;
pub mod residue;
