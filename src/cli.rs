//! Command-line argument parsing and plain-text output for the
//! non-interactive modes.

use std::io::{self, Write};

use crate::decoder::DecodeIssue;
use crate::group_loader::LoadedGroupThreads;
use crate::state::SessionState;

pub const USAGE: &str = "usage: btrn [host] [port] [--server <name>] [--plaintext] [--group <name>] [--print [--article <number> [--raw] | --thread-root <number> | --flat]]\n\
     without --print, btrn opens the newsgroup selector, or with --group that\n\
     group's thread selector; --print prints plain text and exits instead\n\
     --raw prints the article exactly as the server sent it, with no decoding\n\
     --server chooses a configured server by name or host; the host, port, and\n\
     --plaintext then override that server's settings\n\
     configure servers and optional credentials in ~/.config/btrn/config.toml";

/// The parsed command line.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Arguments {
    /// `--server`: a configured server's name or host.
    pub server: Option<String>,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub plaintext: bool,
    pub flat_overview: bool,
    /// `--print`: print plain text and exit instead of opening the
    /// interactive screens.
    pub print: bool,
    /// `--raw`: print the article's bytes undecoded.
    pub raw: bool,
    pub group: Option<String>,
    pub article: Option<u64>,
    pub thread_root: Option<u64>,
}

impl Arguments {
    /// Parses the arguments after the program name and rejects
    /// [meaningless combinations](Self::check_combinations), so nothing is
    /// done before a usage error. The error is the message to show above the
    /// usage text.
    pub fn parse(arguments: impl IntoIterator<Item = String>) -> Result<Self, String> {
        let mut arguments = arguments.into_iter();
        let mut parsed = Self::default();
        while let Some(argument) = arguments.next() {
            match argument.as_str() {
                "--plaintext" => parsed.plaintext = true,
                "--flat" => parsed.flat_overview = true,
                "--print" => parsed.print = true,
                "--raw" => parsed.raw = true,
                "--server" => {
                    if parsed.server.is_some() {
                        return Err("--server may only be specified once".to_owned());
                    }
                    parsed.server =
                        Some(arguments.next().ok_or("--server requires a server name")?);
                }
                "--group" => {
                    if parsed.group.is_some() {
                        return Err("--group may only be specified once".to_owned());
                    }
                    parsed.group = Some(arguments.next().ok_or("--group requires a group name")?);
                }
                "--article" => {
                    if parsed.article.is_some() {
                        return Err("--article may only be specified once".to_owned());
                    }
                    parsed.article = Some(
                        positive_article_number(arguments.next())
                            .ok_or("--article requires a positive article number")?,
                    );
                }
                "--thread-root" => {
                    if parsed.thread_root.is_some() {
                        return Err("--thread-root may only be specified once".to_owned());
                    }
                    parsed.thread_root = Some(
                        positive_article_number(arguments.next())
                            .ok_or("--thread-root requires a positive article number")?,
                    );
                }
                // A mistyped option must not be taken for the host.
                _ if argument.starts_with('-') => {
                    return Err(format!("unknown option: {}", printable(&argument)));
                }
                _ if parsed.host.is_none() => parsed.host = Some(argument),
                _ if parsed.port.is_none() => {
                    parsed.port = Some(
                        argument
                            .parse::<u16>()
                            .ok()
                            .filter(|port| *port > 0)
                            .ok_or_else(|| format!("invalid port: {}", printable(&argument)))?,
                    );
                }
                _ => return Err(format!("unexpected argument: {}", printable(&argument))),
            }
        }
        parsed.check_combinations()?;
        Ok(parsed)
    }

    /// Rejects option combinations that have no meaning together.
    fn check_combinations(&self) -> Result<(), &'static str> {
        let group = self.group.is_some();
        let article = self.article.is_some();
        let thread_root = self.thread_root.is_some();
        if article && !self.print {
            return Err("--article requires --print");
        }
        if thread_root && !self.print {
            return Err("--thread-root requires --print");
        }
        if self.flat_overview && !self.print {
            return Err("--flat requires --print");
        }
        if self.raw && !self.print {
            return Err("--raw requires --print");
        }
        if self.raw && !article {
            return Err("--raw requires --article");
        }
        if article && !group {
            return Err("--article requires --group");
        }
        if thread_root && !group {
            return Err("--thread-root requires --group");
        }
        if thread_root && article {
            return Err("--thread-root cannot be used with --article");
        }
        if thread_root && self.flat_overview {
            return Err("--thread-root cannot be used with --flat");
        }
        if self.flat_overview && !group {
            return Err("--flat requires --group");
        }
        if self.flat_overview && article {
            return Err("--flat cannot be used with --article");
        }
        Ok(())
    }

    /// Rejects the interactive mode, the default without `--print`, when
    /// stdin and stdout are not both terminals, before anything connects.
    pub fn check_terminal(&self, has_terminal: bool) -> Result<(), &'static str> {
        if self.print || has_terminal {
            Ok(())
        } else {
            Err("interactive mode needs a terminal; use --print for plain output")
        }
    }
}

