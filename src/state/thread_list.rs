use super::thread_hierarchy::subject_indexes;
use super::{GroupState, SessionState, StateError};
use crate::decoder::{decode_header_value, DecodeIssue};
use crate::model::article::ArticleMetadata;
use chrono::DateTime;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadRow {
    pub group_name: String,
    /// The thread's first loaded article in walk order. It is the root
    /// article unless the root is a placeholder for an unloaded article.
    pub root_article_number: u64,
    pub article_numbers: Vec<u64>,
    pub subject: String,
    pub unread_count: usize,
    pub newest_date: Option<i64>,
    pub newest_article_number: u64,
    pub has_unresolved_parent: bool,
    pub decode_issues: Vec<DecodeIssue>,
}

/// The article a thread selector subject line leads with: the first unread
/// article of its subject group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadLead {
    /// The decoded Subject header, or the row's subject when the article
    /// has none.
    pub subject: String,
    /// The article has no parent, neither loaded nor referenced, so it
    /// starts the thread rather than replying in it.
    pub is_root: bool,
}

/// A thread's unread articles that share one subject, compared after
/// leading `Re:` prefixes are removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubjectGroup {
    pub lead: ThreadLead,
    /// The group's unread articles in thread walk order.
    pub article_numbers: Vec<u64>,
}

impl ThreadRow {
    /// The row's unread articles grouped by subject, ordered by each
    /// group's lowest article number. An article without a subject joins
    /// its parent's group. A fully read row has no groups.
    pub fn subject_groups(&self, state: &SessionState) -> Vec<SubjectGroup> {
        let Some(group) = state.groups.get(&self.group_name) else {
            return Vec::new();
        };
        let subject = |number: u64| {
            group
                .articles
                .get(&number)
                .and_then(|metadata| metadata.subject.as_deref())
                .map(|subject| decode_header_value(b"Subject", subject).0)
        };
        let indexes = subject_indexes(&group.threads, &self.article_numbers, subject);
        let mut buckets: Vec<(usize, Vec<u64>)> = Vec::new();
        for &number in &self.article_numbers {
            if state.is_read(&self.group_name, number) {
                continue;
            }
            let index = indexes.get(&number).copied().unwrap_or(1);
            match buckets.iter_mut().find(|(known, _)| *known == index) {
                Some((_, numbers)) => numbers.push(number),
                None => buckets.push((index, vec![number])),
            }
        }
        buckets.sort_by_key(|(_, numbers)| numbers.iter().min().copied());
        buckets
            .into_iter()
            .map(|(_, article_numbers)| SubjectGroup {
                lead: self.lead_for(group, article_numbers[0], subject(article_numbers[0])),
                article_numbers,
            })
            .collect()
    }

