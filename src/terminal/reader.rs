use crate::decoder;
use crate::model::article::{ArticleMetadata, MessageId, RawArticle};
use crate::nntp::{ArticleError, NntpSession};
use crate::persistence::newsrc::NewsrcState;
use crate::posting::draft::Quote;
use crate::posting::PostingSettings;
use crate::state::article_navigation::{plan_subtree_catch_up, ArticleNavigation, SubtreeAdvance};
use crate::state::reading_run::{ReadingRun, RunMove};
use crate::state::selector_cursor::{SelectorCommand, SelectorCursor};
use crate::state::thread_hierarchy::{build_hierarchy, HierarchyGrid};
use crate::state::thread_list::ThreadList;
use crate::state::{LoadedArticle, SessionState, StateError};
use crate::terminal::article_view::{
    present_article, prompt_line, render_article_page, scroll_article_view, shows_last_row,
    write_prefix_prompt, ArticleLayout, ArticleViewContext, HeaderMode,
};
use crate::terminal::group_command::{confirm_operation_for_key, ConfirmOperation};
use crate::terminal::posting::{run_post, run_unquoted_post, PostKind, PostingExit};
use crate::terminal::selector::{self, StatusLine};
use crate::terminal::session::TerminalSession;
use crate::terminal::thread_selector::{
    cursor_row, lettered_rows, page_thread_row_y, render_thread_list, thread_pages,
    thread_prompt_row, ThreadPage,
};
use crate::terminal::wrap;
use crate::thread::ThreadRef;
use crossterm::cursor::{MoveTo, MoveToColumn};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::queue;
use crossterm::terminal::{self, Clear, ClearType};
use std::collections::BTreeSet;
use std::io::{self, Write};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReaderOperation {
    /// `Esc`: close the article, or on the thread selector quit the app.
    Quit,
    /// `q`: at an article's `--MORE--` prompt, go to its end-of-article
    /// prompt; elsewhere leave the reading run and show the newsgroup
    /// selector.
    ReturnToGroupSelector,
    /// `N` on the thread selector: read the next group in the reading run.
    NextGroup,
    /// `P` on the thread selector: read the previous group in the reading
    /// run.
    PreviousGroup,
    /// On the thread selector, a row's letter, `.`, Up or `[`, Down or `]`:
    /// toggle a row or move the cursor (see
    /// [`selector::selector_command_for_key`]).
    Select(SelectorCommand),
    NextPage,
    PreviousPage,
    /// Space: page forward, or on the last page start the marked threads
    /// (all threads when none are marked).
    StartSelectedThreads,
    /// Return: start the marked threads from any page (all threads when none
    /// are marked).
    StartThreads,
    CloseArticle,
    /// Space in the article view: scroll a screenful, or at the
    /// end-of-article prompt show the next unread article.
    NextArticle,
    /// Return in the article view: scroll one row at `--MORE--`; ignored at
    /// the end-of-article prompt.
    NextLine,
    NextUnreadArticle,
    PreviousUnreadArticle,
    /// `F`: post a followup that quotes the article.
    Followup,
    /// `f`: ask whether this starts an unrelated topic, then post a
    /// followup without quoting or a new thread.
    UnquotedPost,
    /// `[`, `]`, `(`, `)`, and the arrow keys: move through the thread
    /// window's graph, fetching a placeholder by message ID when the move
    /// lands on one.
    ThreadMove(ThreadMotion),
    Redraw,
    /// Ctrl-R (`Filtered`) or `v` (`All`): show the in-memory article again
    /// from its first page with those headers.
    RestartArticle(HeaderMode),
    /// `c` on the thread selector or either article prompt: ask whether to
    /// mark everything in the group read.
    CatchUp,
    /// `J`: mark the current thread read and go to the next thread, or on
    /// the thread selector mark the marked threads read.
    Junk,
    /// `j` at an article's `--MORE--` prompt: mark the article read and go
    /// to its end-of-article prompt; ignored at the end-of-article prompt.
    JunkArticle,
    /// `,` in the article view: mark the current article and its replies
    /// read, then go to the next unread article in the thread or reading run.
    CatchUpSubtree,
    /// `u` in the article view: unsubscribe from the group, then leave it as
    /// `N` on the thread selector does.
    Unsubscribe,
    /// `_` in the article view: wait for the rest of a prefixed command
    /// (see [`prefix_operation_for_key`]).
    BeginPrefix,
    /// Ctrl-C: exit the program from any screen.
    Interrupt,
    Ignore,
}

/// A key after `_` in the article view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PrefixOperation {
    /// `t`: return to the thread selector.
    ThreadSelector,
    /// Backspace or `Esc`: drop the `_` and show the prompt again.
    Cancel,
    /// Ctrl-C.
    Quit,
    /// Any other key: keep waiting.
    Ignore,
}

pub(crate) fn prefix_operation_for_key(key: KeyEvent) -> PrefixOperation {
    if key.kind != KeyEventKind::Press {
        return PrefixOperation::Ignore;
    }
    if crate::terminal::is_interrupt(&key) {
        return PrefixOperation::Quit;
    }
    match key.code {
        KeyCode::Char('t')
            if !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            PrefixOperation::ThreadSelector
        }
        KeyCode::Backspace | KeyCode::Esc => PrefixOperation::Cancel,
        _ => PrefixOperation::Ignore,
    }
}

/// What follows a key after `_`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PrefixStep {
    /// Keep the `_` and wait for another key.
    Wait,
    /// Redraw the article page with its prompt, as before `_`.
    Resume,
    /// The article was closed; show the thread selector.
    ThreadSelector,
    Exit(ReaderExit),
}

pub fn operation_for_key(screen: ReaderScreen, key: KeyEvent) -> ReaderOperation {
    if key.kind != KeyEventKind::Press {
        return ReaderOperation::Ignore;
    }
    if crate::terminal::is_interrupt(&key) {
        return ReaderOperation::Interrupt;
    }
    let restart = screen == ReaderScreen::Article
        && key.code == KeyCode::Char('r')
        && key.modifiers == KeyModifiers::CONTROL;
    if crate::terminal::is_modified_character(&key) && !restart {
        return ReaderOperation::Ignore;
    }
    match (screen, key.code) {
        (_, KeyCode::Esc) => ReaderOperation::Quit,
        (_, KeyCode::Char('c')) => ReaderOperation::CatchUp,
        (_, KeyCode::Char('J')) => ReaderOperation::Junk,
        (_, KeyCode::Char('q')) => ReaderOperation::ReturnToGroupSelector,
        (ReaderScreen::Threads, KeyCode::Char('N')) => ReaderOperation::NextGroup,
        (ReaderScreen::Threads, KeyCode::Char('P')) => ReaderOperation::PreviousGroup,
        (ReaderScreen::Threads, KeyCode::Char('>')) => ReaderOperation::NextPage,
        (ReaderScreen::Threads, KeyCode::Char('<')) => ReaderOperation::PreviousPage,
        (ReaderScreen::Threads, KeyCode::Char(' ')) => ReaderOperation::StartSelectedThreads,
        (ReaderScreen::Threads, KeyCode::Enter) => ReaderOperation::StartThreads,
        (ReaderScreen::Article, KeyCode::Char(' ')) => ReaderOperation::NextArticle,
        (ReaderScreen::Article, KeyCode::Enter) => ReaderOperation::NextLine,
        (ReaderScreen::Article, KeyCode::Char('n')) => ReaderOperation::NextUnreadArticle,
        (ReaderScreen::Article, KeyCode::Char('p')) => ReaderOperation::PreviousUnreadArticle,
        (ReaderScreen::Article, KeyCode::Backspace) => ReaderOperation::CloseArticle,
        (ReaderScreen::Article, KeyCode::Char(',')) => ReaderOperation::CatchUpSubtree,
        (ReaderScreen::Article, KeyCode::Char('j')) => ReaderOperation::JunkArticle,
        (ReaderScreen::Article, KeyCode::Char('u')) => ReaderOperation::Unsubscribe,
        (ReaderScreen::Article, KeyCode::Char('_')) => ReaderOperation::BeginPrefix,
        (ReaderScreen::Article, KeyCode::Char('r'))
            if key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            ReaderOperation::RestartArticle(HeaderMode::Filtered)
        }
        (ReaderScreen::Article, KeyCode::Char('r')) => ReaderOperation::Redraw,
        (ReaderScreen::Article, KeyCode::Char('v')) => {
            ReaderOperation::RestartArticle(HeaderMode::All)
        }
        (ReaderScreen::Article, KeyCode::Char('F')) => ReaderOperation::Followup,
        (ReaderScreen::Article, KeyCode::Char('f')) => ReaderOperation::UnquotedPost,
        (ReaderScreen::Article, KeyCode::Char('[') | KeyCode::Left) => {
            ReaderOperation::ThreadMove(ThreadMotion::Parent)
        }
        (ReaderScreen::Article, KeyCode::Char(']') | KeyCode::Right) => {
            ReaderOperation::ThreadMove(ThreadMotion::FirstChild)
        }
        (ReaderScreen::Article, KeyCode::Char('(') | KeyCode::Up) => {
            ReaderOperation::ThreadMove(ThreadMotion::PreviousSibling)
        }
        (ReaderScreen::Article, KeyCode::Char(')') | KeyCode::Down) => {
            ReaderOperation::ThreadMove(ThreadMotion::NextSibling)
        }
        (ReaderScreen::Threads, code) => selector::selector_command_for_key(code)
            .map_or(ReaderOperation::Ignore, ReaderOperation::Select),
        _ => ReaderOperation::Ignore,
    }
}

/// Why one group's reader returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReaderExit {
    /// `q`: end the reading run.
    GroupSelector,
    /// `N`, or `u` in the article view: leave the group without checking
    /// the server for new articles.
    NextGroup,
    /// The group has no unread articles left: its last unread articles were
    /// read, junked, or skipped (see `ReaderState::exit_if_group_read`), or
    /// `y` answered the catch-up question. The caller checks the server for
    /// new articles before leaving, as `NextGroup` does.
    GroupRead,
    /// `P`.
    PreviousGroup,
    QuitApplication,
}

/// What follows one group's reader in a reading run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AfterGroup {
    /// Read the run's current group, which `after_group` moved to.
    ReadGroup,
    /// The run is over; show the newsgroup selector again.
    GroupSelector,
    QuitApplication,
}

/// Where a reading run goes after a group's reader exits with `exit`. A move
/// past either end of `run` ends it.
pub(crate) fn after_group(exit: ReaderExit, run: &mut ReadingRun) -> AfterGroup {
    let motion = match exit {
        ReaderExit::QuitApplication => return AfterGroup::QuitApplication,
        ReaderExit::GroupSelector => return AfterGroup::GroupSelector,
        ReaderExit::NextGroup | ReaderExit::GroupRead => RunMove::Next,
        ReaderExit::PreviousGroup => RunMove::Previous,
    };
    if run.step(motion) {
        AfterGroup::ReadGroup
    } else {
        AfterGroup::GroupSelector
    }
}

/// The result of a key at the catch-up question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CatchUpStep {
    /// Keep waiting for `y`, `n`, or `Esc`.
    Ask,
    /// Redraw the reader without the question: the thread selector as it
    /// was, or the article at its end-of-article prompt.
    Resume,
    Exit(ReaderExit),
}

/// The question shown in place of the prompt line after `c`.
pub(crate) fn catch_up_question(group: &str) -> String {
    format!("Mark everything in {group} as read? [yn]")
}

/// Shown on the next article prompt after the server reported that the
/// article the reader was moving to no longer exists.
/// The thread selector's status after a finished group is reloaded with
/// articles that arrived while it was read.
pub(crate) const NEW_ARTICLES_ARRIVED: &str = "New articles have arrived.";

const SKIPPED_UNAVAILABLE_NOTICE: &str = "Skipped an article the server no longer has.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReaderScreen {
    Threads,
    Article,
}

/// What the next key answers: an ordinary command, the catch-up question
/// that `c` asks, or the key after `_` in the article view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReaderMode {
    Normal,
    CatchUpQuestion,
    Prefix,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReaderState {
    pub threads: ThreadList,
    pub article_navigation: Option<ArticleNavigation>,
    /// The thread selector's page and cursor row.
    thread_cursor: SelectorCursor,
    marked_threads: BTreeSet<u64>,
    reading_threads: Vec<u64>,
    reading_thread_index: usize,
    group_last_article: u64,
    /// The article display row at the top of the screen. Rendering clamps it
    /// to [`ArticleLayout::max_top`], so `usize::MAX` means the last screen.
    article_top: usize,
    current_article: Option<CurrentArticle>,
    /// The article viewed before the current one, highlighted in the thread
    /// window.
    previous_article: Option<u64>,
    /// A one-time message shown after the article prompt on the next redraw.
    notice: Option<&'static str>,
    /// The thread selector's status line; always empty in the article view.
    status: StatusLine,
    /// Headers shown for the current article; each new article starts
    /// filtered.
    header_mode: HeaderMode,
    /// The configured `text_width` that article bodies wrap at.
    text_width: usize,
    mode: ReaderMode,
}

/// A move through the thread window's graph from the current article.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadMotion {
    /// `[` or Left: the parent, which may be on an earlier row.
    Parent,
    /// `]` or Right: the first reply, on the same row.
    FirstChild,
    /// `(` or Up: the nearest node drawn straight above.
    PreviousSibling,
    /// `)` or Down: the nearest node drawn straight below.
    NextSibling,
}

impl ThreadMotion {
    /// The notice shown when the move would leave the graph.
    fn off_graph_notice(self) -> &'static str {
        match self {
            Self::Parent => "There is no parent article prior to this one.",
            Self::FirstChild => "This is the last leaf in this tree.",
            Self::PreviousSibling => "This article has no previous sibling.",
            Self::NextSibling => "This article has no next sibling.",
        }
    }

    /// The notice shown when the target placeholder cannot be fetched.
    fn unavailable_notice(self) -> &'static str {
        match self {
            Self::Parent => "Parent article is not available.",
            _ => "Article is not available.",
        }
    }
}

/// Where a [`ThreadMotion`] leads from the current article.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MoveTarget {
    /// The move leaves the graph.
    None,
    Loaded(u64),
    /// The target is a placeholder for an article that is not loaded.
    Missing(MessageId),
}

impl From<Option<ThreadRef>> for MoveTarget {
    fn from(node: Option<ThreadRef>) -> Self {
        match node {
            None => Self::None,
            Some(ThreadRef::Article(number)) => Self::Loaded(number),
            Some(ThreadRef::Missing(id)) => Self::Missing(id),
        }
    }
}

/// The decoded article on screen, kept in memory only so paging and redraws do
/// not refetch it or mark it read again.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CurrentArticle {
    article_number: u64,
    article: decoder::DecodedArticle,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReaderStateError {
    State(StateError),
    NoArticleSelected,
}

impl std::fmt::Display for ReaderStateError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::State(error) => write!(formatter, "{error}"),
            Self::NoArticleSelected => write!(formatter, "thread has no loaded articles"),
        }
    }
}

impl std::error::Error for ReaderStateError {}

impl ReaderState {
    pub fn new(mut threads: ThreadList, group_last_article: u64, text_width: usize) -> Self {
        threads.rows.retain(|row| row.unread_count > 0);
        Self {
            threads,
            article_navigation: None,
            thread_cursor: SelectorCursor::default(),
            marked_threads: BTreeSet::new(),
            reading_threads: Vec::new(),
            reading_thread_index: 0,
            group_last_article,
            article_top: 0,
            current_article: None,
            previous_article: None,
            notice: None,
            status: StatusLine::default(),
            header_mode: HeaderMode::Filtered,
            text_width,
            mode: ReaderMode::Normal,
        }
    }

    pub(crate) fn mode(&self) -> ReaderMode {
        self.mode
    }

    /// Starts asking the catch-up question; the next keys go to
    /// [`answer_catch_up`](Self::answer_catch_up).
    pub(crate) fn begin_catch_up(&mut self) {
        self.mode = ReaderMode::CatchUpQuestion;
    }

    /// Starts waiting for the key after `_`, which goes to
    /// [`answer_prefix`](Self::answer_prefix). Only an article prompt can
    /// take `_`: returns it and whether it is the end-of-article prompt, or
    /// `None` and stays in the current mode when no article is shown.
    pub(crate) fn begin_prefix(
        &mut self,
        state: &SessionState,
        width: u16,
        height: u16,
    ) -> Option<(String, bool)> {
        let prompt = self.current_prompt(state, width, height)?;
        self.mode = ReaderMode::Prefix;
        Some(prompt)
    }

