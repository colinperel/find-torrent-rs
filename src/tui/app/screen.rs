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
    let mut display = unix::Display::default();
    let result = unix::drive(app, job(), &mut owner, &mut display).await;
    drop(display);
    // Best effort, as for an unwind: the run's own result decides the exit.
    let _ = owner.exit();
    result
}

#[cfg(unix)]
mod unix {
    use super::{App, Screen};
    use crate::tui::{
        decode::Held,
        fullscreen::{Job, Owner, Readiness, display_ours},
    };
    use crossterm::event::Event;
    use ratatui::{Terminal, backend::CrosstermBackend, layout::Rect};
    use std::{io, time::Duration};
    use tokio::time::{MissedTickBehavior, interval};

    /// How often the loop looks for a resize, a pending stop or interrupt,
    /// and (while the terminal is not owned) the terminal's return. No
    /// signal handler.
    const LOOK: Duration = Duration::from_millis(50);

    /// The Ratatui terminal, which lives exactly while the owner owns the
    /// terminal, so its own cleanup (showing the cursor it hid) is written
    /// while the terminal is ours, never after a handoff. Ended on every
    /// way out, an unwind included, by [`retire`].
    #[derive(Default)]
    pub(super) struct Display(Option<Screen>);

    impl Drop for Display {
        fn drop(&mut self) {
            retire(&mut self.0);
        }
    }

    pub(super) async fn drive(
        app: &mut App,
        job: Option<&Job>,
        owner: &mut Owner,
        Display(screen): &mut Display,
    ) -> io::Result<()> {
        let interrupted = || job.is_some_and(Job::interrupted);
        let handoff = || job.is_some_and(|job| job.interrupted() || job.stop_pending());
        if owner.owned() {
            *screen = Some(Terminal::new(CrosstermBackend::new(io::stdout()))?);
        }
        let mut size = crossterm::terminal::size()?;
        app.mount(Rect::new(0, 0, size.0, size.1))?;
        let mut input = Readiness::start()?;
        let mut look = interval(LOOK);
        look.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut events = Vec::new();
        let mut dirty = true;
        loop {
            if app.exiting() || interrupted() {
                return Ok(());
            }
            if !owner.owned() {
                if job.is_some_and(Job::stop_pending) {
                    // Stopped (again) before the terminal was ours.
                    job.map_or(Ok(()), Job::take_stop)?;
                    continue;
                }
                if owner.acquire()? {
                    // A fresh backend: a full redraw on the new screen.
                    *screen = Some(Terminal::new(CrosstermBackend::new(io::stdout()))?);
                    dirty = true;
                    continue;
                }
            } else if let Some(job) = job
                && job.stop_pending()
                && owner.held() == Held::Nothing
            {
                // Keys already queued were typed to this owner: act on them
                // first, up to the handoff boundary. A held prefix or paste
                // defers the stop.
                if !owner.read(&mut events, &interrupted, &handoff)? {
                    return Ok(());
                }
                if events.is_empty() && owner.held() == Held::Nothing {
                    // The input terminal is restored even if the display
                    // fails; the stop goes ahead either way.
                    retire(screen);
                    let _ = owner.hand_back();
                    job.take_stop()?;
                    continue;
                }
                dispatch(app, &mut events, &interrupted)?;
                dirty = true;
                continue;
            }
            if let Some(terminal) = screen.as_mut() {
                let now = crossterm::terminal::size()?;
                if now != size {
                    size = now;
                    app.event(Event::Resize(size.0, size.1))?;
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
                    let open = owner.read(&mut events, &interrupted, &handoff)?;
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

    /// End the Ratatui terminal before the terminal is handed back. Its
    /// drop writes only while the display is ours; otherwise, or if the
    /// display cannot answer, it is discarded unwritten (from the
    /// background a write could stop the process or reach another job's
    /// screen). The owner's [`Owner::hand_back`] reports that failure.
    fn retire(screen: &mut Option<Screen>) {
        if let Some(terminal) = screen.take() {
            if display_ours().unwrap_or(false) {
                drop(terminal);
            } else {
                std::mem::forget(terminal);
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
