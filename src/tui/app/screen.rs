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
    // Before giving the terminal back, which can wait for a paste's end.
    app.stop_interface_work();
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
        fullscreen::{Job, Owner, Read, Readiness, both_ours, display_ours},
    };
    use crossterm::event::Event;
    use ratatui::{
        Terminal, TerminalOptions, Viewport,
        backend::{Backend, ClearType, CrosstermBackend},
        layout::Rect,
    };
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
        let mut area = display_area()?;
        if owner.owned() {
            *screen = Some(fixed(area)?);
        }
        app.mount(area)?;
        let mut input = Readiness::start()?;
        let mut look = interval(LOOK);
        look.set_missed_tick_behavior(MissedTickBehavior::Delay);
        // Input read and not yet acted on: acted on by a pass that finds
        // both terminals ours, as acting can write to the display.
        let mut events = Vec::new();
        let mut dirty = true;
        // The terminal stayed taken while another group had its foreground:
        // whatever that group drew is on the screen.
        let mut parted = false;
        // Standard input may have something to read: found so by the
        // watcher (which waits again only once it is found empty), or left
        // after a read.
        let mut readable = false;
        // The display's grid changed and the screen is yet to be cleared.
        let mut resized = false;
        // The screen was cleared; the backend, which still holds the old
        // frame, is yet to be replaced.
        let mut stale = false;
        // Each pass looks at what there is to do, checks whether the
        // terminals are ours, then does at most one piece of terminal I/O,
        // which a SIGSTOP can hold up for any time; the next piece waits for
        // the next pass's check. What a pass finds after its check (a grid
        // changed during a stop there) waits for the next pass too.
        loop {
            if app.exiting() || interrupted() {
                return Ok(());
            }
            if screen.is_some() && refit(app, &mut area)? {
                resized = true;
                hide_review(app);
            }
            if !owner.owned() {
                if job.is_some_and(Job::stop_pending) {
                    // Stopped (again) before the terminal was ours.
                    job.map_or(Ok(()), Job::take_stop)?;
                    continue;
                }
                if owner.acquire()? {
                    // A fresh backend: a full redraw on the new screen, at
                    // the size the display has now.
                    refit(app, &mut area)?;
                    *screen = Some(fixed(area)?);
                    dirty = true;
                    parted = false;
                    resized = false;
                    stale = false;
                    continue;
                }
            } else if !both_ours()? {
                // Taken, but no longer ours without a stop this loop took
                // (a SIGSTOP, then a continue in the background): start no
                // read, write or mode change until both are ours again;
                // then repaint whole. A stop now could restore nothing: it
                // is taken as it comes.
                parted = true;
                hide_review(app);
                if let Some(job) = job
                    && job.stop_pending()
                {
                    job.take_stop()?;
                    continue;
                }
            } else if !events.is_empty() {
                // One at a time, in order: acting on one can write to the
                // display (a copied link).
                // Never arm a rendered review for a key that was already
                // queued at its flush, including one split across reads.
                if owner.review_ready() {
                    app.workflows.painted();
                }
                app.event(events.remove(0))?;
                dirty = true;
                continue;
            } else if let Some(job) = job
                && job.stop_pending()
                && owner.held() == Held::Nothing
            {
                // Keys already queued were typed to this owner: act on them
                // first, up to the handoff boundary, one read per pass. A
                // held prefix or paste defers the stop.
                match owner.read(&mut events, &interrupted, &handoff)? {
                    Read::End => return Ok(()),
                    // The next pass finds which terminal is not ours.
                    Read::Consumed | Read::NotOurs => {}
                    Read::Idle | Read::Deferred => {
                        if owner.held() == Held::Nothing {
                            // The input terminal is restored even if the
                            // display fails; the stop goes ahead either way.
                            hide_review(app);
                            retire(screen);
                            let _ = owner.hand_back();
                            job.take_stop()?;
                        }
                    }
                }
                continue;
            } else if let Some(terminal) = screen.as_mut() {
                if std::mem::take(&mut resized) | std::mem::take(&mut parted) {
                    // A cleared screen, then a fresh backend: a full redraw
                    // on the new grid. (Ratatui's own resize of a fixed
                    // viewport would ask the controlling terminal's size.)
                    terminal.backend_mut().clear_region(ClearType::All)?;
                    stale = true;
                    dirty = true;
                    continue;
                }
                if std::mem::take(&mut stale) {
                    // A piece of its own: dropping the old backend shows the
                    // cursor it hid.
                    *terminal = fixed(area)?;
                    continue;
                }
                if dirty {
                    // Fence only a new review (including changed warnings),
                    // not every repaint while the question stays visible.
                    let hidden = app.workflows.confirmation().is_some_and(|c| c.hidden());
                    terminal.draw(|frame| app.draw(frame))?;
                    match app.workflows.confirmation() {
                        Some(c) if hidden && !c.hidden() => owner.begin_review()?,
                        None => owner.end_review(),
                        _ => {}
                    }
                    dirty = false;
                    continue;
                }
                if std::mem::take(&mut readable) {
                    // One capped read: more may be waiting (the rest of a
                    // paste, say), read on a later pass after its check.
                    match owner.read(&mut events, &interrupted, &handoff)? {
                        Read::End => return Ok(()),
                        // Read again, or once ours again: the next pass
                        // checks which.
                        Read::Consumed | Read::NotOurs => {
                            readable = true;
                            continue;
                        }
                        Read::Idle => {
                            input.arm();
                            continue;
                        }
                        // The pending exit or stop is taken first; until
                        // then the input is waiting still, unwatched.
                        Read::Deferred => readable = true,
                    }
                }
            }
            // Input is waited for only while the terminals were ours at
            // this pass, and not read on waking: the next pass checks.
            let live = owner.owned() && !parted;
            tokio::select! {
                ready = input.ready(), if live => {
                    ready?;
                    readable = true;
                }
                changed = app.update() => dirty |= changed,
                _ = look.tick() => {}
            }
        }
    }

    // A stale frame must not authorize even if the terminal comes back
    // with the same dimensions, or another stop precedes the repaint.
    fn hide_review(app: &mut App) {
        if let Some(confirm) = app.workflows.confirmation() {
            confirm.hide();
        }
    }

    /// The display's grid: standard output's window size, which may differ
    /// from standard input's, the controlling terminal's or both. Asking
    /// writes nothing, so it is safe while the display is not ours.
    fn display_area() -> io::Result<Rect> {
        let size = rustix::termios::tcgetwinsize(io::stdout())?;
        Ok(Rect::new(0, 0, size.ws_col, size.ws_row))
    }

    /// Resize the app to the display if its size changed. Whether it did.
    fn refit(app: &mut App, area: &mut Rect) -> io::Result<bool> {
        let now = display_area()?;
        if now == *area {
            return Ok(false);
        }
        *area = now;
        app.event(Event::Resize(now.width, now.height))?;
        Ok(true)
    }

    /// A Ratatui terminal drawing exactly `area` of the display. It never
    /// measures the terminal itself: Ratatui's backend measures the
    /// controlling terminal, which may be the input rather than the
    /// display. Constructing it writes nothing.
    fn fixed(area: Rect) -> io::Result<Screen> {
        let viewport = Viewport::Fixed(area);
        Terminal::with_options(
            CrosstermBackend::new(io::stdout()),
            TerminalOptions { viewport },
        )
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
            app.paint(&mut terminal)?;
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