    /// Shows `text` on the thread selector's status line until the next
    /// key. Ignored in the article view, which has no status line.
    pub(crate) fn set_status(&mut self, text: impl Into<String>) {
        if self.screen() == ReaderScreen::Threads {
            self.status.set(text);
        }
    }

    /// Clears the status line, returning whether the row needs erasing.
    pub(crate) fn clear_status(&mut self) -> bool {
        self.status.clear()
    }

    pub fn screen(&self) -> ReaderScreen {
        if self.article_navigation.is_some() {
            ReaderScreen::Article
        } else {
            ReaderScreen::Threads
        }
    }

    pub fn selected_article_number(&self) -> Option<u64> {
        self.article_navigation
            .as_ref()
            .and_then(ArticleNavigation::selected_article_number)
    }

    fn toggle_thread(&mut self, root_article_number: u64) {
        if !self.marked_threads.insert(root_article_number) {
            self.marked_threads.remove(&root_article_number);
        }
    }

    /// Applies `command` to `page`, the thread-selector page shown. Returns
    /// the row index toggled and its new mark, if a row was toggled.
    pub(crate) fn apply_selector(
        &mut self,
        command: SelectorCommand,
        page: &ThreadPage,
    ) -> Option<(usize, bool)> {
        let rows = lettered_rows(page, &self.threads);
        let slot = self.thread_cursor.apply(command, rows.len())?;
        let index = *rows.get(slot)?;
        let root_article_number = self.threads.rows.get(index)?.root_article_number;
        self.toggle_thread(root_article_number);
        Some((index, self.marked_threads.contains(&root_article_number)))
    }

    /// Keeps the thread-selector cursor on a page and row that exist in
    /// `pages`.
    fn fit_thread_cursor(&mut self, pages: &[ThreadPage]) {
        let slots = pages
            .iter()
            .map(|page| lettered_rows(page, &self.threads).len())
            .collect::<Vec<_>>();
        self.thread_cursor.fit(&slots);
    }

    #[cfg(test)]
    pub(crate) fn thread_cursor(&self) -> SelectorCursor {
        self.thread_cursor
    }

    fn start_reading(&mut self, state: &SessionState) -> Result<(), ReaderStateError> {
        self.reading_threads = if self.marked_threads.is_empty() {
            self.threads
                .rows
                .iter()
                .map(|row| row.root_article_number)
                .collect()
        } else {
            self.threads
                .rows
                .iter()
                .filter(|row| self.marked_threads.contains(&row.root_article_number))
                .map(|row| row.root_article_number)
                .collect()
        };
        self.reading_thread_index = 0;
        if self.reading_threads.is_empty() {
            self.article_navigation = None;
            return Ok(());
        }
        self.open_reading_thread(state)
    }

    fn open_reading_thread(&mut self, state: &SessionState) -> Result<(), ReaderStateError> {
        let Some(root) = self.reading_threads.get(self.reading_thread_index).copied() else {
            self.article_navigation = None;
            return Err(ReaderStateError::NoArticleSelected);
        };
        self.article_navigation = Some(
            ArticleNavigation::from_thread(state, &self.threads.group_name, root)
                .map_err(ReaderStateError::State)?,
        );
        if self.selected_article_number().is_none() {
            return Err(ReaderStateError::NoArticleSelected);
        }
        Ok(())
    }

    pub(crate) fn move_target(&self, state: &SessionState, motion: ThreadMotion) -> MoveTarget {
        let Some(article_number) = self.selected_article_number() else {
            return MoveTarget::None;
        };
        let Some(group) = state.groups.get(&self.threads.group_name) else {
            return MoveTarget::None;
        };
        let current = ThreadRef::Article(article_number);
        let node = match motion {
            ThreadMotion::Parent => group.threads.parent(&current),
            ThreadMotion::FirstChild => group.threads.children(&current).first().cloned(),
            ThreadMotion::PreviousSibling => self
                .hierarchy(state, article_number)
                .and_then(|grid| grid.cell_above()),
            ThreadMotion::NextSibling => self
                .hierarchy(state, article_number)
                .and_then(|grid| grid.cell_below()),
        };
        node.into()
    }

    /// The thread window's graph with `article_number` current.
    fn hierarchy(&self, state: &SessionState, article_number: u64) -> Option<HierarchyGrid> {
        let root = self
            .article_navigation
            .as_ref()
            .and_then(ArticleNavigation::root_article_number)?;
        build_hierarchy(
            state,
            &self.threads.group_name,
            root,
            article_number,
            self.previous_article,
        )
        .ok()
    }

    pub(crate) fn select_article(&mut self, article_number: u64) -> bool {
        self.article_navigation
            .as_mut()
            .is_some_and(|navigation| navigation.select_article(article_number))
    }

    /// Adds an article fetched by message ID to the group and selects it. The
    /// thread is rebuilt because the new article can replace placeholders
    /// and join the current thread to others. Loading it changes no read
    /// state.
    pub(crate) fn adopt_fetched_article(
        &mut self,
        state: &mut SessionState,
        article_number: u64,
        metadata: ArticleMetadata,
    ) -> Result<(), ReaderStateError> {
        let group = self.threads.group_name.clone();
        state
            .load_articles(
                &group,
                [LoadedArticle {
                    article_number,
                    metadata,
                }],
            )
            .map_err(ReaderStateError::State)?;
        self.resync_reading_threads(state);
        let first = state
            .groups
            .get(&group)
            .and_then(|loaded| loaded.threads.thread_first_article(article_number))
            .ok_or(ReaderStateError::NoArticleSelected)?;
        let mut navigation = ArticleNavigation::from_thread(state, &group, first)
            .map_err(ReaderStateError::State)?;
        navigation.select_article(article_number);
        self.article_navigation = Some(navigation);
        if let Some(root) = self.reading_threads.get_mut(self.reading_thread_index) {
            *root = first;
        }
        Ok(())
    }

    /// Handles the server reporting that `article_number` does not exist
    /// (it expired or was cancelled after the overview was loaded). It is
    /// marked read, since it can never be shown, and unloaded, and the reader
    /// moves to the first unread article left in the current thread, else
    /// the next thread in the reading run, else the thread selector. A
    /// notice on the next article prompt says an article was skipped.
    pub(crate) fn drop_unavailable_article(
        &mut self,
        state: &mut SessionState,
        article_number: u64,
    ) -> Result<(), ReaderStateError> {
        let group = self.threads.group_name.clone();
        // The thread may be named by the article being unloaded; name it by
        // another of its articles so it stays in the reading run.
        let tree = &state
            .groups
            .get(&group)
            .ok_or(ReaderStateError::State(StateError::GroupNotLoaded))?
            .threads;
        if tree.nodes.contains_key(&article_number) {
            let survivor = tree
                .walk_articles(&tree.top(&ThreadRef::Article(article_number)))
                .into_iter()
                .find(|number| *number != article_number);
            if let Some(survivor) = survivor {
                for root in &mut self.reading_threads {
                    if *root == article_number {
                        *root = survivor;
                    }
                }
            }
        }
        state
            .mark_article_read(&group, article_number)
            .map_err(ReaderStateError::State)?;
        state
            .unload_article(&group, article_number)
            .map_err(ReaderStateError::State)?;
        let current_kept = self.resync_reading_threads(state);
        self.refresh_threads(state);

        if current_kept {
            self.open_reading_thread(state)?;
            let has_unread = self
                .selected_article_number()
                .is_some_and(|number| !state.is_read(&group, number));
            if !has_unread && !self.advance_to_next_thread(state)? {
                self.close_article(state);
                return Ok(());
            }
        } else if self.reading_thread_index < self.reading_threads.len() {
            self.open_reading_thread(state)?;
        } else {
            self.close_article(state);
            return Ok(());
        }
        self.notice = Some(SKIPPED_UNAVAILABLE_NOTICE);
        Ok(())
    }

    /// Re-identifies each thread in the reading run by its first loaded
    /// article after the thread tree changed: a fetched article can join
    /// threads, and an unloaded one can change or remove a thread's first
    /// article. A thread joined to one earlier in the run is dropped, so it
    /// is not read twice. Returns whether the current thread is still in the
    /// run; when it is not, the index names the next remaining thread.
    fn resync_reading_threads(&mut self, state: &SessionState) -> bool {
        let tree = state
            .groups
            .get(&self.threads.group_name)
            .map(|group| &group.threads);
        let mut threads: Vec<u64> = Vec::new();
        let mut current = (None, false);
        for (index, root) in self.reading_threads.iter().enumerate() {
            let first = tree.and_then(|tree| tree.thread_first_article(*root));
            if let Some(first) = first {
                if !threads.contains(&first) {
                    threads.push(first);
                }
            }
            if index == self.reading_thread_index {
                current = match first {
                    Some(first) => (threads.iter().position(|kept| *kept == first), true),
                    None => (Some(threads.len()), false),
                };
            }
        }
        self.reading_thread_index = current.0.unwrap_or(threads.len());
        self.reading_threads = threads;
        current.1
    }

    fn next_unread_article(&mut self, state: &SessionState) -> Option<u64> {
        self.article_navigation.as_mut()?.next_unread_article(state)
    }

    fn previous_unread_article(&mut self, state: &SessionState) -> Option<u64> {
        self.article_navigation
            .as_mut()?
            .previous_unread_article(state)
    }

    /// Moves to the next unread article in the reading run, returning to the
    /// thread selector after the last thread.
    fn advance_article(&mut self, state: &SessionState) -> Result<(), ReaderStateError> {
        if self.next_unread_article(state).is_none() && !self.advance_to_next_thread(state)? {
            self.close_article(state);
        }
        Ok(())
    }

    /// Scrolls the article view forward by `rows` display rows, stopping at
    /// top row `max_top`. Returns the top row before the move, or `None` when
    /// the end-of-article prompt is already shown.
    fn scroll_article(&mut self, rows: usize, max_top: usize) -> Option<usize> {
        let from = self.article_top.min(max_top);
        if from >= max_top {
            return None;
        }
        self.article_top = from.saturating_add(rows).min(max_top);
        Some(from)
    }

    /// The current article's highest top row on a `width` by `height`
    /// screen, or 0 when no article is shown.
    fn article_max_top(&self, state: &SessionState, width: u16, height: u16) -> usize {
        self.selected_article_number()
            .and_then(|number| self.article_view(state, number, width))
            .map_or(0, |(_, layout)| layout.max_top(height))
    }

    /// Unread articles in the group other than `article_number`.
    fn more_unread(&self, state: &SessionState, article_number: u64) -> usize {
        self.threads
            .rows
            .iter()
            .flat_map(|row| &row.article_numbers)
            .filter(|number| {
                **number != article_number && !state.is_read(&self.threads.group_name, **number)
            })
            .count()
    }

    fn cached_article(&self, article_number: u64) -> Option<&decoder::DecodedArticle> {
        self.current_article
            .as_ref()
            .filter(|current| current.article_number == article_number)
            .map(|current| &current.article)
    }

    /// The context and layout for the cached article, or `None` when
    /// `article_number` is not the cached article.
    fn article_view(
        &self,
        state: &SessionState,
        article_number: u64,
        width: u16,
    ) -> Option<(ArticleViewContext<'_>, ArticleLayout)> {
        let article = self.cached_article(article_number)?;
        let context = ArticleViewContext {
            group: &self.threads.group_name,
            article_number,
            more_unread: self.more_unread(state, article_number),
            group_last_article: self.group_last_article,
            header_mode: self.header_mode,
            text_width: self.text_width,
        };
        let hierarchy = self.hierarchy(state, article_number);
        let layout = match &hierarchy {
            Some(hierarchy) => ArticleLayout::with_hierarchy(&context, article, hierarchy, width),
            None => ArticleLayout::new(&context, article, width),
        };
        Some((context, layout))
    }

    /// Moves the article view to its last screen; rendering clamps the top
    /// row.
    fn show_last_article_page(&mut self) {
        self.article_top = usize::MAX;
    }

    fn set_current_article(&mut self, article_number: u64, article: decoder::DecodedArticle) {
        if let Some(current) = &self.current_article {
            if current.article_number != article_number {
                self.previous_article = Some(current.article_number);
            }
        }
        self.current_article = Some(CurrentArticle {
            article_number,
            article,
        });
        self.article_top = 0;
        self.header_mode = HeaderMode::Filtered;
    }

    /// Returns to the current article's first page with `header_mode`
    /// headers, as if just arrived, without refetching or changing read
    /// state.
    fn restart_article(&mut self, header_mode: HeaderMode) {
        self.article_top = 0;
        self.header_mode = header_mode;
    }

    fn advance_to_next_thread(&mut self, state: &SessionState) -> Result<bool, ReaderStateError> {
        if self.reading_thread_index + 1 >= self.reading_threads.len() {
            self.article_navigation = None;
            self.reading_threads.clear();
            return Ok(false);
        }
        self.reading_thread_index += 1;
        self.open_reading_thread(state)?;
        Ok(true)
    }

    /// Acts on `answer` to the catch-up question. `y` marks articles 1
    /// through the group's highest number read and moves on to the next group in the run;
    /// `n` and `Esc` change no read state and move an open article to its
    /// end-of-article prompt; other keys keep the question.
    pub(crate) fn answer_catch_up(
        &mut self,
        state: &mut SessionState,
        answer: ConfirmOperation,
    ) -> Result<CatchUpStep, ReaderStateError> {
        let step = self.catch_up_step(state, answer)?;
        if step != CatchUpStep::Ask {
            self.mode = ReaderMode::Normal;
        }
        Ok(step)
    }

    fn catch_up_step(
        &mut self,
        state: &mut SessionState,
        answer: ConfirmOperation,
    ) -> Result<CatchUpStep, ReaderStateError> {
        match answer {
            ConfirmOperation::Yes => {
                state
                    .catch_up(&self.threads.group_name, self.group_last_article)
                    .map_err(ReaderStateError::State)?;
                Ok(CatchUpStep::Exit(ReaderExit::GroupRead))
            }
            ConfirmOperation::No => {
                if self.screen() == ReaderScreen::Article {
                    self.show_last_article_page();
                }
                Ok(CatchUpStep::Resume)
            }
            ConfirmOperation::Quit => Ok(CatchUpStep::Exit(ReaderExit::QuitApplication)),
            ConfirmOperation::Ignore => Ok(CatchUpStep::Ask),
        }
    }

    /// Applies a key typed after `_` in the article view. `t` closes the
    /// article as Backspace does, keeping the marks of threads that still
    /// have unread articles. No answer changes read state.
    pub(crate) fn answer_prefix(
        &mut self,
        state: &SessionState,
        answer: PrefixOperation,
    ) -> PrefixStep {
        let step = self.prefix_step(state, answer);
        if step != PrefixStep::Wait {
            self.mode = ReaderMode::Normal;
        }
        step
    }

    fn prefix_step(&mut self, state: &SessionState, answer: PrefixOperation) -> PrefixStep {
        match answer {
            PrefixOperation::ThreadSelector => {
                self.close_article(state);
                PrefixStep::ThreadSelector
            }
            PrefixOperation::Cancel => PrefixStep::Resume,
            PrefixOperation::Quit => PrefixStep::Exit(ReaderExit::QuitApplication),
            PrefixOperation::Ignore => PrefixStep::Wait,
        }
    }

    /// The current article page's prompt and whether it is the
    /// end-of-article prompt, or `None` when no article is shown.
    fn current_prompt(
        &self,
        state: &SessionState,
        width: u16,
        height: u16,
    ) -> Option<(String, bool)> {
        let number = self.selected_article_number()?;
        let (context, layout) = self.article_view(state, number, width)?;
        let top = self.article_top;
        Some((
            prompt_line(&context, &layout, top, height),
            shows_last_row(&layout, top, height),
        ))
    }

    /// `q`: at an article's `--MORE--` prompt, moves to its last page, where
    /// the end-of-article prompt is shown, and returns `None`. At the
    /// end-of-article prompt or on the thread selector it returns the exit
    /// to the newsgroup selector. Read state is unchanged either way.
    fn quit_to_article_end_or_group_selector(
        &mut self,
        state: &SessionState,
        width: u16,
        height: u16,
    ) -> Option<ReaderExit> {
        match self.current_prompt(state, width, height) {
            Some((_, false)) => {
                self.show_last_article_page();
                None
            }
            _ => Some(ReaderExit::GroupSelector),
        }
    }

