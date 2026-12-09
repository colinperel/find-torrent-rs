//! Keyboard frontend. Importing this module neither opens a terminal nor starts workers.

pub mod app;
pub mod controls;
#[cfg(unix)]
pub mod decode;
pub mod dialogs;
pub mod footer;
#[cfg(unix)]
pub mod fullscreen;
pub mod grabbing;
pub mod history;
pub mod layout;
pub mod lines;
pub mod links;
pub mod presentation;
pub mod rows;
pub mod search;
pub mod state;
pub mod table_view;
pub mod up_next;
