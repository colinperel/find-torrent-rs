//! Command-line arguments and orchestration; the interactive frontend does not depend on this module.

pub mod args;
mod run;
pub use run::{command, entrypoint, run_command};
