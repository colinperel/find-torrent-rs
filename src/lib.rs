//! Domain and application services for find-torrent.

pub mod airdates;
#[cfg(feature = "terminal")]
pub mod cli;
pub mod client;
pub mod config;
pub mod datetime;
pub mod formatting;
pub mod library;
mod magnitude;
pub mod models;
mod python;
pub mod results;
#[cfg(feature = "terminal")]
mod search;
mod state_file;
#[cfg(feature = "terminal")]
pub mod terminal;
pub mod titles;
mod transport;
#[cfg(feature = "terminal")]
pub mod tui;
mod wire_json;
pub use wire_json::from_slice as decode_provider_json;
