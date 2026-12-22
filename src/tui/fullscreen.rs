//! The fullscreen interface's terminal owner on Unix: raw input, alternate
//! screen, bracketed paste, hidden cursor, one pushed keyboard mode, and
//! pointer reports for the results table.
//!
//! Keyboard: nothing is asked of the terminal, so no reply can reach the
//! app or the shell. Entering pushes the kitty keyboard flag that reports
//! Esc distinctly (`CSI > 1 u`) right after switching to the alternate
//! screen; leaving pops exactly that one entry (`CSI < 1 u`) before
//! switching back. A terminal that implements it sends Esc as `CSI 27 u`,
//! decoded at once; others ignore both and send a raw ESC, which is held
//! until the next byte (see `tui::decode`).
//!
//! Pointer: entering sets normal tracking (`CSI ? 1000 h`: presses,
//! releases and the wheel, never motion) in SGR form (`CSI ? 1006 h`);
//! leaving resets both whenever either may have been written, even by a
//! write that failed part way.
//!
//! Ownership: the terminal is standard input, read and made raw, and
//! standard output, the display: one terminal or two. Each is read,
//! changed or written only while it is ours: this process group is its
//! foreground group, or it is not our controlling terminal at all (one
//! lent with no job control). One policy governs every take, at entry and
//! on each return: both must be ours. A program started or continued in
//! the background takes nothing until it is in the foreground of each.
//! Another group in the foreground is waited out; a terminal that cannot
//! answer (one hung up, say) is an error, never a wait, even while the
//! other terminal is another group's. A taken terminal can also stop
//! being ours with no stop this owner took (a SIGSTOP, then a continue in
//! the background): the fullscreen loop then starts no read, write or
//! mode change until both are ours again. One already under way when the
//! process was stopped (a write held up by a full display, say) can finish
//! once it is continued; with TOSTOP set, the kernel can instead stop it
//! again until the foreground. Input is read one capped read at a time,
//! each right after its own check, so a paste spanning a stop is read no
//! further until both are ours again. A controlling input's foreground is
//! checked by the kernel at the read itself, with SIGTTIN blocked on the
//! reading thread for just that read: from the background it is refused
//! (`EIO`), never stops the process, and is read again in the foreground.
//! A lent input on a controlling display has only the check before the
//! read: a stop landing between them lets that one capped read through.
//! Giving back restores each one that is still ours, independently, so a
//! lost display or one no longer ours never leaves the input raw.
//!
//! Reads: no read extends past a paste's closing marker, and the events of
//! a read are acted on before the next read, so input after an exit
//! decided at or before a paste's end stays unread for the next reader.
//!
//! The handoff boundary: once an exit or a stop is pending, the first
//! paste end read is where this owner's input stops. Nothing after it is
//! read, until the stop is taken (and the terminal taken back after it),
//! or withdrawn by a continue, which resumes reading where it left off.
//!
//! Leaving: every exit (quit, an interrupt, end of input, an error, an
//! unwind) first consumes whatever paste or paste-start prefix was begun,
//! through its end and no further, so neither its payload nor its markers
//! reach the shell; then every restoring step is attempted, so a failing
//! display never leaves the input terminal raw. Those reads are checked
//! as the fullscreen loop's are, each on its own: a paste still open when
//! the terminals stop being ours (a SIGSTOP, then a continue in the
//! background) waits, unread, until they are ours again. In the
//! foreground or not, either terminal hanging up ends the wait with an
//! error. A hung-up display is lost, not another group's: input that is
//! still ours (and needs no display to check that) is then read only as
//! far as what had arrived when the loss was seen, through the first
//! paste end, and nothing more is waited for.
mod job;

pub(crate) use job::{Job, job, original_mask};
pub use job::{SignalQueries, standalone};

use crate::tui::decode::{Decoder, Held};
use crossterm::{
    cursor::{Hide, Show},
    event::{DisableBracketedPaste, EnableBracketedPaste, Event},
    execute,
    style::ResetColor,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen},
};
use nix::sys::signal::{SigSet, SigmaskHow, Signal};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    io::Errno,
    process::getpgrp,
    termios::{OptionalActions, Termios, tcgetattr, tcgetpgrp, tcsetattr},
};
use std::{
    io::{self, Write},
    os::{
        fd::{AsFd, BorrowedFd},
        unix::net::UnixStream,
    },
    sync::mpsc,
    thread::JoinHandle,
    time::Duration,
};
use termina::escape::csi::{
    Csi, DecPrivateMode, DecPrivateModeCode, Keyboard, KittyKeyboardFlags, Mode,
};

/// While a paste or a paste-start prefix is held at an exit, how long each
/// wait for the rest of it (or for both terminals to be ours again) lasts
/// before looking again.
const HELD_WAIT_MS: i64 = 50;

