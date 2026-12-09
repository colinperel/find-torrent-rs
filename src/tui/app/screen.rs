//! The only fullscreen terminal owner. Constructed explicitly for an interactive run.
use crossterm::{
    cursor::{Hide, Show},
    event::{DisableBracketedPaste, EnableBracketedPaste, EventStream},
    execute,
    style::ResetColor,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use futures_util::StreamExt;
use ratatui::{Terminal, backend::CrosstermBackend, layout::Rect};
use std::io::{self, Stdout};

use super::App;

type Screen = Terminal<CrosstermBackend<Stdout>>;

pub(super) async fn run(app: &mut App) -> io::Result<()> {
    let (_mode, mut terminal) = Fullscreen::enter()?;
    let area = terminal.size()?;
    app.mount(Rect::new(0, 0, area.width, area.height))?;
    let mut input = EventStream::new();
    let mut dirty = true;
    while !app.exiting() {
        if dirty {
            terminal.draw(|f| app.draw(f))?;
        }
        tokio::select! {
            event = input.next() => {
                let Some(event) = event else { break };
                app.event(event?)?;
                dirty = true;
            }
            result = app.update() => { dirty = result; }
        }
    }
    Ok(())
}

/// Independent of the Ratatui buffer: restore even if constructing the backend
/// or drawing its first frame fails. No hooks or mutable global panic handler.
struct Fullscreen;
impl Fullscreen {
    fn enter() -> io::Result<(Self, Screen)> {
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
