//! The GNU Readline declarations used, from `readline/readline.h` 8.1 to
//! 8.3. All are public, documented Readline interfaces.

use std::ffi::{c_char, c_int, c_ulong, c_void};

pub type GetcFunction = unsafe extern "C" fn(*mut libc::FILE) -> c_int;
pub type VoidFunction = unsafe extern "C" fn();

/// `rl_readline_state` bit `RL_STATE_TERMPREPPED`, unchanged since 6.0.
pub const STATE_TERMPREPPED: c_ulong = 0x0000004;

// Linked by build.rs, which checks the header is GNU Readline 8.1 to 8.x.
// Every variable but the first two (which Readline defines once) is written
// after startup, by Readline or by the child, so those are `static mut` and
// accessed only through raw pointers.
unsafe extern "C" {
    pub static rl_gnu_readline_p: c_int;
    pub static rl_readline_version: c_int;
    pub static mut rl_readline_name: *const c_char;
    pub static mut rl_terminal_name: *const c_char;
    pub static mut rl_change_environment: c_int;
    pub static mut rl_catch_signals: c_int;
    pub static mut rl_catch_sigwinch: c_int;
    pub static mut rl_getc_function: Option<GetcFunction>;
    pub static mut rl_deprep_term_function: Option<VoidFunction>;
    pub static mut rl_readline_state: c_ulong;
    pub static mut rl_instream: *mut libc::FILE;
    pub static mut rl_outstream: *mut libc::FILE;
    pub static mut rl_prompt: *mut c_char;
    pub static mut rl_display_prompt: *mut c_char;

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
    pub fn rl_deprep_terminal();
    pub fn readline(prompt: *const c_char) -> *mut c_char;
    pub fn rl_free(memory: *mut c_void);
    pub fn add_history(line: *const c_char);
}
