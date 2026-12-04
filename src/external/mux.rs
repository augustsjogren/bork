//! The terminal multiplexer that hosts agent sessions. Callers use these
//! functions instead of a specific backend, so a second backend (Rex) can sit
//! next to tmux. For now every function forwards to tmux.
//!
//! tmux-only behaviour, like the `bork-tui` wrapper session and popups, stays
//! in `tmux` and isn't exposed here.

use std::collections::HashSet;
use std::path::Path;

use crate::error::AppError;
use crate::external::tmux;

pub use tmux::TUICR_WINDOW;

pub fn session_exists(name: &str) -> bool {
    tmux::session_exists(name)
}

pub fn is_pane_alive(session: &str) -> bool {
    tmux::is_pane_alive(session)
}

pub fn list_sessions() -> HashSet<String> {
    tmux::list_sessions()
}

pub fn create_session(name: &str, cwd: &Path) -> Result<(), AppError> {
    tmux::create_session(name, cwd)
}

pub fn create_session_with_env(
    name: &str,
    cwd: &Path,
    env: &[(&str, &str)],
) -> Result<(), AppError> {
    tmux::create_session_with_env(name, cwd, env)
}

// Only called outside tests: the agent module stubs these under test.
#[cfg_attr(test, allow(dead_code))]
pub fn kill_session(name: &str) -> Result<bool, AppError> {
    tmux::kill_session(name)
}

// Only called outside tests: the agent module stubs these under test.
#[cfg_attr(test, allow(dead_code))]
pub fn pane_pids(name: &str) -> Result<Vec<i32>, AppError> {
    tmux::pane_pids(name)
}

pub fn send_keys(session: &str, keys: &str) -> Result<(), AppError> {
    tmux::send_keys(session, keys)
}

pub fn type_line(target: &str, text: &str) -> Result<(), AppError> {
    tmux::type_line(target, text)
}

pub fn agent_pane(session: &str) -> String {
    tmux::agent_pane(session)
}

pub fn is_shell(command: &str) -> bool {
    tmux::is_shell(command)
}

pub fn current_session() -> Option<String> {
    tmux::current_session()
}

pub fn session_attached(session: &str) -> bool {
    tmux::session_attached(session)
}

pub fn pane_current_command(target: &str) -> Option<String> {
    tmux::pane_current_command(target)
}

pub fn capture_pane_history(target: &str, lines: usize) -> String {
    tmux::capture_pane_history(target, lines)
}

pub fn create_window(session: &str, window_name: &str, cwd: &Path) -> Result<(), AppError> {
    tmux::create_window(session, window_name, cwd)
}

pub fn create_command_window(
    session: &str,
    name: &str,
    cwd: &Path,
    command: &str,
) -> Result<(), AppError> {
    tmux::create_command_window(session, name, cwd, command)
}

pub fn window_ids(session: &str, name: &str) -> Result<Vec<String>, AppError> {
    tmux::window_ids(session, name)
}

pub fn rename_window(session: &str, window_name: &str) -> Result<(), AppError> {
    tmux::rename_window(session, window_name)
}

pub fn select_window(session: &str, window_name: &str) -> Result<(), AppError> {
    tmux::select_window(session, window_name)
}

pub fn window_option(target: &str, option: &str) -> Option<String> {
    tmux::window_option(target, option)
}

pub fn set_window_option(target: &str, option: &str, value: &str) -> Result<(), AppError> {
    tmux::set_window_option(target, option, value)
}

pub fn respawn_pane(target: &str, cwd: &Path) -> Result<(), AppError> {
    tmux::respawn_pane(target, cwd)
}
