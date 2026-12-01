use crossterm::cursor::{MoveTo, RestorePosition, SavePosition};
use crossterm::style::{Attribute, SetAttribute};
use crossterm::QueueableCommand;
use std::io::{self, Write};

/// Keys that are commands on a selector screen and are therefore never
/// given to a row: `c` catches up and `j` junks (thread selector), and `q`
/// quits.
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

/// Whether `letter` can select a row, in either case: a letter or digit that
/// is not a selector command key.
pub(crate) fn is_selection_letter(letter: char) -> bool {
    letter.is_ascii_alphanumeric() && !COMMAND_LETTERS.contains(&letter.to_ascii_lowercase())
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
    fn command_keys_are_not_selection_letters_in_either_case() {
        for letter in ['c', 'C', 'j', 'J', 'q', 'Q', ' ', '<', '>', '\\'] {
            assert!(!is_selection_letter(letter), "{letter:?}");
        }
        for letter in ['a', 'B', 'z', '0', '9'] {
            assert!(is_selection_letter(letter), "{letter:?}");
        }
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