/// The terminal, owned while fullscreen.
pub(crate) struct Owner {
    /// The attributes found when the terminal was first ours.
    cooked: Option<Termios>,
    decoder: Decoder,
    review: ReviewInput,
    /// Input is raw and the modes were requested by this owner.
    owned: bool,
    /// What the display was asked for, to undo on leaving.
    modes: Modes,
    /// A paste end was read while a handoff was pending: read no further.
    boundary: bool,
    /// Standard input and the display, each lent (see [`lent`]), as found
    /// on taking: neither ever changes.
    lent: (bool, bool),
    /// The last read was refused while input was found ours.
    refused: bool,
}

/// Input queued when a review first reached the display is still input
/// (it can cancel, scroll, start a paste, etc.), but cannot say yes.
#[derive(Default)]
enum ReviewInput {
    #[default]
    Ready,
    Queued(usize),
    /// A key sequence could straddle the boundary. Check the first event
    /// against a decoder that has seen only the fresh bytes, without ever
    /// resetting the real decoder's paste, escape or reply framing.
    First(Decoder),
}

impl Owner {
    /// [`Owner::acquire`] the terminal now if it is ours; otherwise leave
    /// it alone until a later [`Owner::acquire`] finds it ours.
    pub(crate) fn enter() -> io::Result<Self> {
        let mut owner = Self {
            cooked: None,
            decoder: Decoder::default(),
            review: ReviewInput::Ready,
            owned: false,
            modes: Modes::default(),
            boundary: false,
            lent: (false, false),
            refused: false,
        };
        owner.acquire()?;
        Ok(owner)
    }

    /// Take the terminal if it is not taken and both standard input and the
    /// display are ours (see the module notes). Whether it is taken.
    pub(crate) fn acquire(&mut self) -> io::Result<bool> {
        if !self.owned && both_ours()? {
            self.take()?;
        }
        Ok(self.owned)
    }

    pub(crate) fn owned(&self) -> bool {
        self.owned
    }

    pub(crate) fn held(&self) -> Held {
        self.decoder.held()
    }

    /// Immediately after flushing a newly visible review, put a boundary
    /// after exactly the bytes already queued, never after a later key.
    pub(crate) fn begin_review(&mut self) -> io::Result<()> {
        let queued = rustix::io::ioctl_fionread(io::stdin())?;
        self.review = match usize::try_from(queued).unwrap_or(usize::MAX) {
            0 => ReviewInput::First(Decoder::default()),
            n => ReviewInput::Queued(n),
        };
        Ok(())
    }

    pub(crate) fn review_ready(&self) -> bool {
        matches!(self.review, ReviewInput::Ready)
    }

    pub(crate) fn end_review(&mut self) {
        self.review = ReviewInput::Ready;
    }

    /// Take the terminal, which must be ours: raw input, then the modes.
    fn take(&mut self) -> io::Result<()> {
        let cooked = match &self.cooked {
            Some(cooked) => cooked.clone(),
            None => self.cooked.insert(tcgetattr(io::stdin())?).clone(),
        };
        self.lent = (lent(io::stdin()), lent(io::stdout()));
        let mut raw = cooked;
        raw.make_raw();
        tcsetattr(io::stdin(), OptionalActions::Now, &raw)?;
        self.owned = true;
        if let Err(error) = self.modes.set(&mut io::stdout()) {
            let _ = self.hand_back();
            return Err(error);
        }
        Ok(())
    }

    /// At most one read of what has arrived, without waiting, capped so it
    /// cannot extend past a paste's closing marker; the decoder keeps what
    /// it has not yet framed, for the next call. One read per call lets the
    /// caller check that both terminals are still ours before each one.
    /// The foreground of the controlling terminal is checked again at the
    /// read itself (or, when that is only the display, right before it).
    /// `exit` (an exit is pending) is checked before reading outside a
    /// paste, so input after it stays unread. `handoff` (an exit or a stop
    /// is pending) is checked when a read ends a paste: if so, that end is
    /// the handoff boundary (see the module notes).
    pub(crate) fn read(
        &mut self,
        events: &mut Vec<Event>,
        exit: &dyn Fn() -> bool,
        handoff: &dyn Fn() -> bool,
    ) -> io::Result<Read> {
        if self.boundary && !handoff() {
            // The stop was withdrawn: input continues to be this owner's.
            self.boundary = false;
        }
        if self.decoder.held() != Held::Paste && (self.boundary || exit()) {
            return Ok(Read::Deferred);
        }
        if !readable(0)? {
            return Ok(Read::Idle);
        }
        let mut buf = [0u8; 64];
        let cap = self.decoder.read_cap().min(buf.len());
        let cap = match self.review {
            ReviewInput::Ready => cap,
            ReviewInput::Queued(left) => cap.min(left),
            // Compare events at the same byte, never across a second key.
            ReviewInput::First(_) => 1,
        };
        let n = match self.read_ours(&mut buf[..cap])? {
            Ok(n) => n,
            Err(read) => return Ok(read),
        };
        let before = events.len();
        self.decoder.push(&buf[..n], events);
        match &mut self.review {
            ReviewInput::Queued(left) => {
                *left -= n;
                if *left == 0 {
                    self.review = ReviewInput::First(Decoder::default());
                }
            }
            ReviewInput::First(fresh) => {
                let mut check = Vec::new();
                fresh.push(&buf[..n], &mut check);
                // A paste cannot authorize and its end resets the parser.
                if self.decoder.held() == Held::Paste
                    || (!check.is_empty() && check == events[before..])
                {
                    self.review = ReviewInput::Ready;
                }
            }
            ReviewInput::Ready => {}
        }
        // A read never extends past a paste's end, so a paste it ended is
        // its last event.
        let ended = events.len() > before && matches!(events.last(), Some(Event::Paste(_)));
        if ended && handoff() {
            self.boundary = true;
        }
        Ok(Read::Consumed)
    }

