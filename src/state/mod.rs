pub mod article_navigation;
pub mod group_command;
pub mod group_selector;
pub mod reading_run;
pub mod selector_cursor;
pub mod thread_hierarchy;
pub mod thread_list;

use crate::model::article::{ArticleMetadata, ArticleMetadataIssue, MessageId};
use crate::nntp::overview::{OverviewArticle, OverviewRows};
use crate::persistence::newsrc::{caught_up_ranges, normalize_ranges, ArticleRange, NewsrcState};
use crate::thread::{build_threads, ThreadArticle, ThreadRef, ThreadTree};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedArticle {
    pub article_number: u64,
    pub metadata: ArticleMetadata,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GroupState {
    pub articles: BTreeMap<u64, ArticleMetadata>,
    pub threads: ThreadTree,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionState {
    pub newsrc: NewsrcState,
    pub groups: BTreeMap<String, GroupState>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateError {
    InvalidGroupName,
    InvalidArticleNumber,
    GroupNotLoaded,
    ThreadNotLoaded,
}

impl std::fmt::Display for StateError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidGroupName => write!(formatter, "invalid newsgroup name"),
            Self::InvalidArticleNumber => write!(formatter, "invalid article number"),
            Self::GroupNotLoaded => write!(formatter, "newsgroup metadata has not been loaded"),
            Self::ThreadNotLoaded => write!(formatter, "thread metadata has not been loaded"),
        }
    }
}

impl std::error::Error for StateError {}

impl GroupState {
    fn rebuild_threads(&mut self) {
        self.threads =
            build_threads(
                self.articles
                    .iter()
                    .map(|(article_number, metadata)| ThreadArticle {
                        article_number: *article_number,
                        metadata: metadata.clone(),
                    }),
            );
    }
}

impl SessionState {
    pub fn load_overview(&mut self, group: &str, rows: OverviewRows) -> Result<(), StateError> {
        validate_group_name(group)?;
        let articles = rows
            .articles
            .into_iter()
            .map(overview_metadata)
            .collect::<Vec<_>>();
        self.load_articles(group, articles)
    }

    pub fn load_articles(
        &mut self,
        group: &str,
        articles: impl IntoIterator<Item = LoadedArticle>,
    ) -> Result<(), StateError> {
        validate_group_name(group)?;
        let incoming = articles.into_iter().collect::<Vec<_>>();
        if incoming.iter().any(|article| article.article_number == 0) {
            return Err(StateError::InvalidArticleNumber);
        }

        let group_state = self.groups.entry(group.to_owned()).or_default();
        for article in incoming {
            group_state
                .articles
                .insert(article.article_number, article.metadata);
        }
        group_state.rebuild_threads();
        Ok(())
    }

    /// Forgets the loaded metadata of an article the server reports it does
    /// not have, and rebuilds the group's threads. Its replies then hang
    /// under a placeholder for it. Read state is unchanged. Returns whether
    /// the article was loaded.
    pub fn unload_article(&mut self, group: &str, article_number: u64) -> Result<bool, StateError> {
        validate_group_name(group)?;
        let group_state = self
            .groups
            .get_mut(group)
            .ok_or(StateError::GroupNotLoaded)?;
        if group_state.articles.remove(&article_number).is_none() {
            return Ok(false);
        }
        group_state.rebuild_threads();
        Ok(true)
    }

    pub fn is_read(&self, group: &str, article_number: u64) -> bool {
        self.newsrc
            .entry(group)
            .is_some_and(|entry| contains_article(&entry.read_ranges, article_number))
    }

    pub fn mark_article_read(
        &mut self,
        group: &str,
        article_number: u64,
    ) -> Result<(), StateError> {
        validate_group_name(group)?;
        if article_number == 0 {
            return Err(StateError::InvalidArticleNumber);
        }
        let entry = self.newsrc.entry_or_insert(group, false);
        entry.read_ranges.push(ArticleRange {
            first: article_number,
            last: article_number,
        });
        entry.read_ranges = normalize_ranges(std::mem::take(&mut entry.read_ranges));
        Ok(())
    }

