use find_torrent::{cli, config::HostDefaults};
use std::process::ExitCode;

fn main() -> ExitCode {
    // A prompt child serves its prompt and exits here, before anything
    // else of the program runs.
    #[cfg(unix)]
    readline_ffi::run_child_if_requested();
    let args = match cli::command(std::env::args_os()) {
        Ok(args) => args,
        Err(code) => return code.into(),
    };
    // The fullscreen UI owns its terminal; it never reads a CLI prompt.
    #[cfg(unix)]
    let tui = args.tui;
    let program = move || cli::run_command(args, &HostDefaults::default());
    #[cfg(unix)]
    let code = if tui {
        fullscreen(program)
    } else {
        with_readline(program).unwrap_or_else(|error| {
            use std::io::Write;
            let _ = writeln!(
                std::io::stderr().lock(),
                "error: cannot start interactive prompts: {error}"
            );
            1
        })
    };
    #[cfg(not(unix))]
    let code = program();
    code.into()
}

/// Run `program` as the fullscreen find-torrent program, which owns
/// SIGTSTP and SIGINT while fullscreen. Called on the original thread
/// before any other starts, as [`find_torrent::tui::fullscreen::standalone`]
/// requires.
#[cfg(unix)]
fn fullscreen<T>(program: impl FnOnce() -> T) -> T {
    use find_torrent::tui::fullscreen::{SignalQueries, standalone};
    use readline_ffi::signals::{is_ignored, is_pending};

    let queries = SignalQueries {
        pending: is_pending,
        ignored: is_ignored,
    };
    standalone(queries, program)
}

/// Run `program` as the find-torrent program, which owns its signal
/// handling and edits prompts with GNU Readline in a child of its own
/// binary. Called on the original thread before any other starts, as
/// [`readline_ffi::standalone`] requires.
#[cfg(unix)]
fn with_readline<T: Send>(program: impl FnOnce() -> T + Send) -> std::io::Result<T> {
    use find_torrent::terminal::{Terminal, install_line_editor};

    let Ok(executable) = std::env::current_exe() else {
        return Ok(program());
    };
    readline_ffi::standalone(executable, |editor| {
        if let Some(editor) = editor {
            install_line_editor(move |prompt: &str, terminal: &Terminal| {
                let name = terminal.name.as_deref().filter(|_| terminal.escapes);
                editor.read_line(prompt, name, terminal.escapes)
            });
        }
        program()
    })
}
