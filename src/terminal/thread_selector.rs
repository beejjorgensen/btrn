//! The thread selector: pages of threads with unread articles, each with a
//! selection letter and its unread authors under one line per subject.

use crate::decoder::decode_header_value;
use crate::state::selector_cursor::SelectorCursor;
use crate::state::thread_list::{ThreadLead, ThreadList, ThreadRow};
use crate::state::SessionState;
use crate::terminal::{selector, wrap};
use crossterm::queue;
use crossterm::terminal::{Clear, ClearType};
use std::collections::BTreeSet;
use std::fmt;
use std::io::{self, Write};

/// One screen line of a thread entry, for one unread article.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ThreadLine {
    /// The first article of a subject group, with the group's unread count
    /// and displayed subject.
    Subject {
        author: String,
        unread_count: usize,
        subject: String,
    },
    /// A later article in the group above it.
    Author(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ThreadEntry {
    pub(crate) index: usize,
    pub(crate) lines: Vec<ThreadLine>,
    omitted_lines: usize,
}

impl ThreadEntry {
    /// The screen lines the entry takes, including any `... etc.` line.
    fn line_count(&self) -> usize {
        self.lines.len().max(1) + usize::from(self.omitted_lines > 0)
    }

    /// The author of every line, in screen order.
    #[cfg(test)]
    pub(crate) fn authors(&self) -> Vec<&str> {
        self.lines
            .iter()
            .map(|line| match line {
                ThreadLine::Subject { author, .. } | ThreadLine::Author(author) => author.as_str(),
            })
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct ThreadPage {
    pub(crate) entries: Vec<ThreadEntry>,
    end_index: usize,
}

pub(crate) fn thread_pages(
    threads: &ThreadList,
    state: &SessionState,
    height: u16,
) -> Vec<ThreadPage> {
    let mut pages = Vec::new();
    let capacity = selector::list_capacity(height);
    if capacity == 0 {
        return vec![ThreadPage::default()];
    }
    let mut page = ThreadPage::default();
    let mut used = 0;
    for (index, row) in threads.rows.iter().enumerate() {
        if row.unread_count == 0 {
            continue;
        }
        if page.entries.len() == selector::SELECTION_LETTER_COUNT {
            page.end_index = index;
            pages.push(page);
            page = ThreadPage::default();
            used = 0;
        }
        let lines = thread_lines(row, state);
        let entry_lines = lines.len().max(1);
        if used > 0 && used + entry_lines > capacity {
            page.end_index = index;
            pages.push(page);
            page = ThreadPage::default();
            used = 0;
        }

        if entry_lines > capacity {
            let visible_lines = 1 + capacity
                .saturating_sub(2)
                .min(lines.len().saturating_sub(1));
            let omitted_lines = if capacity >= 2 {
                lines.len().saturating_sub(visible_lines)
            } else {
                0
            };
            page.entries.push(ThreadEntry {
                index,
                lines: lines.into_iter().take(visible_lines).collect(),
                omitted_lines,
            });
            page.end_index = index + 1;
            pages.push(page);
            page = ThreadPage::default();
            used = 0;
        } else {
            page.entries.push(ThreadEntry {
                index,
                lines,
                omitted_lines: 0,
            });
            used += entry_lines;
            page.end_index = index + 1;
        }
    }
    if !page.entries.is_empty() || pages.is_empty() {
        pages.push(page);
    }
    pages
}

/// A thread's lines: for each subject group, a subject line led by its
/// first article's author, then one author line per later article.
fn thread_lines(row: &ThreadRow, state: &SessionState) -> Vec<ThreadLine> {
    let author = |number: u64| {
        state
            .groups
            .get(&row.group_name)
            .and_then(|group| group.articles.get(&number))
            .and_then(|metadata| metadata.from.as_deref())
            .map(thread_author_name)
            .unwrap_or_else(|| "(unknown author)".to_owned())
    };
    let mut lines = Vec::new();
    for group in row.subject_groups(state) {
        let mut numbers = group.article_numbers.iter().copied();
        let Some(first) = numbers.next() else {
            continue;
        };
        lines.push(ThreadLine::Subject {
            author: author(first),
            unread_count: group.article_numbers.len(),
            subject: display_subject(&group.lead),
        });
        lines.extend(numbers.map(|number| ThreadLine::Author(author(number))));
    }
    lines
}

fn thread_author_name(value: &[u8]) -> String {
    let decoded = decode_header_value(b"From", value).0;
    let decoded = decoded.trim();
    let name = if let Some(opening) = decoded.rfind('<') {
        let display_name = decoded[..opening].trim();
        if display_name.is_empty() {
            email_username(decoded[opening + 1..].trim_end_matches('>').trim())
        } else {
            display_name
        }
    } else if let Some(opening) = decoded.rfind('(') {
        let trailing = decoded[opening + 1..].trim_end_matches(')').trim();
        if decoded[..opening].contains('@') && !trailing.is_empty() {
            trailing
        } else if decoded.contains('@') {
            email_username(decoded)
        } else {
            decoded
        }
    } else if decoded.contains('@') {
        email_username(decoded)
    } else {
        decoded
    };
    name.trim().trim_matches('"').trim().to_owned()
}

fn email_username(address: &str) -> &str {
    address
        .split_once('@')
        .map_or(address, |(username, _)| username)
        .trim()
}

/// `author` filling the thread selector's 18-column author field: cut with
/// `...` when longer, padded with spaces when shorter. Widths are terminal
/// columns, so wide characters count twice.
fn author_column(author: &str) -> String {
    const AUTHOR_COLUMN_WIDTH: usize = 18;
    let characters = author
        .chars()
        .map(selector::printable_char)
        .collect::<Vec<_>>();
    let mut column = if wrap::fit_len(&characters, AUTHOR_COLUMN_WIDTH) == characters.len() {
        characters.into_iter().collect::<String>()
    } else {
        let kept = wrap::fit_len(&characters, AUTHOR_COLUMN_WIDTH - 3);
        let mut truncated = characters[..kept].iter().collect::<String>();
        truncated.push_str("...");
        truncated
    };
    let padding = AUTHOR_COLUMN_WIDTH.saturating_sub(wrap::text_width(&column));
    column.extend(std::iter::repeat_n(' ', padding));
    column
}

/// The subject a thread selector row shows. A thread's root shows its
/// subject as written; a reply drops every leading `Re: `, in any letter
/// case, and shows a single `>` instead.
fn display_subject(lead: &ThreadLead) -> String {
    if lead.is_root {
        return lead.subject.clone();
    }
    let mut subject = lead.subject.as_str();
    while subject
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("re: "))
    {
        subject = &subject[4..];
    }
    format!(">{subject}")
}

fn thread_heading(
    letter: char,
    marked: bool,
    author: &str,
    unread_count: usize,
    lead: &str,
    unresolved: &str,
) -> String {
    format!(
        "{}{} {} {:>3}  {}{}",
        letter,
        if marked && letter != ' ' { "+" } else { " " },
        author_column(author),
        unread_count.min(999),
        lead,
        unresolved
    )
}

pub(crate) fn assigned_thread_letter(
    page: &ThreadPage,
    threads: &ThreadList,
    row_index: usize,
) -> Option<char> {
    let mut letter_index = 0;
    for entry in &page.entries {
        if threads.rows.get(entry.index)?.unread_count > 0 {
            if entry.index == row_index {
                return selector::selection_letter(letter_index);
            }
            letter_index += 1;
        }
    }
    None
}

/// The row indexes on `page` that have a letter, in letter order: a row's
/// position here is its selector slot.
pub(crate) fn lettered_rows(page: &ThreadPage, threads: &ThreadList) -> Vec<usize> {
    page.entries
        .iter()
        .map(|entry| entry.index)
        .filter(|index| {
            threads
                .rows
                .get(*index)
                .is_some_and(|row| row.unread_count > 0)
        })
        .collect()
}

/// The screen row of the cursor's letter on `page`, if it has one.
pub(crate) fn cursor_row(
    page: &ThreadPage,
    threads: &ThreadList,
    cursor: SelectorCursor,
) -> Option<u16> {
    let index = *lettered_rows(page, threads).get(cursor.slot())?;
    page_thread_row_y(page, index)
}

/// The row of the `-- Select Threads --` prompt: one blank row below the
/// list, or the row above the status line when the list fills the screen.
pub(crate) fn thread_prompt_row(threads: &ThreadList, page: &ThreadPage, height: u16) -> u16 {
    let list_lines = if threads.rows.is_empty() {
        1
    } else {
        page.entries.iter().map(ThreadEntry::line_count).sum()
    };
    let row = 3usize
        .saturating_add(list_lines)
        .min(usize::from(selector::last_prompt_row(height)));
    u16::try_from(row).unwrap_or(u16::MAX)
}

pub(crate) fn page_thread_row_y(page: &ThreadPage, row_index: usize) -> Option<u16> {
    let mut y = 2usize;
    for entry in &page.entries {
        if entry.index == row_index {
            return u16::try_from(y).ok();
        }
        y = y.checked_add(entry.line_count())?;
    }
    None
}

/// Draws the whole thread-selector screen for the cursor's page, showing a
/// `+` beside each thread whose root is in `marked_threads` and `status` on
/// the status line, and leaves the terminal cursor on the cursor's letter.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_thread_list(
    output: &mut impl Write,
    threads: &ThreadList,
    marked_threads: &BTreeSet<u64>,
    cursor: SelectorCursor,
    pages: &[ThreadPage],
    status: &str,
    width: u16,
    height: u16,
) -> io::Result<()> {
    if height == 0 {
        return output.flush();
    }
    let page_index = cursor.page().min(pages.len().saturating_sub(1));
    let page = pages.get(page_index).cloned().unwrap_or_default();
    let page_position =
        selector::page_label(page_index, pages.len(), page.end_index, threads.rows.len());
    let article_count = threads
        .rows
        .iter()
        .map(|row| row.unread_count)
        .sum::<usize>();
    queue!(
        output,
        Clear(ClearType::All),
        crossterm::cursor::MoveTo(0, 0)
    )?;
    write_terminal_line(
        output,
        format_args!("{}", threads.group_name),
        false,
        width,
        true,
    )?;
    write_terminal_line(
        output,
        format_args!("          {article_count} articles"),
        height >= 2,
        width,
        false,
    )?;
    if height < 4 {
        if height >= 2 {
            queue!(
                output,
                crossterm::cursor::MoveTo(0, height.saturating_sub(1))
            )?;
            write_terminal_line(
                output,
                format_args!("-- {page_position} --"),
                false,
                width,
                true,
            )?;
        }
        return output.flush();
    }
    output.write_all(b"\r\n")?;
    if threads.rows.is_empty() {
        write_terminal_line(output, format_args!("No threads"), true, width, false)?;
    }
    for entry in &page.entries {
        let row = &threads.rows[entry.index];
        let letter = assigned_thread_letter(&page, threads, entry.index).unwrap_or(' ');
        let marked = marked_threads.contains(&row.root_article_number);
        let unresolved = if row.has_unresolved_parent {
            " (?)"
        } else {
            ""
        };
        for (position, line) in entry.lines.iter().enumerate() {
            let text = match line {
                ThreadLine::Subject {
                    author,
                    unread_count,
                    subject,
                } if position == 0 => {
                    thread_heading(letter, marked, author, *unread_count, subject, unresolved)
                }
                ThreadLine::Subject {
                    author,
                    unread_count,
                    subject,
                } => thread_heading(' ', false, author, *unread_count, subject, ""),
                ThreadLine::Author(author) => format!("   {author}"),
            };
            write_terminal_line(output, format_args!("{text}"), true, width, false)?;
        }
        if entry.omitted_lines > 0 {
            write_terminal_line(
                output,
                format_args!("   ... etc. [{} lines total]", entry.omitted_lines),
                true,
                width,
                false,
            )?;
        }
    }
    queue!(
        output,
        crossterm::cursor::MoveTo(0, thread_prompt_row(threads, &page, height))
    )?;
    write_terminal_line(
        output,
        format_args!(
            "-- Select Threads (date order) -- {page_position} --  < > / Space: page  q: quit"
        ),
        false,
        width,
        true,
    )?;
    selector::write_status(output, status, width, height)?;
    selector::place_cursor(output, cursor_row(&page, threads, cursor))
}

fn write_terminal_line(
    output: &mut impl Write,
    arguments: fmt::Arguments<'_>,
    terminate: bool,
    width: u16,
    inverse: bool,
) -> io::Result<()> {
    let mut line = String::new();
    fmt::write(&mut line, arguments)
        .map_err(|_| io::Error::other("could not format terminal line"))?;
    selector::write_line(output, &line, terminate, width, inverse)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::article::{ArticleMetadata, MessageId};
    use crate::state::LoadedArticle;

    /// A root has the subject `subject-{id}`; a reply has no Subject, so it
    /// stays in its parent's subject group.
    fn loaded_article(number: u64, id: &str, parent: Option<&str>) -> LoadedArticle {
        LoadedArticle {
            article_number: number,
            metadata: ArticleMetadata {
                message_id: MessageId::parse(format!("<{id}>").as_bytes()),
                references: parent
                    .map(|parent| vec![MessageId::parse(format!("<{parent}>").as_bytes()).unwrap()])
                    .unwrap_or_default(),
                in_reply_to: None,
                from: Some(format!("author-{id}").into_bytes()),
                subject: parent
                    .is_none()
                    .then(|| format!("subject-{id}").into_bytes()),
                date: None,
                issues: Vec::new(),
            },
        }
    }

    fn session_with_threads(count: u64) -> SessionState {
        let mut state = SessionState::default();
        state
            .load_articles(
                "comp.test",
                (1..=count).map(|number| loaded_article(number, &format!("thread-{number}"), None)),
            )
            .unwrap();
        state
    }

    /// The thread list as the reader shows it: only threads with unread
    /// articles.
    fn unread_threads(state: &SessionState) -> ThreadList {
        let mut threads = ThreadList::from_session(state, "comp.test").unwrap();
        threads.rows.retain(|row| row.unread_count > 0);
        threads
    }

    #[test]
    fn incremental_mark_update_positions_cursor_and_writes_only_the_marker() {
        let data = session_with_threads(5);
        let threads = unread_threads(&data);
        let pages = thread_pages(&threads, &data, 10);
        assert_eq!(page_thread_row_y(&pages[0], 2), Some(4));

        let mut output = Vec::new();
        selector::write_mark(&mut output, 1, 3, true).unwrap();
        assert_eq!(output, b"\x1b7\x1b[4;2H+\x1b8");

        output.clear();
        selector::write_mark(&mut output, 1, 3, false).unwrap();
        assert_eq!(output, b"\x1b7\x1b[4;2H \x1b8");
        assert!(!output.windows(4).any(|bytes| bytes == b"\x1b[2J"));
    }

    #[test]
    fn rendering_leaves_the_terminal_cursor_on_the_cursor_letter() {
        use crate::state::selector_cursor::SelectorCommand;
        // The first thread has two article rows, so `b` is on screen row 4.
        let mut data = SessionState::default();
        data.load_articles(
            "comp.test",
            [
                loaded_article(10, "root", None),
                loaded_article(11, "reply", Some("root")),
                loaded_article(1, "other", None),
            ],
        )
        .unwrap();
        let threads = unread_threads(&data);
        let pages = thread_pages(&threads, &data, 10);
        let render = |cursor| {
            let mut output = Vec::new();
            render_thread_list(
                &mut output,
                &threads,
                &BTreeSet::new(),
                cursor,
                &pages,
                "",
                80,
                10,
            )
            .unwrap();
            String::from_utf8(output).unwrap()
        };

        let mut cursor = SelectorCursor::default();
        assert!(render(cursor).ends_with("\u{1b}[3;1H"));
        cursor.apply(
            SelectorCommand::Down,
            lettered_rows(&pages[0], &threads).len(),
        );
        assert_eq!(cursor_row(&pages[0], &threads, cursor), Some(4));
        assert!(render(cursor).ends_with("\u{1b}[5;1H"));
        assert_eq!(thread_prompt_row(&threads, &pages[0], 10), 6);
        assert!(render(cursor).contains("\u{1b}[7;1H\u{1b}[7m-- Select Threads"));
    }

    #[test]
    fn an_empty_thread_list_leaves_the_terminal_cursor_after_the_prompt() {
        let threads = ThreadList {
            group_name: "comp.test".to_owned(),
            rows: Vec::new(),
        };
        let data = SessionState::default();
        let pages = thread_pages(&threads, &data, 10);
        let mut output = Vec::new();
        render_thread_list(
            &mut output,
            &threads,
            &BTreeSet::new(),
            SelectorCursor::default(),
            &pages,
            "",
            80,
            10,
        )
        .unwrap();
        let rendered = String::from_utf8(output).unwrap();
        assert!(lettered_rows(&pages[0], &threads).is_empty());
        assert!(rendered.ends_with("q: quit\u{1b}[0m\u{1b}[10;1H\u{1b}[2K"));
        assert_eq!(thread_prompt_row(&threads, &pages[0], 10), 4);
    }

    #[test]
    fn thread_author_names_omit_email_addresses() {
        assert_eq!(
            thread_author_name(b"=?UTF-8?Q?Jane_Doe?= <jane@example.com>"),
            "Jane Doe"
        );
        assert_eq!(
            thread_author_name(b"jane@example.com (Jane Doe)"),
            "Jane Doe"
        );
        assert_eq!(thread_author_name(b"jane@example.com"), "jane");
    }

    #[test]
    fn thread_heading_aligns_and_caps_the_article_count() {
        let line = thread_heading(
            'a',
            false,
            "A Very Long Author Display Name",
            1_234,
            "topic",
            "",
        );

        assert_eq!(&line[22..25], "999");
        assert!(line.starts_with("a  A Very Long Aut... 999"));
        assert!(!line.contains(" 1234 "));
    }

    #[test]
    fn the_author_field_is_eighteen_columns_with_wide_characters() {
        // Each of these characters takes two columns.
        assert_eq!(author_column("山田太郎"), "山田太郎          ");
        assert_eq!(wrap::text_width(&author_column("山田太郎")), 18);
        let long = author_column("山田太郎山田太郎山田太郎");
        assert_eq!(long, "山田太郎山田太... ");
        assert_eq!(wrap::text_width(&long), 18);
        assert_eq!(author_column("Jane"), format!("Jane{}", " ".repeat(14)));
    }

    #[test]
    fn display_subject_replaces_leading_re_on_replies_only() {
        let shown = |subject: &str, is_root| {
            display_subject(&ThreadLead {
                subject: subject.to_owned(),
                is_root,
            })
        };
        assert_eq!(shown("Re: topic", true), "Re: topic");
        assert_eq!(shown("topic", true), "topic");
        assert_eq!(shown("Re: topic", false), ">topic");
        assert_eq!(shown("RE: re: Re: topic", false), ">topic");
        assert_eq!(shown("topic", false), ">topic");
        assert_eq!(shown("Re:topic", false), ">Re:topic");
        assert_eq!(shown("Ready: topic", false), ">Ready: topic");
        assert_eq!(shown("Re: topic Re: x", false), ">topic Re: x");
        assert_eq!(shown("Re: ", false), ">");
        assert_eq!(shown("R\u{e9}: caf\u{e9}", false), ">R\u{e9}: caf\u{e9}");
    }

    #[test]
    fn thread_subject_gains_a_marker_once_the_root_is_read() {
        let mut data = SessionState::default();
        let article = |number, id: &str, parent, from: &str, subject: &str| {
            let mut article = loaded_article(number, id, parent);
            article.metadata.from = Some(from.as_bytes().to_vec());
            article.metadata.subject = Some(subject.as_bytes().to_vec());
            article
        };
        let articles = [
            article(1, "root", None, "John Ames", "Early English Isekai"),
            article(
                2,
                "reply",
                Some("root"),
                "bliss",
                "Re: Early English Isekai",
            ),
            article(
                3,
                "reply-2",
                Some("reply"),
                "John Ames",
                "Re: Early English Isekai",
            ),
        ];
        data.load_articles("comp.test", articles).unwrap();
        let render = |data: &SessionState| {
            let threads = unread_threads(data);
            let pages = thread_pages(&threads, data, 10);
            let mut output = Vec::new();
            render_thread_list(
                &mut output,
                &threads,
                &BTreeSet::new(),
                SelectorCursor::default(),
                &pages,
                "",
                80,
                10,
            )
            .unwrap();
            String::from_utf8(output).unwrap()
        };

        let rendered = render(&data);
        assert!(rendered.contains("a  John Ames            3  Early English Isekai\r\n"));
        assert!(!rendered.contains(">Early"));

        data.mark_article_read("comp.test", 1).unwrap();
        let rendered = render(&data);
        assert!(rendered.contains("a  bliss                2  >Early English Isekai\r\n"));
        assert!(!rendered.contains("Re:"));
    }

    /// A thread whose subject changes at article 14: `topic` from `ann`
    /// (11-13, with 16 replying to 11 later), then `new topic` from `cat`
    /// (14-15). It is newer than the one-article thread 1.
    fn session_with_changed_subject() -> SessionState {
        let article = |number, id: &str, parent, from: &str, subject: &str| {
            let mut article = loaded_article(number, id, parent);
            article.metadata.from = Some(from.as_bytes().to_vec());
            article.metadata.subject = Some(subject.as_bytes().to_vec());
            article
        };
        let mut data = SessionState::default();
        data.load_articles(
            "comp.test",
            [
                article(11, "a", None, "ann", "topic"),
                article(12, "b", Some("a"), "bob", "Re: topic"),
                article(13, "c", Some("b"), "ann", "Re: topic"),
                article(14, "d", Some("c"), "cat", "new topic"),
                article(15, "e", Some("d"), "dan", "Re: new topic"),
                article(16, "f", Some("a"), "eve", "Re: topic"),
                article(1, "other", None, "zed", "unrelated"),
            ],
        )
        .unwrap();
        data
    }

    fn render_page(data: &SessionState, height: u16) -> (ThreadList, Vec<ThreadPage>, String) {
        let threads = unread_threads(data);
        let pages = thread_pages(&threads, data, height);
        let mut output = Vec::new();
        render_thread_list(
            &mut output,
            &threads,
            &BTreeSet::new(),
            SelectorCursor::default(),
            &pages,
            "",
            80,
            height,
        )
        .unwrap();
        (threads, pages, String::from_utf8(output).unwrap())
    }

    #[test]
    fn a_changed_subject_starts_an_unlettered_subject_line_with_its_own_count() {
        let (threads, pages, rendered) = render_page(&session_with_changed_subject(), 20);
        let expected = [
            "a  ann                  4  topic",
            "   bob",
            "   ann",
            "   eve",
            "   cat                  2  >new topic",
            "   dan",
            "b  zed                  1  unrelated",
        ]
        .join("\r\n");
        assert!(rendered.contains(&expected), "{rendered:?}");
        assert_eq!(page_thread_row_y(&pages[0], 1), Some(8));
        assert_eq!(thread_prompt_row(&threads, &pages[0], 20), 10);
    }

    #[test]
    fn a_subject_group_follows_the_reading_of_its_lead() {
        let mut data = session_with_changed_subject();
        for number in [11, 12, 13, 16] {
            data.mark_article_read("comp.test", number).unwrap();
        }
        let (_, _, rendered) = render_page(&data, 20);
        assert!(rendered.contains("a  cat                  2  >new topic\r\n   dan\r\n"));
        assert!(!rendered.contains("  topic"));
    }

    #[test]
    fn truncating_a_long_thread_counts_omitted_subject_lines() {
        let mut data = session_with_changed_subject();
        let mut reply = loaded_article(17, "g", Some("e"));
        reply.metadata.from = Some(b"fay".to_vec());
        data.load_articles("comp.test", [reply]).unwrap();
        // Capacity 6: five article lines and the etc. line, cutting the
        // second subject group after its subject line.
        let (_, pages, rendered) = render_page(&data, 11);
        assert_eq!(
            pages[0].entries[0].authors(),
            ["ann", "bob", "ann", "eve", "cat"]
        );
        assert!(rendered
            .contains("   cat                  3  >new topic\r\n   ... etc. [2 lines total]\r\n"));
        assert!(!rendered.contains("dan"));
    }

    #[test]
    fn thread_rendering_uses_author_display_name_without_email() {
        let mut data = session_with_threads(1);
        data.groups
            .get_mut("comp.test")
            .unwrap()
            .articles
            .get_mut(&1)
            .unwrap()
            .from = Some(b"Alice Example <alice@example.com>".to_vec());
        let threads = unread_threads(&data);
        let pages = thread_pages(&threads, &data, 10);
        let mut output = Vec::new();

        render_thread_list(
            &mut output,
            &threads,
            &BTreeSet::new(),
            SelectorCursor::default(),
            &pages,
            "",
            80,
            10,
        )
        .unwrap();
        let rendered = String::from_utf8(output).unwrap();

        assert!(rendered.contains("articles\r\n\r\n"));
        assert!(rendered.contains("Alice Example"));
        assert!(!rendered.contains("alice@example.com"));
        assert!(rendered.contains("\u{1b}[5;1H"));
    }

    #[test]
    fn full_thread_page_keeps_one_blank_row_before_the_prompt_above_the_status_line() {
        let data = session_with_threads(3);
        let threads = unread_threads(&data);
        let pages = thread_pages(&threads, &data, 8);
        let mut output = Vec::new();

        render_thread_list(
            &mut output,
            &threads,
            &BTreeSet::new(),
            SelectorCursor::default(),
            &pages,
            "",
            80,
            8,
        )
        .unwrap();
        let rendered = String::from_utf8(output).unwrap();

        // Rows 3-5 list threads, row 6 is blank, row 7 is the prompt, and
        // row 8 is the empty status line.
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].entries.len(), 3);
        assert_eq!(thread_prompt_row(&threads, &pages[0], 8), 6);
        assert!(rendered.contains("\u{1b}[7;1H\u{1b}[7m-- Select Threads"));
        assert!(rendered.contains("\u{1b}[8;1H\u{1b}[2K"));
    }

    #[test]
    fn a_status_shows_on_the_bottom_row_and_the_cursor_returns_to_its_letter() {
        let data = session_with_threads(3);
        let threads = unread_threads(&data);
        let pages = thread_pages(&threads, &data, 8);
        let mut output = Vec::new();

        render_thread_list(
            &mut output,
            &threads,
            &BTreeSet::new(),
            SelectorCursor::default(),
            &pages,
            "New articles\u{7}",
            80,
            8,
        )
        .unwrap();
        let rendered = String::from_utf8(output).unwrap();

        assert!(rendered.ends_with("\u{1b}[8;1H\u{1b}[2KNew articles\u{fffd}\u{1b}[3;1H"));
    }

    #[test]
    fn thread_row_position_accounts_for_multiline_entries() {
        let mut data = SessionState::default();
        data.load_articles(
            "comp.test",
            [
                loaded_article(10, "root", None),
                loaded_article(11, "reply", Some("root")),
                loaded_article(1, "other", None),
            ],
        )
        .unwrap();
        let threads = ThreadList::from_session(&data, "comp.test").unwrap();
        let pages = thread_pages(&threads, &data, 8);

        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].entries.len(), 2);
        assert_eq!(
            page_thread_row_y(&pages[0], pages[0].entries[0].index),
            Some(2)
        );
        assert_eq!(
            page_thread_row_y(&pages[0], pages[0].entries[1].index),
            Some(4)
        );
    }

    #[test]
    fn thread_selector_uses_digits_after_available_letters() {
        let data = session_with_threads(58);
        let threads = unread_threads(&data);
        let pages = thread_pages(&threads, &data, 70);

        // `c q J N O P R` are commands, leaving 55 letters per page.
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].entries.len(), 55);
        assert_eq!(pages[1].entries.len(), 3);
        let letters: Vec<Option<char>> = pages
            .iter()
            .flat_map(|page| {
                page.entries
                    .iter()
                    .map(|entry| assigned_thread_letter(page, &threads, entry.index))
            })
            .collect();
        assert_eq!(letters.len(), 58);
        assert!(letters.iter().all(Option::is_some));
        for command in ['c', 'q', 'J', 'N', 'O', 'P', 'R'] {
            assert!(!letters.contains(&Some(command)), "{command}");
        }
        assert_eq!(assigned_thread_letter(&pages[0], &threads, 2), Some('d'));
        assert_eq!(assigned_thread_letter(&pages[0], &threads, 8), Some('j'));
        assert_eq!(assigned_thread_letter(&pages[0], &threads, 9), Some('k'));
        assert_eq!(assigned_thread_letter(&pages[0], &threads, 33), Some('9'));
        assert_eq!(assigned_thread_letter(&pages[0], &threads, 34), Some('A'));
        assert_eq!(assigned_thread_letter(&pages[0], &threads, 54), Some('Z'));
        assert_eq!(assigned_thread_letter(&pages[1], &threads, 55), Some('a'));
        assert_eq!(assigned_thread_letter(&pages[1], &threads, 57), Some('d'));
    }

    #[test]
    fn thread_pages_keep_complete_entries_and_truncate_a_too_long_thread() {
        let mut data = SessionState::default();
        data.load_articles(
            "comp.test",
            [
                loaded_article(10, "root", None),
                loaded_article(11, "reply-1", Some("root")),
                loaded_article(12, "reply-2", Some("reply-1")),
                loaded_article(13, "reply-3", Some("reply-2")),
                loaded_article(1, "other", None),
            ],
        )
        .unwrap();
        let threads = ThreadList::from_session(&data, "comp.test").unwrap();
        let pages = thread_pages(&threads, &data, 8);
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].entries[0].index, 0);
        assert_eq!(pages[0].entries[0].omitted_lines, 2);
        assert_eq!(pages[1].entries[0].index, 1);

        let mut output = Vec::new();
        render_thread_list(
            &mut output,
            &threads,
            &BTreeSet::new(),
            SelectorCursor::default(),
            &pages,
            "",
            80,
            8,
        )
        .unwrap();
        let rendered = String::from_utf8(output).unwrap();
        assert!(rendered.contains("... etc. [2 lines total]"));
        assert!(rendered.contains("\r\n   author-reply-1\r\n"));
        assert!(!rendered.contains("author-reply-3"));
        assert!(rendered.contains("Top 50%"));
        assert_eq!(rendered.matches("\r\n").count(), 5);
        assert!(!rendered.ends_with("\r\n"));
    }

    #[test]
    fn page_breaks_before_a_complete_thread_that_would_not_fit() {
        let mut data = SessionState::default();
        data.load_articles(
            "comp.test",
            [
                loaded_article(10, "root", None),
                loaded_article(11, "reply", Some("root")),
                loaded_article(1, "other", None),
            ],
        )
        .unwrap();
        let threads = ThreadList::from_session(&data, "comp.test").unwrap();
        let pages = thread_pages(&threads, &data, 6);

        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].entries.len(), 1);
        assert_eq!(pages[0].entries[0].index, 0);
        assert_eq!(pages[0].entries[0].omitted_lines, 0);
        assert_eq!(pages[1].entries[0].index, 1);
    }

    #[test]
    fn fully_read_threads_have_no_letter_assignment() {
        let mut data = session_with_threads(1);
        data.mark_article_read("comp.test", 1).unwrap();
        let threads = unread_threads(&data);
        let pages = thread_pages(&threads, &data, 5);
        let mut output = Vec::new();

        render_thread_list(
            &mut output,
            &threads,
            &BTreeSet::new(),
            SelectorCursor::default(),
            &pages,
            "",
            80,
            5,
        )
        .unwrap();

        let rendered = String::from_utf8(output).unwrap();
        assert!(!rendered.contains("author-thread-1"));
        assert!(pages[0].entries.is_empty());
        assert_eq!(assigned_thread_letter(&pages[0], &threads, 0), None);
    }

    #[test]
    fn letters_skip_a_fully_read_thread_left_in_the_list() {
        // Without the reader's filter, a fully read row can reach a page; it
        // must get no letter and must not use one up.
        let mut data = session_with_threads(3);
        data.mark_article_read("comp.test", 2).unwrap();
        let threads = ThreadList::from_session(&data, "comp.test").unwrap();
        let pages = thread_pages(&threads, &data, 20);
        let letters: Vec<(u64, Option<char>)> = threads
            .rows
            .iter()
            .enumerate()
            .map(|(index, row)| {
                (
                    row.root_article_number,
                    assigned_thread_letter(&pages[0], &threads, index),
                )
            })
            .collect();
        assert_eq!(letters, [(3, Some('a')), (2, None), (1, Some('b'))]);
    }
}