    /// `j`: at an article's `--MORE--` prompt, marks the article read and
    /// moves to its last page, where the end-of-article prompt is shown, and
    /// returns true. At the end-of-article prompt or on the thread selector
    /// it changes nothing and returns false. Presentation has already marked
    /// the article read; the explicit mark states the key's meaning.
    fn junk_article(
        &mut self,
        state: &mut SessionState,
        width: u16,
        height: u16,
    ) -> Result<bool, ReaderStateError> {
        let Some((_, false)) = self.current_prompt(state, width, height) else {
            return Ok(false);
        };
        let number = self
            .selected_article_number()
            .ok_or(ReaderStateError::NoArticleSelected)?;
        state
            .mark_article_read(&self.threads.group_name, number)
            .map_err(ReaderStateError::State)?;
        self.show_last_article_page();
        Ok(true)
    }

    /// `u` in the article view: unsubscribes from the group, leaving its read
    /// state as it is, and leaves the group as `N` does.
    fn unsubscribe(&self, state: &mut SessionState) -> Result<ReaderExit, ReaderStateError> {
        state
            .unsubscribe(&self.threads.group_name)
            .map_err(ReaderStateError::State)?;
        Ok(ReaderExit::NextGroup)
    }

    /// `J` in the article view: marks the whole current thread read, then
    /// opens the next thread in the reading run or, after the last one,
    /// returns to the thread selector without the junked thread.
    fn junk_current_thread(&mut self, state: &mut SessionState) -> Result<(), ReaderStateError> {
        let root = self
            .article_navigation
            .as_ref()
            .and_then(ArticleNavigation::root_article_number)
            .ok_or(ReaderStateError::NoArticleSelected)?;
        state
            .mark_threads_read(&self.threads.group_name, [root])
            .map_err(ReaderStateError::State)?;
        if !self.advance_to_next_thread(state)? {
            self.close_article(state);
        }
        Ok(())
    }

    /// `,` in the article view: marks the current article and its loaded
    /// replies read, then selects the next unread article after it in the
    /// thread, else opens the next reading thread with an unread article,
    /// else returns to the thread selector.
    fn catch_up_subtree(&mut self, state: &mut SessionState) -> Result<(), ReaderStateError> {
        let navigation = self
            .article_navigation
            .as_ref()
            .ok_or(ReaderStateError::NoArticleSelected)?;
        let plan = plan_subtree_catch_up(
            state,
            navigation,
            &self.reading_threads,
            self.reading_thread_index,
        )
        .map_err(ReaderStateError::State)?;
        state
            .mark_articles_read(&self.threads.group_name, plan.articles)
            .map_err(ReaderStateError::State)?;
        match plan.advance {
            SubtreeAdvance::NextArticle(article_number) => {
                self.select_article(article_number);
            }
            SubtreeAdvance::NextThread {
                reading_index,
                article_number,
            } => {
                self.reading_thread_index = reading_index;
                self.open_reading_thread(state)?;
                self.select_article(article_number);
            }
            SubtreeAdvance::ThreadSelector => self.close_article(state),
        }
        Ok(())
    }

    /// `J` on the thread selector: marks the marked threads read and drops
    /// them, and their marks, from the list. Returns false, changing
    /// nothing, when none are marked.
    fn junk_marked_threads(&mut self, state: &mut SessionState) -> Result<bool, ReaderStateError> {
        if self.marked_threads.is_empty() {
            return Ok(false);
        }
        state
            .mark_threads_read(
                &self.threads.group_name,
                self.marked_threads.iter().copied(),
            )
            .map_err(ReaderStateError::State)?;
        self.refresh_threads(state);
        Ok(true)
    }

    /// After an advance that may have finished the group (Space or `n` past
    /// the last unread article, `J`, `,`, or skipping an article the server
    /// no longer has): the exit to the next group in the reading run, as `y`
    /// at the catch-up question takes, when the thread selector would show
    /// no threads with unread articles. Explicit returns to the thread
    /// selector do not consult it.
    pub(crate) fn exit_if_group_read(&self) -> Option<ReaderExit> {
        (self.screen() == ReaderScreen::Threads && self.threads.rows.is_empty())
            .then_some(ReaderExit::GroupRead)
    }

    pub fn close_article(&mut self, state: &SessionState) {
        self.article_navigation = None;
        self.current_article = None;
        self.previous_article = None;
        self.article_top = 0;
        self.reading_threads.clear();
        self.reading_thread_index = 0;
        self.refresh_threads(state);
    }

    /// Rebuilds the thread list from `state`, dropping threads with no
    /// unread articles and the marks of threads no longer listed.
    fn refresh_threads(&mut self, state: &SessionState) {
        if let Ok(mut updated) = ThreadList::from_session(state, &self.threads.group_name) {
            updated.rows.retain(|row| row.unread_count > 0);
            self.threads = updated;
            self.marked_threads.retain(|root| {
                self.threads
                    .rows
                    .iter()
                    .any(|row| row.root_article_number == *root)
            });
        }
    }
}

/// Writes newsrc to disk, returning the message to report on failure. The
/// reader calls it whenever read state has changed, so it never touches
/// files itself.
pub(crate) type SaveNewsrc<'a> = &'a mut dyn FnMut(&NewsrcState) -> Result<(), String>;

/// The newsrc as last saved. Read state reaches disk as the user reads,
/// not only when the group is left, so a hangup, kill, or panic loses at
/// most the step in progress.
struct NewsrcCheckpoint {
    saved: NewsrcState,
}

impl NewsrcCheckpoint {
    fn new(newsrc: &NewsrcState) -> Self {
        Self {
            saved: newsrc.clone(),
        }
    }

    /// Saves `newsrc` with `save` if it differs from what was last saved.
    fn save_if_changed(&mut self, newsrc: &NewsrcState, save: SaveNewsrc) -> Result<(), String> {
        if *newsrc == self.saved {
            return Ok(());
        }
        save(newsrc)?;
        self.saved = newsrc.clone();
        Ok(())
    }
}

pub(crate) fn run_interactive(
    session: &mut NntpSession,
    state: &mut SessionState,
    reader_state: ReaderState,
    posting: &PostingSettings,
    save_newsrc: SaveNewsrc,
) -> Result<ReaderExit, ReaderError> {
    let mut terminal = TerminalSession::enter()?;
    run_interactive_in_session(
        session,
        state,
        reader_state,
        &mut terminal,
        posting,
        save_newsrc,
    )
}

pub(crate) fn run_interactive_in_session(
    session: &mut NntpSession,
    state: &mut SessionState,
    mut reader_state: ReaderState,
    terminal: &mut TerminalSession,
    posting: &PostingSettings,
    save_newsrc: SaveNewsrc,
) -> Result<ReaderExit, ReaderError> {
    let mut checkpoint = NewsrcCheckpoint::new(&state.newsrc);
    let mut redraw = true;
    // Space or Return moved the article forward from this top row: the
    // redraw may scroll the screen instead of rendering it again.
    let mut scroll_from: Option<usize> = None;
    loop {
        if redraw {
            let scroll_from = scroll_from.take();
            match reader_state.screen() {
                ReaderScreen::Threads => {
                    let (width, height) = terminal::size()?;
                    let pages = thread_pages(&reader_state.threads, state, height);
                    reader_state.fit_thread_cursor(&pages);
                    render_thread_list(
                        &mut terminal.output,
                        &reader_state.threads,
                        &reader_state.marked_threads,
                        reader_state.thread_cursor,
                        &pages,
                        reader_state.status.text(),
                        width,
                        height,
                    )?;
                }
                ReaderScreen::Article => {
                    let article_number = reader_state
                        .selected_article_number()
                        .ok_or(ReaderError::State(ReaderStateError::NoArticleSelected))?;
                    let (width, height) = terminal::size()?;
                    let fresh = reader_state.cached_article(article_number).is_none();
                    if fresh {
                        match fetch_decoded_article(session, article_number) {
                            Ok(article) => {
                                reader_state.set_current_article(article_number, article)
                            }
                            Err(ArticleError::ArticleNotFound { .. }) => {
                                reader_state
                                    .drop_unavailable_article(state, article_number)
                                    .map_err(ReaderError::State)?;
                                if let Some(exit) = reader_state.exit_if_group_read() {
                                    return Ok(exit);
                                }
                                // `redraw` is still set: show where the reader moved.
                                continue;
                            }
                            Err(error) => return Err(ReaderError::Article(error)),
                        }
                    }
                    let notice = reader_state.notice.take();
                    let (context, layout) = reader_state
                        .article_view(state, article_number, width)
                        .expect("current article was cached");
                    let top = reader_state.article_top.min(layout.max_top(height));
                    let scrolled = scroll_from
                        .filter(|_| !fresh)
                        .and_then(|from| layout.scrolled_rows(from, top, height));
                    if let Some(rows) = scrolled {
                        scroll_article_view(
                            &mut terminal.output,
                            &context,
                            &layout,
                            rows,
                            top,
                            width,
                            height,
                        )?;
                    } else if fresh {
                        present_article(
                            &mut terminal.output,
                            state,
                            &context,
                            &layout,
                            width,
                            height,
                        )
                        .map_err(ReaderError::Present)?;
                    } else {
                        render_article_page(
                            &mut terminal.output,
                            &context,
                            &layout,
                            top,
                            width,
                            height,
                        )?;
                    }
                    if let Some(notice) = notice {
                        let prompt = prompt_line(&context, &layout, top, height);
                        write_notice(&mut terminal.output, &prompt, notice, width)?;
                    }
                    reader_state.article_top = top;
                }
            }
            match reader_state.mode() {
                ReaderMode::Normal => {}
                ReaderMode::CatchUpQuestion => {
                    let (width, height) = terminal::size()?;
                    let row = question_row(&reader_state, state, height);
                    let question = catch_up_question(&reader_state.threads.group_name);
                    write_question(&mut terminal.output, row, &question, width)?;
                }
                ReaderMode::Prefix => {
                    let (width, height) = terminal::size()?;
                    if let Some((prompt, at_end)) =
                        reader_state.current_prompt(state, width, height)
                    {
                        write_prefix_prompt(&mut terminal.output, &prompt, at_end, "_", width)?;
                    }
                }
            }
            redraw = false;
        }

        checkpoint
            .save_if_changed(&state.newsrc, save_newsrc)
            .map_err(ReaderError::Save)?;
        let event = event::read()?;
        let key = match event {
            Event::Key(key) => key,
            Event::Resize(_, _) => {
                redraw = true;
                continue;
            }
            _ => continue,
        };
        // Only the thread selector can have a status: `set_status` ignores
        // the article view, and this clears it before any key can open one.
        if reader_state.clear_status() {
            let (width, height) = terminal::size()?;
            selector::erase_status(&mut terminal.output, width, height)?;
        }
        if reader_state.mode() == ReaderMode::CatchUpQuestion {
            match reader_state
                .answer_catch_up(state, confirm_operation_for_key(key))
                .map_err(ReaderError::State)?
            {
                CatchUpStep::Ask => {}
                CatchUpStep::Resume => redraw = true,
                CatchUpStep::Exit(exit) => return Ok(exit),
            }
            continue;
        }
        if reader_state.mode() == ReaderMode::Prefix {
            let answer = prefix_operation_for_key(key);
            if answer == PrefixOperation::ThreadSelector {
                // Show the `t` before the thread selector replaces the page.
                let (width, height) = terminal::size()?;
                if let Some((prompt, at_end)) = reader_state.current_prompt(state, width, height) {
                    write_prefix_prompt(&mut terminal.output, &prompt, at_end, "_t", width)?;
                }
            }
            match reader_state.answer_prefix(state, answer) {
                PrefixStep::Wait => {}
                PrefixStep::Resume | PrefixStep::ThreadSelector => redraw = true,
                PrefixStep::Exit(exit) => return Ok(exit),
            }
            continue;
        }
        match operation_for_key(reader_state.screen(), key) {
            ReaderOperation::Quit => {
                if reader_state.screen() == ReaderScreen::Article {
                    reader_state.close_article(state);
                    redraw = true;
                } else {
                    return Ok(ReaderExit::QuitApplication);
                }
            }
            ReaderOperation::ReturnToGroupSelector => {
                let (width, height) = terminal::size()?;
                match reader_state.quit_to_article_end_or_group_selector(state, width, height) {
                    Some(exit) => return Ok(exit),
                    None => redraw = true,
                }
            }
            ReaderOperation::JunkArticle => {
                let (width, height) = terminal::size()?;
                redraw = reader_state
                    .junk_article(state, width, height)
                    .map_err(ReaderError::State)?;
            }
            ReaderOperation::NextGroup => return Ok(ReaderExit::NextGroup),
            ReaderOperation::PreviousGroup => return Ok(ReaderExit::PreviousGroup),
            ReaderOperation::Select(command) => {
                let (_, height) = terminal::size()?;
                let pages = thread_pages(&reader_state.threads, state, height);
                reader_state.fit_thread_cursor(&pages);
                let page = pages
                    .get(reader_state.thread_cursor.page())
                    .cloned()
                    .unwrap_or_default();
                let mark = reader_state
                    .apply_selector(command, &page)
                    .map(|(index, marked)| {
                        page_thread_row_y(&page, index).map(|row| (row, marked))
                    });
                match mark {
                    // The toggled row is off screen.
                    Some(None) => redraw = true,
                    mark => selector::show_selection(
                        &mut terminal.output,
                        mark.flatten(),
                        cursor_row(&page, &reader_state.threads, reader_state.thread_cursor),
                    )?,
                }
            }
            ReaderOperation::NextPage => {
                let (_, height) = terminal::size()?;
                let pages = thread_pages(&reader_state.threads, state, height);
                redraw = reader_state.thread_cursor.next_page(pages.len());
            }
            ReaderOperation::PreviousPage => {
                redraw = reader_state.thread_cursor.previous_page();
            }
            ReaderOperation::StartSelectedThreads => {
                let (_, height) = terminal::size()?;
                let pages = thread_pages(&reader_state.threads, state, height);
                reader_state.fit_thread_cursor(&pages);
                if reader_state.thread_cursor.is_last_page(pages.len()) {
                    reader_state
                        .start_reading(state)
                        .map_err(ReaderError::State)?;
                } else {
                    reader_state.thread_cursor.next_page(pages.len());
                }
                redraw = true;
            }
            ReaderOperation::StartThreads => {
                reader_state
                    .start_reading(state)
                    .map_err(ReaderError::State)?;
                redraw = true;
            }
            ReaderOperation::CloseArticle => {
                reader_state.close_article(state);
                redraw = true;
            }
            ReaderOperation::NextArticle => {
                let (width, height) = terminal::size()?;
                let max_top = reader_state.article_max_top(state, width, height);
                scroll_from =
                    reader_state.scroll_article(ArticleLayout::rows_per_page(height), max_top);
                if scroll_from.is_none() {
                    reader_state
                        .advance_article(state)
                        .map_err(ReaderError::State)?;
                    if let Some(exit) = reader_state.exit_if_group_read() {
                        return Ok(exit);
                    }
                }
                redraw = true;
            }
            ReaderOperation::NextLine => {
                let (width, height) = terminal::size()?;
                let max_top = reader_state.article_max_top(state, width, height);
                scroll_from = reader_state.scroll_article(1, max_top);
                redraw = scroll_from.is_some();
            }
            ReaderOperation::NextUnreadArticle => {
                reader_state
                    .advance_article(state)
                    .map_err(ReaderError::State)?;
                if let Some(exit) = reader_state.exit_if_group_read() {
                    return Ok(exit);
                }
                redraw = true;
            }
            ReaderOperation::PreviousUnreadArticle => {
                redraw = reader_state.previous_unread_article(state).is_some();
            }
            operation @ (ReaderOperation::Followup | ReaderOperation::UnquotedPost) => {
                let Some(article_number) = reader_state.selected_article_number() else {
                    continue;
                };
                let Some(article) = reader_state.cached_article(article_number).cloned() else {
                    continue;
                };
                let group = reader_state.threads.group_name.clone();
                let exit = if operation == ReaderOperation::Followup {
                    let quoting = PostKind::Followup(Quote::Original);
                    run_post(session, terminal, posting, &group, &article, &quoting)?
                } else {
                    run_unquoted_post(session, terminal, posting, &group, &article)?
                };
                match exit {
                    PostingExit::QuitApplication => return Ok(ReaderExit::QuitApplication),
                    PostingExit::ReturnToArticle => {
                        reader_state.show_last_article_page();
                        redraw = true;
                    }
                }
            }
            ReaderOperation::ThreadMove(motion) => match reader_state.move_target(state, motion) {
                MoveTarget::None => {
                    reader_state.notice = Some(motion.off_graph_notice());
                    redraw = true;
                }
                MoveTarget::Loaded(number) => redraw = reader_state.select_article(number),
                MoveTarget::Missing(id) => {
                    let group = reader_state.threads.group_name.clone();
                    match fetch_metadata_by_id(session, &group, &id)? {
                        Some((number, metadata)) => reader_state
                            .adopt_fetched_article(state, number, metadata)
                            .map_err(ReaderError::State)?,
                        None => reader_state.notice = Some(motion.unavailable_notice()),
                    }
                    redraw = true;
                }
            },
            ReaderOperation::Unsubscribe => {
                return reader_state.unsubscribe(state).map_err(ReaderError::State);
            }
            ReaderOperation::Interrupt => return Ok(ReaderExit::QuitApplication),
            ReaderOperation::Redraw => redraw = true,
            ReaderOperation::RestartArticle(header_mode) => {
                reader_state.restart_article(header_mode);
                redraw = true;
            }
            ReaderOperation::Junk => {
                redraw = if reader_state.screen() == ReaderScreen::Article {
                    reader_state
                        .junk_current_thread(state)
                        .map_err(ReaderError::State)?;
                    true
                } else {
                    reader_state
                        .junk_marked_threads(state)
                        .map_err(ReaderError::State)?
                };
                if redraw {
                    if let Some(exit) = reader_state.exit_if_group_read() {
                        return Ok(exit);
                    }
                }
            }
            ReaderOperation::CatchUpSubtree => {
                reader_state
                    .catch_up_subtree(state)
                    .map_err(ReaderError::State)?;
                if let Some(exit) = reader_state.exit_if_group_read() {
                    return Ok(exit);
                }
                redraw = true;
            }
            ReaderOperation::CatchUp => {
                let (width, height) = terminal::size()?;
                let row = question_row(&reader_state, state, height);
                let question = catch_up_question(&reader_state.threads.group_name);
                write_question(&mut terminal.output, row, &question, width)?;
                reader_state.begin_catch_up();
            }
            ReaderOperation::BeginPrefix => {
                let (width, height) = terminal::size()?;
                if let Some((prompt, at_end)) = reader_state.begin_prefix(state, width, height) {
                    write_prefix_prompt(&mut terminal.output, &prompt, at_end, "_", width)?;
                }
            }
            ReaderOperation::Ignore => {}
        }
    }
}