    /// Marks every loaded article in each thread read, naming each thread by
    /// any of its loaded articles. Partly read threads end fully read, and
    /// threads already read are unchanged. Every thread is resolved before
    /// anything is marked, so an article that is not loaded in `group`
    /// changes nothing. Like [`mark_article_read`](Self::mark_article_read)
    /// it keeps an existing subscription marker and adds a missing group as
    /// unsubscribed; with no threads nothing changes.
    pub fn mark_threads_read(
        &mut self,
        group: &str,
        thread_articles: impl IntoIterator<Item = u64>,
    ) -> Result<(), StateError> {
        validate_group_name(group)?;
        let group_state = self.groups.get(group).ok_or(StateError::GroupNotLoaded)?;
        let tree = &group_state.threads;
        let mut articles = Vec::new();
        for article_number in thread_articles {
            if tree.thread_first_article(article_number).is_none() {
                return Err(StateError::ThreadNotLoaded);
            }
            let top = tree.top(&ThreadRef::Article(article_number));
            articles.extend(tree.walk_articles(&top));
        }
        self.mark_articles_read(group, articles)
    }

    /// Marks each of `articles` read in `group` with
    /// [`mark_article_read`](Self::mark_article_read). The group and every
    /// number are checked before anything is marked.
    pub fn mark_articles_read(
        &mut self,
        group: &str,
        articles: impl IntoIterator<Item = u64>,
    ) -> Result<(), StateError> {
        validate_group_name(group)?;
        let articles = articles.into_iter().collect::<Vec<_>>();
        if articles.contains(&0) {
            return Err(StateError::InvalidArticleNumber);
        }
        for article_number in articles {
            self.mark_article_read(group, article_number)?;
        }
        Ok(())
    }

    /// Marks every article from 1 through `last_article` read in `group`,
    /// replacing its read ranges with [`caught_up_ranges`]. Like
    /// [`mark_article_read`](Self::mark_article_read) it keeps an existing
    /// subscription marker and adds a missing group as unsubscribed. With
    /// `last_article` 0 nothing changes.
    pub fn catch_up(&mut self, group: &str, last_article: u64) -> Result<(), StateError> {
        validate_group_name(group)?;
        if last_article == 0 {
            return Ok(());
        }
        let entry = self.newsrc.entry_or_insert(group, false);
        entry.read_ranges = caught_up_ranges(&entry.read_ranges, last_article);
        Ok(())
    }

    /// Unsubscribes from `group` with [`NewsrcState::unsubscribe`]: its newsrc
    /// entry is marked `!`, keeping its read ranges, or a missing group is
    /// added unsubscribed. Read state does not change.
    pub fn unsubscribe(&mut self, group: &str) -> Result<(), StateError> {
        validate_group_name(group)?;
        self.newsrc.unsubscribe(group);
        Ok(())
    }
}

fn validate_group_name(group: &str) -> Result<(), StateError> {
    if group.is_empty()
        || !group.is_ascii()
        || group
            .bytes()
            .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
    {
        return Err(StateError::InvalidGroupName);
    }
    Ok(())
}

fn contains_article(ranges: &[ArticleRange], article_number: u64) -> bool {
    ranges
        .iter()
        .any(|range| range.first <= article_number && article_number <= range.last)
}

