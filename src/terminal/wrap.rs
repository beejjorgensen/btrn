//! Breaking display text into rows of at most a given number of terminal
//! columns. Widths are display columns, not characters or bytes: East Asian
//! wide and fullwidth characters take two columns, and combining marks none.

use unicode_width::UnicodeWidthChar;

/// The terminal columns `character` takes. A control character counts as
/// the one-column U+FFFD it is shown as.
pub fn char_width(character: char) -> usize {
    character.width().unwrap_or(1)
}

/// The terminal columns `text` takes: the sum of its characters' widths.
pub fn text_width(text: &str) -> usize {
    text.chars().map(char_width).sum()
}

/// How many of `text`'s leading characters fit in `width` columns. Zero-width
/// characters right after the last one that fits are included with it.
pub fn fit_len(text: &[char], width: usize) -> usize {
    let mut used = 0;
    for (index, character) in text.iter().enumerate() {
        used += char_width(*character);
        if used > width {
            return index;
        }
    }
    text.len()
}

/// Where the next row of `text` ends and where the row after it starts,
/// wrapping at a word boundary: the row ends before the last run of spaces
/// that starts within `width` columns, and that run is dropped. A row with
/// nothing but leading spaces before its break point, or with no space at
/// all, is broken at `width` instead. Text that fits is one row.
pub fn word_break(text: &[char], width: usize) -> (usize, usize) {
    word_break_from(text, width, 1)
}

/// [`word_break`], except that only a space run starting at index `earliest`
/// or later is a break point, so the first `earliest` characters (such as a
/// header's `Subject: ` label) are never left on a row by themselves.
pub fn word_break_from(text: &[char], width: usize, earliest: usize) -> (usize, usize) {
    let fits = fit_len(text, width);
    if fits == text.len() {
        return (fits, fits);
    }
    // A space just past the last character that fits still ends the row
    // within `width`, since the space itself is dropped.
    let run_start = (earliest.max(1)..=fits)
        .rev()
        .find(|&index| text[index] == ' ' && text[index - 1] != ' ');
    match run_start {
        Some(start) => {
            let next = text[start..]
                .iter()
                .position(|character| *character != ' ')
                .map_or(text.len(), |offset| start + offset);
            (start, next)
        }
        None => hard_break(text, width),
    }
}

/// Where the next row of `text` ends when broken at exactly `width`
/// columns, and where the row after it starts. A row always takes at least
/// one character, even one wider than `width`, so wrapping makes progress.
pub fn hard_break(text: &[char], width: usize) -> (usize, usize) {
    let end = fit_len(text, width).max(1).min(text.len());
    (end, end)
}

