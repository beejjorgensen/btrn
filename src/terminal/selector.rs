use crate::state::selector_cursor::SelectorCommand;
use crate::terminal::wrap;
use crossterm::cursor::{MoveTo, RestorePosition, SavePosition};
use crossterm::event::KeyCode;
use crossterm::style::{Attribute, SetAttribute};
use crossterm::terminal::{Clear, ClearType};
use crossterm::QueueableCommand;
use std::io::{self, Write};

/// Letters that are commands on either selector screen and are therefore
/// never given to a row: `c` catches up, `q` quits, `J` junks, `N` and `P`
/// move between groups, `O` picks the newsgroup order, and `R` reverses it.
/// Matching is case-sensitive, so the lowercase forms stay row letters. Both selectors
/// share one letter set, so a command on one is skipped on the other.
const COMMAND_LETTERS: [char; 7] = ['c', 'q', 'J', 'N', 'O', 'P', 'R'];

/// How many rows one selector page can letter; pages hold at most this many.
pub(crate) const SELECTION_LETTER_COUNT: usize = 55;

/// Row letters in the order rows get them: lowercase letters, then digits,
/// then uppercase letters, less the command letters.
fn selection_letters() -> impl Iterator<Item = char> {
    "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ"
        .chars()
        .filter(|character| !COMMAND_LETTERS.contains(character))
}

pub(crate) fn selection_letter(index: usize) -> Option<char> {
    selection_letters().nth(index)
}

/// Whether `letter` can select a row: an ASCII letter or digit that is not a
/// selector command key. Matching is case-sensitive.
pub(crate) fn is_selection_letter(letter: char) -> bool {
    letter.is_ascii_alphanumeric() && !COMMAND_LETTERS.contains(&letter)
}

/// The slot of the row `letter` selects on a page: the inverse of
/// [`selection_letter`].
pub(crate) fn letter_slot(letter: char) -> Option<usize> {
    selection_letters().position(|candidate| candidate == letter)
}

/// The selector command for `code`, shared by both selectors: Down or `]`
/// and Up or `[` move the cursor, `.` toggles the row under it, and a row's
/// letter toggles that row.
pub(crate) fn selector_command_for_key(code: KeyCode) -> Option<SelectorCommand> {
    match code {
        KeyCode::Down | KeyCode::Char(']') => Some(SelectorCommand::Down),
        KeyCode::Up | KeyCode::Char('[') => Some(SelectorCommand::Up),
        KeyCode::Char('.') => Some(SelectorCommand::SelectAtCursor),
        KeyCode::Char(letter) if is_selection_letter(letter) => {
            letter_slot(letter).map(SelectorCommand::Select)
        }
        _ => None,
    }
}

pub(crate) fn page_label(index: usize, count: usize, end_index: usize, total: usize) -> String {
    if count <= 1 {
        return "All".to_owned();
    }
    if index + 1 == count {
        return "Bot".to_owned();
    }
    let percent = if total == 0 {
        100
    } else {
        end_index.saturating_mul(100).div_ceil(total)
    };
    if index == 0 {
        format!("Top {percent}%")
    } else {
        format!("{percent}%")
    }
}

pub(crate) fn write_line(
    output: &mut impl Write,
    line: &str,
    terminate: bool,
    width: u16,
    inverse: bool,
) -> io::Result<()> {
    if inverse {
        output.queue(SetAttribute(Attribute::Reverse))?;
    }
    output.write_all(fit_terminal_line(line, width).as_bytes())?;
    if terminate {
        output.write_all(b"\r\n")?;
    }
    if inverse {
        output.queue(SetAttribute(Attribute::Reset))?;
    }
    Ok(())
}

/// The message on a selector's status line, the screen's bottom row. Any
/// key on the selector clears it; until then redraws keep showing it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct StatusLine {
    text: String,
}

impl StatusLine {
    /// Shows `text` on the status line; an empty `text` clears it.
    pub(crate) fn set(&mut self, text: impl Into<String>) {
        self.text = text.into();
    }

    /// Clears the status line, returning whether it held a message, so the
    /// row needs erasing.
    pub(crate) fn clear(&mut self) -> bool {
        !std::mem::take(&mut self.text).is_empty()
    }