    /// One read of standard input into `buf`, if it is still ours: the
    /// bytes read, or why there are none ([`Read::Consumed`] never).
    fn read_ours(&mut self, buf: &mut [u8]) -> io::Result<Result<usize, Read>> {
        let read = match self.lent {
            // Input is the controlling terminal (perhaps the display too):
            // the kernel checks its foreground at the read itself.
            (false, _) => read_controlling(buf)?,
            // Only the display is: its foreground is checked right before
            // the read. A stop landing after that check can still let this
            // one read through, but no other.
            (true, false) if !display_ours()? => return Ok(Err(Read::NotOurs)),
            _ => rustix::io::read(io::stdin(), buf),
        };
        Ok(match read {
            Ok(0) => Err(Read::End),
            Ok(n) => {
                self.refused = false;
                Ok(n)
            }
            Err(Errno::IO) if !self.lent.0 => Err(self.refused()),
            Err(Errno::IO) => Err(Read::End),
            Err(Errno::INTR | Errno::AGAIN) => Err(Read::Idle),
            Err(error) => return Err(error.into()),
        })
    }

    /// Standard input, the controlling terminal, refused a read (`EIO`).
    /// Another group's foreground: the kernel's refusal of a background
    /// read; read again once it is ours. Ours again (the foreground may
    /// have come back before this look): read again, once. Refused again
    /// while ours, or no answer (hung up): input has ended.
    fn refused(&mut self) -> Read {
        let ours = input_ours();
        let retried = std::mem::replace(&mut self.refused, matches!(ours, Ok(true)));
        match ours {
            Ok(false) => Read::NotOurs,
            Ok(true) if !retried => Read::NotOurs,
            Ok(true) | Err(_) => Read::End,
        }
    }

    /// Give the terminal back for good: consume what was sent to this owner
    /// up to the exit, then [`Owner::hand_back`]. What is consumed (and
    /// discarded), unless the handoff boundary was already read: a begun
    /// paste or paste-start prefix through its end, waiting for it, then
    /// input already queued through the first paste end. Input after that
    /// end stays for the next reader. A paste that never ends holds the
    /// exit until the terminal closes.
    ///
    /// Each read is one capped read, checked as in the fullscreen loop:
    /// both terminals must be ours, then [`Owner::read_ours`]. While either
    /// is another group's, a held paste or prefix waits, unread, for both
    /// to be ours again; with nothing held there is nothing to wait for.
    /// One wait serves both states: a hangup of either terminal ends it (an
    /// error) whether or not they are ours, readiness is asked for only
    /// while both are, and both are checked again before the read. Once the
    /// display is lost (see [`Standing::Lost`]), input is read only while
    /// it is still ours, never waited for, and no further than the bytes
    /// queued when the loss was seen.
    pub(crate) fn exit(&mut self) -> io::Result<()> {
        let settled = if self.owned { self.settle() } else { Ok(()) };
        settled.and(self.hand_back())
    }

