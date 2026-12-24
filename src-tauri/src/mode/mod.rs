//! Device-local state of client files (`live-state.json`), the direct / proxy modes, and the
//! pre-write intent and crash recovery of multi-file operations.

pub mod contract;
pub mod controller;
pub mod current;
pub mod operation;
pub mod stack;
pub mod state;