    pub(crate) fn text(&self) -> &str {
        &self.text
    }
}

/// The shortest selector screen with a status line: the two header rows,
/// at least one list row, the prompt, and the status line. Shorter screens
/// keep the prompt free to use the bottom row.
const MIN_STATUS_HEIGHT: u16 = 5;

/// The selector status line's row: the bottom row, when the screen is tall
/// enough to have one.
pub(crate) fn status_row(height: u16) -> Option<u16> {
    (height >= MIN_STATUS_HEIGHT).then(|| height - 1)
}

/// The lowest row a selector prompt may use: just above the status line.
pub(crate) fn last_prompt_row(height: u16) -> u16 {
    status_row(height).unwrap_or(height).saturating_sub(1)
}

/// The rows a selector page can fill with its list: the screen less the
/// header and its blank row, the blank row and prompt below the list, and
/// the status line.
pub(crate) fn list_capacity(height: u16) -> usize {
    usize::from(height)
        .saturating_sub(4)
        .saturating_sub(usize::from(status_row(height).is_some()))
}

/// Draws `text` on the status line in plain video, replacing what was
/// there. The terminal cursor is left on the status line; callers place it
/// afterwards. Nothing is drawn on a screen with no status line.
pub(crate) fn write_status(
    output: &mut impl Write,
    text: &str,
    width: u16,
    height: u16,
) -> io::Result<()> {
    let Some(row) = status_row(height) else {
        return Ok(());
    };
    output
        .queue(MoveTo(0, row))?
        .queue(Clear(ClearType::CurrentLine))?;
    write_line(output, text, false, width, false)
}

/// Blanks the status line, leaving the terminal cursor where it was.
pub(crate) fn erase_status(output: &mut impl Write, width: u16, height: u16) -> io::Result<()> {
    if status_row(height).is_none() {
        return Ok(());
    }
    output.queue(SavePosition)?;
    write_status(output, "", width, height)?;
    output.queue(RestorePosition)?;
    output.flush()
}

pub(crate) fn write_mark(output: &mut impl Write, x: u16, y: u16, marked: bool) -> io::Result<()> {
    output.queue(SavePosition)?.queue(MoveTo(x, y))?;
    output.write_all(if marked { b"+" } else { b" " })?;
    output.queue(RestorePosition)?;
    output.flush()
}

/// Puts the terminal cursor on the selector letter at the start of `row`.
/// With no row, as when a page has no lettered rows, it stays where it is.
pub(crate) fn place_cursor(output: &mut impl Write, row: Option<u16>) -> io::Result<()> {
    if let Some(row) = row {
        output.queue(MoveTo(0, row))?;
    }
    output.flush()
}

/// Shows the result of a selector command: the toggled row's `+` mark, if
/// any, then the cursor on its new row's letter.
pub(crate) fn show_selection(
    output: &mut impl Write,
    mark: Option<(u16, bool)>,
    cursor_row: Option<u16>,
) -> io::Result<()> {
    if let Some((row, marked)) = mark {
        write_mark(output, 1, row, marked)?;
    }
    place_cursor(output, cursor_row)
}

/// `character` as it may be written to the terminal: control characters,
/// which could come from a server and drive the terminal, become U+FFFD.
pub(crate) fn printable_char(character: char) -> char {
    if character.is_control() {
        '\u{fffd}'
    } else {
        character
    }
}