    fn settle(&mut self) -> io::Result<()> {
        if self.boundary {
            return Ok(());
        }
        let mut buf = [0u8; 64];
        let mut discard = Vec::new();
        // Set once the display is seen lost: how much more input may be
        // read, which is at most what had already arrived then.
        let mut left: Option<usize> = None;
        loop {
            let waiting = self.decoder.held() != Held::Nothing;
            let input = standing(io::stdin())?;
            if input == Standing::Lost {
                return Err(Errno::IO.into());
            }
            let display = match left {
                Some(_) => Standing::Lost,
                None => standing(io::stdout())?,
            };
            if display == Standing::Lost && left.is_none() {
                left = Some(self.queued_past_loss(input)?);
            }
            if let Some(left) = left {
                // No display: input alone decides, and nothing is waited
                // for. Its own foreground is checked again at the read.
                if left == 0 || input != Standing::Ours || !readable(0)? {
                    return Err(Errno::IO.into());
                }
            } else {
                let ours = [input, display] == [Standing::Ours; 2];
                if !ours && !waiting {
                    return Ok(());
                }
                // One wait, in the foreground or not: a hangup of either
                // terminal ends it (the next pass tells which); input is
                // waited for only while both are ours.
                match watch(ours, if waiting { HELD_WAIT_MS } else { 0 })? {
                    Watched::Lost => continue,
                    Watched::Quiet if waiting => continue,
                    Watched::Quiet => return Ok(()),
                    Watched::Readable => {}
                }
                // Ready, perhaps after a stop or a hangup: check again
                // before the read.
                if [standing(io::stdin())?, standing(io::stdout())?] != [Standing::Ours; 2] {
                    continue;
                }
            }
            let cap = self.decoder.read_cap().min(buf.len());
            let cap = left.map_or(cap, |left| cap.min(left));
            match self.read_ours(&mut buf[..cap])? {
                Ok(n) => {
                    if let Some(left) = &mut left {
                        *left -= n;
                    }
                    self.decoder.push(&buf[..n], &mut discard);
                    if discard.iter().any(|e| matches!(e, Event::Paste(_))) {
                        return Ok(());
                    }
                    discard.clear();
                }
                Err(Read::End) => return Ok(()),
                // The next pass checks again.
                Err(_) => {}
            }
        }
    }

    /// With the display lost, how many more bytes of input may be read: what
    /// had already arrived, if input is ours and its read is checked without
    /// the display (a lent input's foreground is the display's); else none.
    fn queued_past_loss(&self, input: Standing) -> io::Result<usize> {
        if input != Standing::Ours || self.lent == (true, false) {
            return Ok(0);
        }
        let queued = rustix::io::ioctl_fionread(io::stdin())?;
        Ok(usize::try_from(queued).unwrap_or(usize::MAX))
    }

    /// Restore the terminal, for an exit or a stop. Every step is attempted
    /// and the first error returned. The display is reset only while it is
    /// still ours, and input's settings restored only while input is: from
    /// the background either step could stop the process or reach another
    /// job's screen. A hung-up display is not written to, and a terminal
    /// that cannot answer whether it is ours is left alone (its error
    /// returned). Neither depends on the other.
    pub(crate) fn hand_back(&mut self) -> io::Result<()> {
        if !self.owned {
            return Ok(());
        }
        self.owned = false;
        self.boundary = false;
        self.decoder.forget_ordinary();
        let modes = std::mem::take(&mut self.modes);
        let mut first: Option<io::Error> = None;
        if kept(&mut first, standing(io::stdout())) == Some(Standing::Ours) {
            modes.reset(&mut io::stdout(), &mut first);
        }
        let input = kept(&mut first, input_ours()) == Some(true);
        if let Some(cooked) = self.cooked.as_ref().filter(|_| input) {
            let restored = tcsetattr(io::stdin(), OptionalActions::Now, cooked);
            kept(&mut first, restored.map_err(io::Error::from));
            // macOS sets PENDIN on a raw-to-canonical change until the input
            // queue is next examined; a query that consumes nothing clears
            // it, so the next reader finds exactly the original attributes.
            #[cfg(target_os = "macos")]
            let _ = rustix::io::ioctl_fionread(io::stdin());
        }
        first.map_or(Ok(()), Err)
    }
}

impl Drop for Owner {
    /// An unwind or an early return: best effort, never panics.
    fn drop(&mut self) {
        let _ = self.exit();
    }
}

/// What one [`Owner::read`] did.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Read {
    /// Bytes were read (and decoded into events, or held by the decoder
    /// until more arrive): more may be waiting.
    Consumed,
    /// Nothing was waiting to be read (or a signal cut the read short).
    Idle,
    /// Not read: an exit is pending outside a paste, or the handoff
    /// boundary was read.
    Deferred,
    /// Not read: a terminal stopped being ours since the caller's check,
    /// or the read was refused (see [`Owner::refused`]). Read again on a
    /// later pass that finds both ours.
    NotOurs,
    /// Input ended.
    End,
}

/// The display modes one take asked for, each recorded so that leaving
/// undoes exactly what may have reached the display.
#[derive(Default)]
struct Modes {
    /// The keyboard-flags entry reached the terminal (its write was flushed).
    pushed: bool,
    /// Pointer reporting may have been set (its write was begun).
    pointer: bool,
}

/// Pointer reporting: normal tracking in SGR form. Set in this order and
/// reset in the reverse.
const POINTER: [DecPrivateModeCode; 2] = [
    DecPrivateModeCode::MouseTracking,
    DecPrivateModeCode::SGRMouse,
];

fn pointer(code: DecPrivateModeCode, set: bool) -> Csi {
    let mode = DecPrivateMode::Code(code);
    Csi::Mode(if set {
        Mode::SetDecPrivateMode(mode)
    } else {
        Mode::ResetDecPrivateMode(mode)
    })
}

