//! Offline CPU timings for the TUI row pipeline, not end-to-end latency.
//! Run with `just bench`; the measurement lives in the library's private
//! `tui::bench` module.

fn main() {
    trova::tui::measure_rows();
}