/// `line` with control characters replaced, cut to `width` terminal columns
/// with a final `…` when it does not fit.
pub(crate) fn fit_terminal_line(line: &str, width: u16) -> String {
    let sanitized = line.chars().map(printable_char).collect::<Vec<_>>();
    let width = usize::from(width);
    if wrap::fit_len(&sanitized, width) == sanitized.len() {
        return sanitized.into_iter().collect();
    }
    if width == 0 {
        return String::new();
    }
    let mut fitted: String = sanitized[..wrap::fit_len(&sanitized, width - 1)]
        .iter()
        .collect();
    fitted.push('…');
    fitted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_letters_skip_command_keys() {
        assert_eq!(selection_letter(0), Some('a'));
        assert_eq!(selection_letter(1), Some('b'));
        assert_eq!(selection_letter(2), Some('d'));
        assert_eq!(selection_letter(7), Some('i'));
        assert_eq!(selection_letter(8), Some('j'));
        assert_eq!(selection_letter(9), Some('k'));
        assert_eq!(selection_letter(15), Some('r'));
        assert_eq!(selection_letter(23), Some('z'));
        assert_eq!(selection_letter(24), Some('0'));
        assert_eq!(selection_letter(33), Some('9'));
        assert_eq!(selection_letter(34), Some('A'));
        assert_eq!(selection_letter(42), Some('I'));
        assert_eq!(selection_letter(43), Some('K'));
        assert_eq!(selection_letter(45), Some('M'));
        assert_eq!(selection_letter(46), Some('Q'));
        assert_eq!(selection_letter(47), Some('S'));
        assert_eq!(selection_letter(54), Some('Z'));
        assert_eq!(selection_letter(55), None);

        let letters: Vec<char> = (0..SELECTION_LETTER_COUNT)
            .map(|index| selection_letter(index).unwrap())
            .collect();
        assert_eq!(letters.len(), selection_letters().count());
        for command in COMMAND_LETTERS {
            assert!(!letters.contains(&command), "{command:?}");
        }
        let unique: std::collections::BTreeSet<char> = letters.iter().copied().collect();
        assert_eq!(unique.len(), SELECTION_LETTER_COUNT);
        assert!(letters.iter().all(|letter| is_selection_letter(*letter)));
    }

    #[test]
    fn selection_letters_are_case_sensitive_and_skip_commands() {
        for letter in ['c', 'J', 'q', 'N', 'O', 'P', 'R', ' ', '<', '>', '\\', '.'] {
            assert!(!is_selection_letter(letter), "{letter:?}");
        }
        for letter in [
            'a', 'b', 'j', 'n', 'o', 'p', 'r', 'z', '0', '9', 'A', 'B', 'C', 'Q', 'Z',
        ] {
            assert!(is_selection_letter(letter), "{letter:?}");
        }
    }

    #[test]
    fn letter_slots_invert_selection_letters() {
        for slot in 0..SELECTION_LETTER_COUNT {
            let letter = selection_letter(slot).unwrap();
            assert_eq!(letter_slot(letter), Some(slot));
        }
        // `c` and `C` are different slots, or none.
        assert_eq!(letter_slot('c'), None);
        assert_eq!(letter_slot('C'), Some(36));
        for letter in ['c', 'J', 'q', 'O', 'R', '.', ' '] {
            assert_eq!(letter_slot(letter), None, "{letter:?}");
        }
    }

    #[test]
    fn brackets_alias_the_arrows_and_dot_selects_at_the_cursor() {
        assert_eq!(
            selector_command_for_key(KeyCode::Char(']')),
            selector_command_for_key(KeyCode::Down)
        );
        assert_eq!(
            selector_command_for_key(KeyCode::Down),
            Some(SelectorCommand::Down)
        );
        assert_eq!(
            selector_command_for_key(KeyCode::Char('[')),
            selector_command_for_key(KeyCode::Up)
        );
        assert_eq!(
            selector_command_for_key(KeyCode::Up),
            Some(SelectorCommand::Up)
        );
        assert_eq!(
            selector_command_for_key(KeyCode::Char('.')),
            Some(SelectorCommand::SelectAtCursor)
        );
        assert_eq!(
            selector_command_for_key(KeyCode::Char('b')),
            Some(SelectorCommand::Select(1))
        );
        assert_eq!(
            selector_command_for_key(KeyCode::Char('9')),
            Some(SelectorCommand::Select(33))
        );
        assert_eq!(
            selector_command_for_key(KeyCode::Char('B')),
            Some(SelectorCommand::Select(35))
        );
        for code in [
            KeyCode::Char('c'),
            KeyCode::Char('q'),
            KeyCode::Char('J'),
            KeyCode::Char('N'),
            KeyCode::Char('O'),
            KeyCode::Char('P'),
            KeyCode::Char('R'),
            KeyCode::Char('<'),
            KeyCode::Left,
            KeyCode::Enter,
        ] {
            assert_eq!(selector_command_for_key(code), None, "{code:?}");
        }
    }

    #[test]
    fn showing_a_selection_writes_the_mark_then_moves_the_cursor() {
        let mut output = Vec::new();
        show_selection(&mut output, Some((3, true)), Some(4)).unwrap();
        assert_eq!(output, b"\x1b7\x1b[4;2H+\x1b8\x1b[5;1H");

        output.clear();
        show_selection(&mut output, None, Some(2)).unwrap();
        assert_eq!(output, b"\x1b[3;1H");

        output.clear();
        show_selection(&mut output, None, None).unwrap();
        assert!(output.is_empty());
    }

    #[test]
    fn status_line_set_and_clear() {
        let mut status = StatusLine::default();
        assert_eq!(status.text(), "");
        assert!(!status.clear());
        status.set("New articles");
        assert_eq!(status.text(), "New articles");
        assert!(status.clear());
        assert_eq!(status.text(), "");
        assert!(!status.clear());
        status.set("x");
        status.set("");
        assert!(!status.clear());
    }

    #[test]
    fn the_status_line_takes_the_bottom_row_of_screens_tall_enough() {
        assert_eq!(status_row(3), None);
        assert_eq!(status_row(4), None);
        assert_eq!(status_row(5), Some(4));
        assert_eq!(status_row(8), Some(7));
        assert_eq!(last_prompt_row(3), 2);
        assert_eq!(last_prompt_row(4), 3);
        assert_eq!(last_prompt_row(5), 3);
        assert_eq!(last_prompt_row(8), 6);
        assert_eq!(list_capacity(3), 0);
        assert_eq!(list_capacity(4), 0);
        assert_eq!(list_capacity(5), 0);
        assert_eq!(list_capacity(6), 1);
        assert_eq!(list_capacity(8), 3);
    }

    #[test]
    fn status_is_written_plain_on_the_bottom_row_sanitized_and_fitted() {
        let mut output = Vec::new();
        write_status(&mut output, "new\u{1b}articles", 8, 10).unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            "\u{1b}[10;1H\u{1b}[2Knew\u{fffd}art…"
        );

        let mut output = Vec::new();
        write_status(&mut output, "hidden", 80, 4).unwrap();
        assert!(output.is_empty());
    }

    #[test]
    fn erasing_the_status_keeps_the_cursor_in_place() {
        let mut output = Vec::new();
        erase_status(&mut output, 80, 6).unwrap();
        assert_eq!(output, b"\x1b7\x1b[6;1H\x1b[2K\x1b8");

        let mut output = Vec::new();
        erase_status(&mut output, 80, 4).unwrap();
        assert!(output.is_empty());
    }

    #[test]
    fn page_labels_match_selector_position() {
        assert_eq!(page_label(0, 1, 3, 3), "All");
        assert_eq!(page_label(0, 3, 2, 5), "Top 40%");
        assert_eq!(page_label(1, 3, 4, 5), "80%");
        assert_eq!(page_label(2, 3, 5, 5), "Bot");
    }

    #[test]
    fn line_writer_sanitizes_and_applies_inverse_attribute() {
        let mut output = Vec::new();
        write_line(&mut output, "ab\u{1b}c", false, 10, true).unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            "\u{1b}[7mab\u{fffd}c\u{1b}[0m"
        );
    }

    #[test]
    fn terminal_line_is_sanitized_and_fitted_to_columns() {
        assert_eq!(fit_terminal_line("ab\u{1b}cdef", 5), "ab\u{fffd}c…");
        assert_eq!(fit_terminal_line("a\u{1b}b", 10), "a�b");
        assert_eq!(fit_terminal_line("abcdef", 1), "…");
        assert_eq!(fit_terminal_line("abcdef", 0), "");
        assert_eq!(fit_terminal_line("okay", 10), "okay");
        assert_eq!(fit_terminal_line("okay", 4), "okay");
        // Width counts characters, not UTF-8 bytes.
        assert_eq!(fit_terminal_line("café", 4), "café");
        assert_eq!(fit_terminal_line("caféterias", 5), "café…");
        // Wide characters take two columns; one that would straddle the
        // edge is left out.
        assert_eq!(fit_terminal_line("日本語", 6), "日本語");
        assert_eq!(fit_terminal_line("日本語", 5), "日本…");
        assert_eq!(fit_terminal_line("日本語", 4), "日…");
    }
}