fn positive_article_number(value: Option<String>) -> Option<u64> {
    value?.parse::<u64>().ok().filter(|number| *number > 0)
}

pub fn format_thread_summary(loaded: &LoadedGroupThreads) -> String {
    let article_count = loaded
        .threads
        .rows
        .iter()
        .map(|row| row.article_numbers.len())
        .sum::<usize>();
    let unread_count = loaded
        .threads
        .rows
        .iter()
        .map(|row| row.unread_count)
        .sum::<usize>();
    let mut output = format!(
        "{}: {} threads, {} articles, {} unread\n",
        printable(&loaded.threads.group_name),
        loaded.threads.rows.len(),
        article_count,
        unread_count
    );
    for row in &loaded.threads.rows {
        let unresolved = if row.has_unresolved_parent {
            " (?)"
        } else {
            ""
        };
        output.push_str(&format!(
            "{}/{} {}{} {}\n",
            row.unread_count,
            row.article_numbers.len(),
            row.root_article_number,
            unresolved,
            printable(&row.subject)
        ));
    }
    output
}

pub fn format_flat_overview(state: &SessionState, group: &str) -> String {
    let mut output = String::new();
    if let Some(group_state) = state.groups.get(group) {
        for (number, metadata) in &group_state.articles {
            let subject = metadata
                .subject
                .as_deref()
                .map(String::from_utf8_lossy)
                .unwrap_or_default();
            output.push_str(&format!("{number} {}\n", printable(&subject)));
        }
    }
    output
}

/// Messages about overview rows that loading `group` ignored, one per kind.
pub fn ignored_rows_report(group: &str, loaded: &LoadedGroupThreads) -> Vec<String> {
    let group = printable(group);
    let mut lines = Vec::new();
    if loaded.invalid_rows > 0 {
        lines.push(format!(
            "{group}: ignored {} malformed overview rows",
            loaded.invalid_rows
        ));
    }
    if loaded.out_of_range_rows > 0 {
        lines.push(format!(
            "{group}: ignored {} overview rows outside requested ranges",
            loaded.out_of_range_rows
        ));
    }
    lines
}

/// One stderr line per decoding issue. Issues can quote article header
/// text, such as a charset label, so control characters are replaced.
pub fn decoding_issues_report(issues: &[DecodeIssue]) -> Vec<String> {
    issues
        .iter()
        .map(|issue| printable(&format!("article decoding issue: {issue}")))
        .collect()
}

/// Writes an article exactly as fetched: the header lines, a blank line,
/// and the body lines, each ending in LF. Nothing is decoded or filtered,
/// so control characters in the article reach `output` unchanged.
pub fn write_raw_article(
    output: &mut impl Write,
    headers: &[Vec<u8>],
    body: &[Vec<u8>],
) -> io::Result<()> {
    for line in headers {
        output.write_all(line)?;
        output.write_all(b"\n")?;
    }
    output.write_all(b"\n")?;
    for line in body {
        output.write_all(line)?;
        output.write_all(b"\n")?;
    }
    output.flush()
}

