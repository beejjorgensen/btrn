use super::{SessionState, StateError};
use crate::thread::ThreadRef;
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ArticleNavigation {
    group_name: String,
    article_numbers: Vec<u64>,
    selected_index: Option<usize>,
}

impl ArticleNavigation {
    pub fn from_thread(
        state: &SessionState,
        group: &str,
        root_article_number: u64,
    ) -> Result<Self, StateError> {
        let article_numbers = thread_articles(state, group, root_article_number)?;
        let selected_index = article_numbers
            .iter()
            .position(|number| !state.is_read(group, *number))
            .or_else(|| (!article_numbers.is_empty()).then_some(0));
        Ok(Self {
            group_name: group.to_owned(),
            article_numbers,
            selected_index,
        })
    }

    /// The thread's first loaded article; navigation always starts its walk
    /// at the thread root.
    pub fn root_article_number(&self) -> Option<u64> {
        self.article_numbers.first().copied()
    }

    #[cfg(test)]
    pub fn article_numbers(&self) -> &[u64] {
        &self.article_numbers
    }

    pub fn selected_article_number(&self) -> Option<u64> {
        self.selected_index
            .and_then(|index| self.article_numbers.get(index).copied())
    }

    /// Selects `article_number` if it is in this thread.
    pub fn select_article(&mut self, article_number: u64) -> bool {
        match self
            .article_numbers
            .iter()
            .position(|number| *number == article_number)
        {
            Some(index) => {
                self.selected_index = Some(index);
                true
            }
            None => false,
        }
    }

    pub fn next_unread_article(&mut self, state: &SessionState) -> Option<u64> {
        let index = self.next_unread_index(|number| !state.is_read(&self.group_name, number))?;
        self.selected_index = Some(index);
        self.selected_article_number()
    }

    /// The index of the first article after the selected one, in thread
    /// order, for which `is_unread` holds. The search does not wrap.
    fn next_unread_index(&self, is_unread: impl Fn(u64) -> bool) -> Option<usize> {
        let start = self.selected_index?.checked_add(1)?;
        (start..self.article_numbers.len()).find(|index| is_unread(self.article_numbers[*index]))
    }

    pub fn previous_unread_article(&mut self, state: &SessionState) -> Option<u64> {
        let index = (0..self.selected_index?)
            .rev()
            .find(|index| !state.is_read(&self.group_name, self.article_numbers[*index]))?;
        self.selected_index = Some(index);
        self.selected_article_number()
    }
}

/// The loaded articles of the thread whose first article is
/// `root_article_number`, in thread order.
fn thread_articles(
    state: &SessionState,
    group: &str,
    root_article_number: u64,
) -> Result<Vec<u64>, StateError> {
    super::validate_group_name(group)?;
    let group_state = state.groups.get(group).ok_or(StateError::GroupNotLoaded)?;
    let tree = &group_state.threads;
    if tree.thread_first_article(root_article_number) != Some(root_article_number) {
        return Err(StateError::ThreadNotLoaded);
    }
    let top = tree.top(&ThreadRef::Article(root_article_number));
    Ok(tree.walk_articles(&top))
}

/// Where `,` goes after marking a subtree read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubtreeAdvance {
    /// The next unread article in the current thread, in the order `n` uses.
    NextArticle(u64),
    /// The first unread article of the reading thread at `reading_index`.
    NextThread {
        reading_index: usize,
        article_number: u64,
    },
    ThreadSelector,
}

/// The read-state change and navigation for `,` on the selected article.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubtreeCatchUp {
    /// The selected article and its loaded descendants, in thread order.
    pub articles: Vec<u64>,
    pub advance: SubtreeAdvance,
}