/// The row of the prompt a question replaces: on the thread selector, where
/// the cursor is on a letter, its prompt row; in the article view `None`,
/// since the cursor is already on the prompt.
fn question_row(reader_state: &ReaderState, state: &SessionState, height: u16) -> Option<u16> {
    if reader_state.screen() != ReaderScreen::Threads {
        return None;
    }
    let pages = thread_pages(&reader_state.threads, state, height);
    let page = pages
        .get(reader_state.thread_cursor.page())
        .cloned()
        .unwrap_or_default();
    Some(thread_prompt_row(&reader_state.threads, &page, height))
}

/// Replaces the prompt line at `row`, or the line the cursor is on when
/// `row` is `None`, with `question` in plain video.
fn write_question(
    output: &mut impl Write,
    row: Option<u16>,
    question: &str,
    width: u16,
) -> io::Result<()> {
    if let Some(row) = row {
        queue!(output, MoveTo(0, row))?;
    }
    queue!(output, MoveToColumn(0), Clear(ClearType::CurrentLine))?;
    selector::write_line(output, question, false, width, false)?;
    output.flush()
}

/// Writes `notice` after the just-drawn `prompt` on the bottom line, cut to
/// the columns the prompt leaves.
fn write_notice(output: &mut impl Write, prompt: &str, notice: &str, width: u16) -> io::Result<()> {
    let used = u16::try_from(wrap::text_width(prompt)).unwrap_or(u16::MAX);
    selector::write_line(
        output,
        &format!("  {notice}"),
        false,
        width.saturating_sub(used),
        false,
    )?;
    output.flush()
}

/// The group article number and metadata of the article with `id`, or
/// `None` when the server no longer has it or it is not in `group`.
fn fetch_metadata_by_id(
    session: &mut NntpSession,
    group: &str,
    id: &MessageId,
) -> Result<Option<(u64, ArticleMetadata)>, ReaderError> {
    let mut lines = match session.article_headers_by_id(id) {
        Ok(lines) => lines,
        Err(ArticleError::ArticleNotFound { .. }) => return Ok(None),
        Err(error) => return Err(ReaderError::Article(error)),
    };
    lines.push(Vec::new());
    let article = RawArticle::parse(&lines).article;
    Ok(article
        .xref_article_number(group)
        .map(|number| (number, article.metadata())))
}

/// Fetches article `article_number` in the selected group with `HEAD` and
/// `BODY`, and decodes it for display.
pub(crate) fn fetch_decoded_article(
    session: &mut NntpSession,
    article_number: u64,
) -> Result<decoder::DecodedArticle, ArticleError> {
    let mut lines = session.article_headers(article_number)?;
    lines.push(Vec::new());
    lines.extend(session.article_body(article_number)?);
    Ok(decoder::decode_article(&RawArticle::parse(&lines).article))
}

#[derive(Debug)]
pub enum ReaderError {
    Io(io::Error),
    Article(ArticleError),
    Present(crate::terminal::article_view::PresentArticleError),
    State(ReaderStateError),
    /// Saving newsrc while reading failed; the message names the file.
    Save(String),
}

impl std::fmt::Display for ReaderError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "terminal I/O failed: {error}"),
            Self::Article(error) => write!(formatter, "article retrieval failed: {error}"),
            Self::Present(error) => write!(formatter, "{error}"),
            Self::State(error) => write!(formatter, "{error}"),
            Self::Save(message) => write!(formatter, "{message}"),
        }
    }
}

impl std::error::Error for ReaderError {}