/// Server text with control characters replaced by U+FFFD, so it cannot
/// drive the user's terminal.
pub(crate) fn printable(text: &str) -> String {
    text.chars()
        .map(|character| {
            if character.is_control() {
                '\u{fffd}'
            } else {
                character
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::article::{ArticleMetadata, MessageId};
    use crate::state::thread_list::ThreadList;
    use crate::state::LoadedArticle;

    #[test]
    fn decoding_issues_cannot_drive_the_terminal() {
        let issues = [
            DecodeIssue::UnsupportedCharset {
                label: "x\u{1b}]0;title\u{7}".to_owned(),
            },
            DecodeIssue::MalformedMultipart,
        ];
        assert_eq!(
            decoding_issues_report(&issues),
            [
                "article decoding issue: unsupported charset x\u{fffd}]0;title\u{fffd}",
                "article decoding issue: malformed multipart article",
            ]
        );
    }

    #[test]
    fn ignored_rows_report_names_the_group_and_each_kind() {
        let loaded = |invalid_rows, out_of_range_rows| LoadedGroupThreads {
            threads: ThreadList::default(),
            invalid_rows,
            out_of_range_rows,
        };
        assert!(ignored_rows_report("comp.test", &loaded(0, 0)).is_empty());
        assert_eq!(
            ignored_rows_report("comp.test", &loaded(2, 1)),
            [
                "comp.test: ignored 2 malformed overview rows",
                "comp.test: ignored 1 overview rows outside requested ranges",
            ]
        );
        assert_eq!(
            ignored_rows_report("bad\x1bname", &loaded(1, 0)),
            ["bad\u{fffd}name: ignored 1 malformed overview rows"]
        );
    }

    #[test]
    fn plain_text_output_replaces_control_characters_in_server_text() {
        let mut state = SessionState::default();
        state
            .load_articles(
                "comp.test",
                [LoadedArticle {
                    article_number: 7,
                    metadata: ArticleMetadata {
                        message_id: MessageId::parse(b"<a@example>"),
                        references: Vec::new(),
                        in_reply_to: None,
                        from: None,
                        subject: Some(b"red \x1b[31mtext\x07".to_vec()),
                        date: None,
                        issues: Vec::new(),
                    },
                }],
            )
            .unwrap();
        assert_eq!(
            format_flat_overview(&state, "comp.test"),
            "7 red \u{fffd}[31mtext\u{fffd}\n"
        );
        let loaded = LoadedGroupThreads {
            threads: ThreadList::from_session(&state, "comp.test").unwrap(),
            invalid_rows: 0,
            out_of_range_rows: 0,
        };
        let summary = format_thread_summary(&loaded);
        assert!(!summary.contains('\u{1b}') && !summary.contains('\u{7}'));
        assert!(summary.ends_with("1/1 7 red \u{fffd}[31mtext\u{fffd}\n"));
    }

    #[test]
    fn raw_article_output_is_the_fetched_bytes_undecoded() {
        let headers = [
            b"Subject: =?UTF-8?B?w6l0w6k=?=".to_vec(),
            b"Content-Transfer-Encoding: base64".to_vec(),
            b"X-Control: a\x1b[31m\xff".to_vec(),
            b"X-Cp1252: Re: \x93The end\x94".to_vec(),
        ];
        let body = [
            b"aGVsbG8=".to_vec(),
            Vec::new(),
            b".dot\tend".to_vec(),
            b"\x93quoted\x94 \xc2\x93".to_vec(),
        ];
        let mut output = Vec::new();
        write_raw_article(&mut output, &headers, &body).unwrap();
        assert_eq!(
            output,
            b"Subject: =?UTF-8?B?w6l0w6k=?=\n\
              Content-Transfer-Encoding: base64\n\
              X-Control: a\x1b[31m\xff\n\
              X-Cp1252: Re: \x93The end\x94\n\
              \n\
              aGVsbG8=\n\
              \n\
              .dot\tend\n\
              \x93quoted\x94 \xc2\x93\n"
        );
    }

    fn parse(arguments: &[&str]) -> Result<Arguments, String> {
        Arguments::parse(arguments.iter().map(|argument| (*argument).to_owned()))
    }

    #[test]
    fn parses_positional_host_and_port_and_options() {
        let parsed =
            parse(&["news.example", "119", "--plaintext", "--group", "comp.test"]).unwrap();
        assert_eq!(parsed.host.as_deref(), Some("news.example"));
        assert_eq!(parsed.port, Some(119));
        assert!(parsed.plaintext);
        assert!(!parsed.print);
        assert_eq!(parsed.group.as_deref(), Some("comp.test"));
        assert_eq!(parse(&[]).unwrap(), Arguments::default());
        assert!(parse(&["--print"]).unwrap().print);
    }

    #[test]
    fn reports_bad_values_duplicates_and_extra_arguments() {
        assert_eq!(parse(&["host", "x"]).unwrap_err(), "invalid port: x");
        assert_eq!(parse(&["host", "0"]).unwrap_err(), "invalid port: 0");
        assert_eq!(parse(&["--prnt"]).unwrap_err(), "unknown option: --prnt");
        // The removed flag is no different from any other unknown option.
        assert_eq!(
            parse(&["--interactive"]).unwrap_err(),
            "unknown option: --interactive"
        );
        assert_eq!(
            parse(&["host", "-p", "119"]).unwrap_err(),
            "unknown option: -p"
        );
        assert_eq!(
            parse(&["host", "1", "extra"]).unwrap_err(),
            "unexpected argument: extra"
        );
        assert_eq!(
            parse(&["--group"]).unwrap_err(),
            "--group requires a group name"
        );
        assert_eq!(
            parse(&["--group", "a", "--group", "b"]).unwrap_err(),
            "--group may only be specified once"
        );
        assert_eq!(
            parse(&["--print", "--article", "0"]).unwrap_err(),
            "--article requires a positive article number"
        );
        assert_eq!(
            parse(&["--print", "--thread-root", "1", "--thread-root", "2"]).unwrap_err(),
            "--thread-root may only be specified once"
        );
    }

    #[test]
    fn parses_the_server_option() {
        let parsed = parse(&["--server", "eternal"]).unwrap();
        assert_eq!(parsed.server.as_deref(), Some("eternal"));
        assert_eq!(parsed.host, None);
        let parsed = parse(&["news.example", "--server", "news.example"]).unwrap();
        assert_eq!(parsed.server.as_deref(), Some("news.example"));
        assert_eq!(parsed.host.as_deref(), Some("news.example"));
        assert_eq!(
            parse(&["--server"]).unwrap_err(),
            "--server requires a server name"
        );
        assert_eq!(
            parse(&["--server", "a", "--server", "b"]).unwrap_err(),
            "--server may only be specified once"
        );
    }

    #[test]
    fn only_the_interactive_mode_needs_a_terminal() {
        let interactive = parse(&["--group", "g"]).unwrap();
        assert_eq!(interactive.check_terminal(true), Ok(()));
        assert_eq!(
            interactive.check_terminal(false),
            Err("interactive mode needs a terminal; use --print for plain output")
        );
        assert_eq!(parse(&["--print"]).unwrap().check_terminal(false), Ok(()));
    }

    #[test]
    fn rejects_meaningless_option_combinations() {
        // Parsing itself rejects them, before main connects to anything.
        let check = |arguments: &[&str]| parse(arguments).map(|_| ());
        let error = |message: &str| Err(message.to_owned());
        assert_eq!(
            check(&["--group", "g", "--article", "1"]),
            error("--article requires --print")
        );
        assert_eq!(
            check(&["--group", "g", "--thread-root", "1"]),
            error("--thread-root requires --print")
        );
        assert_eq!(
            check(&["--group", "g", "--flat"]),
            error("--flat requires --print")
        );
        assert_eq!(
            check(&["--print", "--article", "1"]),
            error("--article requires --group")
        );
        assert_eq!(
            check(&[
                "--print",
                "--group",
                "g",
                "--thread-root",
                "1",
                "--article",
                "2"
            ]),
            error("--thread-root cannot be used with --article")
        );
        assert_eq!(
            check(&["--print", "--flat"]),
            error("--flat requires --group")
        );
        assert_eq!(
            check(&["--print", "--group", "g", "--article", "1"]),
            Ok(())
        );
        assert_eq!(check(&["--print", "--group", "g", "--flat"]), Ok(()));
        assert_eq!(
            check(&["--group", "g", "--article", "1", "--raw"]),
            error("--article requires --print")
        );
        assert_eq!(check(&["--raw"]), error("--raw requires --print"));
        assert_eq!(
            check(&["--print", "--group", "g", "--raw"]),
            error("--raw requires --article")
        );
        assert_eq!(
            check(&["--print", "--group", "g", "--thread-root", "1", "--raw"]),
            error("--raw requires --article")
        );
        assert_eq!(
            check(&["--print", "--group", "g", "--flat", "--raw"]),
            error("--raw requires --article")
        );
        assert!(
            parse(&["--print", "--group", "g", "--article", "1", "--raw"])
                .unwrap()
                .raw
        );
        assert_eq!(check(&["--print"]), Ok(()));
        assert_eq!(check(&["--group", "g"]), Ok(()));
        assert_eq!(check(&[]), Ok(()));
    }
}