/// `text` as rows of at most `width` columns, broken with [`word_break`].
/// An empty line is one empty row, and spaces left over at the end of a
/// line make no row of their own.
pub fn wrap_words(text: &[char], width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut rows = Vec::new();
    let mut rest = text;
    loop {
        let (end, next) = word_break(rest, width);
        rows.push(rest[..end].iter().collect());
        rest = &rest[next..];
        if rest.is_empty() {
            return rows;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wrap(text: &str, width: usize) -> Vec<String> {
        wrap_words(&text.chars().collect::<Vec<_>>(), width)
    }

    #[test]
    fn breaks_words_at_the_last_space_that_fits() {
        assert_eq!(
            wrap(
                "Testingbigword testingbigword testingbigword testingbigword testingbigword testingbigword",
                72
            ),
            [
                "Testingbigword testingbigword testingbigword testingbigword",
                "testingbigword testingbigword",
            ]
        );
    }

    #[test]
    fn drops_the_whole_space_run_at_a_break() {
        assert_eq!(
            wrap(
                "Testingbigword       testingbigword       testingbigword       testingbigword       testingbigword",
                72
            ),
            [
                "Testingbigword       testingbigword       testingbigword",
                "testingbigword       testingbigword",
            ]
        );
    }

    #[test]
    fn wraps_quoted_text_without_regard_to_the_quote_level() {
        let rows = wrap(
            ">>Some quoted text Some quoted text Some quoted text Some quoted text Some quoted text Some quoted text Some quoted text Some quoted text Some quoted text Some quoted text",
            72,
        );
        assert_eq!(
            rows,
            [
                ">>Some quoted text Some quoted text Some quoted text Some quoted text",
                "Some quoted text Some quoted text Some quoted text Some quoted text Some",
                "quoted text Some quoted text",
            ]
        );
        // A space just past the last column still counts as a break point.
        assert_eq!(rows[1].chars().count(), 72);
    }

    #[test]
    fn breaks_a_line_with_no_spaces_at_the_column() {
        let line = "a".repeat(86);
        assert_eq!(wrap(&line, 72), ["a".repeat(72), "a".repeat(14)]);
    }

    #[test]
    fn breaks_before_an_overlong_word_then_breaks_the_word() {
        let long = "x".repeat(25);
        assert_eq!(
            wrap(&format!("see {long} done"), 10),
            ["see", "xxxxxxxxxx", "xxxxxxxxxx", "xxxxx done"]
        );
    }

    #[test]
    fn counts_columns_not_characters_or_bytes() {
        assert_eq!(wrap("éé éé éé", 5), ["éé éé", "éé"]);
        // Each of these characters takes two columns.
        assert_eq!(wrap("日本語 日本語", 6), ["日本語", "日本語"]);
        assert_eq!(wrap("日本語 日本語", 13), ["日本語 日本語"]);
        assert_eq!(wrap("日本語日本語", 5), ["日本", "語日", "本語"]);
        // A combining accent takes no column.
        assert_eq!(wrap("e\u{301}e\u{301} ab", 2), ["e\u{301}e\u{301}", "ab"]);
    }

    #[test]
    fn measures_display_columns() {
        assert_eq!(text_width("abc"), 3);
        assert_eq!(text_width("日本"), 4);
        assert_eq!(text_width("e\u{301}"), 1);
        assert_eq!(text_width("\u{1b}"), 1);
        let text = "a日b".chars().collect::<Vec<_>>();
        assert_eq!(fit_len(&text, 0), 0);
        assert_eq!(fit_len(&text, 2), 1);
        assert_eq!(fit_len(&text, 3), 2);
        assert_eq!(fit_len(&text, 4), 3);
        let accented = "e\u{301}x".chars().collect::<Vec<_>>();
        assert_eq!(fit_len(&accented, 1), 2);
    }

    #[test]
    fn a_character_wider_than_the_row_still_makes_progress() {
        assert_eq!(wrap("日本", 1), ["日", "本"]);
    }

    #[test]
    fn leading_indentation_alone_is_not_a_break_point() {
        assert_eq!(wrap("    abcdefgh", 6), ["    ab", "cdefgh"]);
        assert_eq!(wrap("  ab cdefgh", 6), ["  ab", "cdefgh"]);
    }

    #[test]
    fn trailing_spaces_make_no_extra_row_and_short_lines_are_kept() {
        assert_eq!(wrap("abc        ", 5), ["abc"]);
        assert_eq!(wrap("abc  ", 5), ["abc  "]);
        assert_eq!(wrap("", 5), [""]);
        assert_eq!(wrap("ab cd", 1), ["a", "b", "c", "d"]);
    }

    #[test]
    fn hard_break_ignores_spaces() {
        let text = "ab cdef".chars().collect::<Vec<_>>();
        assert_eq!(hard_break(&text, 4), (4, 4));
        assert_eq!(hard_break(&text, 40), (7, 7));
        assert_eq!(word_break(&text, 4), (2, 3));
        assert_eq!(word_break_from(&text, 4, 3), (4, 4));
        assert_eq!(word_break_from(&text, 4, 2), (2, 3));
    }
}
