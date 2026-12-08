//! The only fullscreen terminal owner. Constructed explicitly for an interactive run.
use crossterm::{
    cursor::{Hide, Show},
    event::{DisableBracketedPaste, EnableBracketedPaste},
    execute,
    style::ResetColor,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use ratatui::{Terminal, backend::CrosstermBackend};
use std::io::{self, Stdout};

pub(super) type Screen = Terminal<CrosstermBackend<Stdout>>;

/// Independent of the Ratatui buffer: restore even if constructing the backend
/// or drawing its first frame fails. No hooks or mutable global panic handler.
pub(super) struct Fullscreen;
impl Fullscreen {
    pub fn enter() -> io::Result<(Self, Screen)> {
        enable_raw_mode()?;
        let guard = Self;
        let mut stdout = io::stdout();
        execute!(stdout, EnterAlternateScreen, EnableBracketedPaste, Hide)?;
        Ok((guard, Terminal::new(CrosstermBackend::new(stdout))?))
    }
}
impl Drop for Fullscreen {
    fn drop(&mut self) {
        let _ = execute!(
            io::stdout(),
            DisableBracketedPaste,
            ResetColor,
            Show,
            LeaveAlternateScreen
        );
        let _ = disable_raw_mode();
    }
}
