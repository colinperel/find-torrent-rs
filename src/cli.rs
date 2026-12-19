//! Command-line arguments and orchestration; the interactive frontend does not depend on this module.

mod args;
pub use args::{Arguments, parse_args, parse_selection};
mod run;
pub use run::{command, run_command};
