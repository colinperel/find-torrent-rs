//! The GNU Readline declarations used, from `readline/readline.h` 8.1 to
//! 8.3. All are public, documented Readline interfaces.

use std::ffi::{c_char, c_int, c_ulong, c_void};

pub type GetcFunction = unsafe extern "C" fn(*mut libc::FILE) -> c_int;

/// `rl_readline_state` bit `RL_STATE_TERMPREPPED`, unchanged since 6.0.
pub const STATE_TERMPREPPED: c_ulong = 0x0000004;
/// `rl_readline_state` bit `RL_STATE_READCMD`, unchanged since 6.0.
pub const STATE_READCMD: c_ulong = 0x0000008;
/// Returned by an `rl_getc_function` for a read error while reading a
/// command key (`READERR`).
pub const READERR: c_int = -2;

// Linked by build.rs, which checks the header is GNU Readline 8.1 to 8.x.
unsafe extern "C" {
    pub static rl_gnu_readline_p: c_int;
    pub static rl_readline_version: c_int;
    pub static mut rl_readline_name: *const c_char;
    pub static mut rl_terminal_name: *const c_char;
    pub static mut rl_change_environment: c_int;
    pub static mut rl_catch_signals: c_int;
    pub static mut rl_catch_sigwinch: c_int;
    pub static mut rl_getc_function: Option<GetcFunction>;
    pub static rl_readline_state: c_ulong;
    pub static mut rl_instream: *mut libc::FILE;
    pub static rl_outstream: *mut libc::FILE;
    pub static rl_prompt: *const c_char;
    pub static rl_display_prompt: *const c_char;

    pub fn rl_initialize() -> c_int;
    pub fn rl_parse_and_bind(line: *mut c_char) -> c_int;
    pub fn rl_resize_terminal();
    pub fn rl_reset_screen_size();
    pub fn rl_set_prompt(prompt: *const c_char) -> c_int;
    pub fn rl_forced_update_display() -> c_int;
    pub fn rl_clear_visible_line() -> c_int;
    pub fn rl_echo_signal_char(signal: c_int);
    pub fn rl_free_line_state();
    pub fn rl_cleanup_after_signal();
    pub fn rl_reset_after_signal();
    pub fn readline(prompt: *const c_char) -> *mut c_char;
    pub fn rl_free(memory: *mut c_void);
    pub fn add_history(line: *const c_char);
}
