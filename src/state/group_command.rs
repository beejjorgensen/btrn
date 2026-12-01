//! Commands typed at the newsgroup selector's `Cmd:` prompt, and the group
//! filtering they need. Nothing here touches the terminal.

use crate::state::group_selector::{GroupSelector, SubscriptionStatus};

/// A command entered after `\` on the newsgroup selector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupCommand {
    /// `l [pattern]`: list unsubscribed groups whose names contain `pattern`.
    ListUnsubscribed { pattern: String },
    /// `g group`: subscribe to `group`, after confirmation.
    Subscribe { group: String },
}

impl GroupCommand {
    /// Whether running the command needs the server's full group list,
    /// which is fetched only on first need.
    pub fn needs_full_list(&self) -> bool {
        matches!(self, Self::ListUnsubscribed { .. })
    }
}

/// The result of parsing a `Cmd:` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedCommand {
    /// Nothing but whitespace was typed.
    Empty,
    Command(GroupCommand),
    /// The first word is not a known command.
    Unknown,
}

pub fn parse_group_command(input: &str) -> ParsedCommand {
    let input = input.trim();
    let (word, rest) = input.split_once(char::is_whitespace).unwrap_or((input, ""));
    match word {
        "" => ParsedCommand::Empty,
        "l" => ParsedCommand::Command(GroupCommand::ListUnsubscribed {
            pattern: rest.trim().to_owned(),
        }),
        "g" => {
            let group = rest.trim();
            if is_subscribable_name(group) {
                ParsedCommand::Command(GroupCommand::Subscribe {
                    group: group.to_owned(),
                })
            } else {
                ParsedCommand::Unknown
            }
        }
        _ => ParsedCommand::Unknown,
    }
}

/// Whether `name` can be written as a newsrc group name: non-empty, printable
/// ASCII without spaces, and without the newsrc's `:`, `!`, and `,`.
fn is_subscribable_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && !matches!(byte, b':' | b'!' | b','))
}

