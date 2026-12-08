use crate::decoder::{DecodeIssue, DecodedArticle};
use crate::state::thread_hierarchy::{
    HierarchyGrid, HierarchyRow, HIERARCHY_HEIGHT, HIERARCHY_WIDTH,
};
use crate::state::{SessionState, StateError};
use crate::terminal::{selector, wrap};
use crossterm::{
    cursor::{MoveTo, MoveToColumn},
    queue,
    style::{Attribute, SetAttribute},
    terminal::{Clear, ClearType},
};
use std::io::{self, Write};
use std::ops::Range;

const DISPLAYED_HEADERS: [&str; 3] = ["From", "Subject", "Date"];
const TAB_STOP: usize = 8;
/// Prefix of a header row continued from the row above.
const HEADER_CONTINUATION: &str = "+   ";
/// Columns between the header text and the thread window.
const HIERARCHY_GAP: usize = 1;
/// Narrowest header text area that still shows the thread window; narrower
/// terminals omit the window and keep full-width headers.
const MIN_HEADER_WIDTH_WITH_HIERARCHY: usize = 20;

/// Context for the article view's top line and prompt that does not come from
/// the article itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArticleViewContext<'a> {
    pub group: &'a str,
    pub article_number: u64,
    /// Unread articles in the group other than the one being shown.
    pub more_unread: usize,
    /// The group's highest server article number, from `GROUP`.
    pub group_last_article: u64,
    pub header_mode: HeaderMode,
    /// The configured `text_width`: body lines wrap at this many columns, or
    /// at the terminal width when that is narrower.
    pub text_width: usize,
}

impl ArticleViewContext<'_> {
    /// The column body lines wrap at on a terminal `width` columns wide.
    fn body_width(&self, width: u16) -> usize {
        self.text_width.min(usize::from(width)).max(1)
    }
}

/// How a header's rows break.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderBreak {
    /// At the column, wherever that falls.
    Column,
    /// At word boundaries ([`wrap::word_break`]), except within the first
    /// `label` characters, such as `Subject: ` or `[N] `. With no other
    /// space to break at, a row breaks at the column.
    Words { label: usize },
}

/// One header line as shown, before it is fitted to rows.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HeaderLine {
    text: String,
    /// The Subject header, which wraps at word boundaries wherever it is.
    is_subject: bool,
}

impl HeaderLine {
    fn other(text: String) -> Self {
        Self {
            text,
            is_subject: false,
        }
    }
}

/// Which article headers the view shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HeaderMode {
    /// From, Subject, Date, and Lines, each truncated to its row.
    #[default]
    Filtered,
    /// Every header in received order, wrapped rather than truncated.
    All,
}

/// Width-dependent layout of the whole article display: the top line,
/// filtered headers, a blank separator, and wrapped body rows, in one
/// continuous list so paging scrolls headers away with the body. This is
/// derived display data, never stored in the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArticleLayout {
    rows: Vec<String>,
    /// The thread window's rows, overlaid on the right of the first display
    /// rows. Empty when no window is shown.
    hierarchy: Vec<HierarchyRow>,
}

impl ArticleLayout {
    pub fn new(context: &ArticleViewContext<'_>, article: &DecodedArticle, width: u16) -> Self {
        let mut rows = vec![selector::fit_terminal_line(&top_line(context), width)];
        for line in header_lines(article, None, context.header_mode) {
            rows.extend(header_rows(
                &line,
                context.header_mode,
                rows.len(),
                0,
                |_| usize::from(width),
            ));
        }
        rows.push(String::new());
        rows.extend(display_body_lines(article, context.body_width(width)));
        Self {
            rows,
            hierarchy: Vec::new(),
        }
    }

    /// Lays out the article with the thread window in the upper right. The
    /// top line and headers beside the window wrap rather than run into it,
    /// and the Subject header carries its `[N]` subject number. Terminals too
    /// narrow for both fall back to the layout without a window.
    pub fn with_hierarchy(
        context: &ArticleViewContext<'_>,
        article: &DecodedArticle,
        hierarchy: &HierarchyGrid,
        width: u16,
    ) -> Self {
        let full = usize::from(width);
        let Some(narrow) = full
            .checked_sub(HIERARCHY_WIDTH + HIERARCHY_GAP)
            .filter(|narrow| *narrow >= MIN_HEADER_WIDTH_WITH_HIERARCHY)
        else {
            return Self::new(context, article, width);
        };
        let row_width = |row: usize| if row < HIERARCHY_HEIGHT { narrow } else { full };

        let mut lines = vec![HeaderLine::other(top_line(context))];
        lines.extend(header_lines(
            article,
            hierarchy.current_subject_index(),
            context.header_mode,
        ));
        let mut rows: Vec<String> = Vec::new();
        for line in &lines {
            rows.extend(header_rows(
                line,
                context.header_mode,
                rows.len(),
                HIERARCHY_HEIGHT,
                row_width,
            ));
        }
        rows.push(String::new());
        // Keep body text out of the window's rows when headers are few.
        while rows.len() < HIERARCHY_HEIGHT {
            rows.push(String::new());
        }
        rows.extend(display_body_lines(article, context.body_width(width)));
        Self {
            rows,
            hierarchy: hierarchy.window(HIERARCHY_WIDTH, HIERARCHY_HEIGHT),
        }
    }

    pub fn rows(&self) -> &[String] {
        &self.rows
    }

    /// Article rows per page: the screen minus the prompt line. At least one
    /// row is always shown.
    pub fn rows_per_page(height: u16) -> usize {
        usize::from(height).saturating_sub(1).max(1)
    }

    /// The highest top row: the one that shows the final screenful, so the
    /// last screen is always full and keeps the prompt on the bottom row.
    pub fn max_top(&self, height: u16) -> usize {
        self.rows.len().saturating_sub(Self::rows_per_page(height))
    }

    /// The display rows shown with row `top` at the top of the screen,
    /// clamped to `max_top`.
    fn view_range(&self, top: usize, height: u16) -> Range<usize> {
        let start = top.min(self.max_top(height));
        start..(start + Self::rows_per_page(height)).min(self.rows.len())
    }

    /// The rows a forward move from top row `from_top` to `to_top` reveals
    /// below the old screen, or `None` when the move reveals nothing, goes
    /// backward, or passes more than a screenful, which need a full render.
    pub fn scrolled_rows(
        &self,
        from_top: usize,
        to_top: usize,
        height: u16,
    ) -> Option<Range<usize>> {
        let old = self.view_range(from_top, height);
        let new = self.view_range(to_top, height);
        let added = new.start.checked_sub(old.start)?;
        (added > 0 && added <= Self::rows_per_page(height)).then_some(old.end..new.end)
    }
}

