//! Keyboard frontend. Importing this module neither opens a terminal nor starts workers.

pub(crate) mod app;
mod bench;
mod controls;
#[cfg(unix)]
mod decode;
mod dialogs;
mod footer;
#[cfg(unix)]
pub mod fullscreen;
mod grabbing;
mod history;
mod layout;
mod lines;
mod links;
mod presentation;
mod rows;
mod search;
mod state;
mod table_view;
#[cfg(test)]
mod tests;
mod up_next;

// The integration harness drives the same `App` the executable runs, through
// `Launch` and `LinkSession`. Everything else stays crate-private and is tested
// in-crate; the row benchmark has a single hidden entry point.
pub use app::{App, Launch};
#[doc(hidden)]
pub use bench::measure_rows;
pub use links::LinkSession;
