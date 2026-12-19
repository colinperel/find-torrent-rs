//! Domain and application services for find-torrent.

pub mod airdates;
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
mod search;
mod state_file;
pub mod terminal;
pub mod titles;
mod transport;
pub mod tui;
pub mod wire_json;