/// The display rows of one header line starting on display row `start_row`,
/// where row `row` is `row_width(row)` characters wide:
///
/// * the Subject wraps at word boundaries, falling back to a break at the
///   column when it has no space to break at;
/// * after `v` every other header wraps at the column;
/// * otherwise a header starting within the first `wrapping_rows` rows (the
///   rows beside the thread window) wraps at the column, and any other is
///   truncated to one row.
fn header_rows(
    line: &HeaderLine,
    mode: HeaderMode,
    start_row: usize,
    wrapping_rows: usize,
    row_width: impl Fn(usize) -> usize,
) -> Vec<String> {
    if line.is_subject {
        let label = line.text.chars().position(|character| character == ' ');
        let label = label.map_or(0, |space| space + 1);
        wrap_header(
            &line.text,
            start_row,
            row_width,
            HeaderBreak::Words { label },
        )
    } else if mode == HeaderMode::All || start_row < wrapping_rows {
        wrap_header(&line.text, start_row, row_width, HeaderBreak::Column)
    } else {
        let width = u16::try_from(row_width(start_row)).unwrap_or(u16::MAX);
        vec![selector::fit_terminal_line(&line.text, width)]
    }
}

/// Wraps a header beginning on display row `start_row` so each row fits
/// `row_width(row)` characters, breaking rows as `breaks` says. Continuation
/// rows begin with `+   `. Control characters are shown as U+FFFD.
pub fn wrap_header(
    line: &str,
    start_row: usize,
    row_width: impl Fn(usize) -> usize,
    breaks: HeaderBreak,
) -> Vec<String> {
    let characters = line
        .chars()
        .map(selector::printable_char)
        .collect::<Vec<_>>();
    let mut remaining = characters.as_slice();
    let mut rows = Vec::new();
    let mut row = start_row;
    loop {
        let continuation = !rows.is_empty();
        let mut text = if continuation {
            HEADER_CONTINUATION.to_owned()
        } else {
            String::new()
        };
        let capacity = if continuation {
            row_width(row)
                .saturating_sub(HEADER_CONTINUATION.len())
                .max(1)
        } else {
            row_width(row).max(1)
        };
        let (end, next) = match breaks {
            HeaderBreak::Column => wrap::hard_break(remaining, capacity),
            // The label is only at the start of the first row.
            HeaderBreak::Words { label } if !continuation => {
                wrap::word_break_from(remaining, capacity, label)
            }
            HeaderBreak::Words { .. } => wrap::word_break(remaining, capacity),
        };
        text.extend(&remaining[..end]);
        rows.push(text);
        remaining = &remaining[next..];
        if remaining.is_empty() {
            return rows;
        }
        row += 1;
    }
}

/// The header lines for `mode`. Filtered headers are From, Subject, Date, and
/// Lines in display order; Lines falls back to the body line count when the
/// header is absent, and with a subject number the Subject header is shown as
/// `[N] subject`. All headers are every header as `Name: value` in received
/// order, with no subject number and no computed Lines.
fn header_lines(
    article: &DecodedArticle,
    subject_index: Option<usize>,
    mode: HeaderMode,
) -> Vec<HeaderLine> {
    if mode == HeaderMode::All {
        return article
            .headers
            .iter()
            .map(|header| HeaderLine {
                text: format!("{}: {}", header.name, header.value.replace('\t', " ")),
                is_subject: header.name.eq_ignore_ascii_case("Subject"),
            })
            .collect();
    }
    // A repeated header shows its last occurrence, as single-value lookups
    // do everywhere (see `RawArticle::header`).
    let header = |name: &str| {
        article
            .headers
            .iter()
            .rev()
            .find(|header| header.name.eq_ignore_ascii_case(name))
            .map(|header| header.value.replace('\t', " "))
    };
    let mut lines = DISPLAYED_HEADERS
        .iter()
        .filter_map(|name| {
            header(name).map(|value| HeaderLine {
                text: match subject_index {
                    Some(index) if *name == "Subject" => format!("[{index}] {value}"),
                    _ => format!("{name}: {value}"),
                },
                is_subject: *name == "Subject",
            })
        })
        .collect::<Vec<_>>();
    let line_count = header("Lines").unwrap_or_else(|| {
        if article.body.is_empty() {
            "0".to_owned()
        } else {
            article.body.split('\n').count().to_string()
        }
    });
    lines.push(HeaderLine::other(format!("Lines: {line_count}")));
    lines
}

/// The body rows, or, when decoding produced no text because the article
/// has no displayable part, one bracketed row per reason so the article is
/// not mistaken for an empty one.
fn display_body_lines(article: &DecodedArticle, width: usize) -> Vec<String> {
    if !article.body.is_empty() {
        return body_lines(&article.body, width);
    }
    article
        .issues
        .iter()
        .filter(|issue| {
            matches!(
                issue,
                DecodeIssue::UnsupportedContentType { .. }
                    | DecodeIssue::MalformedMultipart
                    | DecodeIssue::MultipartDepthExceeded
                    | DecodeIssue::NoPlainTextPart
            )
        })
        .flat_map(|issue| body_lines(&format!("[Cannot show the body: {issue}]"), width))
        .collect()
}

/// Splits a decoded body into terminal rows: tabs expand to 8-column stops
/// counted from the start of the line, control characters become U+FFFD,
/// and long lines wrap at word boundaries within `width` columns (see
/// [`wrap::word_break`]). Quoted lines wrap like any other.
pub fn body_lines(body: &str, width: usize) -> Vec<String> {
    if body.is_empty() {
        return Vec::new();
    }
    let mut rows = Vec::new();
    for line in body.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let mut characters = Vec::with_capacity(line.len());
        let mut column = 0;
        for character in line.chars() {
            if character == '\t' {
                let spaces = TAB_STOP - column % TAB_STOP;
                characters.extend(std::iter::repeat_n(' ', spaces));
                column += spaces;
            } else {
                let character = selector::printable_char(character);
                characters.push(character);
                column += wrap::char_width(character);
            }
        }
        rows.extend(wrap::wrap_words(&characters, width));
    }
    rows
}

pub fn top_line(context: &ArticleViewContext<'_>) -> String {
    let mut line = format!("{} #{}", context.group, context.article_number);
    if context.more_unread > 0 {
        line.push_str(&format!(" ({} more)", context.more_unread));
    }
    line
}

/// The prompt below the screen whose top display row is `top`.
pub fn prompt_line(
    context: &ArticleViewContext<'_>,
    layout: &ArticleLayout,
    top: usize,
    height: u16,
) -> String {
    if !shows_last_row(layout, top, height) {
        let shown_through = layout.view_range(top, height).end;
        let percent = shown_through.saturating_mul(100) / layout.rows.len();
        format!("--MORE--({percent}%)")
    } else {
        format!(
            "End of art {} (of {}) [npq]",
            context.article_number, context.group_last_article
        )
    }
}

