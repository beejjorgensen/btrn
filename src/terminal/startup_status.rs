//! The startup progress lines (`Connecting to <host>...Done.`,
//! `Logging in...`) shown on
//! stdout in the normal screen and cooked mode before the first full screen
//! opens. See [screens](../../docs/screens.md#startup-status--implemented).

use crate::terminal::selector;
use crossterm::terminal;
use std::io::{self, IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};

const DONE: &str = "Done.";

/// Whether progress lines are drawn: interactive mode with stdout a terminal.
static ENABLED: AtomicBool = AtomicBool::new(false);
/// Whether a step's line has been started but not yet ended, so other output
/// must first end it.
static OPEN: AtomicBool = AtomicBool::new(false);
/// Whether the open step's line gets `Done.` when the step succeeds.
static OPEN_WANTS_DONE: AtomicBool = AtomicBool::new(false);

/// Turns progress lines on when stdout is a terminal.
pub(crate) fn enable() {
    ENABLED.store(io::stdout().is_terminal(), Ordering::SeqCst);
}

/// Starts a step's line, first finishing the previous step. Does nothing
/// when not enabled; a write failure only leaves the line unshown.
pub(crate) fn show(text: &str) {
    start_step(text, false);
}

/// Like [`show`], but the line gets `Done.` when the step succeeds.
pub(crate) fn show_with_done(text: &str) {
    start_step(text, true);
}

fn start_step(text: &str, wants_done: bool) {
    if !ENABLED.load(Ordering::SeqCst) {
        return;
    }
    finish();
    let width = terminal::size().map_or(80, |(width, _)| width);
    if render_step(&mut io::stdout().lock(), text, width, wants_done).is_ok() {
        OPEN_WANTS_DONE.store(wants_done, Ordering::SeqCst);
        OPEN.store(true, Ordering::SeqCst);
    }
}

/// Ends the open step's line because the step succeeded, appending `Done.`
/// when the step asked for it.
pub(crate) fn finish() {
    if OPEN.swap(false, Ordering::SeqCst) {
        let mut output = io::stdout().lock();
        let _ = if OPEN_WANTS_DONE.load(Ordering::SeqCst) {
            render_done(&mut output)
        } else {
            render_line_end(&mut output)
        };
    }
}

/// Ends the open step's line without `Done.`, so that a message that
/// interrupts the step starts on its own line.
pub(crate) fn end_line() {
    if OPEN.swap(false, Ordering::SeqCst) {
        let _ = render_line_end(&mut io::stdout().lock());
    }
}

/// Writes `text` without ending the line. The last column is left free so
/// the cursor never wraps, and with `wants_done` the text is fitted so that
/// `Done.` still fits before it.
fn render_step(
    output: &mut impl Write,
    text: &str,
    width: u16,
    wants_done: bool,
) -> io::Result<()> {
    let reserved = 1 + if wants_done { DONE.len() as u16 } else { 0 };
    selector::write_line(output, text, false, width.saturating_sub(reserved), false)?;
    output.flush()
}

fn render_done(output: &mut impl Write) -> io::Result<()> {
    output.write_all(DONE.as_bytes())?;
    render_line_end(output)
}

fn render_line_end(output: &mut impl Write) -> io::Result<()> {
    output.write_all(b"\n")?;
    output.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rendered(text: &str, width: u16, wants_done: bool) -> String {
        let mut output = Vec::new();
        render_step(&mut output, text, width, wants_done).unwrap();
        String::from_utf8(output).unwrap()
    }

    #[test]
    fn steps_are_on_their_own_lines_and_only_some_get_done() {
        let mut output = Vec::new();
        render_step(&mut output, "Connecting to example.com...", 80, true).unwrap();
        render_done(&mut output).unwrap();
        render_step(&mut output, "Logging in...", 80, false).unwrap();
        render_line_end(&mut output).unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            "Connecting to example.com...Done.\nLogging in...\n"
        );
    }

    #[test]
    fn steps_replace_control_characters_and_fit_the_width() {
        assert_eq!(
            rendered("Opening a\u{1b}[2Jb...", 80, false),
            "Opening a\u{fffd}[2Jb..."
        );
        // 12 columns: 6 for the text, 5 for `Done.`, 1 left free.
        assert_eq!(rendered("Connecting...", 12, true), "Conne…");
        // Without `Done.`, only the last column is left free.
        assert_eq!(rendered("Logging in...", 12, false), "Logging in…");
    }

    #[test]
    fn nothing_is_written_or_opened_while_disabled() {
        // Tests never call `enable`, so `show` must not open a line.
        show_with_done("Connecting to example.com...");
        show("Logging in...");
        assert!(!OPEN.load(Ordering::SeqCst));
        finish();
        end_line();
        assert!(!OPEN.load(Ordering::SeqCst));
    }
}