    fn lead_for(&self, group: &GroupState, number: u64, subject: Option<String>) -> ThreadLead {
        let is_root = group
            .threads
            .nodes
            .get(&number)
            .is_some_and(|node| node.parent.is_none() && node.unresolved_parent.is_none());
        ThreadLead {
            subject: subject.unwrap_or_else(|| self.subject.clone()),
            is_root,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ThreadList {
    pub group_name: String,
    pub rows: Vec<ThreadRow>,
}

impl ThreadList {
    pub fn from_session(state: &SessionState, group: &str) -> Result<Self, StateError> {
        super::validate_group_name(group)?;
        let group_state = state.groups.get(group).ok_or(StateError::GroupNotLoaded)?;
        let mut rows = build_rows(group_state, group, state);
        rows.sort_by(|left, right| {
            right
                .newest_date
                .cmp(&left.newest_date)
                .then_with(|| right.newest_article_number.cmp(&left.newest_article_number))
                .then_with(|| left.root_article_number.cmp(&right.root_article_number))
        });
        Ok(Self {
            group_name: group.to_owned(),
            rows,
        })
    }
}

fn build_rows(group_state: &GroupState, group: &str, state: &SessionState) -> Vec<ThreadRow> {
    group_state
        .threads
        .roots
        .iter()
        .filter_map(|root| {
            let article_numbers = group_state.threads.walk_articles(root);
            let first_article = *article_numbers.first()?;
            let subject_article = article_numbers
                .iter()
                .find(|number| {
                    group_state
                        .articles
                        .get(number)
                        .is_some_and(|metadata| metadata.subject.is_some())
                })
                .copied();
            let (subject, decode_issues) = subject_article
                .and_then(|number| group_state.articles.get(&number))
                .and_then(|metadata| metadata.subject.as_deref())
                .map(|subject| decode_header_value(b"Subject", subject))
                .unwrap_or_else(|| ("(no subject)".to_owned(), Vec::new()));
            let newest_date = article_numbers
                .iter()
                .filter_map(|number| group_state.articles.get(number))
                .filter_map(parse_date)
                .max();
            let newest_article_number = article_numbers
                .iter()
                .copied()
                .max()
                .unwrap_or(first_article);
            let unread_count = article_numbers
                .iter()
                .filter(|number| !state.is_read(group, **number))
                .count();
            let has_unresolved_parent = article_numbers.iter().any(|number| {
                group_state
                    .threads
                    .nodes
                    .get(number)
                    .is_some_and(|node| node.unresolved_parent.is_some())
            });
            Some(ThreadRow {
                group_name: group.to_owned(),
                root_article_number: first_article,
                article_numbers,
                subject,
                unread_count,
                newest_date,
                newest_article_number,
                has_unresolved_parent,
                decode_issues,
            })
        })
        .collect()
}

fn parse_date(metadata: &ArticleMetadata) -> Option<i64> {
    let date = String::from_utf8_lossy(metadata.date.as_deref()?);
    DateTime::parse_from_rfc2822(date.trim())
        .ok()
        .map(|date| date.timestamp())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::article::{ArticleMetadata, MessageId};
    use crate::state::LoadedArticle;

    fn metadata(id: &str, references: &[&str], subject: &str, date: &str) -> ArticleMetadata {
        ArticleMetadata {
            message_id: MessageId::parse(format!("<{id}>").as_bytes()),
            references: references
                .iter()
                .map(|reference| MessageId::parse(format!("<{reference}>").as_bytes()).unwrap())
                .collect(),
            in_reply_to: None,
            from: None,
            subject: Some(subject.as_bytes().to_vec()),
            date: Some(date.as_bytes().to_vec()),
            issues: Vec::new(),
        }
    }

    #[test]
    fn builds_date_ordered_rows_with_decoded_subject_and_unread_counts() {
        let mut state = SessionState::default();
        state
            .load_articles(
                "comp.test",
                [
                    LoadedArticle {
                        article_number: 1,
                        metadata: metadata(
                            "old-root",
                            &[],
                            "=?UTF-8?Q?caf=C3=A9?=",
                            "Tue, 01 Jan 2019 10:00:00 +0000",
                        ),
                    },
                    LoadedArticle {
                        article_number: 2,
                        metadata: metadata(
                            "old-reply",
                            &["old-root"],
                            "ignored reply subject",
                            "Tue, 01 Jan 2019 11:00:00 +0000",
                        ),
                    },
                    LoadedArticle {
                        article_number: 3,
                        metadata: metadata(
                            "new-root",
                            &[],
                            "new topic",
                            "Wed, 02 Jan 2019 10:00:00 +0000",
                        ),
                    },
                ],
            )
            .unwrap();
        state.mark_article_read("comp.test", 3).unwrap();

        let list = ThreadList::from_session(&state, "comp.test").unwrap();
        assert_eq!(
            list.rows
                .iter()
                .map(|row| row.root_article_number)
                .collect::<Vec<_>>(),
            [3, 1]
        );
        assert_eq!(list.rows[1].subject, "caf\u{e9}");
        assert_eq!(list.rows[1].article_numbers, [1, 2]);
        assert_eq!(list.rows[1].unread_count, 2);
        assert_eq!(list.rows[0].unread_count, 0);
    }

    #[test]
    fn orphans_sharing_an_unloaded_root_form_one_row() {
        let mut state = SessionState::default();
        state
            .load_articles(
                "comp.test",
                [
                    LoadedArticle {
                        article_number: 8,
                        metadata: metadata(
                            "a",
                            &["root", "gone"],
                            "Re: topic",
                            "Wed, 02 Jan 2019 10:00:00 +0000",
                        ),
                    },
                    LoadedArticle {
                        article_number: 9,
                        metadata: metadata(
                            "b",
                            &["root"],
                            "Re: topic",
                            "Wed, 02 Jan 2019 11:00:00 +0000",
                        ),
                    },
                ],
            )
            .unwrap();
        let list = ThreadList::from_session(&state, "comp.test").unwrap();
        assert_eq!(list.rows.len(), 1);
        assert_eq!(list.rows[0].root_article_number, 8);
        assert_eq!(list.rows[0].article_numbers, [8, 9]);
        assert_eq!(list.rows[0].unread_count, 2);
        assert!(list.rows[0].has_unresolved_parent);
    }

    #[test]
    fn preserves_unresolved_parent_diagnostic_in_row() {
        let mut state = SessionState::default();
        state
            .load_articles(
                "comp.test",
                [LoadedArticle {
                    article_number: 7,
                    metadata: metadata("orphan", &["missing"], "orphan", "invalid"),
                }],
            )
            .unwrap();
        let list = ThreadList::from_session(&state, "comp.test").unwrap();
        assert!(list.rows[0].has_unresolved_parent);
    }

    fn article(number: u64, id: &str, parent: Option<&str>, subject: &str) -> LoadedArticle {
        let references: Vec<&str> = parent.into_iter().collect();
        let mut metadata = metadata(id, &references, subject, "invalid");
        if subject.is_empty() {
            metadata.subject = None;
        }
        LoadedArticle {
            article_number: number,
            metadata,
        }
    }

    fn groups(state: &SessionState) -> Vec<(String, bool, Vec<u64>)> {
        ThreadList::from_session(state, "comp.test").unwrap().rows[0]
            .subject_groups(state)
            .into_iter()
            .map(|group| {
                (
                    group.lead.subject,
                    group.lead.is_root,
                    group.article_numbers,
                )
            })
            .collect()
    }

    #[test]
    fn subject_groups_lead_with_the_root_until_it_is_read() {
        let mut state = SessionState::default();
        state
            .load_articles(
                "comp.test",
                [
                    article(1, "root", None, "topic"),
                    article(2, "reply", Some("root"), "Re: =?UTF-8?Q?caf=C3=A9?="),
                ],
            )
            .unwrap();

        assert_eq!(
            groups(&state),
            [
                ("topic".to_owned(), true, vec![1]),
                ("Re: caf\u{e9}".to_owned(), false, vec![2]),
            ]
        );
        state.mark_article_read("comp.test", 1).unwrap();
        assert_eq!(
            groups(&state),
            [("Re: caf\u{e9}".to_owned(), false, vec![2])]
        );
        state.mark_article_read("comp.test", 2).unwrap();
        assert!(groups(&state).is_empty());
    }

    #[test]
    fn subject_groups_merge_repeated_subjects_in_walk_order() {
        // 1 topic -> 2 other -> 3 Re: topic -> 4 (no subject); 5 replies to 1.
        let mut state = SessionState::default();
        state
            .load_articles(
                "comp.test",
                [
                    article(1, "a", None, "topic"),
                    article(2, "b", Some("a"), "other"),
                    article(3, "c", Some("b"), "Re:topic"),
                    article(4, "d", Some("c"), ""),
                    article(5, "e", Some("a"), "Re: topic"),
                ],
            )
            .unwrap();

        assert_eq!(
            groups(&state),
            [
                ("topic".to_owned(), true, vec![1, 3, 4, 5]),
                ("other".to_owned(), false, vec![2]),
            ]
        );
    }

    #[test]
    fn subject_groups_are_ordered_by_lowest_unread_article_number() {
        // The walk visits "late" (article 9) before "early" (article 3), and
        // reading the root moves the root's subject after "early".
        let mut state = SessionState::default();
        state
            .load_articles(
                "comp.test",
                [
                    article(1, "root", None, "topic"),
                    article(9, "late", Some("root"), "late"),
                    article(3, "early", Some("root"), "early"),
                    article(5, "again", Some("early"), "Re: topic"),
                ],
            )
            .unwrap();
        let subjects = |state: &SessionState| {
            groups(state)
                .into_iter()
                .map(|(subject, _, _)| subject)
                .collect::<Vec<_>>()
        };

        assert_eq!(subjects(&state), ["topic", "early", "late"]);
        state.mark_article_read("comp.test", 1).unwrap();
        assert_eq!(subjects(&state), ["early", "Re: topic", "late"]);
    }

    #[test]
    fn reports_when_group_metadata_is_not_loaded() {
        assert_eq!(
            ThreadList::from_session(&SessionState::default(), "comp.test"),
            Err(StateError::GroupNotLoaded)
        );
        assert_eq!(
            ThreadList::from_session(&SessionState::default(), "bad group"),
            Err(StateError::InvalidGroupName)
        );
    }
}
