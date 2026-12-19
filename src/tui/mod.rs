//! Keyboard frontend. Importing this module neither opens a terminal nor starts workers.

pub(crate) mod app;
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
mod up_next;

// The executable, integration harness and row benchmark share these entry
// points. Keep worker lifecycles, event messages and mutable controllers private.
pub use app::{App, Launch};
pub use footer::{Action, Hint, fit};
pub use grabbing::{GrabBatch, grab_report_lines, grab_result_line};
pub use history::{HistoryWriter, LOAD_WARNING, QueryHistory};
pub use layout::{LayoutInputs, compute_layout};
pub use links::{LinkSession, copy_link, info_link};
pub use presentation::{
    ColumnLayout, TuiWidth, hanging_indent, release_quality, shared_title_prefix, title_cell,
};
pub use rows::RowModel;
pub use state::{
    AnalyzedAnswer, ModeFilters, PROTOCOL_CYCLE, ResultRow, SearchOutcome, SearchPhase,
    SearchRequest, Searching, StreamedSearch, TuiFilters, cycle_next,
};
pub use table_view::{GroupBadge, TableRow, TableView};