impl Modes {
    /// Ask `out` for every mode, recording each as it goes.
    fn set(&mut self, out: &mut impl Write) -> io::Result<()> {
        execute!(out, EnterAlternateScreen)?;
        // After the switch, so the entry lands on the alternate screen's
        // stack and is popped from the same stack.
        let flags = KittyKeyboardFlags::DISAMBIGUATE_ESCAPE_CODES;
        write!(out, "{}", Csi::Keyboard(Keyboard::PushFlags(flags)))?;
        out.flush()?;
        self.pushed = true;
        // Resetting a mode never set is harmless; leaving one set is not.
        self.pointer = true;
        for code in POINTER {
            write!(out, "{}", pointer(code, true))?;
        }
        out.flush()?;
        execute!(out, EnableBracketedPaste, Hide)
    }

    /// Undo them on `out`: every step is attempted, the first error kept.
    fn reset(self, out: &mut impl Write, first: &mut Option<io::Error>) {
        // Never pop an entry this owner is not sure it pushed.
        if self.pushed {
            kept(
                first,
                write!(out, "{}", Csi::Keyboard(Keyboard::PopFlags(1))).and_then(|()| out.flush()),
            );
        }
        if self.pointer {
            // Each mode on its own: a failed reset of one never skips the
            // other, least of all normal tracking, which would keep sending
            // clicks to the shell.
            for code in POINTER.into_iter().rev() {
                kept(
                    first,
                    write!(out, "{}", pointer(code, false)).and_then(|()| out.flush()),
                );
            }
        }
        kept(
            first,
            execute!(
                out,
                DisableBracketedPaste,
                ResetColor,
                Show,
                LeaveAlternateScreen
            ),
        );
    }
}

/// The value, or `None` after keeping the error if it is the first.
fn kept<T>(first: &mut Option<io::Error>, result: io::Result<T>) -> Option<T> {
    result.map_err(|error| _ = first.get_or_insert(error)).ok()
}

/// Standard input and the display are both ours now (see [`ours`]). Both
/// answers are checked for failure before either counts, so a failed
/// terminal is reported even while the other is not ours.
pub(crate) fn both_ours() -> io::Result<bool> {
    let (input, display) = (input_ours()?, display_ours()?);
    Ok(input && display)
}

/// Standard input is ours to read and change now (see [`ours`]).
fn input_ours() -> io::Result<bool> {
    ours(io::stdin())
}

/// Standard output, the display, is ours to write now (see [`ours`]).
pub(crate) fn display_ours() -> io::Result<bool> {
    ours(io::stdout())
}