impl From<io::Error> for ReaderError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::thread_list::ThreadList;
    use crate::terminal::key;

    impl ReaderState {
        /// Types `letter` on thread-selector page `page`.
        fn toggle_letter(&mut self, letter: char, page: &ThreadPage) -> Option<(usize, bool)> {
            let slot = selector::letter_slot(letter)?;
            self.apply_selector(SelectorCommand::Select(slot), page)
        }
    }

    /// The thread-selector operation for typing `letter`.
    fn toggle_key(letter: char) -> ReaderOperation {
        ReaderOperation::Select(SelectorCommand::Select(
            selector::letter_slot(letter).unwrap(),
        ))
    }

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
                subject: Some(format!("subject-{id}").into_bytes()),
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

    fn reader_for(state: &SessionState) -> ReaderState {
        ReaderState::new(
            ThreadList::from_session(state, "comp.test").unwrap(),
            100,
            72,
        )
    }

    #[test]
    fn newsrc_is_saved_only_when_it_changed_since_the_last_save() {
        let mut state = session_with_threads(2);
        let mut checkpoint = NewsrcCheckpoint::new(&state.newsrc);
        let saves = std::cell::RefCell::new(Vec::new());
        let mut save = |newsrc: &NewsrcState| {
            saves.borrow_mut().push(newsrc.clone());
            Ok(())
        };
        checkpoint
            .save_if_changed(&state.newsrc, &mut save)
            .unwrap();
        assert!(saves.borrow().is_empty());

        state.mark_article_read("comp.test", 1).unwrap();
        checkpoint
            .save_if_changed(&state.newsrc, &mut save)
            .unwrap();
        checkpoint
            .save_if_changed(&state.newsrc, &mut save)
            .unwrap();
        assert_eq!(*saves.borrow(), [state.newsrc.clone()]);

        // A failed save is retried at the next check.
        state.mark_article_read("comp.test", 2).unwrap();
        let mut failing = |_: &NewsrcState| Err("could not write newsrc".to_owned());
        assert_eq!(
            checkpoint.save_if_changed(&state.newsrc, &mut failing),
            Err("could not write newsrc".to_owned())
        );
        checkpoint
            .save_if_changed(&state.newsrc, &mut save)
            .unwrap();
        assert_eq!(saves.borrow().len(), 2);
        assert_eq!(saves.borrow()[1], state.newsrc);
    }

    #[test]
    fn notices_follow_the_prompt_within_the_remaining_columns() {
        let notice = |prompt: &str, width| {
            let mut output = Vec::new();
            write_notice(&mut output, prompt, "Article is not available.", width).unwrap();
            String::from_utf8(output).unwrap()
        };
        assert_eq!(notice("--MORE--(50%)", 80), "  Article is not available.");
        // 30 columns less a 13-column prompt leaves 17, ending in an ellipsis.
        assert_eq!(notice("--MORE--(50%)", 30), "  Article is not…");
        assert_eq!(notice("--MORE--(50%)", 13), "");
    }

    #[test]
    fn fetching_by_message_id_needs_an_xref_for_this_group() {
        use crate::test_support::{fake_server, read_command};
        use std::io::BufReader;

        let (address, server) = fake_server(|mut stream| {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            stream.write_all(b"200 ready\r\n").unwrap();
            let replies: [&[u8]; 4] = [
                b"221 0 <found@x> head\r\nMessage-ID: <found@x>\r\nSubject: found\r\n\
                  Xref: news.example misc.test:9 comp.test:42\r\n.\r\n",
                b"430 no such article\r\n",
                b"221 0 <other@x> head\r\nMessage-ID: <other@x>\r\n\
                  Xref: news.example misc.test:9\r\n.\r\n",
                b"500 what\r\n",
            ];
            for (id, reply) in ["found", "gone", "other", "broken"].iter().zip(replies) {
                read_command(&mut reader, &format!("HEAD <{id}@x>"));
                stream.write_all(reply).unwrap();
            }
        });
        let mut session = crate::test_support::connect(address).unwrap();
        let id = |name: &str| MessageId::parse(format!("<{name}@x>").as_bytes()).unwrap();

        let (number, metadata) = fetch_metadata_by_id(&mut session, "comp.test", &id("found"))
            .unwrap()
            .unwrap();
        assert_eq!(number, 42);
        assert_eq!(metadata.message_id, Some(id("found")));
        assert_eq!(metadata.subject.as_deref(), Some(b"found".as_slice()));
        assert!(fetch_metadata_by_id(&mut session, "comp.test", &id("gone"))
            .unwrap()
            .is_none());
        assert!(
            fetch_metadata_by_id(&mut session, "comp.test", &id("other"))
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            fetch_metadata_by_id(&mut session, "comp.test", &id("broken")),
            Err(ReaderError::Article(ArticleError::UnexpectedStatus {
                status: 500,
                ..
            }))
        ));
        server.join().unwrap();
    }

    #[test]
    fn thread_pager_keys_are_literal_and_screen_specific() {
        assert_eq!(selector::selection_letter(15), Some('r'));
        assert_eq!(selector::selection_letter(23), Some('z'));
        assert_eq!(selector::selection_letter(24), Some('0'));
        assert_eq!(
            operation_for_key(ReaderScreen::Threads, key(KeyCode::Char('k'))),
            toggle_key('k')
        );
        assert_eq!(
            operation_for_key(ReaderScreen::Threads, key(KeyCode::Char('0'))),
            toggle_key('0')
        );
        assert_eq!(
            operation_for_key(ReaderScreen::Article, key(KeyCode::Char('j'))),
            ReaderOperation::JunkArticle
        );
        assert_eq!(
            operation_for_key(ReaderScreen::Threads, key(KeyCode::Char('>'))),
            ReaderOperation::NextPage
        );
        assert_eq!(
            operation_for_key(ReaderScreen::Threads, key(KeyCode::Char('<'))),
            ReaderOperation::PreviousPage
        );
        assert_eq!(
            operation_for_key(ReaderScreen::Threads, key(KeyCode::Right)),
            ReaderOperation::Ignore
        );
        assert_eq!(
            operation_for_key(ReaderScreen::Threads, key(KeyCode::Char('q'))),
            ReaderOperation::ReturnToGroupSelector
        );
        assert_eq!(
            operation_for_key(ReaderScreen::Threads, key(KeyCode::Esc)),
            ReaderOperation::Quit
        );
        assert_eq!(
            operation_for_key(ReaderScreen::Article, key(KeyCode::Char(' '))),
            ReaderOperation::NextArticle
        );
        assert_eq!(
            operation_for_key(ReaderScreen::Threads, key(KeyCode::Char(' '))),
            ReaderOperation::StartSelectedThreads
        );
        assert_eq!(
            operation_for_key(ReaderScreen::Article, key(KeyCode::Char('n'))),
            ReaderOperation::NextUnreadArticle
        );
        assert_eq!(
            operation_for_key(ReaderScreen::Article, key(KeyCode::Char('p'))),
            ReaderOperation::PreviousUnreadArticle
        );
        assert_eq!(
            operation_for_key(ReaderScreen::Threads, key(KeyCode::Char('n'))),
            toggle_key('n')
        );
        assert_eq!(
            operation_for_key(ReaderScreen::Article, key(KeyCode::Char('F'))),
            ReaderOperation::Followup
        );
        assert_eq!(
            operation_for_key(ReaderScreen::Threads, key(KeyCode::Char('F'))),
            toggle_key('F')
        );
        // The newsgroup selector's order keys do nothing on the thread
        // selector, and are not row letters there either.
        for letter in ['O', 'R'] {
            assert_eq!(
                operation_for_key(ReaderScreen::Threads, key(KeyCode::Char(letter))),
                ReaderOperation::Ignore,
                "{letter:?}"
            );
        }
        let control_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        for screen in [ReaderScreen::Threads, ReaderScreen::Article] {
            assert_eq!(
                operation_for_key(screen, control_c),
                ReaderOperation::Interrupt
            );
        }
    }

    #[test]
    fn control_r_and_v_restart_the_article_with_filtered_or_all_headers() {
        let control_r = KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL);
        assert_eq!(
            operation_for_key(ReaderScreen::Article, control_r),
            ReaderOperation::RestartArticle(HeaderMode::Filtered)
        );
        assert_eq!(
            operation_for_key(ReaderScreen::Article, key(KeyCode::Char('r'))),
            ReaderOperation::Redraw
        );
        assert_eq!(
            operation_for_key(ReaderScreen::Article, key(KeyCode::Char('v'))),
            ReaderOperation::RestartArticle(HeaderMode::All)
        );
        assert_eq!(
            operation_for_key(ReaderScreen::Threads, key(KeyCode::Char('v'))),
            toggle_key('v')
        );

        let data = thread_session();
        let mut reader = reader_for(&data);
        reader.marked_threads.insert(10);
        reader.start_reading(&data).unwrap();
        reader.set_current_article(10, decoded_body("a\nb\nc"));
        assert_eq!(reader.scroll_article(3, 5), Some(0));

        reader.restart_article(HeaderMode::All);
        assert_eq!(reader.article_top, 0);
        let (context, _) = reader.article_view(&data, 10, 80).unwrap();
        assert_eq!(context.header_mode, HeaderMode::All);
        // Restarting reuses the article in memory and marks nothing read.
        assert!(reader.cached_article(10).is_some());
        assert!(!data.is_read("comp.test", 10));

        assert_eq!(reader.scroll_article(3, 5), Some(0));
        reader.restart_article(HeaderMode::Filtered);
        assert_eq!(reader.article_top, 0);
        assert_eq!(reader.header_mode, HeaderMode::Filtered);

        // Verbose lasts only for the article it was asked for.
        reader.restart_article(HeaderMode::All);
        reader.advance_article(&data).unwrap();
        reader.set_current_article(11, decoded_body("x"));
        assert_eq!(reader.header_mode, HeaderMode::Filtered);
    }

    fn decoded_body(body: &str) -> decoder::DecodedArticle {
        decoder::DecodedArticle {
            headers: Vec::new(),
            body: body.to_owned(),
            issues: Vec::new(),
        }
    }

    fn thread_session() -> SessionState {
        let mut data = SessionState::default();
        data.load_articles(
            "comp.test",
            [
                loaded_article(10, "root", None),
                loaded_article(11, "reply-1", Some("root")),
                loaded_article(12, "reply-2", Some("reply-1")),
                loaded_article(1, "other", None),
            ],
        )
        .unwrap();
        data
    }

    #[test]
    fn closing_an_article_hides_fully_read_threads_and_drops_their_marks() {
        let mut data = thread_session();
        let mut reader = reader_for(&data);
        assert_eq!(reader.threads.rows.len(), 2);
        reader.marked_threads.extend([10, 1]);
        reader.start_reading(&data).unwrap();
        for number in [10, 11, 12] {
            data.mark_article_read("comp.test", number).unwrap();
        }

        reader.close_article(&data);
        assert_eq!(reader.screen(), ReaderScreen::Threads);
        let roots: Vec<u64> = reader
            .threads
            .rows
            .iter()
            .map(|row| row.root_article_number)
            .collect();
        assert_eq!(roots, [1]);
        assert_eq!(reader.marked_threads, BTreeSet::from([1]));
        assert!(reader.reading_threads.is_empty());
    }

    #[test]
    fn ctrl_and_alt_characters_are_not_taken_for_the_plain_key() {
        for screen in [ReaderScreen::Threads, ReaderScreen::Article] {
            for modifiers in [KeyModifiers::CONTROL, KeyModifiers::ALT] {
                for letter in ['u', 'q', 'n', 'p', 'a', 'J', ' '] {
                    assert_eq!(
                        operation_for_key(screen, KeyEvent::new(KeyCode::Char(letter), modifiers)),
                        ReaderOperation::Ignore,
                        "{screen:?} {modifiers:?} {letter:?}"
                    );
                }
            }
        }
        // The bound combinations still work.
        let control = |letter| KeyEvent::new(KeyCode::Char(letter), KeyModifiers::CONTROL);
        assert_eq!(
            operation_for_key(ReaderScreen::Article, control('r')),
            ReaderOperation::RestartArticle(HeaderMode::Filtered)
        );
        assert_eq!(
            operation_for_key(ReaderScreen::Threads, control('r')),
            ReaderOperation::Ignore
        );
        assert_eq!(
            operation_for_key(ReaderScreen::Threads, control('c')),
            ReaderOperation::Interrupt
        );
        // Ctrl with a non-character key keeps its meaning.
        assert_eq!(
            operation_for_key(
                ReaderScreen::Article,
                KeyEvent::new(KeyCode::Backspace, KeyModifiers::CONTROL)
            ),
            ReaderOperation::CloseArticle
        );
    }

    #[test]
    fn underscore_begins_a_prefix_only_in_the_article_view() {
        assert_eq!(
            operation_for_key(ReaderScreen::Article, key(KeyCode::Char('_'))),
            ReaderOperation::BeginPrefix
        );
        // Typed with Shift on most keyboards.
        assert_eq!(
            operation_for_key(
                ReaderScreen::Article,
                KeyEvent::new(KeyCode::Char('_'), KeyModifiers::SHIFT)
            ),
            ReaderOperation::BeginPrefix
        );
        assert_eq!(
            operation_for_key(ReaderScreen::Threads, key(KeyCode::Char('_'))),
            ReaderOperation::Ignore
        );
    }

    #[test]
    fn keys_after_underscore() {
        use PrefixOperation as Op;
        assert_eq!(
            prefix_operation_for_key(key(KeyCode::Char('t'))),
            Op::ThreadSelector
        );
        assert_eq!(
            prefix_operation_for_key(key(KeyCode::Backspace)),
            Op::Cancel
        );
        assert_eq!(prefix_operation_for_key(key(KeyCode::Esc)), Op::Cancel);
        let control = |letter| KeyEvent::new(KeyCode::Char(letter), KeyModifiers::CONTROL);
        assert_eq!(prefix_operation_for_key(control('c')), Op::Quit);
        assert_eq!(prefix_operation_for_key(control('t')), Op::Ignore);
        for code in [
            KeyCode::Char('T'),
            KeyCode::Char('q'),
            KeyCode::Char('_'),
            KeyCode::Char(' '),
            KeyCode::Enter,
        ] {
            assert_eq!(prefix_operation_for_key(key(code)), Op::Ignore, "{code:?}");
        }
        let mut release = key(KeyCode::Char('t'));
        release.kind = KeyEventKind::Release;
        assert_eq!(prefix_operation_for_key(release), Op::Ignore);
    }

    #[test]
    fn underscore_t_returns_to_the_thread_selector_keeping_marks_with_unread() {
        let mut data = thread_session();
        let mut reader = reader_for(&data);
        reader.marked_threads.extend([10, 1]);
        reader.start_reading(&data).unwrap();
        reader.set_current_article(10, decoded_body("body"));
        let before = data.clone();

        // Waiting keeps the prefix; cancelling ends it with the article as
        // it was.
        assert!(reader.begin_prefix(&data, 80, 24).is_some());
        assert_eq!(
            reader.answer_prefix(&data, PrefixOperation::Ignore),
            PrefixStep::Wait
        );
        assert_eq!(reader.mode(), ReaderMode::Prefix);
        assert_eq!(
            reader.answer_prefix(&data, PrefixOperation::Cancel),
            PrefixStep::Resume
        );
        assert_eq!(reader.mode(), ReaderMode::Normal);
        assert_eq!(reader.screen(), ReaderScreen::Article);
        assert_eq!(reader.selected_article_number(), Some(10));
        assert!(reader.begin_prefix(&data, 80, 24).is_some());
        assert_eq!(
            reader.answer_prefix(&data, PrefixOperation::Quit),
            PrefixStep::Exit(ReaderExit::QuitApplication)
        );
        assert_eq!(reader.mode(), ReaderMode::Normal);
        assert_eq!(data, before);

        // Both threads still have unread articles: both stay marked.
        assert!(reader.begin_prefix(&data, 80, 24).is_some());
        assert_eq!(
            reader.answer_prefix(&data, PrefixOperation::ThreadSelector),
            PrefixStep::ThreadSelector
        );
        assert_eq!(reader.mode(), ReaderMode::Normal);
        assert_eq!(reader.screen(), ReaderScreen::Threads);
        assert_eq!(reader.marked_threads, BTreeSet::from([10, 1]));
        assert_eq!(data, before);

        // A thread read to the end drops out with its mark.
        reader.start_reading(&data).unwrap();
        for number in [10, 11, 12] {
            data.mark_article_read("comp.test", number).unwrap();
        }
        reader.answer_prefix(&data, PrefixOperation::ThreadSelector);
        assert_eq!(reader.marked_threads, BTreeSet::from([1]));
    }

    #[test]
    fn article_view_return_keys_close_the_article() {
        assert_eq!(
            operation_for_key(ReaderScreen::Article, key(KeyCode::Esc)),
            ReaderOperation::Quit
        );
        // `q` goes to the end-of-article prompt or the newsgroup selector
        // instead (see `q_at_more_prompt_goes_to_the_end_of_article_prompt`).
        assert_eq!(
            operation_for_key(ReaderScreen::Article, key(KeyCode::Char('q'))),
            ReaderOperation::ReturnToGroupSelector
        );
        assert_eq!(
            operation_for_key(ReaderScreen::Article, key(KeyCode::Backspace)),
            ReaderOperation::CloseArticle
        );
        assert_eq!(
            operation_for_key(ReaderScreen::Threads, key(KeyCode::Backspace)),
            ReaderOperation::Ignore
        );
        // Only presses count; repeats and releases are ignored.
        let mut release = key(KeyCode::Char('n'));
        release.kind = KeyEventKind::Release;
        assert_eq!(
            operation_for_key(ReaderScreen::Article, release),
            ReaderOperation::Ignore
        );
    }

    #[test]
    fn lowercase_f_posts_without_quoting_from_both_article_prompts() {
        let data = thread_session();
        let mut reader = reader_for(&data);
        reader.marked_threads.insert(10);
        reader.start_reading(&data).unwrap();
        reader.set_current_article(10, decoded_body("a\nb\nc"));
        // The `--MORE--` and end-of-article prompts share the article
        // screen's dispatch, which does not depend on the page.
        assert_eq!(reader.screen(), ReaderScreen::Article);
        assert_eq!(
            operation_for_key(reader.screen(), key(KeyCode::Char('f'))),
            ReaderOperation::UnquotedPost
        );
        assert_eq!(
            operation_for_key(reader.screen(), key(KeyCode::Char('F'))),
            ReaderOperation::Followup
        );
        assert_eq!(
            operation_for_key(ReaderScreen::Threads, key(KeyCode::Char('f'))),
            toggle_key('f')
        );

        // Leaving the posting screens, including `q` at the topic prompt,
        // returns to the same article's end-of-article prompt.
        reader.article_top = 0;
        reader.show_last_article_page();
        assert_eq!(reader.selected_article_number(), Some(10));
        assert!(reader.cached_article(10).is_some());
        let (_, layout) = reader.article_view(&data, 10, 80).unwrap();
        // A short screen, so the article has several pages.
        assert!(!shows_last_row(&layout, 0, 4));
        assert!(shows_last_row(&layout, reader.article_top, 4));
    }

    #[test]
    fn q_at_more_prompt_goes_to_the_end_of_article_prompt() {
        let data = thread_session();
        let mut reader = reader_for(&data);
        reader.marked_threads.insert(10);
        reader.start_reading(&data).unwrap();
        reader.set_current_article(10, decoded_body("a\nb\nc"));
        let newsrc = data.newsrc.serialize();
        // A short screen, so the article has several pages; page 0 shows
        // `--MORE--`.
        let (width, height) = (80, 4);
        assert!(!reader.current_prompt(&data, width, height).unwrap().1);

        assert_eq!(
            reader.quit_to_article_end_or_group_selector(&data, width, height),
            None
        );
        assert_eq!(reader.screen(), ReaderScreen::Article);
        assert_eq!(reader.selected_article_number(), Some(10));
        let (prompt, at_end) = reader.current_prompt(&data, width, height).unwrap();
        assert!(at_end);
        assert!(prompt.starts_with("End of art 10"), "{prompt}");
        assert_eq!(data.newsrc.serialize(), newsrc);

        // At the end-of-article prompt, `q` leaves for the newsgroup
        // selector without changing the article view.
        assert_eq!(
            reader.quit_to_article_end_or_group_selector(&data, width, height),
            Some(ReaderExit::GroupSelector)
        );
        assert_eq!(reader.selected_article_number(), Some(10));
        assert_eq!(data.newsrc.serialize(), newsrc);
    }

    #[test]
    fn j_at_more_prompt_marks_the_article_read_and_goes_to_its_end() {
        let mut data = thread_session();
        let mut reader = reader_for(&data);
        // The thread selector: nothing to junk.
        assert!(!reader.junk_article(&mut data, 80, 4).unwrap());
        reader.marked_threads.insert(10);
        reader.start_reading(&data).unwrap();
        reader.set_current_article(10, decoded_body("a\nb\nc"));
        let group = reader.threads.group_name.clone();
        assert!(!data.is_read(&group, 10));
        // A short screen, so the article has several pages; page 0 shows
        // `--MORE--`.
        let (width, height) = (80, 4);
        assert!(!reader.current_prompt(&data, width, height).unwrap().1);

        assert!(reader.junk_article(&mut data, width, height).unwrap());
        assert!(data.is_read(&group, 10));
        assert_eq!(reader.screen(), ReaderScreen::Article);
        assert_eq!(reader.selected_article_number(), Some(10));
        let (prompt, at_end) = reader.current_prompt(&data, width, height).unwrap();
        assert!(at_end);
        assert!(prompt.starts_with("End of art 10"), "{prompt}");

        // At the end-of-article prompt `j` changes nothing.
        let newsrc = data.newsrc.serialize();
        let top = reader.article_top;
        assert!(!reader.junk_article(&mut data, width, height).unwrap());
        assert_eq!(reader.article_top, top);
        assert_eq!(reader.selected_article_number(), Some(10));
        assert_eq!(data.newsrc.serialize(), newsrc);
    }

    #[test]
    fn j_on_a_one_page_article_changes_nothing() {
        let mut data = thread_session();
        let mut reader = reader_for(&data);
        reader.marked_threads.insert(10);
        reader.start_reading(&data).unwrap();
        reader.set_current_article(10, decoded_body("a"));
        let group = reader.threads.group_name.clone();
        // A one-page article shows only the end-of-article prompt.
        assert!(reader.current_prompt(&data, 80, 24).unwrap().1);
        assert!(!reader.junk_article(&mut data, 80, 24).unwrap());
        assert!(!data.is_read(&group, 10));
        assert_eq!(reader.article_top, 0);
    }

    #[test]
    fn q_leaves_from_a_one_page_article_and_the_thread_selector() {
        let data = thread_session();
        let mut reader = reader_for(&data);
        // The thread selector.
        assert_eq!(
            reader.quit_to_article_end_or_group_selector(&data, 80, 24),
            Some(ReaderExit::GroupSelector)
        );
        // A one-page article shows only the end-of-article prompt.
        reader.marked_threads.insert(10);
        reader.start_reading(&data).unwrap();
        reader.set_current_article(10, decoded_body("a"));
        assert!(reader.current_prompt(&data, 80, 24).unwrap().1);
        assert_eq!(
            reader.quit_to_article_end_or_group_selector(&data, 80, 24),
            Some(ReaderExit::GroupSelector)
        );
    }

    #[test]
    fn space_pages_through_the_article_before_advancing() {
        let data = thread_session();
        let mut reader = reader_for(&data);
        reader.marked_threads.insert(10);
        reader.start_reading(&data).unwrap();
        assert_eq!(reader.selected_article_number(), Some(10));
        reader.set_current_article(10, decoded_body("a\nb\nc"));

        // A screenful of 3 rows at a time, stopping at the final screenful.
        assert_eq!(reader.scroll_article(3, 5), Some(0));
        assert_eq!(reader.article_top, 3);
        assert_eq!(reader.scroll_article(3, 5), Some(3));
        assert_eq!(reader.article_top, 5);
        assert_eq!(reader.scroll_article(3, 5), None);
        assert_eq!(reader.article_top, 5);
        assert_eq!(reader.selected_article_number(), Some(10));

        reader.advance_article(&data).unwrap();
        assert_eq!(reader.selected_article_number(), Some(11));
        assert_eq!(reader.cached_article(11), None);
        reader.set_current_article(11, decoded_body("x"));
        assert_eq!(reader.article_top, 0);
    }

    #[test]
    fn return_scrolls_one_row_until_the_end_of_article_prompt() {
        let data = thread_session();
        let mut reader = reader_for(&data);
        reader.marked_threads.insert(10);
        reader.start_reading(&data).unwrap();
        reader.set_current_article(10, decoded_body("a\nb\nc\nd\ne\nf"));
        let newsrc = data.newsrc.serialize();
        let (width, height) = (80, 4);
        let max_top = reader.article_max_top(&data, width, height);
        assert!(max_top > 1);
        for top in 0..max_top {
            assert!(!reader.current_prompt(&data, width, height).unwrap().1);
            assert_eq!(reader.scroll_article(1, max_top), Some(top));
            assert_eq!(reader.article_top, top + 1);
        }
        let (prompt, at_end) = reader.current_prompt(&data, width, height).unwrap();
        assert!(at_end);
        assert!(prompt.starts_with("End of art 10"), "{prompt}");
        // At the end-of-article prompt Return does nothing.
        assert_eq!(reader.scroll_article(1, max_top), None);
        assert_eq!(reader.article_top, max_top);
        assert_eq!(reader.selected_article_number(), Some(10));
        assert_eq!(data.newsrc.serialize(), newsrc);
    }

    #[test]
    fn space_after_return_scrolls_a_screenful_from_the_scrolled_row() {
        let data = thread_session();
        let mut reader = reader_for(&data);
        reader.marked_threads.insert(10);
        reader.start_reading(&data).unwrap();
        let body = (1..=40)
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        reader.set_current_article(10, decoded_body(&body));
        let (width, height) = (80, 10);
        let max_top = reader.article_max_top(&data, width, height);
        let screenful = ArticleLayout::rows_per_page(height);
        assert_eq!(reader.scroll_article(1, max_top), Some(0));
        assert_eq!(reader.scroll_article(screenful, max_top), Some(1));
        assert_eq!(reader.article_top, 1 + screenful);
    }

    #[test]
    fn article_view_shows_the_thread_window_with_current_and_previous_articles() {
        let data = thread_session();
        let mut reader = reader_for(&data);
        reader.marked_threads.insert(10);
        reader.start_reading(&data).unwrap();
        reader.set_current_article(10, decoded_body("a"));
        assert_eq!(reader.previous_article, None);
        reader.advance_article(&data).unwrap();
        reader.set_current_article(11, decoded_body("b"));
        assert_eq!(reader.previous_article, Some(10));
        // Redrawing the same article keeps the previous article.
        reader.set_current_article(11, decoded_body("b"));
        assert_eq!(reader.previous_article, Some(10));

        // Each fixture article has its own subject, so they number 1, 2, 3.
        let (context, layout) = reader.article_view(&data, 11, 80).unwrap();
        let mut output = Vec::new();
        render_article_page(&mut output, &context, &layout, 0, 80, 24).unwrap();
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains("(\u{1b}[7m1\u{1b}[0m)--\u{1b}[7m[2]\u{1b}[0m--(3)"));

        reader.close_article(&data);
        assert_eq!(reader.previous_article, None);
    }

    #[test]
    fn next_and_previous_unread_skip_read_articles_and_leave_read_state_alone() {
        let mut data = thread_session();
        let mut reader = reader_for(&data);
        reader.marked_threads.insert(10);
        reader.start_reading(&data).unwrap();
        data.mark_article_read("comp.test", 10).unwrap();

        reader.advance_article(&data).unwrap();
        assert_eq!(reader.selected_article_number(), Some(11));
        assert_eq!(reader.previous_unread_article(&data), None);
        assert_eq!(reader.selected_article_number(), Some(11));
        reader.advance_article(&data).unwrap();
        assert_eq!(reader.selected_article_number(), Some(12));
        assert_eq!(reader.previous_unread_article(&data), Some(11));
        assert!(!data.is_read("comp.test", 11));
        assert!(!data.is_read("comp.test", 12));

        reader.advance_article(&data).unwrap();
        reader.advance_article(&data).unwrap();
        assert_eq!(reader.screen(), ReaderScreen::Threads);
        assert!(reader.current_article.is_none());
    }

    #[test]
    fn the_status_line_is_only_set_on_the_thread_selector() {
        let data = session_with_threads(3);
        let mut reader = reader_for(&data);
        assert!(!reader.clear_status());
        reader.set_status("New articles have arrived");
        assert_eq!(reader.status.text(), "New articles have arrived");
        assert!(reader.clear_status());
        assert!(!reader.clear_status());

        reader.start_reading(&data).unwrap();
        assert_eq!(reader.screen(), ReaderScreen::Article);
        reader.set_status("ignored over an article");
        assert_eq!(reader.status.text(), "");
        assert!(!reader.clear_status());
    }

    #[test]
    fn the_catch_up_question_stays_above_the_status_line() {
        let data = session_with_threads(3);
        let reader = reader_for(&data);
        // Three threads fill an 8-row screen: the prompt, and so the
        // question, is on row 7, above the status line on row 8.
        assert_eq!(question_row(&reader, &data, 8), Some(6));
    }

    #[test]
    fn more_unread_excludes_the_current_and_already_read_articles() {
        let mut data = thread_session();
        let reader = reader_for(&data);
        assert_eq!(reader.more_unread(&data, 10), 3);
        data.mark_article_read("comp.test", 10).unwrap();
        data.mark_article_read("comp.test", 1).unwrap();
        assert_eq!(reader.more_unread(&data, 10), 2);
        assert_eq!(reader.more_unread(&data, 11), 1);
    }

    #[test]
    fn marks_persist_across_pages_and_space_starts_marked_threads_on_last_page() {
        let data = session_with_threads(5);
        let mut reader = reader_for(&data);
        let pages = thread_pages(&reader.threads, &data, 7);
        assert_eq!(pages.len(), 3);

        assert_eq!(reader.toggle_letter('a', &pages[0]), Some((0, true)));
        assert!(reader.marked_threads.contains(&5));
        assert!(!reader.thread_cursor.is_last_page(pages.len()));
        let mut output = Vec::new();
        render_thread_list(
            &mut output,
            &reader.threads,
            &reader.marked_threads,
            reader.thread_cursor,
            &pages,
            "",
            80,
            7,
        )
        .unwrap();
        let rendered = String::from_utf8(output).unwrap();
        assert!(rendered.contains("a+"));
        assert!(rendered.contains("\u{1b}[7mcomp.test\u{1b}[0m"));
        assert!(rendered.contains("\u{1b}[7m-- Select Threads"));
        assert_eq!(reader.toggle_letter('a', &pages[0]), Some((0, false)));
        assert!(!reader.marked_threads.contains(&5));
        assert_eq!(reader.toggle_letter('a', &pages[0]), Some((0, true)));
        assert!(reader.marked_threads.contains(&5));
        reader.thread_cursor.next_page(pages.len());
        assert_eq!(reader.toggle_letter('b', &pages[1]), Some((3, true)));
        assert!(reader.marked_threads.contains(&2));
        assert!(!reader.thread_cursor.is_last_page(pages.len()));
        reader.thread_cursor.next_page(pages.len());
        assert!(reader.thread_cursor.is_last_page(pages.len()));
        reader.start_reading(&data).unwrap();

        assert_eq!(reader.screen(), ReaderScreen::Article);
        assert_eq!(reader.selected_article_number(), Some(5));
        assert_eq!(reader.reading_threads, [5, 2]);
        assert!(!data.is_read("comp.test", 5));
    }

    #[test]
    fn return_starts_marked_or_all_threads_from_any_page() {
        assert_eq!(
            operation_for_key(ReaderScreen::Threads, key(KeyCode::Enter)),
            ReaderOperation::StartThreads
        );
        // In the article view Return scrolls a line instead.
        assert_eq!(
            operation_for_key(ReaderScreen::Article, key(KeyCode::Enter)),
            ReaderOperation::NextLine
        );

        let data = session_with_threads(5);
        let mut reader = reader_for(&data);
        let pages = thread_pages(&reader.threads, &data, 7);
        // Unlike Space, Return does not need the last page.
        assert!(pages.len() > 1);
        assert_eq!(reader.thread_cursor.page(), 0);
        let all: Vec<u64> = reader
            .threads
            .rows
            .iter()
            .map(|row| row.root_article_number)
            .collect();
        assert_eq!(reader.start_reading(&data), Ok(()));
        assert_eq!(reader.screen(), ReaderScreen::Article);
        assert_eq!(reader.reading_threads, all);
        assert!(!data.is_read("comp.test", all[0]));

        let mut reader = reader_for(&data);
        assert_eq!(reader.toggle_letter('b', &pages[0]), Some((1, true)));
        assert_eq!(reader.start_reading(&data), Ok(()));
        assert_eq!(reader.screen(), ReaderScreen::Article);
        assert_eq!(reader.reading_threads, [4]);
        assert!(!data.is_read("comp.test", 4));
    }

    #[test]
    fn space_advances_until_last_page_then_unmarked_means_all_threads() {
        let data = session_with_threads(5);
        let mut reader = reader_for(&data);
        let pages = thread_pages(&reader.threads, &data, 7);
        assert!(!reader.thread_cursor.is_last_page(pages.len()));
        reader.thread_cursor.next_page(pages.len());
        assert_eq!(reader.thread_cursor.page(), 1);
        assert!(!reader.thread_cursor.is_last_page(pages.len()));
        reader.thread_cursor.next_page(pages.len());
        assert_eq!(reader.thread_cursor.page(), 2);
        assert!(reader.thread_cursor.is_last_page(pages.len()));
        reader.start_reading(&data).unwrap();
        assert_eq!(reader.reading_threads, [5, 4, 3, 2, 1]);
    }

    #[test]
    fn previous_and_next_page_clamp_at_ends_and_resize_clamps_page_index() {
        let data = session_with_threads(5);
        let mut reader = reader_for(&data);
        let small_pages = thread_pages(&reader.threads, &data, 7);
        reader.thread_cursor.previous_page();
        assert_eq!(reader.thread_cursor.page(), 0);
        reader.thread_cursor.next_page(small_pages.len());
        reader.thread_cursor.next_page(small_pages.len());
        reader.thread_cursor.next_page(small_pages.len());
        assert_eq!(reader.thread_cursor.page(), 2);

        let large_pages = thread_pages(&reader.threads, &data, 20);
        reader.fit_thread_cursor(&large_pages);
        assert_eq!(reader.thread_cursor.page(), 0);
    }

    #[test]
    fn thread_selector_hides_read_articles_and_skips_them_when_advancing() {
        let mut data = SessionState::default();
        data.load_articles(
            "comp.test",
            [
                loaded_article(10, "root", None),
                loaded_article(11, "read-reply", Some("root")),
                loaded_article(12, "unread-reply", Some("read-reply")),
            ],
        )
        .unwrap();
        data.mark_article_read("comp.test", 11).unwrap();
        let mut reader = reader_for(&data);
        let pages = thread_pages(&reader.threads, &data, 10);

        assert_eq!(
            pages[0].entries[0].authors(),
            ["author-root", "author-unread-reply"]
        );
        reader.start_reading(&data).unwrap();
        assert_eq!(reader.selected_article_number(), Some(10));
        assert_eq!(reader.next_unread_article(&data), Some(12));
        assert_eq!(reader.next_unread_article(&data), None);
    }

    #[test]
    fn empty_thread_list_does_not_enter_article_view() {
        let mut data = SessionState::default();
        data.load_articles("comp.test", std::iter::empty::<LoadedArticle>())
            .unwrap();
        let mut reader = reader_for(&data);

        reader.start_reading(&data).unwrap();

        assert_eq!(reader.screen(), ReaderScreen::Threads);
    }

    #[test]
    fn reading_queue_advances_to_next_thread_and_returns_after_final_thread() {
        let data = session_with_threads(2);
        let mut reader = reader_for(&data);
        reader.marked_threads.insert(2);
        reader.marked_threads.insert(1);
        reader.start_reading(&data).unwrap();
        assert_eq!(reader.selected_article_number(), Some(2));
        assert!(reader.advance_to_next_thread(&data).unwrap());
        assert_eq!(reader.selected_article_number(), Some(1));
        assert!(!reader.advance_to_next_thread(&data).unwrap());
        assert_eq!(reader.screen(), ReaderScreen::Threads);
    }

    #[test]
    fn thread_motion_keys_map_only_on_the_article_view() {
        let bindings = [
            (KeyCode::Char('['), ThreadMotion::Parent),
            (KeyCode::Left, ThreadMotion::Parent),
            (KeyCode::Char(']'), ThreadMotion::FirstChild),
            (KeyCode::Right, ThreadMotion::FirstChild),
            (KeyCode::Char('('), ThreadMotion::PreviousSibling),
            (KeyCode::Up, ThreadMotion::PreviousSibling),
            (KeyCode::Char(')'), ThreadMotion::NextSibling),
            (KeyCode::Down, ThreadMotion::NextSibling),
        ];
        for (code, motion) in bindings {
            assert_eq!(
                operation_for_key(ReaderScreen::Article, key(code)),
                ReaderOperation::ThreadMove(motion)
            );
            // On the thread selector, `[`/Up and `]`/Down move the cursor.
            let on_threads = match code {
                KeyCode::Char(']') | KeyCode::Down => {
                    ReaderOperation::Select(SelectorCommand::Down)
                }
                KeyCode::Char('[') | KeyCode::Up => ReaderOperation::Select(SelectorCommand::Up),
                _ => ReaderOperation::Ignore,
            };
            assert_eq!(
                operation_for_key(ReaderScreen::Threads, key(code)),
                on_threads
            );
        }
        // Shifted punctuation arrives with the Shift modifier.
        assert_eq!(
            operation_for_key(
                ReaderScreen::Article,
                KeyEvent::new(KeyCode::Char('('), KeyModifiers::SHIFT)
            ),
            ReaderOperation::ThreadMove(ThreadMotion::PreviousSibling)
        );
    }

    #[test]
    fn thread_motions_follow_the_graph_and_leave_read_state_alone() {
        // [10]+-(11)+-(12)
        //     |     \-(13)
        //     \-(14)
        let mut state = SessionState::default();
        state
            .load_articles(
                "comp.test",
                [
                    loaded_article(10, "root", None),
                    loaded_article(11, "a", Some("root")),
                    loaded_article(12, "b", Some("a")),
                    loaded_article(13, "c", Some("a")),
                    loaded_article(14, "d", Some("root")),
                ],
            )
            .unwrap();
        let mut reader = reader_for(&state);
        reader.start_reading(&state).unwrap();
        let target = |reader: &ReaderState, motion| reader.move_target(&state, motion);

        assert_eq!(reader.selected_article_number(), Some(10));
        assert_eq!(target(&reader, ThreadMotion::Parent), MoveTarget::None);
        assert_eq!(
            target(&reader, ThreadMotion::FirstChild),
            MoveTarget::Loaded(11)
        );
        assert_eq!(
            target(&reader, ThreadMotion::PreviousSibling),
            MoveTarget::None
        );
        assert_eq!(target(&reader, ThreadMotion::NextSibling), MoveTarget::None);

        assert!(reader.select_article(12));
        assert_eq!(
            target(&reader, ThreadMotion::Parent),
            MoveTarget::Loaded(11)
        );
        assert_eq!(target(&reader, ThreadMotion::FirstChild), MoveTarget::None);
        assert_eq!(
            target(&reader, ThreadMotion::NextSibling),
            MoveTarget::Loaded(13)
        );

        assert!(reader.select_article(13));
        assert_eq!(
            target(&reader, ThreadMotion::PreviousSibling),
            MoveTarget::Loaded(12)
        );
        assert_eq!(target(&reader, ThreadMotion::NextSibling), MoveTarget::None);
        // Left from a later reply climbs to its parent's row.
        assert_eq!(
            target(&reader, ThreadMotion::Parent),
            MoveTarget::Loaded(11)
        );

        assert!(reader.select_article(14));
        assert_eq!(
            target(&reader, ThreadMotion::PreviousSibling),
            MoveTarget::Loaded(11)
        );
        assert_eq!(
            target(&reader, ThreadMotion::Parent),
            MoveTarget::Loaded(10)
        );

        assert!((10..=14).all(|number| !state.is_read("comp.test", number)));
        assert!(state.newsrc.entry("comp.test").is_none());
    }

    #[test]
    fn thread_motions_can_land_on_a_placeholder() {
        // 12 replies to <gone>, a missing reply to 10.
        let mut late = loaded_article(12, "late", Some("gone"));
        late.metadata
            .references
            .insert(0, MessageId::parse(b"<root>").unwrap());
        let mut state = SessionState::default();
        state
            .load_articles(
                "comp.test",
                [
                    loaded_article(10, "root", None),
                    loaded_article(11, "a", Some("root")),
                    late,
                ],
            )
            .unwrap();
        let mut reader = reader_for(&state);
        reader.start_reading(&state).unwrap();
        let gone = MoveTarget::Missing(MessageId::parse(b"<gone>").unwrap());
        assert!(reader.select_article(11));
        assert_eq!(reader.move_target(&state, ThreadMotion::NextSibling), gone);
        assert!(reader.select_article(12));
        assert_eq!(reader.move_target(&state, ThreadMotion::Parent), gone);
    }

    #[test]
    fn off_graph_notices_name_the_direction() {
        assert_eq!(
            ThreadMotion::Parent.off_graph_notice(),
            "There is no parent article prior to this one."
        );
        assert_eq!(
            ThreadMotion::FirstChild.off_graph_notice(),
            "This is the last leaf in this tree."
        );
        assert_eq!(
            ThreadMotion::PreviousSibling.off_graph_notice(),
            "This article has no previous sibling."
        );
        assert_eq!(
            ThreadMotion::NextSibling.off_graph_notice(),
            "This article has no next sibling."
        );
    }

    #[test]
    fn parent_motion_moves_to_a_loaded_parent_or_names_the_missing_one() {
        let mut state = SessionState::default();
        state
            .load_articles(
                "comp.test",
                [
                    loaded_article(5, "parent", Some("expired")),
                    loaded_article(6, "child", Some("parent")),
                ],
            )
            .unwrap();
        state.mark_article_read("comp.test", 5).unwrap();
        let mut reader = reader_for(&state);
        reader.start_reading(&state).unwrap();
        assert_eq!(reader.selected_article_number(), Some(6));
        assert_eq!(
            reader.move_target(&state, ThreadMotion::Parent),
            MoveTarget::Loaded(5)
        );
        assert!(reader.select_article(5));
        assert_eq!(reader.selected_article_number(), Some(5));
        assert_eq!(
            reader.move_target(&state, ThreadMotion::Parent),
            MoveTarget::Missing(MessageId::parse(b"<expired>").unwrap())
        );
    }

    #[test]
    fn adopting_a_fetched_parent_joins_it_to_the_thread_without_marking_read() {
        // 7 replies to <parent>, which replies to <root>; neither is loaded.
        let mut state = SessionState::default();
        let mut child = loaded_article(7, "child", None);
        child.metadata.references = vec![
            MessageId::parse(b"<root>").unwrap(),
            MessageId::parse(b"<parent>").unwrap(),
        ];
        state.load_articles("comp.test", [child]).unwrap();
        let mut reader = reader_for(&state);
        reader.start_reading(&state).unwrap();
        let MoveTarget::Missing(id) = reader.move_target(&state, ThreadMotion::Parent) else {
            panic!("parent should be a placeholder");
        };
        assert_eq!(id, MessageId::parse(b"<parent>").unwrap());

        let mut parent = loaded_article(3, "parent", Some("root"));
        parent.metadata.subject = Some(b"Re: topic".to_vec());
        reader
            .adopt_fetched_article(&mut state, 3, parent.metadata)
            .unwrap();
        assert_eq!(reader.selected_article_number(), Some(3));
        let navigation = reader.article_navigation.as_ref().unwrap();
        assert_eq!(navigation.article_numbers(), [3, 7]);
        assert_eq!(
            reader.move_target(&state, ThreadMotion::Parent),
            MoveTarget::Missing(MessageId::parse(b"<root>").unwrap())
        );
        assert!(!state.is_read("comp.test", 3));
        assert!(state.newsrc.entry("comp.test").is_none());
        assert_eq!(reader.reading_threads, [3]);
    }

    #[test]
    fn adopting_a_parent_that_joins_a_later_reading_thread_reads_it_once() {
        // 5 replies to <m> and 3 replies to <p>: two threads, read 5 first.
        let mut state = SessionState::default();
        state
            .load_articles(
                "comp.test",
                [
                    loaded_article(5, "y", Some("m")),
                    loaded_article(3, "x", Some("p")),
                ],
            )
            .unwrap();
        let mut reader = reader_for(&state);
        reader.start_reading(&state).unwrap();
        assert_eq!(reader.reading_threads, [5, 3]);

        // <m>, fetched as 1, replies to <p>, so both threads now share it.
        let parent = loaded_article(1, "m", Some("p"));
        reader
            .adopt_fetched_article(&mut state, 1, parent.metadata)
            .unwrap();
        assert_eq!(reader.reading_threads, [1]);
        let navigation = reader.article_navigation.as_ref().unwrap();
        assert_eq!(navigation.article_numbers(), [1, 5, 3]);

        // Finishing the merged thread ends the run instead of failing to
        // open 3 as a thread of its own.
        assert!(!reader.advance_to_next_thread(&state).unwrap());
        assert_eq!(reader.screen(), ReaderScreen::Threads);
    }

    #[test]
    fn an_unavailable_article_is_skipped_within_its_thread() {
        let mut state = SessionState::default();
        state
            .load_articles(
                "comp.test",
                [
                    loaded_article(1, "a", None),
                    loaded_article(2, "b", Some("a")),
                    loaded_article(3, "c", Some("b")),
                ],
            )
            .unwrap();
        let mut reader = reader_for(&state);
        reader.start_reading(&state).unwrap();
        assert_eq!(reader.selected_article_number(), Some(1));

        reader.drop_unavailable_article(&mut state, 1).unwrap();
        assert_eq!(reader.selected_article_number(), Some(2));
        assert_eq!(reader.reading_threads, [2]);
        assert_eq!(reader.notice, Some(SKIPPED_UNAVAILABLE_NOTICE));
        assert!(!state.groups["comp.test"].articles.contains_key(&1));
        // Only the skipped article is marked read, keeping the unsubscribed
        // marker a mark-read operation gives a missing group.
        assert_eq!(state.newsrc.serialize(), "comp.test! 1\n");
    }

    #[test]
    fn an_unavailable_last_unread_article_moves_to_the_next_thread() {
        // Thread 4 <- 5 with 4 read, then thread 3.
        let mut state = SessionState::default();
        state
            .load_articles(
                "comp.test",
                [
                    loaded_article(4, "a", None),
                    loaded_article(5, "b", Some("a")),
                    loaded_article(3, "c", None),
                ],
            )
            .unwrap();
        state.mark_article_read("comp.test", 4).unwrap();
        let mut reader = reader_for(&state);
        reader.start_reading(&state).unwrap();
        assert_eq!(reader.selected_article_number(), Some(5));

        reader.drop_unavailable_article(&mut state, 5).unwrap();
        assert_eq!(reader.selected_article_number(), Some(3));
        assert_eq!(reader.notice, Some(SKIPPED_UNAVAILABLE_NOTICE));
        assert!(state.is_read("comp.test", 5));
        assert!(!state.is_read("comp.test", 3));
    }

    #[test]
    fn an_unavailable_single_article_thread_opens_the_next_thread() {
        let mut state = session_with_threads(2);
        let mut reader = reader_for(&state);
        reader.start_reading(&state).unwrap();
        assert_eq!(reader.selected_article_number(), Some(2));

        reader.drop_unavailable_article(&mut state, 2).unwrap();
        assert_eq!(reader.reading_threads, [1]);
        assert_eq!(reader.selected_article_number(), Some(1));
        assert_eq!(reader.notice, Some(SKIPPED_UNAVAILABLE_NOTICE));
    }

    #[test]
    fn an_unavailable_article_in_the_last_thread_returns_to_the_selector() {
        let mut state = session_with_threads(2);
        let mut reader = reader_for(&state);
        reader.marked_threads.insert(1);
        reader.start_reading(&state).unwrap();

        reader.drop_unavailable_article(&mut state, 1).unwrap();
        assert_eq!(reader.screen(), ReaderScreen::Threads);
        assert_eq!(reader.notice, None);
        assert_eq!(reader.exit_if_group_read(), None, "thread 2 is unread");
        let roots = reader
            .threads
            .rows
            .iter()
            .map(|row| row.root_article_number)
            .collect::<Vec<_>>();
        assert_eq!(roots, [2]);
    }

    /// Opens the reader on every thread, or only `marked` when given, as
    /// Space or Return on the thread selector does.
    fn reading(state: &SessionState, marked: &[u64]) -> ReaderState {
        let mut reader = reader_for(state);
        reader.marked_threads.extend(marked);
        reader.start_reading(state).unwrap();
        reader
    }

    #[test]
    fn advancing_past_the_groups_last_unread_article_leaves_the_group() {
        let mut data = session_with_threads(2);
        let mut reader = reading(&data, &[]);
        for _ in 0..2 {
            assert_eq!(reader.screen(), ReaderScreen::Article);
            assert_eq!(reader.exit_if_group_read(), None);
            let number = reader.selected_article_number().unwrap();
            // Presented, so read.
            data.mark_article_read("comp.test", number).unwrap();
            reader.advance_article(&data).unwrap();
        }
        assert_eq!(reader.screen(), ReaderScreen::Threads);
        assert_eq!(reader.exit_if_group_read(), Some(ReaderExit::GroupRead));
    }

    #[test]
    fn finishing_the_marked_threads_with_others_unread_returns_to_the_selector() {
        let mut data = session_with_threads(2);
        let mut reader = reading(&data, &[1]);
        data.mark_article_read("comp.test", 1).unwrap();
        reader.advance_article(&data).unwrap();
        assert_eq!(reader.screen(), ReaderScreen::Threads);
        let roots: Vec<u64> = reader
            .threads
            .rows
            .iter()
            .map(|row| row.root_article_number)
            .collect();
        assert_eq!(roots, [2]);
        assert_eq!(reader.exit_if_group_read(), None);
    }

    #[test]
    fn junking_or_catching_up_the_last_unread_thread_leaves_the_group() {
        type Finish = fn(&mut ReaderState, &mut SessionState) -> Result<(), ReaderStateError>;
        let finishes: [(&str, Finish); 2] = [
            ("J", ReaderState::junk_current_thread),
            (",", ReaderState::catch_up_subtree),
        ];
        for (key, finish) in finishes {
            let mut data = session_with_threads(2);
            let mut reader = reading(&data, &[1]);
            finish(&mut reader, &mut data).unwrap();
            assert_eq!(
                reader.exit_if_group_read(),
                None,
                "{key}: thread 2 is unread"
            );

            let mut reader = reading(&data, &[]);
            assert_eq!(
                reader.selected_article_number(),
                Some(2),
                "{key}: the only unread"
            );
            finish(&mut reader, &mut data).unwrap();
            assert_eq!(
                reader.exit_if_group_read(),
                Some(ReaderExit::GroupRead),
                "{key}"
            );
        }
    }

    #[test]
    fn an_unavailable_last_unread_article_leaves_the_group() {
        let mut data = session_with_threads(1);
        let mut reader = reading(&data, &[]);
        reader.drop_unavailable_article(&mut data, 1).unwrap();
        assert_eq!(reader.exit_if_group_read(), Some(ReaderExit::GroupRead));
    }

    #[test]
    fn junking_every_remaining_thread_on_the_selector_leaves_the_group() {
        let mut data = session_with_threads(2);
        let mut reader = reader_for(&data);
        reader.marked_threads.insert(1);
        assert!(reader.junk_marked_threads(&mut data).unwrap());
        assert_eq!(reader.exit_if_group_read(), None, "thread 2 is unread");

        reader.marked_threads.insert(2);
        assert!(reader.junk_marked_threads(&mut data).unwrap());
        assert_eq!(reader.exit_if_group_read(), Some(ReaderExit::GroupRead));
    }

    /// The reader on each screen `c` works from: the thread selector on its
    /// second page with a mark, and the article at its MORE prompt and its
    /// end-of-article prompt.
    fn catch_up_origins(data: &SessionState) -> [(&'static str, ReaderState); 3] {
        let mut threads = reader_for(data);
        threads.marked_threads.insert(10);
        threads.thread_cursor.next_page(2);
        let mut article = reader_for(data);
        article.marked_threads.insert(10);
        article.start_reading(data).unwrap();
        article.set_current_article(10, decoded_body("a\nb\nc"));
        let mut end = article.clone();
        end.show_last_article_page();
        [("threads", threads), ("more", article), ("end", end)]
    }

    fn typed_key(character: char) -> KeyEvent {
        key(KeyCode::Char(character))
    }

    #[test]
    fn c_asks_to_catch_up_on_every_reader_screen_and_never_selects_a_thread() {
        for screen in [ReaderScreen::Threads, ReaderScreen::Article] {
            assert_eq!(
                operation_for_key(screen, typed_key('c')),
                ReaderOperation::CatchUp
            );
            // Ctrl-C still exits rather than catching up.
            assert_eq!(
                operation_for_key(
                    screen,
                    KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)
                ),
                ReaderOperation::Interrupt
            );
        }
        // Uppercase `C` and `Q` are row letters, not commands.
        assert_eq!(
            operation_for_key(ReaderScreen::Threads, typed_key('C')),
            toggle_key('C')
        );
        assert_eq!(
            operation_for_key(ReaderScreen::Threads, typed_key('Q')),
            toggle_key('Q')
        );
        assert_eq!(
            operation_for_key(ReaderScreen::Threads, typed_key('d')),
            toggle_key('d')
        );

        // No thread row is ever given `c`, so the third thread is `d`.
        let data = session_with_threads(3);
        let mut reader = reader_for(&data);
        let pages = thread_pages(&reader.threads, &data, 20);
        assert_eq!(reader.toggle_letter('c', &pages[0]), None);
        assert_eq!(reader.toggle_letter('d', &pages[0]), Some((2, true)));
    }

    #[test]
    fn catch_up_question_names_the_group_in_plain_video() {
        assert_eq!(
            catch_up_question("example.news"),
            "Mark everything in example.news as read? [yn]"
        );
        let mut output = Vec::new();
        write_question(&mut output, None, &catch_up_question("example.news"), 80).unwrap();
        let text = String::from_utf8(output).unwrap();
        assert!(text.ends_with("Mark everything in example.news as read? [yn]"));
        assert!(!text.contains("\u{1b}[7m"));
        // Cut to the terminal width like other prompt lines.
        let mut narrow = Vec::new();
        write_question(&mut narrow, None, &catch_up_question("example.news"), 10).unwrap();
        assert!(String::from_utf8(narrow).unwrap().ends_with("Mark ever…"));
    }

    #[test]
    fn catch_up_question_replaces_the_thread_prompt_not_the_cursor_row() {
        let data = session_with_threads(2);
        let reader = reader_for(&data);
        // Two one-row threads: the prompt is on row 5, below a blank row.
        assert_eq!(question_row(&reader, &data, 20), Some(5));
        let mut output = Vec::new();
        write_question(&mut output, Some(5), &catch_up_question("comp.test"), 80).unwrap();
        assert!(String::from_utf8(output)
            .unwrap()
            .starts_with("\u{1b}[6;1H\u{1b}[1G\u{1b}[2K"));

        let mut article = reader_for(&data);
        article.start_reading(&data).unwrap();
        assert_eq!(question_row(&article, &data, 20), None);
    }

    #[test]
    fn yes_catches_up_the_group_and_moves_to_the_next_from_every_origin() {
        for (origin, mut reader) in catch_up_origins(&thread_session()) {
            let mut data = thread_session();
            data.newsrc =
                crate::persistence::newsrc::NewsrcState::parse("comp.test: 1-3,11,40-60\n").state;
            assert_eq!(
                reader.answer_catch_up(&mut data, ConfirmOperation::Yes),
                Ok(CatchUpStep::Exit(ReaderExit::GroupRead)),
                "{origin}"
            );
            // reader_for gives the group a highest article number of 100.
            assert_eq!(data.newsrc.serialize(), "comp.test: 1-100\n", "{origin}");
        }
    }

    #[test]
    fn u_unsubscribes_from_either_article_prompt_and_moves_to_the_next_group() {
        let origins = catch_up_origins(&thread_session());
        for (origin, reader) in origins
            .into_iter()
            .filter(|(origin, _)| *origin != "threads")
        {
            assert_eq!(reader.screen(), ReaderScreen::Article, "{origin}");
            let mut data = thread_session();
            data.newsrc = crate::persistence::newsrc::NewsrcState::parse(
                "a.test: 1\ncomp.test: 1-5,7-10\nz.test: 2\n",
            )
            .state;
            let read_before: Vec<bool> = (1..=40)
                .map(|number| data.is_read("comp.test", number))
                .collect();
            assert_eq!(
                reader.unsubscribe(&mut data),
                Ok(ReaderExit::NextGroup),
                "{origin}"
            );
            assert_eq!(
                data.newsrc.serialize(),
                "a.test: 1\ncomp.test! 1-5,7-10\nz.test: 2\n",
                "{origin}"
            );
            let read_after: Vec<bool> = (1..=40)
                .map(|number| data.is_read("comp.test", number))
                .collect();
            assert_eq!(read_after, read_before, "{origin}");
        }
    }

    #[test]
    fn no_and_esc_return_to_the_prior_screen_without_marking_read() {
        let data = thread_session();
        for code in [KeyCode::Char('n'), KeyCode::Esc] {
            let answer = confirm_operation_for_key(key(code));
            for (origin, before) in catch_up_origins(&data) {
                let mut reader = before.clone();
                reader.begin_catch_up();
                let mut after = data.clone();
                assert_eq!(
                    reader.answer_catch_up(&mut after, answer),
                    Ok(CatchUpStep::Resume),
                    "{origin} {code:?}"
                );
                assert_eq!(reader.mode(), ReaderMode::Normal, "{origin}");
                assert_eq!(after, data, "{origin}");
                if origin == "threads" {
                    // Same page, same marks: the selector exactly as it was.
                    assert_eq!(reader, before);
                } else {
                    // Both article prompts go back to the end-of-article prompt.
                    assert_eq!(reader.screen(), ReaderScreen::Article);
                    assert_eq!(reader.selected_article_number(), Some(10));
                    assert!(reader.cached_article(10).is_some());
                    let (_, layout) = reader.article_view(&data, 10, 80).unwrap();
                    let last = layout.max_top(4);
                    assert!(last > 0);
                    assert_eq!(reader.article_top.min(last), last);
                }
            }
        }
    }

    #[test]
    fn other_keys_keep_the_catch_up_question_and_ctrl_c_quits() {
        let data = thread_session();
        for (origin, mut before) in catch_up_origins(&data) {
            before.begin_catch_up();
            for code in [
                KeyCode::Char('Y'),
                KeyCode::Char('N'),
                KeyCode::Char('q'),
                KeyCode::Char('c'),
                KeyCode::Char(' '),
                KeyCode::Enter,
            ] {
                let mut reader = before.clone();
                let mut after = data.clone();
                assert_eq!(
                    reader.answer_catch_up(&mut after, confirm_operation_for_key(key(code))),
                    Ok(CatchUpStep::Ask),
                    "{origin} {code:?}"
                );
                assert_eq!(reader, before);
                assert_eq!(after, data);
            }
            let mut reader = before.clone();
            let mut after = data.clone();
            let control_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
            assert_eq!(
                reader.answer_catch_up(&mut after, confirm_operation_for_key(control_c)),
                Ok(CatchUpStep::Exit(ReaderExit::QuitApplication))
            );
            assert_eq!(reader.mode(), ReaderMode::Normal);
            assert_eq!(after, data);
        }
    }

    #[test]
    fn catch_up_question_starts_on_every_origin_and_yes_ends_it() {
        let data = thread_session();
        for (origin, mut reader) in catch_up_origins(&data) {
            assert_eq!(reader.mode(), ReaderMode::Normal, "{origin}");
            reader.begin_catch_up();
            assert_eq!(reader.mode(), ReaderMode::CatchUpQuestion, "{origin}");
            let mut after = data.clone();
            assert_eq!(
                reader.answer_catch_up(&mut after, ConfirmOperation::Yes),
                Ok(CatchUpStep::Exit(ReaderExit::GroupRead)),
                "{origin}"
            );
            assert_eq!(reader.mode(), ReaderMode::Normal, "{origin}");
        }
    }

    #[test]
    fn underscore_waits_only_at_an_article_prompt() {
        let data = thread_session();
        let mut reader = reader_for(&data);
        assert_eq!(reader.begin_prefix(&data, 80, 24), None);
        assert_eq!(reader.mode(), ReaderMode::Normal);

        reader.start_reading(&data).unwrap();
        reader.set_current_article(10, decoded_body("body"));
        let prompt = reader.current_prompt(&data, 80, 24);
        assert!(prompt.is_some());
        assert_eq!(reader.begin_prefix(&data, 80, 24), prompt);
        assert_eq!(reader.mode(), ReaderMode::Prefix);
    }

    #[test]
    fn a_resize_keeps_the_question_or_prefix_waiting() {
        let data = thread_session();
        for (origin, mut reader) in catch_up_origins(&data) {
            reader.begin_catch_up();
            let pages = thread_pages(&reader.threads, &data, 6);
            reader.fit_thread_cursor(&pages);
            assert_eq!(reader.mode(), ReaderMode::CatchUpQuestion, "{origin}");
            if reader.screen() == ReaderScreen::Article {
                reader.mode = ReaderMode::Normal;
                assert!(reader.begin_prefix(&data, 80, 24).is_some());
                reader.fit_thread_cursor(&pages);
                assert_eq!(reader.mode(), ReaderMode::Prefix, "{origin}");
            }
        }
    }

    /// A run over three groups positioned at `index`.
    fn run_at(index: usize) -> ReadingRun {
        let mut run =
            ReadingRun::new(["a.test", "b.test", "c.test"].map(str::to_owned).to_vec()).unwrap();
        for _ in 0..index {
            assert!(run.step(RunMove::Next));
        }
        run
    }

    #[test]
    fn next_and_previous_move_through_the_run_or_return_to_the_selector() {
        use AfterGroup::{GroupSelector, QuitApplication, ReadGroup};
        let cases = [
            (0, ReaderExit::NextGroup, ReadGroup, "b.test"),
            (2, ReaderExit::NextGroup, GroupSelector, "c.test"),
            (0, ReaderExit::GroupRead, ReadGroup, "b.test"),
            (2, ReaderExit::GroupRead, GroupSelector, "c.test"),
            (1, ReaderExit::PreviousGroup, ReadGroup, "a.test"),
            (0, ReaderExit::PreviousGroup, GroupSelector, "a.test"),
            (1, ReaderExit::GroupSelector, GroupSelector, "b.test"),
            (1, ReaderExit::QuitApplication, QuitApplication, "b.test"),
        ];
        for (index, exit, expected, current) in cases {
            let mut run = run_at(index);
            assert_eq!(after_group(exit, &mut run), expected, "{index} {exit:?}");
            assert_eq!(run.current(), current, "{index} {exit:?}");
        }
    }

    /// Drives `c` and an answer through the same dispatch the reader loop
    /// uses, from each entry point.
    #[test]
    fn catch_up_journeys_from_each_entry_point() {
        let answer = |reader: &mut ReaderState, data: &mut SessionState, typed: char| {
            assert_eq!(
                operation_for_key(reader.screen(), typed_key('c')),
                ReaderOperation::CatchUp
            );
            reader
                .answer_catch_up(data, confirm_operation_for_key(typed_key(typed)))
                .unwrap()
        };
        for (origin, before) in catch_up_origins(&thread_session()) {
            // `y` in the middle of a run of three groups reads the next one;
            // in the last group it returns to the newsgroup selector.
            for (index, expected) in [(0, AfterGroup::ReadGroup), (2, AfterGroup::GroupSelector)] {
                let mut data = thread_session();
                let mut reader = before.clone();
                let CatchUpStep::Exit(exit) = answer(&mut reader, &mut data, 'y') else {
                    panic!("{origin}: y should leave the group");
                };
                assert_eq!(after_group(exit, &mut run_at(index)), expected, "{origin}");
                assert!([1, 10, 11, 12]
                    .iter()
                    .all(|n| data.is_read("comp.test", *n)));
            }

            let mut data = thread_session();
            let mut reader = before.clone();
            assert_eq!(answer(&mut reader, &mut data, 'x'), CatchUpStep::Ask);
            assert_eq!(answer(&mut reader, &mut data, 'n'), CatchUpStep::Resume);
            assert_eq!(reader.screen(), before.screen(), "{origin}");
            assert!(data.newsrc.entry("comp.test").is_none(), "{origin}");
        }
    }
    fn roots(reader: &ReaderState) -> Vec<u64> {
        reader
            .threads
            .rows
            .iter()
            .map(|row| row.root_article_number)
            .collect()
    }

    #[test]
    fn comma_catches_up_a_subtree_only_in_the_article_view() {
        assert_eq!(
            operation_for_key(ReaderScreen::Article, typed_key(',')),
            ReaderOperation::CatchUpSubtree
        );
        assert_eq!(
            operation_for_key(ReaderScreen::Threads, typed_key(',')),
            ReaderOperation::Ignore
        );
    }

    #[test]
    fn existing_reader_keys_keep_their_operations() {
        use ReaderOperation as Op;
        use ReaderScreen::{Article, Threads};
        let cases = [
            (Threads, key(KeyCode::Esc), Op::Quit),
            (Article, key(KeyCode::Esc), Op::Quit),
            (Threads, typed_key('q'), Op::ReturnToGroupSelector),
            (Article, typed_key('q'), Op::ReturnToGroupSelector),
            (Threads, typed_key('N'), Op::NextGroup),
            (Threads, typed_key('P'), Op::PreviousGroup),
            (Article, typed_key('N'), Op::Ignore),
            (Article, typed_key('u'), Op::Unsubscribe),
            (Threads, typed_key('u'), toggle_key('u')),
            (Article, typed_key('P'), Op::Ignore),
            (Threads, typed_key('n'), toggle_key('n')),
            (Threads, typed_key('p'), toggle_key('p')),
            (Threads, typed_key('c'), Op::CatchUp),
            (Article, typed_key('c'), Op::CatchUp),
            (Threads, typed_key('J'), Op::Junk),
            (Article, typed_key('J'), Op::Junk),
            (Threads, typed_key('j'), toggle_key('j')),
            (Article, typed_key('j'), Op::JunkArticle),
            (Threads, typed_key('>'), Op::NextPage),
            (Threads, typed_key('<'), Op::PreviousPage),
            (Threads, typed_key(' '), Op::StartSelectedThreads),
            (Threads, key(KeyCode::Enter), Op::StartThreads),
            (Article, key(KeyCode::Enter), Op::NextLine),
            (Threads, typed_key('a'), toggle_key('a')),
            (Article, typed_key(' '), Op::NextArticle),
            (Article, typed_key('n'), Op::NextUnreadArticle),
            (Article, typed_key('p'), Op::PreviousUnreadArticle),
            (Article, key(KeyCode::Backspace), Op::CloseArticle),
            (Article, typed_key('r'), Op::Redraw),
            (Article, typed_key('v'), Op::RestartArticle(HeaderMode::All)),
            (Article, typed_key('F'), Op::Followup),
            (Article, typed_key('f'), Op::UnquotedPost),
            (
                Article,
                typed_key('['),
                Op::ThreadMove(ThreadMotion::Parent),
            ),
            (
                Article,
                typed_key(']'),
                Op::ThreadMove(ThreadMotion::FirstChild),
            ),
            (
                Article,
                typed_key('('),
                Op::ThreadMove(ThreadMotion::PreviousSibling),
            ),
            (
                Article,
                typed_key(')'),
                Op::ThreadMove(ThreadMotion::NextSibling),
            ),
            (Article, typed_key('.'), Op::Ignore),
            (Article, typed_key('<'), Op::Ignore),
        ];
        for (screen, pressed, operation) in cases {
            assert_eq!(operation_for_key(screen, pressed), operation, "{pressed:?}");
        }
    }

    #[test]
    fn comma_on_a_leaf_marks_it_and_selects_the_next_unread_in_the_thread() {
        // 10 has replies 11 and 12; thread 1 follows.
        let mut data = SessionState::default();
        data.load_articles(
            "comp.test",
            [
                loaded_article(10, "root", None),
                loaded_article(11, "reply-1", Some("root")),
                loaded_article(12, "reply-2", Some("root")),
                loaded_article(1, "other", None),
            ],
        )
        .unwrap();
        let mut reader = reader_for(&data);
        reader.start_reading(&data).unwrap();
        assert!(reader.select_article(11));

        reader.catch_up_subtree(&mut data).unwrap();
        assert_eq!(reader.screen(), ReaderScreen::Article);
        assert_eq!(reader.selected_article_number(), Some(12));
        assert_eq!(reader.reading_thread_index, 0);
        assert_eq!(data.newsrc.serialize(), "comp.test! 11\n");
    }

    #[test]
    fn comma_marks_the_subtree_then_opens_the_next_thread_then_the_selector() {
        let mut data = thread_session();
        let mut reader = reader_for(&data);
        reader.start_reading(&data).unwrap();
        assert_eq!(reader.reading_threads, [10, 1]);
        assert!(reader.select_article(11));
        reader.set_current_article(11, decoded_body("a"));

        // 11 and its reply 12 are marked; the unread root 10 is earlier in
        // the thread, so, as with `n`, the next thread opens.
        reader.catch_up_subtree(&mut data).unwrap();
        assert_eq!(data.newsrc.serialize(), "comp.test! 11-12\n");
        assert!(!data.is_read("comp.test", 10));
        assert_eq!(reader.screen(), ReaderScreen::Article);
        assert_eq!(reader.reading_thread_index, 1);
        assert_eq!(reader.selected_article_number(), Some(1));
        // Presenting the next article, not `,`, marks it read.
        assert!(!data.is_read("comp.test", 1));

        // In the last thread, `,` returns to the selector, which drops the
        // thread now fully read and keeps the partly read one.
        reader.catch_up_subtree(&mut data).unwrap();
        assert_eq!(data.newsrc.serialize(), "comp.test! 1,11-12\n");
        assert_eq!(reader.screen(), ReaderScreen::Threads);
        assert!(reader.current_article.is_none());
        assert!(reader.reading_threads.is_empty());
        assert_eq!(roots(&reader), [10]);
        assert_eq!(reader.threads.rows[0].unread_count, 1);
    }

    #[test]
    fn capital_j_junks_on_every_reader_screen_and_j_is_a_row_letter_on_the_selector() {
        for screen in [ReaderScreen::Threads, ReaderScreen::Article] {
            assert_eq!(
                operation_for_key(screen, typed_key('J')),
                ReaderOperation::Junk
            );
        }
        // Matching is case-sensitive, so `j` letters a thread row and junks
        // only the current article on the article view.
        assert_eq!(
            operation_for_key(ReaderScreen::Threads, typed_key('j')),
            toggle_key('j')
        );
        assert_eq!(
            operation_for_key(ReaderScreen::Article, typed_key('j')),
            ReaderOperation::JunkArticle
        );
        // The eighth, ninth, and tenth rows are `i`, `j`, `k`.
        let data = session_with_threads(10);
        let mut reader = reader_for(&data);
        let pages = thread_pages(&reader.threads, &data, 20);
        assert_eq!(reader.toggle_letter('j', &pages[0]), Some((8, true)));
        assert_eq!(reader.toggle_letter('k', &pages[0]), Some((9, true)));
    }

    #[test]
    fn junking_while_reading_marks_the_whole_thread_and_opens_the_next() {
        let mut data = thread_session();
        // Already partly read: 11 was read in an earlier session.
        data.mark_article_read("comp.test", 11).unwrap();
        let mut reader = reader_for(&data);
        reader.marked_threads.extend([10, 1]);
        reader.start_reading(&data).unwrap();
        assert_eq!(reader.reading_threads, [10, 1]);
        reader.set_current_article(10, decoded_body("a\nb\nc"));
        // At the MORE prompt, part way through the first article.
        assert_eq!(reader.article_top, 0);

        reader.junk_current_thread(&mut data).unwrap();
        assert!([10, 11, 12].iter().all(|n| data.is_read("comp.test", *n)));
        assert!(!data.is_read("comp.test", 1));
        assert_eq!(reader.screen(), ReaderScreen::Article);
        assert_eq!(reader.selected_article_number(), Some(1));
        // The next article is fetched and presented (marking it read) by the
        // usual redraw path.
        assert!(reader.cached_article(1).is_none());
        assert_eq!(data.newsrc.serialize(), "comp.test! 10-12\n");
    }

    #[test]
    fn junking_the_last_thread_returns_to_the_selector_without_it() {
        let mut data = thread_session();
        let mut reader = reader_for(&data);
        reader.marked_threads.insert(10);
        reader.start_reading(&data).unwrap();
        reader.set_current_article(10, decoded_body("a"));
        // At the end-of-article prompt.
        reader.show_last_article_page();

        reader.junk_current_thread(&mut data).unwrap();
        assert_eq!(reader.screen(), ReaderScreen::Threads);
        assert!(reader.current_article.is_none());
        assert!(reader.reading_threads.is_empty());
        assert_eq!(roots(&reader), [1]);
        assert!(reader.marked_threads.is_empty());

        // Junking every thread from the article view leaves an empty list.
        reader.start_reading(&data).unwrap();
        assert_eq!(reader.selected_article_number(), Some(1));
        reader.junk_current_thread(&mut data).unwrap();
        assert_eq!(reader.screen(), ReaderScreen::Threads);
        assert!(reader.threads.rows.is_empty());
    }

    #[test]
    fn junking_marked_threads_removes_them_and_clamps_the_page() {
        let mut data = session_with_threads(5);
        let mut reader = reader_for(&data);
        let pages = thread_pages(&reader.threads, &data, 7);
        assert_eq!(pages.len(), 3);
        assert_eq!(roots(&reader), [5, 4, 3, 2, 1]);
        // Mark the threads on the last two pages, then junk from the last.
        reader.thread_cursor.next_page(pages.len());
        reader.toggle_letter('b', &pages[1]).unwrap();
        reader.thread_cursor.next_page(pages.len());
        reader.toggle_letter('a', &pages[2]).unwrap();
        assert_eq!(reader.marked_threads, BTreeSet::from([2, 1]));
        assert_eq!(reader.thread_cursor.page(), 2);

        assert_eq!(reader.junk_marked_threads(&mut data), Ok(true));
        assert_eq!(roots(&reader), [5, 4, 3]);
        assert!(reader.marked_threads.is_empty());
        assert!(data.is_read("comp.test", 1) && data.is_read("comp.test", 2));
        assert!(!data.is_read("comp.test", 3));
        assert_eq!(reader.screen(), ReaderScreen::Threads);
        let pages = thread_pages(&reader.threads, &data, 7);
        reader.fit_thread_cursor(&pages);
        assert_eq!(reader.thread_cursor.page(), 1);

        // Junking everything leaves an empty, still-renderable list.
        for (index, letter) in ['a', 'b'].into_iter().enumerate() {
            reader.toggle_letter(letter, &pages[0]).unwrap();
            assert_eq!(reader.marked_threads.len(), index + 1);
        }
        reader.toggle_letter('a', &pages[1]).unwrap();
        assert_eq!(reader.junk_marked_threads(&mut data), Ok(true));
        assert!(reader.threads.rows.is_empty());
        let pages = thread_pages(&reader.threads, &data, 7);
        reader.fit_thread_cursor(&pages);
        assert_eq!(reader.thread_cursor.page(), 0);
        let mut output = Vec::new();
        render_thread_list(
            &mut output,
            &reader.threads,
            &reader.marked_threads,
            reader.thread_cursor,
            &pages,
            "",
            80,
            7,
        )
        .unwrap();
        assert!(String::from_utf8(output).unwrap().contains("No threads"));
        assert_eq!(data.newsrc.serialize(), "comp.test! 1-5\n");
    }

    #[test]
    fn junking_with_no_marked_threads_changes_nothing() {
        let data = session_with_threads(5);
        let mut reader = reader_for(&data);
        reader.thread_cursor.next_page(3);
        let before = reader.clone();
        let mut after = data.clone();
        assert_eq!(reader.junk_marked_threads(&mut after), Ok(false));
        assert_eq!(reader, before);
        assert_eq!(after, data);
    }
}
