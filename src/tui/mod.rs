//! Keyboard frontend. Importing this module neither opens a terminal nor starts workers.

pub mod app;
mod controls;
#[cfg(unix)]
mod decode;
mod dialogs;
pub mod footer;
#[cfg(unix)]
pub mod fullscreen;
pub mod grabbing;
pub mod history;
pub mod layout;
mod lines;
pub mod links;
pub mod presentation;
pub mod rows;
mod search;
pub mod state;
pub mod table_view;
mod up_next;
