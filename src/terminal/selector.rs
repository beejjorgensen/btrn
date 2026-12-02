use crate::state::selector_cursor::SelectorCommand;
use crossterm::cursor::{MoveTo, RestorePosition, SavePosition};
use crossterm::event::KeyCode;
use crossterm::style::{Attribute, SetAttribute};
use crossterm::QueueableCommand;
use std::io::{self, Write};

/// Lowercase keys that are commands on a selector screen and are therefore
/// never given to a row: `c` catches up and `q` quits. `j` is skipped too so
/// a mistyped `J` (junk, thread selector) never toggles a row. Row letters are
/// lowercase and match exactly, so uppercase keys such as `J`, `N`, and `P`
/// stay free for commands.
const COMMAND_LETTERS: [char; 3] = ['c', 'j', 'q'];

/// How many rows one selector page can letter; pages hold at most this many.
pub(crate) const SELECTION_LETTER_COUNT: usize = 33;

fn selection_letters() -> impl Iterator<Item = char> {
    "abcdefghijklmnopqrstuvwxyz0123456789"
        .chars()
        .filter(|character| !COMMAND_LETTERS.contains(character))
}

pub(crate) fn selection_letter(index: usize) -> Option<char> {
    selection_letters().nth(index)
}

/// Whether `letter` can select a row: a lowercase letter or digit that is not
/// a selector command key. Matching is case-sensitive.
pub(crate) fn is_selection_letter(letter: char) -> bool {
    (letter.is_ascii_lowercase() || letter.is_ascii_digit()) && !COMMAND_LETTERS.contains(&letter)
}

/// The slot of the row `letter` selects on a page: the inverse of
/// [`selection_letter`]. Uppercase letters select nothing.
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

pub(crate) fn fit_terminal_line(line: &str, width: u16) -> String {
    let sanitized = line.chars().map(printable_char).collect::<String>();
    let width = usize::from(width);
    if sanitized.chars().count() <= width {
        return sanitized;
    }
    if width == 0 {
        return String::new();
    }
    let mut fitted: String = sanitized.chars().take(width - 1).collect();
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
        assert_eq!(selection_letter(8), Some('k'));
        assert_eq!(selection_letter(14), Some('r'));
        assert_eq!(selection_letter(22), Some('z'));
        assert_eq!(selection_letter(23), Some('0'));
        assert_eq!(selection_letter(32), Some('9'));
        assert_eq!(selection_letter(33), None);

        let letters: Vec<char> = (0..SELECTION_LETTER_COUNT)
            .map(|index| selection_letter(index).unwrap())
            .collect();
        assert_eq!(letters.len(), selection_letters().count());
        assert!(!letters.contains(&'c') && !letters.contains(&'j') && !letters.contains(&'q'));
        let unique: std::collections::BTreeSet<char> = letters.iter().copied().collect();
        assert_eq!(unique.len(), SELECTION_LETTER_COUNT);
        assert!(letters.iter().all(|letter| is_selection_letter(*letter)));
    }

    #[test]
    fn selection_letters_are_lowercase_and_case_sensitive() {
        for letter in [
            'c', 'C', 'j', 'J', 'q', 'Q', 'A', 'B', 'N', 'P', ' ', '<', '>', '\\',
        ] {
            assert!(!is_selection_letter(letter), "{letter:?}");
        }
        for letter in ['a', 'b', 'n', 'p', 'z', '0', '9'] {
            assert!(is_selection_letter(letter), "{letter:?}");
        }
    }

    #[test]
    fn letter_slots_invert_selection_letters() {
        for slot in 0..SELECTION_LETTER_COUNT {
            let letter = selection_letter(slot).unwrap();
            assert_eq!(letter_slot(letter), Some(slot));
            if letter.is_ascii_lowercase() {
                assert_eq!(letter_slot(letter.to_ascii_uppercase()), None, "{letter:?}");
            }
        }
        for letter in ['c', 'J', 'q', '.', ' '] {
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
            Some(SelectorCommand::Select(32))
        );
        for code in [
            KeyCode::Char('c'),
            KeyCode::Char('q'),
            KeyCode::Char('B'),
            KeyCode::Char('N'),
            KeyCode::Char('P'),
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
    }
}