/// Names of groups that are not subscribed (`!` in the newsrc, or absent from
/// it) and contain `pattern`, ignoring case, in the selector's row order. An
/// empty pattern matches every such group.
pub fn unsubscribed_matching<'a>(groups: &'a GroupSelector, pattern: &str) -> Vec<&'a str> {
    let pattern = pattern.to_lowercase();
    groups
        .rows
        .iter()
        .filter(|row| row.subscription != SubscriptionStatus::Subscribed)
        .filter(|row| row.name.to_lowercase().contains(&pattern))
        .map(|row| row.name.as_str())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nntp::active::{ActiveGroup, PostingStatus};
    use crate::persistence::newsrc::{NewsrcEntry, NewsrcState};
    use std::collections::BTreeMap;

    #[test]
    fn only_listing_needs_the_full_group_list() {
        assert!(GroupCommand::ListUnsubscribed {
            pattern: String::new()
        }
        .needs_full_list());
        assert!(!GroupCommand::Subscribe {
            group: "a.test".into()
        }
        .needs_full_list());
    }

    fn list(pattern: &str) -> ParsedCommand {
        ParsedCommand::Command(GroupCommand::ListUnsubscribed {
            pattern: pattern.to_owned(),
        })
    }

    fn selector(names: &[&str], newsrc: &[(&str, bool)]) -> GroupSelector {
        let groups = names
            .iter()
            .map(|name| ActiveGroup {
                name: (*name).to_owned(),
                first_article: 1,
                last_article: 10,
                posting_status: PostingStatus::Allowed,
            })
            .collect::<Vec<_>>();
        let newsrc = NewsrcState {
            entries: newsrc
                .iter()
                .map(|(name, subscribed)| {
                    (
                        (*name).to_owned(),
                        NewsrcEntry {
                            subscribed: *subscribed,
                            read_ranges: Vec::new(),
                        },
                    )
                })
                .collect::<BTreeMap<_, _>>(),
        };
        GroupSelector::from_groups(&groups, &newsrc)
    }

    #[test]
    fn parses_list_with_and_without_a_pattern() {
        assert_eq!(parse_group_command("l"), list(""));
        assert_eq!(parse_group_command("l rust"), list("rust"));
        assert_eq!(parse_group_command("l   rust"), list("rust"));
        assert_eq!(parse_group_command("  l rust  "), list("rust"));
        assert_eq!(parse_group_command("l    "), list(""));
    }

    #[test]
    fn empty_and_unknown_commands_are_distinguished() {
        assert_eq!(parse_group_command(""), ParsedCommand::Empty);
        assert_eq!(parse_group_command("   "), ParsedCommand::Empty);
        assert_eq!(parse_group_command("x"), ParsedCommand::Unknown);
        assert_eq!(parse_group_command("lrust"), ParsedCommand::Unknown);
        assert_eq!(parse_group_command("list rust"), ParsedCommand::Unknown);
        assert_eq!(parse_group_command("L rust"), ParsedCommand::Unknown);
    }

    fn subscribe(group: &str) -> ParsedCommand {
        ParsedCommand::Command(GroupCommand::Subscribe {
            group: group.to_owned(),
        })
    }

    #[test]
    fn parses_subscribe_with_surrounding_whitespace() {
        assert_eq!(
            parse_group_command("g example.news"),
            subscribe("example.news")
        );
        assert_eq!(
            parse_group_command("g   example.news  "),
            subscribe("example.news")
        );
        assert_eq!(
            parse_group_command("  g\texample.news"),
            subscribe("example.news")
        );
        assert_eq!(
            parse_group_command("g Example.News"),
            subscribe("Example.News")
        );
    }

    #[test]
    fn subscribe_without_a_valid_name_is_unknown() {
        assert_eq!(parse_group_command("g"), ParsedCommand::Unknown);
        assert_eq!(parse_group_command("g   "), ParsedCommand::Unknown);
        assert_eq!(parse_group_command("gexample.news"), ParsedCommand::Unknown);
        assert_eq!(parse_group_command("g a b"), ParsedCommand::Unknown);
        assert_eq!(parse_group_command("g bad:name"), ParsedCommand::Unknown);
        assert_eq!(parse_group_command("g bad!name"), ParsedCommand::Unknown);
        assert_eq!(parse_group_command("g bad,name"), ParsedCommand::Unknown);
        assert_eq!(parse_group_command("g café.news"), ParsedCommand::Unknown);
    }

    #[test]
    fn matching_is_a_case_insensitive_substring_match() {
        let groups = selector(
            &["alt.comp.lang.rust", "comp.lang.c", "Rust.Misc", "alt.test"],
            &[],
        );
        assert_eq!(
            unsubscribed_matching(&groups, "RUST"),
            ["Rust.Misc", "alt.comp.lang.rust"]
        );
        assert_eq!(
            unsubscribed_matching(&groups, "lang"),
            ["alt.comp.lang.rust", "comp.lang.c"]
        );
        assert_eq!(unsubscribed_matching(&groups, "comp.*"), Vec::<&str>::new());
    }

    #[test]
    fn empty_pattern_matches_all_and_no_match_is_empty() {
        let groups = selector(&["b.test", "a.test"], &[]);
        assert_eq!(unsubscribed_matching(&groups, ""), ["a.test", "b.test"]);
        assert!(unsubscribed_matching(&groups, "nothing").is_empty());
    }

    #[test]
    fn lists_bang_and_untracked_groups_but_never_subscribed_ones() {
        let groups = selector(
            &["sub.rust", "bang.rust", "untracked.rust"],
            &[("sub.rust", true), ("bang.rust", false)],
        );
        assert_eq!(
            unsubscribed_matching(&groups, "rust"),
            ["bang.rust", "untracked.rust"]
        );
    }
}