/// Whether the screen whose top display row is `top` shows the article's
/// last row, so its prompt is the end-of-article prompt rather than
/// `--MORE--`.
pub fn shows_last_row(layout: &ArticleLayout, top: usize, height: u16) -> bool {
    layout.view_range(top, height).end >= layout.rows.len()
}

/// Rewrites the prompt line the cursor is on with the keys `typed` so far
/// of a prefixed command such as `_t`: after the inverse end-of-article
/// `prompt` when `at_end`, else alone in place of `--MORE--`. The prompt is
/// cut to leave room for `typed`.
pub fn write_prefix_prompt(
    output: &mut impl Write,
    prompt: &str,
    at_end: bool,
    typed: &str,
    width: u16,
) -> io::Result<()> {
    queue!(output, MoveToColumn(0), Clear(ClearType::CurrentLine))?;
    let typed_width = u16::try_from(wrap::text_width(typed)).unwrap_or(u16::MAX);
    if at_end {
        selector::write_line(
            output,
            prompt,
            false,
            width.saturating_sub(typed_width),
            true,
        )?;
    }
    selector::write_line(output, typed, false, width, false)?;
    output.flush()
}

/// Renders the screen of the article view whose top display row is `top`,
/// clamped to [`ArticleLayout::max_top`].
pub fn render_article_page(
    output: &mut impl Write,
    context: &ArticleViewContext<'_>,
    layout: &ArticleLayout,
    top: usize,
    width: u16,
    height: u16,
) -> io::Result<()> {
    queue!(output, Clear(ClearType::All), MoveTo(0, 0))?;
    for index in layout.view_range(top, height) {
        write_display_row(output, layout, index, width)?;
    }
    write_prompt(output, context, layout, top, width, height)
}

/// Scrolls the article view forward without redrawing it: replaces the
/// prompt with display rows `rows` (from [`ArticleLayout::scrolled_rows`]),
/// letting the terminal scroll, then writes the prompt for top row `top`.
/// The cursor must be on the prompt line at the bottom of a full screen,
/// as it always is at `--MORE--`.
pub fn scroll_article_view(
    output: &mut impl Write,
    context: &ArticleViewContext<'_>,
    layout: &ArticleLayout,
    rows: Range<usize>,
    top: usize,
    width: u16,
    height: u16,
) -> io::Result<()> {
    queue!(output, MoveToColumn(0), Clear(ClearType::CurrentLine))?;
    for index in rows {
        write_display_row(output, layout, index, width)?;
    }
    write_prompt(output, context, layout, top, width, height)
}

/// Writes display row `index`, with its thread-window row on the right when
/// it has one, and ends the line.
fn write_display_row(
    output: &mut impl Write,
    layout: &ArticleLayout,
    index: usize,
    width: u16,
) -> io::Result<()> {
    let row = &layout.rows[index];
    output.write_all(row.as_bytes())?;
    if let Some(hierarchy) = layout.hierarchy.get(index) {
        let column = usize::from(width).saturating_sub(HIERARCHY_WIDTH);
        let padding = column.saturating_sub(wrap::text_width(row));
        output.write_all(" ".repeat(padding).as_bytes())?;
        write_hierarchy_row(output, hierarchy)?;
    }
    output.write_all(b"\r\n")
}

fn write_prompt(
    output: &mut impl Write,
    context: &ArticleViewContext<'_>,
    layout: &ArticleLayout,
    top: usize,
    width: u16,
    height: u16,
) -> io::Result<()> {
    selector::write_line(
        output,
        &prompt_line(context, layout, top, height),
        false,
        width,
        true,
    )?;
    output.flush()
}

fn write_hierarchy_row(output: &mut impl Write, row: &HierarchyRow) -> io::Result<()> {
    let mut inverse = false;
    let mut buffer = [0; 4];
    for cell in row {
        if cell.inverse != inverse {
            let attribute = if cell.inverse {
                Attribute::Reverse
            } else {
                Attribute::Reset
            };
            queue!(output, SetAttribute(attribute))?;
            inverse = cell.inverse;
        }
        output.write_all(cell.character.encode_utf8(&mut buffer).as_bytes())?;
    }
    if inverse {
        queue!(output, SetAttribute(Attribute::Reset))?;
    }
    Ok(())
}

/// Renders the first page of an article and only then marks it read.
pub fn present_article(
    output: &mut impl Write,
    state: &mut SessionState,
    context: &ArticleViewContext<'_>,
    layout: &ArticleLayout,
    width: u16,
    height: u16,
) -> Result<(), PresentArticleError> {
    render_article_page(output, context, layout, 0, width, height)
        .map_err(PresentArticleError::Render)?;
    state
        .mark_article_read(context.group, context.article_number)
        .map_err(PresentArticleError::State)
}

/// Writes the article's rows as plain lines, without screen control,
/// paging, the thread hierarchy or the prompt, for `--article` output that
/// may be piped. Marks the article read only after the output is flushed.
pub fn print_article(
    output: &mut impl Write,
    state: &mut SessionState,
    context: &ArticleViewContext<'_>,
    layout: &ArticleLayout,
) -> Result<(), PresentArticleError> {
    let mut write = || -> io::Result<()> {
        for row in layout.rows() {
            output.write_all(row.as_bytes())?;
            output.write_all(b"\n")?;
        }
        output.flush()
    };
    write().map_err(PresentArticleError::Render)?;
    state
        .mark_article_read(context.group, context.article_number)
        .map_err(PresentArticleError::State)
}

#[derive(Debug)]
pub enum PresentArticleError {
    Render(io::Error),
    State(StateError),
}

impl std::fmt::Display for PresentArticleError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Render(error) => write!(formatter, "could not render article: {error}"),
            Self::State(error) => write!(formatter, "could not update article read state: {error}"),
        }
    }
}

impl std::error::Error for PresentArticleError {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoder::{decode_article, DecodedArticle, DecodedHeader};
    use crate::model::article::{HeaderField, RawArticle};
    use crate::state::thread_hierarchy::build_hierarchy;

    #[derive(Default)]
    struct TestWriter {
        bytes: Vec<u8>,
        fail_write: bool,
        fail_flush: bool,
    }

    impl Write for TestWriter {
        fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
            if self.fail_write {
                return Err(io::Error::other("write failed"));
            }
            self.bytes.extend_from_slice(buffer);
            Ok(buffer.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            if self.fail_flush {
                Err(io::Error::other("flush failed"))
            } else {
                Ok(())
            }
        }
    }

    fn sample_article() -> DecodedArticle {
        let raw = RawArticle {
            headers: vec![HeaderField {
                name: b"Subject".to_vec(),
                value: b"hello\tthere\x1b[31m".to_vec(),
            }],
            body: vec![b"body".to_vec()],
        };
        decode_article(&raw)
    }

