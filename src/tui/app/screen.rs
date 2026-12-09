//! The fullscreen loop. Constructed explicitly for an interactive run.
use ratatui::{Terminal, backend::CrosstermBackend};
use std::io::{self, Stdout};

use super::App;

type Screen = Terminal<CrosstermBackend<Stdout>>;

/// Returns once the terminal is restored: the app exited, input ended, an
/// interrupt arrived, or an error occurred.
#[cfg(unix)]
pub(super) async fn run(app: &mut App) -> io::Result<()> {
    use crate::tui::fullscreen::{Owner, job};

    // Declared first so it is dropped last: an unwind restores the terminal
    // after the Ratatui backend is gone, whatever that backend's state.
    let mut owner = Owner::enter()?;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    let result = unix::drive(app, job(), &mut owner, &mut terminal).await;
    drop(terminal);
    // Best effort, as for an unwind: the run's own result decides the exit.
    let _ = owner.exit();
    result
}

#[cfg(unix)]
mod unix {
    use super::{App, Screen};
    use crate::tui::{
        decode::Held,
        fullscreen::{Job, Owner, Readiness, input_ours},
    };
    use crossterm::event::Event;
    use ratatui::layout::Rect;
    use std::{io, time::Duration};
    use tokio::time::{MissedTickBehavior, interval};

    /// How often the loop looks for a resize, a pending stop or interrupt,
    /// and (while handed back) the terminal's return. No signal handler.
    const LOOK: Duration = Duration::from_millis(50);

    pub(super) async fn drive(
        app: &mut App,
        job: Option<&Job>,
        owner: &mut Owner,
        terminal: &mut Screen,
    ) -> io::Result<()> {
        let interrupted = || job.is_some_and(Job::interrupted);
        let mut size = terminal.size()?;
        app.mount(Rect::new(0, 0, size.width, size.height))?;
        let mut input = Readiness::start()?;
        let mut look = interval(LOOK);
        look.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut events = Vec::new();
        let mut dirty = true;
        loop {
            if app.exiting() || interrupted() {
                return Ok(());
            }
            if let Some(job) = job {
                if !owner.owned() {
                    if job.stop_pending() {
                        // Stopped again before taking the terminal back.
                        job.take_stop()?;
                        continue;
                    }
                    if input_ours() {
                        owner.take()?;
                        // A full redraw on the fresh alternate screen.
                        // (`Terminal::clear` would ask the terminal for the
                        // cursor position and read the reply from input.)
                        let area = terminal.size()?;
                        terminal.resize(Rect::new(0, 0, area.width, area.height))?;
                        dirty = true;
                        continue;
                    }
                } else if job.stop_pending() && owner.held() == Held::Nothing {
                    // Keys already queued were typed to this owner: act on
                    // them first. A held prefix or paste defers the stop.
                    if !owner.read(&mut events, &interrupted)? {
                        return Ok(());
                    }
                    if events.is_empty() && owner.held() == Held::Nothing {
                        // The input terminal is restored even if the
                        // display fails; the stop goes ahead either way.
                        let _ = owner.hand_back();
                        job.take_stop()?;
                        continue;
                    }
                    dispatch(app, &mut events, &interrupted)?;
                    dirty = true;
                    continue;
                }
            }
            if owner.owned() {
                let now = terminal.size()?;
                if now != size {
                    size = now;
                    app.event(Event::Resize(size.width, size.height))?;
                    dirty = true;
                }
                if dirty {
                    terminal.draw(|f| app.draw(f))?;
                    dirty = false;
                }
            }
            tokio::select! {
                ready = input.ready(), if owner.owned() => {
                    ready?;
                    let open = owner.read(&mut events, &interrupted)?;
                    dispatch(app, &mut events, &interrupted)?;
                    dirty = true;
                    if !open {
                        return Ok(());
                    }
                    input.arm();
                }
                changed = app.update() => dirty |= changed,
                _ = look.tick() => {}
            }
        }
    }

    /// Act on decoded events in order. Input already read when an interrupt
    /// is found pending is dropped, never applied.
    fn dispatch(
        app: &mut App,
        events: &mut Vec<Event>,
        interrupted: &dyn Fn() -> bool,
    ) -> io::Result<()> {
        if interrupted() {
            events.clear();
        }
        for event in events.drain(..) {
            app.event(event)?;
        }
        Ok(())
    }
}

#[cfg(not(unix))]
pub(super) async fn run(app: &mut App) -> io::Result<()> {
    use futures_util::StreamExt;
    use ratatui::layout::Rect;

    let (_mode, mut terminal) = Fullscreen::enter()?;
    let area = terminal.size()?;
    app.mount(Rect::new(0, 0, area.width, area.height))?;
    let mut input = crossterm::event::EventStream::new();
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
#[cfg(not(unix))]
struct Fullscreen;
#[cfg(not(unix))]
impl Fullscreen {
    fn enter() -> io::Result<(Self, Screen)> {
        use crossterm::{
            cursor::Hide,
            event::EnableBracketedPaste,
            execute,
            terminal::{EnterAlternateScreen, enable_raw_mode},
        };
        enable_raw_mode()?;
        let guard = Self;
        let mut stdout = io::stdout();
        execute!(stdout, EnterAlternateScreen, EnableBracketedPaste, Hide)?;
        Ok((guard, Terminal::new(CrosstermBackend::new(stdout))?))
    }
}
#[cfg(not(unix))]
impl Drop for Fullscreen {
    fn drop(&mut self) {
        use crossterm::{
            cursor::Show,
            event::DisableBracketedPaste,
            execute,
            style::ResetColor,
            terminal::{LeaveAlternateScreen, disable_raw_mode},
        };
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
