use find_torrent::{cli::entrypoint, config::HostDefaults};
use std::process::ExitCode;

fn main() -> ExitCode {
    // A prompt child serves its prompt and exits here, before anything
    // else of the program runs.
    #[cfg(unix)]
    readline_ffi::run_child_if_requested();
    let program = || entrypoint(std::env::args_os(), &HostDefaults::default());
    #[cfg(unix)]
    let code = with_readline(program);
    #[cfg(not(unix))]
    let code = program();
    code.into()
}

/// Run `program` as the find-torrent program, which owns its signal
/// handling and edits prompts with GNU Readline in a child of its own
/// binary. Called on the original thread before any other starts, as
/// [`readline_ffi::standalone`] requires.
#[cfg(unix)]
fn with_readline<T: Send>(program: impl FnOnce() -> T + Send) -> T {
    use find_torrent::terminal::{Terminal, install_line_editor};

    let Ok(executable) = std::env::current_exe() else {
        return program();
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