/// Plans `,`: mark the selected article and its loaded descendants read, then
/// go to the next unread article after it in the thread (forward only, as
/// `n` does), else the first unread article of the next reading thread after
/// `reading_index` that has one, else the thread selector. Nothing in
/// `state` changes; the subtree is treated as read while choosing.
pub fn plan_subtree_catch_up(
    state: &SessionState,
    navigation: &ArticleNavigation,
    reading_threads: &[u64],
    reading_index: usize,
) -> Result<SubtreeCatchUp, StateError> {
    let group = navigation.group_name.as_str();
    let current = navigation
        .selected_article_number()
        .ok_or(StateError::ThreadNotLoaded)?;
    let tree = &state
        .groups
        .get(group)
        .ok_or(StateError::GroupNotLoaded)?
        .threads;
    if !tree.nodes.contains_key(&current) {
        return Err(StateError::ThreadNotLoaded);
    }
    let articles = tree.walk_articles(&ThreadRef::Article(current));
    let subtree = articles.iter().copied().collect::<BTreeSet<_>>();
    let is_unread = |number: u64| !subtree.contains(&number) && !state.is_read(group, number);

    let advance = if let Some(index) = navigation.next_unread_index(is_unread) {
        SubtreeAdvance::NextArticle(navigation.article_numbers[index])
    } else {
        let mut advance = SubtreeAdvance::ThreadSelector;
        for (index, root) in reading_threads
            .iter()
            .enumerate()
            .skip(reading_index.saturating_add(1))
        {
            if let Some(article_number) = thread_articles(state, group, *root)?
                .into_iter()
                .find(|number| is_unread(*number))
            {
                advance = SubtreeAdvance::NextThread {
                    reading_index: index,
                    article_number,
                };
                break;
            }
        }
        advance
    };
    Ok(SubtreeCatchUp { articles, advance })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThreadRootError {
    State(StateError),
    OutsideLoadedWindow,
    NotRoot,
    NoArticle,
}

impl std::fmt::Display for ThreadRootError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::State(error) => write!(formatter, "{error}"),
            Self::OutsideLoadedWindow => {
                write!(
                    formatter,
                    "thread root is outside the loaded overview window"
                )
            }
            Self::NotRoot => write!(formatter, "article number does not identify a thread root"),
            Self::NoArticle => write!(formatter, "thread has no loaded articles"),
        }
    }
}

impl std::error::Error for ThreadRootError {}

