//! The standalone program's job control: who may take a stop, and when.
//!
//! A stop (SIGTSTP) must not take the program while its prompt child has
//! the terminal raw, or while a paste is still being read; but what the
//! user asked for last must win, and the kernel already knows that: while
//! every thread blocks SIGTSTP, the signal stays pending, a later SIGCONT
//! (whatever its disposition or mask) withdraws it, and a later SIGTSTP
//! makes it pending again. So the program never catches, records, or
//! sends itself either signal. It only asks the kernel, at a moment the
//! prompt says is safe, whether a stop is pending, and lets it through by
//! unblocking it.
//!
//! For that, every thread must block SIGTSTP while a prompt is open, and
//! one thread must be left to take the stop. [`standalone`] arranges both
//! before any other thread exists: the program runs on a new thread, which
//! every thread it starts inherits SIGTSTP blocked from, and the original
//! thread becomes the *holder*. The holder keeps the mask it was started
//! with, so outside prompts a stop reaches it as it would have reached the
//! program (or stays pending, if the program blocked SIGTSTP). macOS posts
//! a signal that every thread blocks to the first thread, which is the
//! holder; Linux delivers it to whichever thread unblocks it.

use crate::editor::Editor;
use crate::os;
use std::io::{self, IsTerminal};
use std::path::PathBuf;
use std::sync::mpsc;

/// The program's stack: what a main thread gets by default.
const STACK: usize = 8 * 1024 * 1024;

/// Run `program_main` as the standalone program at `program` (whose `main`
/// calls [`crate::run_child_if_requested`] first), with an [`Editor`] when
/// standard input and output are terminals, and return what it returns.
///
/// Call this from `main`, on its original thread, before any other thread
/// exists (it panics otherwise): `program_main` then runs on a new thread,
/// and it and every thread it starts block SIGTSTP for good, while this
/// thread takes stops as the program's own. The caller declares that this
/// process is that program and owns its signal handling (see
/// [`Editor::read_line`]); a library has no business doing that to its
/// host. A program must not unblock SIGTSTP on its threads, or change this
/// thread's mask while `program_main` runs; a process it starts inherits
/// SIGTSTP blocked (as `std::process::Command` keeps the mask) and must
/// unblock it, as the prompt child does. Whatever mask and SIGTSTP
/// disposition this thread has when called is the program's, and it is
/// this thread's again when this returns. Without terminals, nothing is
/// changed: `program_main` runs here, with no editor.
pub fn standalone<T: Send>(
    program: impl Into<PathBuf>,
    program_main: impl FnOnce(Option<Editor>) -> T + Send,
) -> T {
    if !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        return program_main(None);
    }
    assert!(
        os::thread_count().is_none_or(|count| count == 1),
        "readline_ffi::standalone must run on the original thread before any other starts"
    );
    let program = program.into();
    let own = os::thread_mask().expect("this thread's signal mask");
    let (holder, requests) = mpsc::channel();
    std::thread::scope(|scope| {
        let main = os::blocking(&[libc::SIGTSTP], || {
            std::thread::Builder::new()
                .name("main".to_owned())
                .stack_size(STACK)
                .spawn_scoped(scope, move || {
                    let holder = Holder(holder);
                    let _finished = Finished(holder.clone());
                    program_main(Some(Editor::new(program, holder)))
                })
        })
        .expect("blocking SIGTSTP")
        .expect("starting the program's thread");
        hold(&requests, &own);
        main.join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

/// What a prompt asks of the holder.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Ask {
    /// Block SIGTSTP: a prompt is opening.
    Hold,
    /// Whether a stop is pending, and what would become of it.
    Pending,
    /// Let a pending stop through now, under the program's disposition:
    /// the terminal is restored.
    Deliver,
    /// Back to the program's own mask: the prompt is over and the terminal
    /// restored, so a stop still pending, unless the program blocks
    /// SIGTSTP, takes effect now.
    Release,
    /// The program has returned.
    Finish,
}

/// A stop the kernel holds for the program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stop {
    None,
    /// Pending, and the program would take it.
    Deliverable,
    /// Pending, but the program itself blocks SIGTSTP: it stays the
    /// program's, for when it unblocks it.
    Held,
    /// Pending but ignored (Linux keeps a blocked ignored signal pending):
    /// no stop.
    Ignored,
}

type Request = (Ask, Option<mpsc::SyncSender<Stop>>);

/// The way to the holder thread.
#[derive(Clone)]
pub(crate) struct Holder(mpsc::Sender<Request>);

impl Holder {
    /// Have the holder do `ask`; an error once the program has returned.
    pub(crate) fn ask(&self, ask: Ask) -> io::Result<Stop> {
        let (reply, answer) = mpsc::sync_channel(1);
        self.0.send((ask, Some(reply))).map_err(|_| gone())?;
        answer.recv().map_err(|_| gone())
    }
}

fn gone() -> io::Error {
    io::Error::other("the standalone program has returned; prompts are over")
}

/// Tells the holder the program returned (or panicked).
struct Finished(Holder);

impl Drop for Finished {
    fn drop(&mut self) {
        let _ = self.0.0.send((Ask::Finish, None));
    }
}

/// The holder: this thread, with the program's own mask `own` except while
/// a prompt holds SIGTSTP, doing what prompts ask until the program
/// returns.
fn hold(requests: &mpsc::Receiver<Request>, own: &libc::sigset_t) {
    while let Ok((ask, reply)) = requests.recv() {
        let stop = match ask {
            Ask::Finish => break,
            Ask::Hold => {
                let _ = os::block(libc::SIGTSTP);
                Stop::None
            }
            Ask::Pending => pending(own),
            Ask::Deliver => {
                let stop = pending(own);
                if stop == Stop::Deliverable {
                    // A SIGCONT since has withdrawn it, and then nothing
                    // happens: the kernel decides.
                    let _ = os::deliver(libc::SIGTSTP);
                }
                stop
            }
            Ask::Release => {
                os::set_mask(own);
                Stop::None
            }
        };
        if let Some(reply) = reply {
            let _ = reply.send(stop);
        }
    }
    os::set_mask(own);
}

fn pending(own: &libc::sigset_t) -> Stop {
    if !os::is_pending(libc::SIGTSTP) {
        Stop::None
    } else if os::is_ignored(libc::SIGTSTP) {
        Stop::Ignored
    } else if os::contains(own, libc::SIGTSTP) {
        Stop::Held
    } else {
        Stop::Deliverable
    }
}