/// `true`: this process group is the foreground group of `terminal`, or it
/// is not our controlling terminal at all (`ENOTTY`: lent, no job control
/// applies). `false`: another group is in the foreground, which a stop or
/// a continue can change. Any other failure is the terminal's own (`EIO`
/// once it is hung up): an error, not a reason to wait.
fn ours(terminal: impl AsFd) -> io::Result<bool> {
    loop {
        match tcgetpgrp(terminal.as_fd()) {
            Ok(group) => return Ok(group == getpgrp()),
            Err(Errno::NOTTY) => return Ok(true),
            Err(Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
}

/// Read standard input, the controlling terminal, with SIGTTIN blocked on
/// this thread for just the read: from the background, Linux and macOS then
/// refuse it with `EIO` (as for a caller that blocks or ignores SIGTTIN)
/// instead of stopping the process group, and nothing is read. No signal is
/// generated, so none is left pending; the thread's mask is restored as
/// found, and other threads and child processes never see the block.
fn read_controlling(buf: &mut [u8]) -> io::Result<rustix::io::Result<usize>> {
    let ttin = SigSet::from(Signal::SIGTTIN);
    let before = ttin.thread_swap_mask(SigmaskHow::SIG_BLOCK)?;
    let read = rustix::io::read(io::stdin(), buf);
    if !before.contains(Signal::SIGTTIN) {
        ttin.thread_unblock()?;
    }
    Ok(read)
}

/// What a terminal is to this owner now.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Standing {
    /// Ours (see [`ours`]).
    Ours,
    /// Another group's foreground, which a stop or a continue can change.
    Others,
    /// Hung up: lost for good, never ours again.
    Lost,
}

/// Whether `terminal` hung up, or else [`ours`].
fn standing(terminal: impl AsFd) -> io::Result<Standing> {
    classify(terminal.as_fd(), ours)
}

/// [`standing`], given the ownership query. The query is asked first and
/// the hangup looked for after it, so a hangup at any point up to that
/// look is a loss, whether the query answered (perhaps before it) or
/// failed (perhaps because of it). Without a hangup seen, a failed query's
/// error is returned unchanged: an unanswered query is not a loss.
fn classify<'a>(
    terminal: BorrowedFd<'a>,
    query: impl FnOnce(BorrowedFd<'a>) -> io::Result<bool>,
) -> io::Result<Standing> {
    let owned = query(terminal);
    match (hung_up(terminal), owned) {
        (Ok(true), _) => Ok(Standing::Lost),
        (_, Err(error)) | (Err(error), Ok(_)) => Err(error),
        (Ok(false), Ok(true)) => Ok(Standing::Ours),
        (Ok(false), Ok(false)) => Ok(Standing::Others),
    }
}

/// `terminal` has hung up (or its descriptor failed), by a poll that
/// consumes nothing.
fn hung_up(terminal: BorrowedFd<'_>) -> io::Result<bool> {
    let mut fds = [PollFd::new(&terminal, PollFlags::PRI)];
    loop {
        match poll(&mut fds, Some(&Timespec::default())) {
            Ok(_) => return Ok(fds[0].revents().intersects(LOST)),
            Err(Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
}

/// What `poll` reports for a terminal that hung up (or a failed descriptor).
const LOST: PollFlags = PollFlags::HUP.union(PollFlags::ERR).union(PollFlags::NVAL);

/// `terminal` is lent: not our controlling terminal, so no job control
/// applies to it (see [`ours`]).
fn lent(terminal: impl AsFd) -> bool {
    tcgetpgrp(terminal.as_fd()) == Err(Errno::NOTTY)
}

/// What [`watch`] saw.
enum Watched {
    /// Either terminal hung up (or its descriptor failed).
    Lost,
    /// Standard input has something to read.
    Readable,
    /// Neither, within the timeout.
    Quiet,
}

/// Wait up to `timeout_ms` for either terminal to hang up and, if `read`
/// (both are ours), for standard input to be readable. Nothing is read or
/// written, so this is safe in the background. Priority data is asked of
/// both: macOS reports a hangup only to a poll asking for some data
/// (Linux always does), and no terminal sends priority data, so queued
/// input does not end a wait that is not reading.
fn watch(read: bool, timeout_ms: i64) -> io::Result<Watched> {
    let (stdin, stdout) = (io::stdin(), io::stdout());
    let input = if read {
        PollFlags::IN | PollFlags::PRI
    } else {
        PollFlags::PRI
    };
    let mut fds = [
        PollFd::new(&stdin, input),
        PollFd::new(&stdout, PollFlags::PRI),
    ];
    let timeout = Timespec {
        tv_sec: 0,
        tv_nsec: timeout_ms * 1_000_000,
    };
    match poll(&mut fds, Some(&timeout)) {
        Ok(0) | Err(Errno::INTR) => return Ok(Watched::Quiet),
        Ok(_) => {}
        Err(error) => return Err(error.into()),
    }
    if fds.iter().any(|fd| fd.revents().intersects(LOST)) {
        return Ok(Watched::Lost);
    }
    if read && fds[0].revents().contains(PollFlags::IN) {
        return Ok(Watched::Readable);
    }
    // Priority data alone: wait out the timeout rather than poll again at
    // once.
    std::thread::sleep(Duration::from_millis(timeout_ms.unsigned_abs()));
    Ok(Watched::Quiet)
}

fn readable(timeout_ms: i64) -> io::Result<bool> {
    let stdin = io::stdin();
    let mut fds = [PollFd::new(&stdin, PollFlags::IN)];
    let timeout = Timespec {
        tv_sec: 0,
        tv_nsec: timeout_ms * 1_000_000,
    };
    match poll(&mut fds, Some(&timeout)) {
        Ok(n) => Ok(n > 0),
        Err(Errno::INTR) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// Wakes the fullscreen loop when standard input has something to read,
/// without reading it: a thread polls it once per [`Readiness::arm`], so
/// all reading stays on the loop's thread, in step with acting on events.
pub(crate) struct Readiness {
    ready: tokio::sync::mpsc::Receiver<()>,
    arm: Option<mpsc::Sender<()>>,
    wake: UnixStream,
    thread: Option<JoinHandle<()>>,
}

impl Readiness {
    pub(crate) fn start() -> io::Result<Self> {
        let (wake, quit) = UnixStream::pair()?;
        let (ready_tx, ready) = tokio::sync::mpsc::channel(1);
        let (arm, armed) = mpsc::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("fullscreen-input".to_owned())
            .spawn(move || {
                while armed.recv().is_ok() {
                    let stdin = io::stdin();
                    let mut fds = [
                        PollFd::new(&stdin, PollFlags::IN),
                        PollFd::new(&quit, PollFlags::IN),
                    ];
                    loop {
                        match poll(&mut fds, None) {
                            Ok(_) | Err(Errno::INTR) => {}
                            Err(_) => return,
                        }
                        if !fds[1].revents().is_empty() {
                            return;
                        }
                        if !fds[0].revents().is_empty() {
                            break;
                        }
                    }
                    if ready_tx.blocking_send(()).is_err() {
                        return;
                    }
                }
            })?;
        let mut readiness = Self {
            ready,
            arm: Some(arm),
            wake,
            thread: Some(thread),
        };
        readiness.arm();
        Ok(readiness)
    }

    /// Standard input has something to read (or has ended).
    pub(crate) async fn ready(&mut self) -> io::Result<()> {
        self.ready
            .recv()
            .await
            .ok_or_else(|| io::Error::other("the input watcher stopped"))
    }

    /// Watch again, after reading what was ready.
    pub(crate) fn arm(&mut self) {
        if let Some(arm) = &self.arm {
            let _ = arm.send(());
        }
    }
}

impl Drop for Readiness {
    fn drop(&mut self) {
        self.arm = None;
        let _ = (&self.wake).write_all(&[0]);
        self.ready.close();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vt100::{MouseProtocolEncoding, MouseProtocolMode};

    /// A display that takes `room` bytes, then fails every write.
    struct Display {
        room: usize,
        written: Vec<u8>,
    }

    impl Write for Display {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if self.room == 0 {
                return Err(io::Error::other("display lost"));
            }
            let n = buf.len().min(self.room);
            self.room -= n;
            self.written.extend_from_slice(&buf[..n]);
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// However much of a take's writes reached the display before they
    /// failed, leaving resets every mode, pointer reporting included, and
    /// pops the keyboard entry only if all of it was pushed.
    #[test]
    fn leaving_undoes_a_take_that_failed_part_way() {
        let mut whole = Vec::new();
        Modes::default().set(&mut whole).unwrap();
        let text = String::from_utf8(whole.clone()).unwrap();
        assert!(text.contains("\x1b[?1000h\x1b[?1006h"), "{text:?}");
        let push = "\x1b[>1u";
        for room in 0..=whole.len() {
            let mut display = Display {
                room,
                written: Vec::new(),
            };
            let mut modes = Modes::default();
            assert_eq!(modes.set(&mut display).is_ok(), room == whole.len());
            let taken = display.written;
            let mut left = Vec::new();
            let mut first = None;
            modes.reset(&mut left, &mut first);
            assert!(first.is_none());
            let mut parser = vt100::Parser::default();
            parser.process(&taken);
            parser.process(&left);
            let screen = parser.screen();
            let state = (
                screen.mouse_protocol_mode(),
                screen.mouse_protocol_encoding(),
                screen.alternate_screen(),
                screen.bracketed_paste(),
                screen.hide_cursor(),
            );
            let none = (
                MouseProtocolMode::None,
                MouseProtocolEncoding::Default,
                false,
                false,
                false,
            );
            assert_eq!(state, none, "{room} of {} bytes", whole.len());
            let pushed = String::from_utf8_lossy(&taken).contains(push);
            let popped = String::from_utf8_lossy(&left).matches("\x1b[<1u").count();
            assert_eq!(popped, usize::from(pushed), "{room} bytes");
        }
    }

    /// A display that fails one write or flush, the `fail`th, and takes
    /// everything else.
    struct Glitch {
        fail: usize,
        ops: usize,
        written: Vec<u8>,
        /// Bytes taken before each write or flush.
        at: Vec<usize>,
    }

    impl Glitch {
        fn op(&mut self) -> io::Result<()> {
            self.at.push(self.written.len());
            self.ops += 1;
            if self.ops - 1 == self.fail {
                return Err(io::Error::other("display busy"));
            }
            Ok(())
        }
    }

    impl Write for Glitch {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.op()?;
            self.written.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            self.op()
        }
    }

    /// One failed write or flush while leaving skips nothing after it:
    /// each pointer mode reset and the screen restoration are still
    /// written, and the failure is reported.
    #[test]
    fn leaving_goes_on_after_one_failed_reset() {
        let leave = |fail| {
            let mut modes = Modes::default();
            modes.set(&mut Vec::new()).unwrap();
            let mut display = Glitch {
                fail,
                ops: 0,
                written: Vec::new(),
                at: Vec::new(),
            };
            let mut first = None;
            modes.reset(&mut display, &mut first);
            (display, first)
        };
        let (clean, first) = leave(usize::MAX);
        assert!(first.is_none());
        let text = String::from_utf8(clean.written).unwrap();
        let sequences = ["\x1b[<1u", "\x1b[?1006l", "\x1b[?1000l"];
        let spans = sequences.map(|sequence| {
            let start = text.find(sequence).unwrap();
            (sequence, start..start + sequence.len())
        });
        let outer = &text[spans[2].1.end..];
        assert!(outer.contains("\x1b[?1049l"), "{text:?}");
        // Pop, then the pointer modes, then the screen.
        assert!(
            spans.windows(2).all(|w| w[0].1.end <= w[1].1.start),
            "{text:?}"
        );
        for (fail, &at) in clean.at.iter().enumerate() {
            if at >= spans[2].1.end {
                break;
            }
            let (display, first) = leave(fail);
            assert!(first.is_some(), "op {fail} at byte {at}");
            let written = String::from_utf8(display.written).unwrap();
            for (sequence, span) in &spans {
                assert!(
                    span.contains(&at) || written.contains(sequence),
                    "op {fail} at byte {at}: {sequence:?} missing from {written:?}"
                );
            }
            assert!(written.ends_with(outer), "op {fail}: {written:?}");
        }
    }

    /// A PTY's master and its slave, which is never a controlling terminal.
    /// Both are opened close-on-exec (as `std` opens every file), so no
    /// process another test starts meanwhile keeps the master open: only
    /// dropping it here hangs up the slave. `posix_openpt` cannot ask for
    /// that on macOS; opening `/dev/ptmx`, which it does, can.
    fn lent_pty() -> (std::fs::File, std::fs::File) {
        use rustix::{
            io::{FdFlags, fcntl_getfd},
            pty::{grantpt, ptsname, unlockpt},
        };
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt, os::unix::fs::OpenOptionsExt};
        let open = |path: &OsStr| {
            std::fs::File::options()
                .read(true)
                .write(true)
                .custom_flags(nix::libc::O_NOCTTY)
                .open(path)
                .unwrap()
        };
        let master = open(OsStr::new("/dev/ptmx"));
        grantpt(&master).unwrap();
        unlockpt(&master).unwrap();
        let name = ptsname(&master, Vec::new()).unwrap();
        let slave = open(OsStr::from_bytes(name.as_bytes()));
        for end in [&master, &slave] {
            assert!(fcntl_getfd(end).unwrap().contains(FdFlags::CLOEXEC));
        }
        (master, slave)
    }

    /// Close `master` and wait, at most a bounded time, until the kernel
    /// reports `slave` hung up (`POLLHUP` or `POLLERR`). Closing the last
    /// descriptor is what hangs the slave up, and a process another test
    /// is starting can hold a copy of every descriptor for a moment, so
    /// the hangup can come a little after the close. Nothing is read.
    fn hang_up(master: std::fs::File, slave: BorrowedFd<'_>) {
        const WAIT: Duration = Duration::from_secs(5);
        drop(master);
        let deadline = std::time::Instant::now() + WAIT;
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            let timeout = Timespec::try_from(left).unwrap();
            let mut fds = [PollFd::new(&slave, PollFlags::PRI)];
            match poll(&mut fds, Some(&timeout)) {
                Ok(0) => panic!("no hangup within {WAIT:?} of closing the master"),
                Ok(_) => {}
                Err(Errno::INTR) => continue,
                Err(error) => panic!("waiting for the hangup: {error}"),
            }
            let revents = fds[0].revents();
            assert!(
                revents.intersects(PollFlags::HUP | PollFlags::ERR)
                    && !revents.contains(PollFlags::NVAL),
                "waiting for the hangup: {revents:?}"
            );
            return;
        }
    }

    /// The far end closes while the ownership query is being asked (here,
    /// right before the real one): a loss, whatever the query then
    /// answers (Linux: `EIO`; macOS: still not controlling).
    #[test]
    fn a_hangup_during_the_ownership_query_is_a_loss() {
        let (master, slave) = lent_pty();
        let mut master = Some(master);
        let standing = classify(slave.as_fd(), |terminal| {
            hang_up(master.take().unwrap(), terminal);
            ours(terminal)
        });
        assert_eq!(standing.unwrap(), Standing::Lost);
    }

    /// With no hangup, the query's own answer stands, and its error is
    /// returned unchanged rather than taken for a loss.
    #[test]
    fn without_a_hangup_the_ownership_query_decides() {
        let (_master, slave) = lent_pty();
        let terminal = slave.as_fd();
        assert_eq!(classify(terminal, |_| Ok(true)).unwrap(), Standing::Ours);
        assert_eq!(classify(terminal, |_| Ok(false)).unwrap(), Standing::Others);
        assert_eq!(classify(terminal, ours).unwrap(), Standing::Ours);
        for errno in [Errno::IO, Errno::NXIO] {
            let error = classify(terminal, |_| Err(errno.into())).unwrap_err();
            assert_eq!(error.raw_os_error(), Some(errno.raw_os_error()));
        }
    }

    /// A hangup already there is a loss even when the query answers.
    #[test]
    fn a_terminal_that_hung_up_is_lost_whatever_the_query_says() {
        let (master, slave) = lent_pty();
        hang_up(master, slave.as_fd());
        for answer in [Ok(true), Ok(false), Err(Errno::IO)] {
            let standing = classify(slave.as_fd(), |_| answer.map_err(io::Error::from));
            assert_eq!(standing.unwrap(), Standing::Lost);
        }
    }
}