    /// `headers` and `body` run through the real decoder.
    fn decoded(headers: &[(&str, &str)], body: &str) -> DecodedArticle {
        let mut lines = headers
            .iter()
            .map(|(name, value)| format!("{name}: {value}").into_bytes())
            .collect::<Vec<_>>();
        lines.push(Vec::new());
        lines.extend(body.split('\n').map(|line| line.as_bytes().to_vec()));
        decode_article(&RawArticle::parse(&lines).article)
    }

    fn article(headers: &[(&str, &str)], body: &str) -> DecodedArticle {
        DecodedArticle {
            headers: headers
                .iter()
                .map(|(name, value)| DecodedHeader {
                    name: (*name).to_owned(),
                    value: (*value).to_owned(),
                })
                .collect(),
            body: body.to_owned(),
            issues: Vec::new(),
        }
    }

    fn context(group: &str) -> ArticleViewContext<'_> {
        ArticleViewContext {
            group,
            article_number: 9,
            more_unread: 3,
            group_last_article: 42,
            header_mode: HeaderMode::Filtered,
            text_width: 72,
        }
    }

    /// The text of header lines, for comparing with expected strings.
    fn texts(lines: Vec<HeaderLine>) -> Vec<String> {
        lines.into_iter().map(|line| line.text).collect()
    }

    fn numbered_body(lines: usize) -> String {
        (1..=lines)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn marks_read_only_after_the_article_view_flushes_successfully() {
        let mut state = SessionState::default();
        let mut output = TestWriter::default();
        let article = sample_article();
        let layout = ArticleLayout::new(&context("comp.test"), &article, 80);
        present_article(
            &mut output,
            &mut state,
            &context("comp.test"),
            &layout,
            80,
            24,
        )
        .unwrap();

        assert!(state.is_read("comp.test", 9));
        let text = String::from_utf8(output.bytes).unwrap();
        assert!(!text
            .as_bytes()
            .windows(2)
            .any(|bytes| bytes[1] == b'\n' && bytes[0] != b'\r'));
        assert!(text.contains("comp.test #9 (3 more)"));
        assert!(text.contains("Subject: hello there\u{fffd}[31m"));
        assert!(text.contains("body"));
        assert!(text.contains("End of art 9 (of 42) [npq]"));
    }

    #[test]
    fn prints_plain_rows_without_screen_control() {
        let mut state = SessionState::default();
        let mut output = TestWriter::default();
        let article = sample_article();
        let layout = ArticleLayout::new(&context("comp.test"), &article, 80);
        print_article(&mut output, &mut state, &context("comp.test"), &layout).unwrap();

        assert!(state.is_read("comp.test", 9));
        let text = String::from_utf8(output.bytes).unwrap();
        assert!(!text.contains('\x1b'), "{text:?}");
        assert!(!text.contains('\r'), "{text:?}");
        assert!(text.contains("Subject: hello there"));
        assert!(text.ends_with("body\n"), "{text:?}");
        assert!(!text.contains("End of art"));

        let mut state = SessionState::default();
        let mut failing = TestWriter {
            fail_flush: true,
            ..TestWriter::default()
        };
        assert!(print_article(&mut failing, &mut state, &context("comp.test"), &layout).is_err());
        assert!(!state.is_read("comp.test", 9));
    }

    #[test]
    fn does_not_mark_read_when_render_or_flush_fails() {
        let article = sample_article();
        let layout = ArticleLayout::new(&context("comp.test"), &article, 80);
        for mut output in [
            TestWriter {
                fail_write: true,
                ..TestWriter::default()
            },
            TestWriter {
                fail_flush: true,
                ..TestWriter::default()
            },
        ] {
            let mut state = SessionState::default();
            assert!(matches!(
                present_article(
                    &mut output,
                    &mut state,
                    &context("comp.test"),
                    &layout,
                    80,
                    24
                ),
                Err(PresentArticleError::Render(_))
            ));
            assert!(!state.is_read("comp.test", 9));
            assert!(state.newsrc.is_empty());
        }
    }

    #[test]
    fn shows_only_selected_headers_in_display_order() {
        let article = article(
            &[
                ("Path", "news!not-shown"),
                ("date", "Thu, 19 Nov 2026 14:11:11 -0800"),
                ("Subject", "Re: topic"),
                ("Message-ID", "<id@example>"),
                ("From", "Someone <someone@example.com>"),
                ("Lines", "15"),
            ],
            "body",
        );
        let lines = header_lines(&article, None, HeaderMode::Filtered);
        assert_eq!(
            lines.iter().map(|line| line.is_subject).collect::<Vec<_>>(),
            [false, true, false, false]
        );
        assert_eq!(
            texts(lines),
            [
                "From: Someone <someone@example.com>",
                "Subject: Re: topic",
                "Date: Thu, 19 Nov 2026 14:11:11 -0800",
                "Lines: 15",
            ]
        );
    }

    #[test]
    fn counts_body_lines_when_lines_header_is_absent() {
        assert_eq!(
            texts(header_lines(
                &article(&[("Subject", "s")], "a\nb\nc"),
                None,
                HeaderMode::Filtered
            )),
            ["Subject: s", "Lines: 3"]
        );
        assert_eq!(
            texts(header_lines(&article(&[], ""), None, HeaderMode::Filtered)),
            ["Lines: 0"]
        );
    }

    #[test]
    fn body_rows_expand_tabs_sanitize_controls_and_wrap() {
        assert_eq!(body_lines("a\tb\r\nc\x07", 80), ["a       b", "c\u{fffd}"]);
        assert_eq!(body_lines("abcdefg", 3), ["abc", "def", "g"]);
        assert_eq!(body_lines("abcdef", 3), ["abc", "def"]);
        assert_eq!(
            body_lines("\u{e9}\u{e9}\u{e9}\u{e9}", 2),
            ["\u{e9}\u{e9}", "\u{e9}\u{e9}"]
        );
        assert_eq!(body_lines("a\n\nb", 80), ["a", "", "b"]);
        assert!(body_lines("", 80).is_empty());
        // A wide character takes two columns of the tab stop and the row.
        assert_eq!(body_lines("\u{65e5}\tb", 80), ["\u{65e5}      b"]);
        assert_eq!(
            body_lines("\u{65e5}\u{672c} \u{65e5}\u{672c}", 5),
            ["\u{65e5}\u{672c}", "\u{65e5}\u{672c}"]
        );
    }

    #[test]
    fn body_rows_wrap_at_word_boundaries() {
        assert_eq!(
            body_lines("one two three\n>>quoted words here", 9),
            ["one two", "three", ">>quoted", "words", "here"]
        );
        // Tabs expand from the start of the line before wrapping, so the
        // expanded spaces are a break point like any other.
        assert_eq!(body_lines("ab\tcdefgh", 9), ["ab", "cdefgh"]);
        assert_eq!(body_lines("x ".repeat(3).trim_end(), 80), ["x x x"]);
    }

    #[test]
    fn body_wraps_at_text_width_or_the_terminal_width_if_narrower() {
        let body = ["word"; 30].join(" ");
        let rows = |text_width, width| {
            let context = ArticleViewContext {
                text_width,
                ..context("comp.test")
            };
            let layout = ArticleLayout::new(&context, &article(&[], &body), width);
            let blank = layout.rows().iter().position(String::is_empty).unwrap();
            layout.rows()[blank + 1..].to_vec()
        };
        let longest = |rows: &[String]| rows.iter().map(|row| row.chars().count()).max();

        // 72 by default on a wide terminal: 14 words and 13 spaces is 69.
        let wide = rows(72, 120);
        assert_eq!(longest(&wide), Some(69));
        assert_eq!(wide.len(), 3);
        // A narrower terminal wins over text_width.
        assert_eq!(longest(&rows(72, 40)), Some(39));
        // A smaller text_width wins over the terminal.
        assert_eq!(longest(&rows(20, 120)), Some(19));
        // The thread window leaves the body at full width.
        let state = hierarchy_session();
        let grid = build_hierarchy(&state, "comp.test", 1, 9, Some(1)).unwrap();
        let layout =
            ArticleLayout::with_hierarchy(&context("comp.test"), &article(&[], &body), &grid, 120);
        let blank = layout.rows().iter().rposition(String::is_empty).unwrap();
        assert_eq!(longest(&layout.rows()[blank + 1..]), Some(69));
    }

    fn numbered_layout() -> ArticleLayout {
        ArticleLayout::new(
            &context("comp.test"),
            &article(&[("Subject", "s")], &numbered_body(10)),
            80,
        )
    }

    #[test]
    fn layout_is_one_continuous_list_of_top_line_headers_blank_and_body() {
        let layout = numbered_layout();
        assert_eq!(
            &layout.rows()[..5],
            [
                "comp.test #9 (3 more)",
                "Subject: s",
                "Lines: 10",
                "",
                "line 1"
            ]
        );
        assert_eq!(layout.rows().len(), 14);
    }

    #[test]
    fn the_top_row_stops_at_the_final_screenful_above_the_prompt() {
        // 14 display rows.
        let layout = numbered_layout();
        assert_eq!(ArticleLayout::rows_per_page(10), 9);
        assert_eq!(layout.max_top(10), 5);
        assert_eq!(layout.max_top(15), 0);
        assert_eq!(layout.max_top(14), 1);
        // A screen with no room above the prompt still shows one row.
        assert_eq!(ArticleLayout::rows_per_page(1), 1);
        assert_eq!(layout.max_top(1), 13);
        let empty = ArticleLayout::new(&context("comp.test"), &article(&[], ""), 80);
        assert_eq!(empty.max_top(10), 0);
    }

    #[test]
    fn scrolled_rows_are_the_rows_a_forward_move_reveals() {
        // 14 display rows, 9 on a screen, so the top row stops at 5.
        let layout = numbered_layout();
        assert_eq!(layout.scrolled_rows(0, 1, 10), Some(9..10));
        assert_eq!(layout.scrolled_rows(0, 9, 10), Some(9..14));
        assert_eq!(layout.scrolled_rows(2, 5, 10), Some(11..14));
        // Exactly a screenful still scrolls.
        let long = ArticleLayout::new(&context("comp.test"), &article(&[], &numbered_body(40)), 80);
        assert_eq!(long.scrolled_rows(0, 9, 10), Some(9..18));
        // Nothing revealed, backward, or more than a screenful: full render.
        assert_eq!(layout.scrolled_rows(5, 6, 10), None);
        assert_eq!(layout.scrolled_rows(3, 1, 10), None);
        assert_eq!(long.scrolled_rows(0, 10, 10), None);
    }

    #[test]
    fn long_filtered_headers_are_truncated_but_the_subject_wraps_at_words() {
        let layout = ArticleLayout::new(
            &context("comp.test"),
            &article(
                &[
                    ("From", "someone@example.invalid"),
                    ("Subject", "a very long subject line"),
                ],
                "body",
            ),
            16,
        );
        assert_eq!(
            layout.rows()[1..7],
            [
                "From: someone@e…",
                "Subject: a very",
                "+   long subject",
                "+   line",
                "Lines: 1",
                "",
            ]
        );
    }

    #[test]
    fn the_subject_wraps_at_words_after_v_and_beside_the_thread_window() {
        let article = article(
            &[
                ("Subject", "one two three four five six"),
                ("X-Long", "abcdefghijklmnopqrstuvwxyz"),
            ],
            "body",
        );
        let layout = ArticleLayout::new(&verbose("comp.test"), &article, 16);
        assert_eq!(
            layout.rows()[1..7],
            [
                "Subject: one two",
                "+   three four",
                "+   five six",
                // Other headers still wrap at the column.
                "X-Long: abcdefgh",
                "+   ijklmnopqrst",
                "+   uvwxyz",
            ]
        );

        // 46 columns leave 20 for headers beside the window; the top line
        // wraps there too.
        let layout = hierarchy_layout(&article, 46);
        assert_eq!(
            layout.rows()[1..5],
            [
                "+   )",
                "[1] one two three",
                "+   four five six",
                "Lines: 1"
            ]
        );
    }

    #[test]
    fn a_subject_below_the_window_rows_wraps_at_the_full_width() {
        let article = article(
            &[
                ("From", "a"),
                ("Date", "b"),
                ("Lines", "1"),
                ("Subject", "one two three four five six seven"),
            ],
            "body",
        );
        // Ten long `v`-mode headers push the Subject below the window.
        let mut headers = (0..10)
            .map(|index| (format!("X-{index}"), "v".repeat(30)))
            .collect::<Vec<_>>();
        headers.push((
            "Subject".to_owned(),
            "one two three four five six seven eight nine".to_owned(),
        ));
        let verbose_article = super::tests::article(
            &headers
                .iter()
                .map(|(name, value)| (name.as_str(), value.as_str()))
                .collect::<Vec<_>>(),
            "body",
        );
        let state = hierarchy_session();
        let grid = build_hierarchy(&state, "comp.test", 1, 9, Some(1)).unwrap();
        let layout =
            ArticleLayout::with_hierarchy(&verbose("comp.test"), &verbose_article, &grid, 46);
        let subject = layout
            .rows()
            .iter()
            .position(|row| row.starts_with("Subject:"))
            .unwrap();
        assert!(subject >= HIERARCHY_HEIGHT);
        assert_eq!(
            layout.rows()[subject..subject + 2],
            [
                "Subject: one two three four five six seven",
                "+   eight nine"
            ]
        );
        // Filtered headers below the window rows are truncated, but the
        // Subject still wraps.
        let layout = ArticleLayout::new(&context("comp.test"), &article, 20);
        assert_eq!(
            layout.rows()[1..6],
            [
                "From: a",
                "Subject: one two",
                "+   three four five",
                "+   six seven",
                "Date: b",
            ]
        );
    }

    #[test]
    fn a_repeated_header_shows_its_last_occurrence() {
        let layout = ArticleLayout::new(
            &context("comp.test"),
            &article(
                &[
                    ("From", "first@example"),
                    ("Subject", "first"),
                    ("From", "last@example"),
                    ("Subject", "last"),
                ],
                "body",
            ),
            80,
        );
        let rows = layout.rows().join("\n");
        assert!(rows.contains("From: last@example"), "{rows}");
        assert!(rows.contains("Subject: last"), "{rows}");
        assert!(!rows.contains("first"), "{rows}");
    }

    #[test]
    fn a_subject_with_no_space_to_break_at_wraps_at_the_column() {
        let layout = ArticleLayout::new(
            &context("comp.test"),
            &article(&[("Subject", "abcdefghijklmnopqrstuvwxyz")], "body"),
            16,
        );
        assert_eq!(
            layout.rows()[1..4],
            ["Subject: abcdefg", "+   hijklmnopqrs", "+   tuvwxyz"]
        );
    }

    #[test]
    fn prompt_shows_more_percentage_of_the_whole_display_until_the_last_page() {
        let layout = numbered_layout();
        let context = context("comp.test");
        assert_eq!(prompt_line(&context, &layout, 0, 6), "--MORE--(35%)");
        assert_eq!(prompt_line(&context, &layout, 1, 6), "--MORE--(42%)");
        assert_eq!(prompt_line(&context, &layout, 5, 6), "--MORE--(71%)");
        assert_eq!(
            prompt_line(&context, &layout, 9, 6),
            "End of art 9 (of 42) [npq]"
        );
    }

    #[test]
    fn last_page_agrees_with_the_prompt() {
        let layout = numbered_layout();
        let context = context("comp.test");
        for top in 0..12 {
            assert_eq!(
                shows_last_row(&layout, top, 6),
                prompt_line(&context, &layout, top, 6).starts_with("End of art"),
                "top {top}"
            );
        }
    }

    #[test]
    fn prefix_keys_follow_the_end_prompt_or_replace_more() {
        let write = |prompt: &str, at_end: bool, typed: &str, width: u16| {
            let mut output = Vec::new();
            write_prefix_prompt(&mut output, prompt, at_end, typed, width).unwrap();
            String::from_utf8(output).unwrap()
        };
        let clear = "\u{1b}[1G\u{1b}[2K";

        let end = write("End of art 9 (of 42) [npq]", true, "_", 80);
        assert_eq!(
            end,
            format!("{clear}\u{1b}[7mEnd of art 9 (of 42) [npq]\u{1b}[0m_")
        );
        let end = write("End of art 9 (of 42) [npq]", true, "_t", 80);
        assert!(end.ends_with("[npq]\u{1b}[0m_t"), "{end:?}");

        assert_eq!(write("--MORE--(35%)", false, "_", 80), format!("{clear}_"));
        assert_eq!(
            write("--MORE--(35%)", false, "_t", 80),
            format!("{clear}_t")
        );

        // A narrow terminal cuts the prompt, not the typed keys.
        let narrow = write("End of art 9 (of 42) [npq]", true, "_", 10);
        assert!(narrow.ends_with("…\u{1b}[0m_"), "{narrow:?}");
    }

    #[test]
    fn later_pages_scroll_the_headers_away_and_clamp_past_the_end() {
        let layout = numbered_layout();
        let mut output = Vec::new();
        render_article_page(&mut output, &context("comp.test"), &layout, 0, 80, 10).unwrap();
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains("comp.test #9 (3 more)\r\nSubject: s\r\n"));
        assert!(text.contains("line 5\r\n"));
        assert!(!text.contains("line 6"));
        assert!(text.contains("--MORE--(64%)"));

        let mut output = Vec::new();
        render_article_page(&mut output, &context("comp.test"), &layout, 5, 80, 10).unwrap();
        let text = String::from_utf8(output).unwrap();
        assert!(!text.contains("comp.test #9"));
        assert!(!text.contains("Subject:"));
        assert!(!text.contains("Lines: 10"));
        assert!(!text.contains("line 1\r\n"));
        assert!(text.contains("line 2\r\nline 3\r\n"));
        assert!(text.contains("line 9\r\nline 10\r\n"));
        assert!(text.contains("End of art 9 (of 42) [npq]"));

        let mut output = Vec::new();
        render_article_page(&mut output, &context("comp.test"), &layout, 99, 80, 10).unwrap();
        assert_eq!(String::from_utf8(output).unwrap(), text);
    }

    #[test]
    fn a_top_row_of_one_scrolls_the_top_line_away_and_shows_one_more_row() {
        let layout = numbered_layout();
        let mut output = Vec::new();
        render_article_page(&mut output, &context("comp.test"), &layout, 1, 80, 10).unwrap();
        let text = String::from_utf8(output).unwrap();
        assert!(!text.contains("comp.test #9"));
        assert!(text.starts_with("\u{1b}[2J\u{1b}[1;1HSubject: s\r\n"));
        assert!(text.contains("line 6\r\n"));
        assert!(!text.contains("line 7"));
    }

    #[test]
    fn scrolling_replaces_the_prompt_with_new_rows_then_writes_the_prompt() {
        let layout = numbered_layout();
        let rows = layout.scrolled_rows(0, 1, 10).unwrap();
        let mut output = Vec::new();
        scroll_article_view(&mut output, &context("comp.test"), &layout, rows, 1, 80, 10).unwrap();
        let text = String::from_utf8(output).unwrap();
        // No full-screen clear: only the prompt line is cleared.
        assert!(!text.contains("\u{1b}[2J"));
        assert!(text.starts_with("\u{1b}[1G\u{1b}[2Kline 6\r\n"), "{text:?}");
        assert!(text.contains("--MORE--(71%)"));

        // Scrolling onto the final screenful writes the end prompt.
        let rows = layout.scrolled_rows(1, 9, 10).unwrap();
        let mut output = Vec::new();
        scroll_article_view(&mut output, &context("comp.test"), &layout, rows, 9, 80, 10).unwrap();
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains("line 7\r\nline 8\r\nline 9\r\nline 10\r\n"));
        assert!(text.contains("End of art 9 (of 42) [npq]"));
    }

    #[test]
    fn scrolling_writes_the_thread_window_beside_a_revealed_row() {
        // A screen with one row above the prompt shows the window's second
        // row only after a scroll, which must draw it as a full render does.
        let layout = hierarchy_layout(&article(&[("Subject", "s")], &numbered_body(20)), 80);
        assert!(layout.hierarchy.len() > 1);
        let rows = layout.scrolled_rows(0, 1, 2).unwrap();
        assert_eq!(rows, 1..2);
        let mut scrolled = Vec::new();
        scroll_article_view(
            &mut scrolled,
            &context("comp.test"),
            &layout,
            rows,
            1,
            80,
            2,
        )
        .unwrap();
        let mut full = Vec::new();
        render_article_page(&mut full, &context("comp.test"), &layout, 1, 80, 2).unwrap();
        let scrolled = String::from_utf8(scrolled).unwrap();
        let full = String::from_utf8(full).unwrap();
        let revealed = scrolled.trim_start_matches("\u{1b}[1G\u{1b}[2K");
        let row = revealed.split("\r\n").next().unwrap();
        assert!(full.contains(&format!("{row}\r\n")), "{row:?}");
        assert!(
            row.len() > 60,
            "the window is drawn beside the row: {row:?}"
        );
    }

    #[test]
    fn short_last_page_still_fills_the_screen_with_the_prompt_on_the_bottom_row() {
        let layout = numbered_layout();
        let mut output = Vec::new();
        render_article_page(&mut output, &context("comp.test"), &layout, 5, 80, 10).unwrap();
        let text = String::from_utf8(output).unwrap();
        assert_eq!(text.matches("\r\n").count(), 9);
        assert!(text.ends_with("End of art 9 (of 42) [npq]\u{1b}[0m"));
    }

    #[test]
    fn single_page_article_puts_the_prompt_right_after_its_content() {
        let layout = numbered_layout();
        let mut output = Vec::new();
        render_article_page(&mut output, &context("comp.test"), &layout, 0, 80, 24).unwrap();
        let text = String::from_utf8(output).unwrap();
        assert_eq!(text.matches("\r\n").count(), 14);
        assert!(text.contains("comp.test #9 (3 more)\r\n"));
        assert!(text.contains("line 10\r\n"));
        assert!(text.contains("End of art 9 (of 42) [npq]"));
    }

    #[test]
    fn an_undisplayable_body_shows_why_in_its_place() {
        let shown = |headers: &[(&str, &str)], body: &str| {
            let rows = ArticleLayout::new(&context("comp.test"), &decoded(headers, body), 80)
                .rows()
                .to_vec();
            let blank = rows.iter().position(String::is_empty).unwrap();
            rows[blank + 1..].to_vec()
        };
        assert_eq!(
            shown(&[("Content-Type", "text/html")], "<p>hi</p>"),
            ["[Cannot show the body: unsupported content type text/html]"]
        );
        assert_eq!(
            shown(
                &[("Content-Type", "multipart/mixed; boundary=b")],
                "no boundary line"
            ),
            ["[Cannot show the body: malformed multipart article]"]
        );
        // Text that decodes despite a charset problem is shown as usual.
        assert_eq!(shown(&[], "caf\u{e9}"), ["caf\u{e9}"]);
        // So is a genuinely empty body.
        assert!(shown(&[], "").is_empty());
    }

    #[test]
    fn top_line_omits_more_count_when_nothing_else_is_unread() {
        let context = ArticleViewContext {
            more_unread: 0,
            ..context("comp.test")
        };
        assert_eq!(top_line(&context), "comp.test #9");
    }

    fn hierarchy_session() -> SessionState {
        use crate::model::article::{ArticleMetadata, MessageId};
        use crate::state::LoadedArticle;
        let article = |number: u64, id: &str, parent: Option<&str>| LoadedArticle {
            article_number: number,
            metadata: ArticleMetadata {
                message_id: MessageId::parse(format!("<{id}>").as_bytes()),
                references: parent
                    .map(|parent| vec![MessageId::parse(format!("<{parent}>").as_bytes()).unwrap()])
                    .unwrap_or_default(),
                in_reply_to: None,
                from: None,
                subject: Some(b"Re: topic".to_vec()),
                date: None,
                issues: Vec::new(),
            },
        };
        let mut state = SessionState::default();
        state
            .load_articles(
                "comp.test",
                [
                    article(1, "a", None),
                    article(9, "b", Some("a")),
                    article(10, "c", Some("a")),
                ],
            )
            .unwrap();
        state
    }

    fn hierarchy_layout(article: &DecodedArticle, width: u16) -> ArticleLayout {
        let state = hierarchy_session();
        let grid = build_hierarchy(&state, "comp.test", 1, 9, Some(1)).unwrap();
        ArticleLayout::with_hierarchy(&context("comp.test"), article, &grid, width)
    }

    fn verbose(group: &str) -> ArticleViewContext<'_> {
        ArticleViewContext {
            header_mode: HeaderMode::All,
            ..context(group)
        }
    }

    #[test]
    fn all_headers_mode_shows_every_header_in_order_and_wraps_long_ones() {
        let article = article(
            &[
                ("Path", "a!b"),
                ("From", "x@example.invalid"),
                ("Subject", "topic"),
                ("Path", "second"),
                ("References", "<0123456789@example.invalid>"),
            ],
            "body",
        );
        let layout = ArticleLayout::new(&verbose("comp.test"), &article, 20);
        assert_eq!(
            layout.rows(),
            [
                "comp.test #9 (3 mor…",
                "Path: a!b",
                "From: x@example.inva",
                "+   lid",
                "Subject: topic",
                "Path: second",
                "References: <0123456",
                "+   789@example.inva",
                "+   lid>",
                "",
                "body",
            ]
        );
        // Filtered mode keeps its selected, truncated headers and Lines.
        let filtered = ArticleLayout::new(&context("comp.test"), &article, 20);
        assert_eq!(
            filtered.rows()[1..5],
            ["From: x@example.inv…", "Subject: topic", "Lines: 1", ""]
        );
    }

    #[test]
    fn all_headers_mode_beside_the_thread_window_omits_the_subject_number() {
        let headers: Vec<(String, String)> = (1..=8)
            .map(|index| (format!("X-Header-{index}"), "v".repeat(30)))
            .collect();
        let headers: Vec<(&str, &str)> = headers
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        let mut headers = headers;
        headers.insert(0, ("Subject", "Re: topic"));
        let article = article(&headers, "body");
        let state = hierarchy_session();
        let grid = build_hierarchy(&state, "comp.test", 1, 9, Some(1)).unwrap();
        let layout = ArticleLayout::with_hierarchy(&verbose("comp.test"), &article, &grid, 60);
        let rows = layout.rows();
        assert_eq!(rows[1], "Subject: Re: topic");
        // Beside the window rows are 34 columns; below it they use all 60.
        assert_eq!(rows[2], format!("X-Header-1: {}", "v".repeat(22)));
        assert_eq!(rows[3], format!("+   {}", "v".repeat(8)));
        let below: Vec<&String> = rows[HIERARCHY_HEIGHT..]
            .iter()
            .filter(|row| row.starts_with("X-Header-"))
            .collect();
        assert!(below.iter().all(|row| row.ends_with(&"v".repeat(30))));
        assert!(!rows.iter().any(|row| row.starts_with("Lines:")));
    }

    fn strip_escapes(text: &str) -> String {
        let mut plain = String::new();
        let mut characters = text.chars();
        while let Some(character) = characters.next() {
            if character == '\u{1b}' {
                for next in characters.by_ref() {
                    if next.is_ascii_alphabetic() {
                        break;
                    }
                }
            } else {
                plain.push(character);
            }
        }
        plain
    }

    #[test]
    fn header_that_fits_is_not_wrapped() {
        assert_eq!(
            wrap_header("Lines: 3", 0, |_| 20, HeaderBreak::Column),
            ["Lines: 3"]
        );
        assert_eq!(
            wrap_header("Lines: 3", 0, |_| 20, HeaderBreak::Words { label: 9 }),
            ["Lines: 3"]
        );
    }

    #[test]
    fn long_header_wraps_with_continuation_prefix() {
        assert_eq!(
            wrap_header("Subject: abcdefghij", 0, |_| 12, HeaderBreak::Column),
            ["Subject: abc", "+   defghij"]
        );
        assert_eq!(
            wrap_header("0123456789abcdefghij", 2, |_| 8, HeaderBreak::Column),
            ["01234567", "+   89ab", "+   cdef", "+   ghij"]
        );
        assert_eq!(
            wrap_header("a\u{7}b", 0, |_| 10, HeaderBreak::Column),
            ["a\u{fffd}b"]
        );
    }

    #[test]
    fn word_wrapped_header_breaks_at_spaces_and_keeps_the_prefix() {
        assert_eq!(
            wrap_header(
                "Subject: one two   three four",
                0,
                |_| 16,
                HeaderBreak::Words { label: 9 }
            ),
            ["Subject: one two", "+   three four"]
        );
        // Continuation rows have four fewer columns for text.
        assert_eq!(
            wrap_header(
                "Subject: aaaa bbbb cccc dddd",
                0,
                |_| 13,
                HeaderBreak::Words { label: 9 }
            ),
            ["Subject: aaaa", "+   bbbb cccc", "+   dddd"]
        );
        // The label's space is not a break point, so with no other space
        // the row breaks at the column.
        assert_eq!(
            wrap_header(
                "Subject: abcdefghij",
                0,
                |_| 12,
                HeaderBreak::Words { label: 9 }
            ),
            ["Subject: abc", "+   defghij"]
        );
        assert_eq!(
            wrap_header(
                "[12] abcdefgh ij",
                0,
                |_| 12,
                HeaderBreak::Words { label: 5 }
            ),
            ["[12] abcdefg", "+   h ij"]
        );
    }

    #[test]
    fn wrapped_header_widens_once_past_the_window_rows() {
        let row_width = |row: usize| if row < HIERARCHY_HEIGHT { 6 } else { 40 };
        assert_eq!(
            wrap_header(
                "abcdefghijklmnopqrstuvwxyz",
                4,
                row_width,
                HeaderBreak::Column
            ),
            ["abcdef", "+   gh", "+   ijklmnopqrstuvwxyz"]
        );
    }

    #[test]
    fn subject_header_shows_its_subject_number() {
        let layout = hierarchy_layout(&article(&[("Subject", "Re: topic")], "body"), 80);
        assert_eq!(layout.rows()[1], "[1] Re: topic");
    }

    #[test]
    fn long_headers_beside_the_window_wrap_and_push_the_rest_down() {
        // 46 columns leave 20 for headers beside the window.
        let layout = hierarchy_layout(
            &article(
                &[
                    ("From", "Someone <someone@example.com>"),
                    ("Subject", "topic"),
                    ("Date", "today"),
                ],
                "line 1\nline 2",
            ),
            46,
        );
        assert_eq!(
            layout.rows(),
            [
                "comp.test #9 (3 more",
                "+   )",
                "From: Someone <someo",
                "+   ne@example.com>",
                "[1] topic",
                "Date: today",
                "Lines: 2",
                "",
                "line 1",
                "line 2",
            ]
        );
        assert_eq!(layout.max_top(11), 0);
        assert_eq!(layout.max_top(10), 1);
    }

    #[test]
    fn few_headers_pad_the_window_rows_before_the_body() {
        let layout = hierarchy_layout(&article(&[], "body"), 80);
        assert_eq!(
            layout.rows(),
            ["comp.test #9 (3 more)", "Lines: 1", "", "", "", "", "body"]
        );
    }

    #[test]
    fn narrow_terminal_omits_the_window() {
        let layout = hierarchy_layout(&article(&[("Subject", "topic")], "body"), 45);
        assert_eq!(layout.rows()[1], "Subject: topic");
        assert!(layout.hierarchy.is_empty());
    }

    #[test]
    fn renders_the_thread_window_in_the_upper_right_of_the_first_page() {
        let layout = hierarchy_layout(
            &article(
                &[
                    ("From", "Someone <someone@example.com>"),
                    ("Subject", "Re: topic"),
                    ("Date", "Thu, 19 Nov 2026 14:11:11 -0800"),
                ],
                &numbered_body(3),
            ),
            60,
        );
        let mut output = Vec::new();
        render_article_page(&mut output, &context("comp.test"), &layout, 0, 60, 24).unwrap();
        let raw = String::from_utf8(output).unwrap();
        let plain = strip_escapes(&raw);
        let rows = plain.split("\r\n").collect::<Vec<_>>();
        assert_eq!(
            rows,
            [
                "comp.test #9 (3 more)              (1)+-[1]",
                "From: Someone <someone@example.com    \\-(1)",
                "+   >",
                "[1] Re: topic",
                "Date: Thu, 19 Nov 2026 14:11:11 -0",
                "+   800",
                "Lines: 3",
                "",
                "line 1",
                "line 2",
                "line 3",
                "End of art 9 (of 42) [npq]",
            ]
        );
        // The current article (9) is fully inverse; the previous (1) has only
        // its number inverse.
        assert!(raw.contains("(\u{1b}[7m1\u{1b}[0m)+-\u{1b}[7m[1]\u{1b}[0m"));
    }

    #[test]
    fn the_window_scrolls_away_with_the_headers() {
        let layout = hierarchy_layout(&article(&[("Subject", "s")], &numbered_body(20)), 80);
        let mut output = Vec::new();
        render_article_page(&mut output, &context("comp.test"), &layout, 9, 80, 10).unwrap();
        let plain = strip_escapes(&String::from_utf8(output).unwrap());
        assert!(!plain.contains("+-"));
        assert!(!plain.contains("\\-"));
    }
}
