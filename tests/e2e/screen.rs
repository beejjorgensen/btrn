//! The terminal screen as the user would see it, built by feeding the
//! program's output through a terminal emulator.

use crate::pty::Pty;
use std::num::NonZeroU16;
use std::time::{Duration, Instant};

/// How long a journey step may take before the test fails.
const STEP_TIMEOUT: Duration = Duration::from_secs(5);

pub struct Screen {
    parser: vt100::Parser,
}

impl Screen {
    pub fn new(cols: u16, rows: u16) -> Self {
        let size = |value| NonZeroU16::new(value).expect("non-zero terminal size");
        Self {
            parser: vt100::Parser::new(size(rows), size(cols), 0),
        }
    }

    pub fn process(&mut self, bytes: &[u8]) {
        self.parser.process(bytes);
    }

    /// Reads `pty` output until `ready` holds for the screen, failing the
    /// test with `step` and the screen contents after five seconds.
    pub fn wait_for(&mut self, pty: &Pty, step: &str, ready: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + STEP_TIMEOUT;
        while !ready(self) {
            match pty.read_until(deadline) {
                Some(bytes) => self.process(&bytes),
                None => panic!("timed out waiting for {step}; screen:\n{}", self.dump()),
            }
        }
    }

    /// The visible rows as plain text, without trailing spaces.
    pub fn rows(&self) -> Vec<String> {
        let (_, cols) = self.parser.screen().size();
        self.parser
            .screen()
            .rows(0, cols.get())
            .map(|row| row.trim_end().to_owned())
            .collect()
    }

    pub fn contains(&self, text: &str) -> bool {
        self.rows().iter().any(|row| row.contains(text))
    }

    /// The first visible row containing `text`, and its index.
    pub fn row_containing(&self, text: &str) -> Option<(u16, String)> {
        self.rows()
            .into_iter()
            .enumerate()
            .find(|(_, row)| row.contains(text))
            .map(|(index, row)| (u16::try_from(index).expect("row index fits"), row))
    }

    /// Whether the cell at `row`, `col` (0-based) is in inverse video.
    pub fn is_inverse(&self, row: u16, col: u16) -> bool {
        self.parser
            .screen()
            .cell(row, col)
            .is_some_and(vt100::Cell::inverse)
    }

    /// The screen with row numbers, for failure messages.
    pub fn dump(&self) -> String {
        self.rows()
            .iter()
            .enumerate()
            .map(|(index, row)| format!("{index:>2}|{row}\n"))
            .collect()
    }
}