fn overview_metadata(article: OverviewArticle) -> LoadedArticle {
    let message_id = article
        .message_id
        .as_deref()
        .and_then(MessageId::from_normalized);
    let mut issues = Vec::new();
    if let Some(raw) = &article.message_id {
        if message_id.is_none() {
            issues.push(ArticleMetadataIssue::InvalidMessageId {
                field: "Message-ID",
                value: raw.clone(),
            });
        }
    }
    issues.extend(article.invalid_references.into_iter().map(|value| {
        ArticleMetadataIssue::InvalidReference {
            field: "References",
            value,
        }
    }));

    LoadedArticle {
        article_number: article.article_number,
        metadata: ArticleMetadata {
            message_id,
            references: article
                .references
                .iter()
                .filter_map(|value| MessageId::from_normalized(value))
                .collect(),
            in_reply_to: None,
            from: article.from,
            subject: article.subject,
            date: article.date,
            issues,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nntp::overview::{InvalidOverviewRow, OverviewRows};
    use crate::persistence::newsrc::NewsrcEntry;

    fn metadata(id: &str, references: &[&str]) -> ArticleMetadata {
        ArticleMetadata {
            message_id: MessageId::parse(format!("<{id}>").as_bytes()),
            references: references
                .iter()
                .map(|value| MessageId::parse(format!("<{value}>").as_bytes()).unwrap())
                .collect(),
            in_reply_to: None,
            from: None,
            subject: None,
            date: None,
            issues: Vec::new(),
        }
    }

    /// Threads 1 <- 2 <- 3, 5 <- 6, and 9 in comp.test.
    fn junk_session() -> SessionState {
        let mut state = SessionState::default();
        let article = |number, id: &str, references: &[&str]| LoadedArticle {
            article_number: number,
            metadata: metadata(id, references),
        };
        state
            .load_articles(
                "comp.test",
                [
                    article(1, "a", &[]),
                    article(2, "b", &["a"]),
                    article(3, "c", &["a", "b"]),
                    article(5, "d", &[]),
                    article(6, "e", &["d"]),
                    article(9, "f", &[]),
                ],
            )
            .unwrap();
        state
    }

    #[test]
    fn unloading_an_article_leaves_a_placeholder_and_read_state_alone() {
        let mut state = junk_session();
        state.mark_article_read("comp.test", 2).unwrap();
        let newsrc = state.newsrc.clone();

        assert_eq!(state.unload_article("comp.test", 2), Ok(true));
        let group = &state.groups["comp.test"];
        assert!(!group.articles.contains_key(&2));
        assert!(!group.threads.nodes.contains_key(&2));
        // 3 still names <b>, so it hangs under a placeholder that keeps it
        // in 1's thread.
        assert_eq!(group.threads.thread_first_article(3), Some(1));
        assert_eq!(
            group.threads.nodes[&3].unresolved_parent,
            MessageId::parse(b"<b>")
        );
        assert_eq!(state.newsrc, newsrc);

        assert_eq!(state.unload_article("comp.test", 2), Ok(false));
        assert_eq!(
            state.unload_article("other.test", 1),
            Err(StateError::GroupNotLoaded)
        );
    }

    #[test]
    fn marking_one_thread_read_marks_all_its_loaded_articles() {
        let mut state = junk_session();
        // A reply names its thread as well as the first article does.
        state.mark_threads_read("comp.test", [3]).unwrap();
        assert!([1, 2, 3].iter().all(|n| state.is_read("comp.test", *n)));
        assert!([5, 6, 9].iter().all(|n| !state.is_read("comp.test", *n)));
        assert_eq!(state.newsrc.serialize(), "comp.test! 1-3\n");
    }

    #[test]
    fn marking_several_partly_read_threads_read_keeps_the_marker() {
        let mut state = junk_session();
        state.newsrc = NewsrcState::parse("comp.test: 2,6\n").state;
        state.mark_threads_read("comp.test", [1, 5]).unwrap();
        assert_eq!(state.newsrc.serialize(), "comp.test: 1-3,5-6\n");

        // Again, and with a thread named twice, nothing changes.
        state.mark_threads_read("comp.test", [5, 6, 1]).unwrap();
        assert_eq!(state.newsrc.serialize(), "comp.test: 1-3,5-6\n");
    }

    #[test]
    fn marking_no_threads_or_an_unknown_thread_changes_nothing() {
        let mut state = junk_session();
        state.mark_threads_read("comp.test", []).unwrap();
        assert!(state.newsrc.entry("comp.test").is_none());

        assert_eq!(
            state.mark_threads_read("comp.test", [1, 4]),
            Err(StateError::ThreadNotLoaded)
        );
        assert!(state.newsrc.entry("comp.test").is_none());
        assert_eq!(
            state.mark_threads_read("comp.other", [1]),
            Err(StateError::GroupNotLoaded)
        );
    }

    #[test]
    fn marking_articles_read_marks_only_those_and_keeps_the_marker() {
        let mut state = SessionState::default();
        state.newsrc = NewsrcState::parse("comp.test: 1\n").state;
        state.mark_articles_read("comp.test", [3, 2, 7]).unwrap();
        assert_eq!(state.newsrc.serialize(), "comp.test: 1-3,7\n");

        // Nothing is marked when any number or the group is invalid.
        assert_eq!(
            state.mark_articles_read("comp.test", [9, 0]),
            Err(StateError::InvalidArticleNumber)
        );
        assert_eq!(
            state.mark_articles_read("bad group", [9]),
            Err(StateError::InvalidGroupName)
        );
        assert_eq!(state.newsrc.serialize(), "comp.test: 1-3,7\n");
    }

    #[test]
    fn catching_up_marks_one_through_the_last_article_and_keeps_the_marker() {
        let mut state = SessionState::default();
        state.newsrc = NewsrcState::parse("comp.test: 2-4,9,20-30\n").state;
        state.catch_up("comp.test", 50).unwrap();
        let entry = state.newsrc.entry("comp.test").unwrap();
        assert!(entry.subscribed);
        assert_eq!(entry.read_ranges, [ArticleRange { first: 1, last: 50 }]);
        assert!((1..=50).all(|number| state.is_read("comp.test", number)));
        assert!(!state.is_read("comp.test", 51));
        assert_eq!(state.newsrc.serialize(), "comp.test: 1-50\n");

        // Catching up again, or with an empty group, changes nothing.
        state.catch_up("comp.test", 50).unwrap();
        state.catch_up("comp.test", 0).unwrap();
        assert_eq!(state.newsrc.serialize(), "comp.test: 1-50\n");
    }

    #[test]
    fn catching_up_a_missing_group_adds_it_unsubscribed_unless_it_is_empty() {
        let mut state = SessionState::default();
        state.catch_up("alt.empty", 0).unwrap();
        assert!(state.newsrc.entry("alt.empty").is_none());
        state.catch_up("alt.new", 7).unwrap();
        assert_eq!(state.newsrc.serialize(), "alt.new! 1-7\n");
        assert_eq!(
            state.catch_up("bad group", 7),
            Err(StateError::InvalidGroupName)
        );
    }

    #[test]
    fn unsubscribing_marks_the_group_unsubscribed_without_changing_read_state() {
        let mut state = SessionState::default();
        state.newsrc = NewsrcState::parse("alt.test: 1-5,7-8\nother.test: 1\n").state;
        state.unsubscribe("alt.test").unwrap();
        assert_eq!(
            state.newsrc.serialize(),
            "alt.test! 1-5,7-8\nother.test: 1\n"
        );
        state.unsubscribe("alt.new").unwrap();
        assert_eq!(
            state.newsrc.serialize(),
            "alt.test! 1-5,7-8\nother.test: 1\nalt.new! \n"
        );
        assert_eq!(
            state.unsubscribe("bad group"),
            Err(StateError::InvalidGroupName)
        );
    }

    #[test]
    fn saved_newsrc_holds_only_ranges_even_with_loaded_articles() {
        let mut state = SessionState::default();
        let mut article = metadata("secret-id@example", &["parent-id@example"]);
        article.subject = Some(b"Secret subject".to_vec());
        article.from = Some(b"Secret Author <a@example>".to_vec());
        state
            .load_articles(
                "comp.test",
                [LoadedArticle {
                    article_number: 5,
                    metadata: article,
                }],
            )
            .unwrap();
        state.mark_article_read("comp.test", 5).unwrap();

        let directory = std::env::temp_dir().join(format!(
            "btrn-state-newsrc-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let path = directory.join("newsrc");
        state.newsrc.write_atomic(&path).unwrap();
        let contents = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_dir_all(&directory).unwrap();
        assert_eq!(contents, "comp.test! 5\n");
    }

    #[test]
    fn loading_articles_builds_threads_without_marking_any_read() {
        let mut state = SessionState::default();
        state
            .load_articles(
                "comp.test",
                [
                    LoadedArticle {
                        article_number: 1,
                        metadata: metadata("root", &[]),
                    },
                    LoadedArticle {
                        article_number: 2,
                        metadata: metadata("child", &["root"]),
                    },
                ],
            )
            .unwrap();
        assert_eq!(state.groups["comp.test"].threads.nodes[&2].parent, Some(1));
        assert!(!state.is_read("comp.test", 1));
        assert!(!state.is_read("comp.test", 2));
        assert!(state.newsrc.entry("comp.test").is_none());
    }

    #[test]
    fn marking_read_updates_only_that_groups_normalized_ranges() {
        let mut state = SessionState::default();
        *state.newsrc.entry_or_insert("comp.test", false) = NewsrcEntry {
            subscribed: true,
            read_ranges: Vec::new(),
        };
        state
            .mark_article_read("comp.test", 8)
            .and_then(|()| state.mark_article_read("comp.test", 7))
            .and_then(|()| state.mark_article_read("misc.test", 7))
            .unwrap();

        assert!(state.is_read("comp.test", 7));
        assert!(state.is_read("comp.test", 8));
        assert!(!state.is_read("comp.test", 9));
        assert!(state.is_read("misc.test", 7));
        assert!(!state.is_read("misc.test", 8));
        assert_eq!(
            state.newsrc.entry("comp.test").unwrap().read_ranges,
            [ArticleRange { first: 7, last: 8 }]
        );
        assert_eq!(
            state.newsrc.entry("misc.test").unwrap().read_ranges,
            [ArticleRange { first: 7, last: 7 }]
        );
        assert!(state.newsrc.entry("comp.test").unwrap().subscribed);
    }

    #[test]
    fn overview_references_without_spaces_still_link_the_parent() {
        use crate::nntp::overview::{parse_overview_rows, OverviewFormat};
        let rows = parse_overview_rows(
            &[
                b"1\tRoot\ta@b\tdate\t<r@x>\t\t10\t1".to_vec(),
                b"2\tRe: Root\ta@b\tdate\t<c@x>\t<z@x><r@x>\t10\t1".to_vec(),
            ],
            &OverviewFormat::standard(),
            ArticleRange { first: 1, last: 2 },
        );
        let mut state = SessionState::default();
        state.load_overview("comp.test", rows).unwrap();
        let group = &state.groups["comp.test"];
        assert_eq!(group.threads.nodes[&2].parent, Some(1));
        assert!(group.articles[&2].issues.is_empty());
    }

    #[test]
    fn loading_overview_creates_typed_metadata_and_threads() {
        let mut state = SessionState::default();
        state
            .load_overview(
                "comp.test",
                OverviewRows {
                    articles: vec![
                        OverviewArticle {
                            article_number: 1,
                            subject: Some(b"root".to_vec()),
                            from: None,
                            date: None,
                            message_id: Some(b"root@example".to_vec()),
                            references: Vec::new(),
                            invalid_references: Vec::new(),
                            bytes: None,
                            lines: None,
                            unknown_fields: Vec::new(),
                            invalid_fields: Vec::new(),
                        },
                        OverviewArticle {
                            article_number: 2,
                            subject: Some(b"reply".to_vec()),
                            from: None,
                            date: None,
                            message_id: Some(b"reply@example".to_vec()),
                            references: vec![b"root@example".to_vec()],
                            invalid_references: vec![b"invalid".to_vec()],
                            bytes: None,
                            lines: None,
                            unknown_fields: Vec::new(),
                            invalid_fields: Vec::new(),
                        },
                    ],
                    invalid_rows: Vec::<InvalidOverviewRow>::new(),
                    out_of_range_rows: Vec::new(),
                },
            )
            .unwrap();

        let group = &state.groups["comp.test"];
        assert_eq!(
            group.articles[&2].subject.as_deref(),
            Some(b"reply".as_slice())
        );
        assert_eq!(group.threads.nodes[&2].parent, Some(1));
        assert!(matches!(
            group.articles[&2].issues.as_slice(),
            [ArticleMetadataIssue::InvalidReference { .. }]
        ));
        assert!(!state.is_read("comp.test", 2));
    }

    #[test]
    fn rejects_invalid_group_names_and_article_zero_without_mutation() {
        let mut state = SessionState::default();
        assert_eq!(
            state.mark_article_read("bad group", 1),
            Err(StateError::InvalidGroupName)
        );
        assert_eq!(
            state.mark_article_read("comp.test", 0),
            Err(StateError::InvalidArticleNumber)
        );
        assert!(state.newsrc.is_empty());
        assert!(state.groups.is_empty());
    }
}
