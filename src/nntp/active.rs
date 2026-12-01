use super::parse_decimal;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PostingStatus {
    Allowed,
    Moderated,
    Prohibited,
    Unknown(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveGroup {
    pub name: String,
    pub first_article: u64,
    pub last_article: u64,
    pub posting_status: PostingStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvalidActiveLineReason {
    FieldCount,
    GroupName,
    ArticleNumber,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidActiveLine {
    pub line_number: usize,
    pub reason: InvalidActiveLineReason,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveGroupList {
    pub groups: Vec<ActiveGroup>,
    pub invalid_lines: Vec<InvalidActiveLine>,
}

pub fn parse_active_groups(lines: &[Vec<u8>]) -> ActiveGroupList {
    let mut groups = Vec::new();
    let mut invalid_lines = Vec::new();

    for (index, line) in lines.iter().enumerate() {
        let fields: Vec<&[u8]> = line
            .split(|byte| byte.is_ascii_whitespace())
            .filter(|field| !field.is_empty())
            .collect();
        let reason = match fields.as_slice() {
            [name, last, first, status] => {
                if !name.is_ascii() {
                    Some(InvalidActiveLineReason::GroupName)
                } else {
                    match (
                        parse_decimal(first),
                        parse_decimal(last),
                        std::str::from_utf8(name),
                    ) {
                        (Some(first_article), Some(last_article), Ok(name)) => {
                            groups.push(ActiveGroup {
                                name: name.to_owned(),
                                first_article,
                                last_article,
                                posting_status: match *status {
                                    b"y" => PostingStatus::Allowed,
                                    b"m" => PostingStatus::Moderated,
                                    b"n" => PostingStatus::Prohibited,
                                    unknown => PostingStatus::Unknown(unknown.to_vec()),
                                },
                            });
                            None
                        }
                        (None, _, _) | (_, None, _) => Some(InvalidActiveLineReason::ArticleNumber),
                        (_, _, Err(_)) => Some(InvalidActiveLineReason::GroupName),
                    }
                }
            }
            _ => Some(InvalidActiveLineReason::FieldCount),
        };

        if let Some(reason) = reason {
            invalid_lines.push(InvalidActiveLine {
                line_number: index + 1,
                reason,
            });
        }
    }

    ActiveGroupList {
        groups,
        invalid_lines,
    }
}

/// The outcome of [`super::NntpSession::list_active_groups`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NamedActiveList {
    /// The rows of the requested groups the server listed, and the requested
    /// names that could not be asked for by pattern.
    Listed {
        list: ActiveGroupList,
        unlistable: Vec<String>,
    },
    /// The server answered a `LIST ACTIVE <wildmat>` command with this
    /// non-`215` status.
    PatternRejected { status: u16 },
}

/// RFC 3977 section 3.1: a command line, CRLF included, is at most 512
/// octets. Commands built from newsrc names stay within it even though our
/// own line bound is larger.
pub const MAX_STANDARD_COMMAND_BYTES: usize = 512;

const LIST_ACTIVE_PREFIX: &str = "LIST ACTIVE ";

/// `LIST ACTIVE` commands that ask for named groups only, and the names that
/// cannot be asked for that way.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NamedListPlan {
    pub commands: Vec<String>,
    pub unlistable: Vec<String>,
}

/// Plans `LIST ACTIVE a,b,c` commands for `names`, in order. The argument is
/// a wildmat, so a name is unlistable when a pattern cannot match exactly it:
/// it is not a valid single argument, contains a wildmat special character,
/// or is too long for one command on its own.
pub fn plan_named_list_commands(names: &[&str]) -> NamedListPlan {
    // "LIST ACTIVE " + names + CRLF.
    let budget = MAX_STANDARD_COMMAND_BYTES - LIST_ACTIVE_PREFIX.len() - 2;
    let mut plan = NamedListPlan::default();
    let mut current = String::new();
    for &name in names {
        if !is_exact_wildmat(name) || name.len() > budget {
            plan.unlistable.push(name.to_owned());
            continue;
        }
        let separator = usize::from(!current.is_empty());
        if current.len() + separator + name.len() > budget {
            plan.commands.push(format!(
                "{LIST_ACTIVE_PREFIX}{}",
                std::mem::take(&mut current)
            ));
        }
        if !current.is_empty() {
            current.push(',');
        }
        current.push_str(name);
    }
    if !current.is_empty() {
        plan.commands.push(format!("{LIST_ACTIVE_PREFIX}{current}"));
    }
    plan
}

/// Whether `name` as a wildmat matches only itself.
fn is_exact_wildmat(name: &str) -> bool {
    super::group::is_valid_group_argument(name)
        && !name
            .bytes()
            .any(|byte| matches!(byte, b'*' | b'?' | b'[' | b']' | b'\\' | b'!' | b','))
}

/// Keeps only the first row for each name in `wanted`, so a server that
/// ignores or widens the pattern still yields exactly the requested groups.
pub fn retain_named_groups(list: &mut ActiveGroupList, wanted: &[&str]) {
    let mut remaining: std::collections::BTreeSet<&str> = wanted.iter().copied().collect();
    list.groups
        .retain(|group| remaining.remove(group.name.as_str()));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(value: &[u8]) -> Vec<u8> {
        value.to_vec()
    }

    #[test]
    fn plans_no_commands_for_no_names() {
        assert_eq!(plan_named_list_commands(&[]), NamedListPlan::default());
    }

    #[test]
    fn joins_names_in_order_with_commas() {
        assert_eq!(
            plan_named_list_commands(&["comp.lang.c", "alt.test", "misc.test"]).commands,
            ["LIST ACTIVE comp.lang.c,alt.test,misc.test"]
        );
    }

    #[test]
    fn batches_commands_at_the_standard_line_limit() {
        // Each command line is "LIST ACTIVE " (12) + names + CRLF (2).
        let budget = MAX_STANDARD_COMMAND_BYTES - 14;
        let first = "a".repeat(budget - 2);
        // `first,b` fills the budget exactly.
        let plan = plan_named_list_commands(&[&first, "b", "c"]);
        assert_eq!(
            plan.commands,
            [format!("LIST ACTIVE {first},b"), "LIST ACTIVE c".to_owned()]
        );
        assert_eq!(plan.commands[0].len() + 2, MAX_STANDARD_COMMAND_BYTES);

        // One byte more starts a second command.
        let first = "a".repeat(budget - 1);
        let plan = plan_named_list_commands(&[&first, "b"]);
        assert_eq!(
            plan.commands,
            [format!("LIST ACTIVE {first}"), "LIST ACTIVE b".to_owned()]
        );
        assert!(plan.unlistable.is_empty());
    }

    #[test]
    fn reports_names_a_wildmat_cannot_match_exactly() {
        let budget = MAX_STANDARD_COMMAND_BYTES - 14;
        let longest = "x".repeat(budget);
        let too_long = "y".repeat(budget + 1);
        let plan = plan_named_list_commands(&[
            "ok.one",
            "star.*",
            "q?",
            "[set]",
            "back\\slash",
            "!negated",
            "with space",
            &too_long,
            &longest,
            "ok.two",
        ]);
        assert_eq!(
            plan.commands,
            [
                "LIST ACTIVE ok.one".to_owned(),
                format!("LIST ACTIVE {longest}"),
                "LIST ACTIVE ok.two".to_owned(),
            ]
        );
        assert_eq!(
            plan.unlistable,
            [
                "star.*",
                "q?",
                "[set]",
                "back\\slash",
                "!negated",
                "with space",
                &too_long
            ]
        );
    }

    #[test]
    fn retains_only_the_first_row_of_each_wanted_group() {
        let mut list = parse_active_groups(&[
            line(b"extra.group 9 1 y"),
            line(b"wanted.one 10 1 y"),
            line(b"wanted.two 20 5 n"),
            line(b"wanted.one 99 1 y"),
        ]);
        retain_named_groups(&mut list, &["wanted.two", "wanted.one", "missing"]);
        let names: Vec<_> = list
            .groups
            .iter()
            .map(|group| group.name.as_str())
            .collect();
        assert_eq!(names, ["wanted.one", "wanted.two"]);
        assert_eq!(list.groups[0].last_article, 10);
    }

    #[test]
    fn parses_group_rows_and_all_known_posting_statuses() {
        let parsed = parse_active_groups(&[
            line(b"comp.lang.rust 900 10 y"),
            line(b"comp.lang.c 0 0 m"),
            line(b"misc.test 100 1 n"),
        ]);

        assert_eq!(
            parsed.groups,
            [
                ActiveGroup {
                    name: "comp.lang.rust".into(),
                    first_article: 10,
                    last_article: 900,
                    posting_status: PostingStatus::Allowed,
                },
                ActiveGroup {
                    name: "comp.lang.c".into(),
                    first_article: 0,
                    last_article: 0,
                    posting_status: PostingStatus::Moderated,
                },
                ActiveGroup {
                    name: "misc.test".into(),
                    first_article: 1,
                    last_article: 100,
                    posting_status: PostingStatus::Prohibited,
                },
            ]
        );
        assert!(parsed.invalid_lines.is_empty());
    }

    #[test]
    fn preserves_unknown_posting_status() {
        let parsed = parse_active_groups(&[line(b"misc.test 20 1 x")]);
        assert_eq!(
            parsed.groups[0].posting_status,
            PostingStatus::Unknown(b"x".to_vec())
        );
        assert!(parsed.invalid_lines.is_empty());
    }

    #[test]
    fn retains_valid_rows_and_reports_malformed_rows() {
        let parsed = parse_active_groups(&[
            line(b"good.group 30 1 y"),
            line(b"bad-number 30x 1 y"),
            line(b"bad-name-\xff 30 1 m"),
            line(b"missing-fields 30 1"),
            line(b"extra fields 30 1 n"),
        ]);

        assert_eq!(parsed.groups.len(), 1);
        assert_eq!(
            parsed.invalid_lines,
            [
                InvalidActiveLine {
                    line_number: 2,
                    reason: InvalidActiveLineReason::ArticleNumber,
                },
                InvalidActiveLine {
                    line_number: 3,
                    reason: InvalidActiveLineReason::GroupName,
                },
                InvalidActiveLine {
                    line_number: 4,
                    reason: InvalidActiveLineReason::FieldCount,
                },
                InvalidActiveLine {
                    line_number: 5,
                    reason: InvalidActiveLineReason::FieldCount,
                },
            ]
        );
    }

    #[test]
    fn rejects_article_number_overflow() {
        let parsed = parse_active_groups(&[line(b"too.large 18446744073709551616 1 y")]);
        assert!(parsed.groups.is_empty());
        assert_eq!(
            parsed.invalid_lines[0].reason,
            InvalidActiveLineReason::ArticleNumber
        );
    }

    #[test]
    fn empty_response_produces_an_empty_list() {
        assert_eq!(
            parse_active_groups(&[]),
            ActiveGroupList {
                groups: Vec::new(),
                invalid_lines: Vec::new(),
            }
        );
    }
}
