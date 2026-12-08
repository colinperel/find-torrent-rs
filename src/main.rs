fn main() {
    // A prompt child serves its prompt and exits here, before anything
    // else of the program runs.
    #[cfg(unix)]
    readline_ffi::run_child_if_requested();
    #[cfg(unix)]
    install_readline();
}

/// This process is the find-torrent program: it owns its signal handling
/// and edits prompts with GNU Readline in a child of its own binary.
#[cfg(unix)]
fn install_readline() {
    use find_torrent::terminal::{Terminal, install_line_editor};

    let Ok(program) = std::env::current_exe() else {
        return;
    };
    let editor = readline_ffi::Editor::standalone(program);
    install_line_editor(move |prompt: &str, terminal: &Terminal| {
        let name = terminal.name.as_deref().filter(|_| terminal.escapes);
        editor.read_line(prompt, name, terminal.escapes)
    });
}
