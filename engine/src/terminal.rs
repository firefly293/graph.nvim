//! Terminal lifecycle management for raw mode, alternate screen, and mouse.
//!
//! Provides [`TerminalGuard`], an RAII wrapper around Ratatui's
//! [`CrosstermBackend`] terminal that installs a panic hook once and restores
//! the host terminal cleanly on normal exit, error, or panic.

use std::io::{self, Stdout};
use std::sync::Once;

use crossterm::cursor::Show;
use crossterm::event::{DisableMouseCapture, EnableMouseCapture};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode,
    enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

/// Ratatui terminal backed by crossterm writing to standard output.
pub type Tui = Terminal<CrosstermBackend<Stdout>>;

/// Ensures the terminal-restoring panic hook is installed at most once.
static PANIC_HOOK: Once = Once::new();

/// RAII guard that initializes the TUI and restores the terminal on drop.
pub struct TerminalGuard {
    /// Underlying Ratatui terminal instance.
    terminal: Tui,
}

impl TerminalGuard {
    /// Installs the panic hook, enables raw mode, enters the alternate screen,
    /// enables mouse capture, and constructs the Ratatui [`Tui`].
    pub fn init() -> io::Result<Self> {
        install_panic_hook();
        enable_raw_mode()?;

        let mut stdout = io::stdout();
        if let Err(err) =
            execute!(stdout, EnterAlternateScreen, EnableMouseCapture)
        {
            let _ = restore();
            return Err(err);
        }

        let backend = CrosstermBackend::new(stdout);
        let terminal = match Terminal::new(backend) {
            Ok(term) => term,
            Err(err) => {
                let _ = restore();
                return Err(err);
            }
        };

        Ok(Self { terminal })
    }

    /// Returns a mutable reference to the underlying Ratatui [`Tui`].
    pub fn terminal_mut(&mut self) -> &mut Tui {
        &mut self.terminal
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = restore();
    }
}

/// Restores the terminal by disabling mouse capture, leaving the alternate
/// screen, showing the cursor, and disabling raw mode.
pub fn restore() -> io::Result<()> {
    let mut stdout = io::stdout();
    let exec_res =
        execute!(stdout, DisableMouseCapture, LeaveAlternateScreen, Show);
    let raw_res = disable_raw_mode();
    exec_res.and(raw_res)
}

/// Registers a panic hook once that restores terminal state before printing the
/// original panic output.
fn install_panic_hook() {
    PANIC_HOOK.call_once(|| {
        let original = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let _ = restore();
            original(info);
        }));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panic_hook_install_is_idempotent() {
        install_panic_hook();
        install_panic_hook();
        assert!(PANIC_HOOK.is_completed());
    }

    #[test]
    fn terminal_guard_exposes_expected_methods() {
        let _: fn() -> io::Result<TerminalGuard> = TerminalGuard::init;
        let _: fn(&mut TerminalGuard) -> &mut Tui = TerminalGuard::terminal_mut;
        let _: fn() -> io::Result<()> = restore;
    }
}