pub fn first_unread_article_for_thread_root(
    state: &SessionState,
    group: &str,
    root_article_number: u64,
) -> Result<u64, ThreadRootError> {
    let group_state = state
        .groups
        .get(group)
        .ok_or(ThreadRootError::State(StateError::GroupNotLoaded))?;
    match group_state
        .threads
        .thread_first_article(root_article_number)
    {
        None => return Err(ThreadRootError::OutsideLoadedWindow),
        Some(first) if first != root_article_number => return Err(ThreadRootError::NotRoot),
        Some(_) => {}
    }
    ArticleNavigation::from_thread(state, group, root_article_number)
        .map_err(ThreadRootError::State)?
        .selected_article_number()
        .ok_or(ThreadRootError::NoArticle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::article::{ArticleMetadata, MessageId};
    use crate::state::LoadedArticle;

    fn article(number: u64, id: &str, parent: Option<&str>) -> LoadedArticle {
        LoadedArticle {
            article_number: number,
            metadata: ArticleMetadata {
                message_id: MessageId::parse(format!("<{id}>").as_bytes()),
                references: parent
                    .map(|parent| vec![MessageId::parse(format!("<{parent}>").as_bytes()).unwrap()])
                    .unwrap_or_default(),
                in_reply_to: None,
                from: None,
                subject: None,
                date: None,
                issues: Vec::new(),
            },
        }
    }

    fn state() -> SessionState {
        let mut state = SessionState::default();
        state
            .load_articles(
                "comp.test",
                [
                    article(10, "root", None),
                    article(20, "child-a", Some("root")),
                    article(30, "grandchild", Some("child-a")),
                    article(40, "child-b", Some("root")),
                ],
            )
            .unwrap();
        state
    }

    #[test]
    fn starts_at_first_unread_then_moves_in_deterministic_thread_order() {
        let mut state = state();
        state.mark_article_read("comp.test", 10).unwrap();
        state.mark_article_read("comp.test", 20).unwrap();

        let navigation = ArticleNavigation::from_thread(&state, "comp.test", 10).unwrap();
        assert_eq!(navigation.article_numbers(), [10, 20, 30, 40]);
        assert_eq!(navigation.selected_article_number(), Some(30));
    }

    #[test]
    fn starts_at_first_article_when_thread_is_all_read() {
        let mut state = state();
        for number in [10, 20, 30, 40] {
            state.mark_article_read("comp.test", number).unwrap();
        }

        let navigation = ArticleNavigation::from_thread(&state, "comp.test", 10).unwrap();
        assert_eq!(navigation.selected_article_number(), Some(10));
    }

    #[test]
    fn unread_navigation_skips_read_articles_without_wrapping_or_marking_read() {
        let mut state = state();
        for number in [10, 20, 40] {
            state.mark_article_read("comp.test", number).unwrap();
        }

        let mut navigation = ArticleNavigation::from_thread(&state, "comp.test", 10).unwrap();
        assert_eq!(navigation.selected_article_number(), Some(30));
        assert_eq!(navigation.previous_unread_article(&state), None);
        assert_eq!(navigation.selected_article_number(), Some(30));
        assert!(navigation.select_article(40));
        assert_eq!(navigation.previous_unread_article(&state), Some(30));
        assert_eq!(navigation.previous_unread_article(&state), None);
        assert_eq!(navigation.selected_article_number(), Some(30));
        assert!(!state.is_read("comp.test", 30));
    }

    #[test]
    fn chooses_first_unread_article_and_reports_root_outside_loaded_window() {
        let mut state = state();
        state.mark_article_read("comp.test", 10).unwrap();
        assert_eq!(
            first_unread_article_for_thread_root(&state, "comp.test", 10),
            Ok(20)
        );
        assert_eq!(
            first_unread_article_for_thread_root(&state, "comp.test", 999),
            Err(ThreadRootError::OutsideLoadedWindow)
        );
        assert_eq!(
            first_unread_article_for_thread_root(&state, "comp.test", 20),
            Err(ThreadRootError::NotRoot)
        );
        assert!(!state.is_read("comp.test", 20));
    }

    #[test]
    fn a_thread_under_a_placeholder_is_identified_by_its_first_article() {
        let mut state = SessionState::default();
        state
            .load_articles(
                "comp.test",
                [
                    article(5, "a", Some("expired")),
                    article(6, "b", Some("expired")),
                ],
            )
            .unwrap();
        let navigation = ArticleNavigation::from_thread(&state, "comp.test", 5).unwrap();
        assert_eq!(navigation.article_numbers(), [5, 6]);
        assert_eq!(navigation.root_article_number(), Some(5));
        assert_eq!(
            ArticleNavigation::from_thread(&state, "comp.test", 6),
            Err(StateError::ThreadNotLoaded)
        );
        assert_eq!(
            first_unread_article_for_thread_root(&state, "comp.test", 6),
            Err(ThreadRootError::NotRoot)
        );
    }

    fn article_with_references(number: u64, id: &str, references: &[&str]) -> LoadedArticle {
        let mut loaded = article(number, id, None);
        loaded.metadata.references = references
            .iter()
            .map(|value| MessageId::parse(format!("<{value}>").as_bytes()).unwrap())
            .collect();
        loaded
    }

    /// Thread 10, in walk order 10 20 30 35 (?) 50 40 45:
    ///
    /// ```text
    /// 10 ─┬─ 20 ─┬─ 30
    ///     │      ├─ 35
    ///     │      └─ (?) ── 50
    ///     └─ 40 ─── 45
    /// ```
    ///
    /// then thread 60 ── 61, thread 70 alone, and thread 80, 81 under an
    /// expired placeholder.
    fn subtree_state() -> SessionState {
        let mut state = SessionState::default();
        state
            .load_articles(
                "comp.test",
                [
                    article(10, "root", None),
                    article(20, "a", Some("root")),
                    article(30, "a1", Some("a")),
                    article(35, "a2", Some("a")),
                    article_with_references(50, "a3", &["root", "a", "gone"]),
                    article(40, "b", Some("root")),
                    article(45, "b1", Some("b")),
                    article(60, "second", None),
                    article(61, "second-reply", Some("second")),
                    article(70, "third", None),
                    article(80, "fourth-a", Some("expired")),
                    article(81, "fourth-b", Some("expired")),
                ],
            )
            .unwrap();
        state
    }

    const ALL_A: [u64; 7] = [10, 20, 30, 35, 50, 40, 45];
    const READING: [u64; 4] = [10, 60, 70, 80];

    #[test]
    fn subtree_catch_up_plans_marking_and_navigation() {
        use SubtreeAdvance::{NextArticle, NextThread, ThreadSelector};
        let next = |reading_index, article_number| NextThread {
            reading_index,
            article_number,
        };
        // (case, already read, current, reading threads, expected subtree,
        // expected advance)
        type Case<'a> = (
            &'a str,
            &'a [u64],
            u64,
            &'a [u64],
            &'a [u64],
            SubtreeAdvance,
        );
        let cases: &[Case] = &[
            (
                "leaf marks only itself",
                &[],
                30,
                &READING,
                &[30],
                NextArticle(35),
            ),
            (
                "inner node marks its replies, including under a placeholder",
                &[],
                20,
                &READING,
                &[20, 30, 35, 50],
                NextArticle(40),
            ),
            (
                "leaf under a placeholder moves on to its uncle",
                &[],
                50,
                &READING,
                &[50],
                NextArticle(40),
            ),
            (
                "root marks the whole thread and opens the next",
                &[],
                10,
                &READING,
                &ALL_A,
                next(1, 60),
            ),
            (
                "root of the only selected thread returns to the selector",
                &[],
                10,
                &[10],
                &ALL_A,
                ThreadSelector,
            ),
            (
                "unread only before the subtree is left behind, as with n",
                &[],
                40,
                &READING,
                &[40, 45],
                next(1, 60),
            ),
            (
                "unread sibling after a read ancestor is next",
                &[10, 20, 30],
                35,
                &READING,
                &[35],
                NextArticle(50),
            ),
            (
                "already-read replies are still listed",
                &[30, 35, 50, 40, 45],
                20,
                &READING,
                &[20, 30, 35, 50],
                next(1, 60),
            ),
            (
                "next thread starts at its first unread article",
                &[60],
                10,
                &READING,
                &ALL_A,
                next(1, 61),
            ),
            (
                "fully read next thread is skipped",
                &[60, 61],
                10,
                &READING,
                &ALL_A,
                next(2, 70),
            ),
            (
                "every later thread read returns to the selector",
                &[60, 61, 70, 80, 81],
                10,
                &READING,
                &ALL_A,
                ThreadSelector,
            ),
            (
                "thread under an expired placeholder moves forward",
                &[],
                80,
                &READING,
                &[80],
                NextArticle(81),
            ),
            (
                "last selected thread returns to the selector",
                &[],
                81,
                &READING,
                &[81],
                ThreadSelector,
            ),
        ];
        for (case, read, current, reading, articles, advance) in cases {
            let mut state = subtree_state();
            for number in *read {
                state.mark_article_read("comp.test", *number).unwrap();
            }
            let root = state.groups["comp.test"]
                .threads
                .thread_first_article(*current)
                .unwrap();
            let reading_index = reading.iter().position(|r| *r == root).unwrap();
            let mut navigation = ArticleNavigation::from_thread(&state, "comp.test", root).unwrap();
            assert!(navigation.select_article(*current), "{case}");
            let before = state.clone();

            let plan = plan_subtree_catch_up(&state, &navigation, reading, reading_index)
                .unwrap_or_else(|error| panic!("{case}: {error}"));
            assert_eq!(plan.articles, *articles, "{case}");
            assert_eq!(plan.advance, *advance, "{case}");
            assert_eq!(state, before, "{case}: planning changes nothing");
        }
    }

    #[test]
    fn subtree_catch_up_needs_a_selected_article() {
        let state = subtree_state();
        let navigation = ArticleNavigation::default();
        assert_eq!(
            plan_subtree_catch_up(&state, &navigation, &READING, 0),
            Err(StateError::ThreadNotLoaded)
        );
    }

    #[test]
    fn rejects_missing_or_invalid_thread_context() {
        assert_eq!(
            ArticleNavigation::from_thread(&SessionState::default(), "comp.test", 1),
            Err(StateError::GroupNotLoaded)
        );
        assert_eq!(
            ArticleNavigation::from_thread(&state(), "comp.test", 20),
            Err(StateError::ThreadNotLoaded)
        );
        assert_eq!(
            ArticleNavigation::from_thread(&state(), "bad group", 10),
            Err(StateError::InvalidGroupName)
        );
    }
}
