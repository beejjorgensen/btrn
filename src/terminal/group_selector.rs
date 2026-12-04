use crate::config::ServerStep;
use crate::nntp::active::ActiveGroupList;
use crate::persistence::newsrc::NewsrcState;
use crate::state::group_selector::{GroupOrder, GroupSelector, GroupSortKey, SubscriptionStatus};
use crate::state::selector_cursor::{SelectorCommand, SelectorCursor};
use crate::terminal::group_command::{
    self, CommandPrompt, CommandResults, CommandView, ConfirmOperation, PromptStep, ResultsStep,
};
use crate::terminal::selector::{self, StatusLine};
use crate::terminal::session::TerminalSession;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::queue;
use crossterm::terminal::{self, Clear, ClearType};
use std::collections::BTreeSet;
use std::io::{self, Write};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GroupSelectorOperation {
    Quit,
    /// A row's letter, `.`, Up or `[`, Down or `]`: toggle a row or move the
    /// cursor (see [`selector::selector_command_for_key`]).
    Select(SelectorCommand),
    NextPage,
    PreviousPage,
    /// Space: page forward, or on the last page start the marked groups
    /// (all groups when none are marked).
    StartSelectedGroups,
    /// Return: start the marked groups from any page; nothing when none are
    /// marked.
    StartMarkedGroups,
    /// `\`: replace the prompt with the `Cmd:` command prompt.
    OpenCommandPrompt,
    /// `O`: replace the prompt with the order question.
    OpenOrderPrompt,
    /// `R`: reverse the current order.
    ReverseOrder,
    /// Ctrl-N: switch to the next configured server.
    NextServer,
    /// Ctrl-P: switch to the previous configured server.
    PreviousServer,
    Ignore,
}

fn operation_for_key(key: KeyEvent) -> GroupSelectorOperation {
    if key.kind != KeyEventKind::Press {
        return GroupSelectorOperation::Ignore;
    }
    if crate::terminal::is_interrupt(&key) {
        return GroupSelectorOperation::Quit;
    }
    if crate::terminal::is_modified_character(&key) {
        // Other Ctrl or Alt characters must not act as the plain character,
        // such as a row's selection letter.
        return match key.code {
            KeyCode::Char('n') if key.modifiers == KeyModifiers::CONTROL => {
                GroupSelectorOperation::NextServer
            }
            KeyCode::Char('p') if key.modifiers == KeyModifiers::CONTROL => {
                GroupSelectorOperation::PreviousServer
            }
            _ => GroupSelectorOperation::Ignore,
        };
    }
    match key.code {
        KeyCode::Char('q') | KeyCode::Esc => GroupSelectorOperation::Quit,
        KeyCode::Char('>') => GroupSelectorOperation::NextPage,
        KeyCode::Char('<') => GroupSelectorOperation::PreviousPage,
        KeyCode::Char(' ') => GroupSelectorOperation::StartSelectedGroups,
        KeyCode::Enter => GroupSelectorOperation::StartMarkedGroups,
        KeyCode::Char('\\') => GroupSelectorOperation::OpenCommandPrompt,
        KeyCode::Char('O') => GroupSelectorOperation::OpenOrderPrompt,
        KeyCode::Char('R') => GroupSelectorOperation::ReverseOrder,
        code => selector::selector_command_for_key(code).map_or(
            GroupSelectorOperation::Ignore,
            GroupSelectorOperation::Select,
        ),
    }
}

/// The question shown in place of the selector prompt after `O`.
const ORDER_QUESTION: &str = "Order by Newsrc, Group name, or Count? [ngc]";

/// A key at the order question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OrderOperation {
    /// `n`, `g`, or `c`: use this key, forward.
    Choose(GroupSortKey),
    /// Esc: keep the order.
    Cancel,
    Quit,
    Ignore,
}

fn order_operation_for_key(key: KeyEvent) -> OrderOperation {
    if key.kind != KeyEventKind::Press {
        return OrderOperation::Ignore;
    }
    if crate::terminal::is_interrupt(&key) {
        return OrderOperation::Quit;
    }
    if crate::terminal::is_modified_character(&key) {
        return OrderOperation::Ignore;
    }
    match key.code {
        KeyCode::Char('n') => OrderOperation::Choose(GroupSortKey::Natural),
        KeyCode::Char('g') => OrderOperation::Choose(GroupSortKey::Subject),
        KeyCode::Char('c') => OrderOperation::Choose(GroupSortKey::Count),
        KeyCode::Esc => OrderOperation::Cancel,
        _ => OrderOperation::Ignore,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct GroupPage {
    entries: Vec<usize>,
    end_index: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct GroupSelectorScreen {
    groups: GroupSelector,
    cursor: SelectorCursor,
    order: GroupOrder,
    /// The current server's name, shown in the header; empty shows none.
    server: String,
    status: StatusLine,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SpaceAction {
    AdvancePage,
    StartGroups(Vec<String>),
}

impl GroupSelectorScreen {
    fn new(mut groups: GroupSelector, newsrc: &NewsrcState, order: GroupOrder) -> Self {
        groups.rows.retain(|row| {
            row.subscription == SubscriptionStatus::Subscribed && row.unread_count(newsrc) > 0
        });
        groups.sort(order, newsrc);
        Self {
            groups,
            cursor: SelectorCursor::default(),
            order,
            server: String::new(),
            status: StatusLine::default(),
        }
    }

    /// Shows `text` on the status line until the next key.
    fn set_status(&mut self, text: impl Into<String>) {
        self.status.set(text);
    }

    /// Clears the status line, returning whether the row needs erasing.
    fn clear_status(&mut self) -> bool {
        self.status.clear()
    }

    /// Shows the rows in `order`, with the cursor back on the first row.
    fn set_order(&mut self, order: GroupOrder, newsrc: &NewsrcState) {
        self.order = order;
        self.groups.sort(order, newsrc);
        self.cursor = SelectorCursor::default();
    }

    /// Applies `command` to `page`, the page shown. Returns the group index
    /// toggled and its new mark, if a row was toggled.
    fn apply_selector(
        &mut self,
        command: SelectorCommand,
        page: &GroupPage,
    ) -> Option<(usize, bool)> {
        let slot = self.cursor.apply(command, page.entries.len())?;
        let index = *page.entries.get(slot)?;
        Some((index, self.groups.toggle(index)?))
    }

    /// Keeps the cursor on a page and row that exist in `pages`.
    fn fit_cursor(&mut self, pages: &[GroupPage]) {
        let slots = pages
            .iter()
            .map(|page| page.entries.len())
            .collect::<Vec<_>>();
        self.cursor.fit(&slots);
    }

    /// The screen row of the cursor's letter on `page`, if it has one.
    fn cursor_row(&self, page: &GroupPage) -> Option<u16> {
        let index = *page.entries.get(self.cursor.slot())?;
        group_row_y(page, index)
    }

    fn groups_to_read(&self) -> Vec<String> {
        let marked = self.groups.marked_groups();
        if marked.is_empty() {
            self.groups
                .rows
                .iter()
                .map(|row| row.name.clone())
                .collect()
        } else {
            marked.into_iter().map(str::to_owned).collect()
        }
    }

    /// The marked groups in display order, or `None` when none are marked.
    fn start_marked(&self) -> Option<Vec<String>> {
        (!self.groups.marked_groups().is_empty()).then(|| self.groups_to_read())
    }

    fn start_or_advance(&mut self, page_count: usize) -> SpaceAction {
        if self.cursor.is_last_page(page_count) {
            SpaceAction::StartGroups(self.groups_to_read())
        } else {
            self.cursor.next_page(page_count);
            SpaceAction::AdvancePage
        }
    }
}

fn group_pages(groups: &GroupSelector, height: u16) -> Vec<GroupPage> {
    let capacity = selector::list_capacity(height).min(selector::SELECTION_LETTER_COUNT);
    if capacity == 0 {
        return vec![GroupPage {
            entries: Vec::new(),
            end_index: groups.rows.len(),
        }];
    }
    if groups.rows.is_empty() {
        return vec![GroupPage::default()];
    }
    (0..groups.rows.len())
        .step_by(capacity)
        .map(|start| {
            let end_index = (start + capacity).min(groups.rows.len());
            GroupPage {
                entries: (start..end_index).collect(),
                end_index,
            }
        })
        .collect()
}

/// The row of the `-- Select a newsgroup --` prompt: one blank row below
/// the list, or the row above the status line when the list fills the
/// screen.
fn prompt_row(screen: &GroupSelectorScreen, page: &GroupPage, height: u16) -> u16 {
    let placeholder = usize::from(screen.groups.rows.is_empty() && height > 5);
    let list_lines = page.entries.len() + placeholder;
    let row = 3usize
        .saturating_add(list_lines)
        .min(usize::from(selector::last_prompt_row(height)));
    u16::try_from(row).unwrap_or(u16::MAX)
}

/// [`prompt_row`] for the page currently shown at `height`.
fn current_prompt_row(screen: &mut GroupSelectorScreen, height: u16) -> u16 {
    let pages = group_pages(&screen.groups, height);
    screen.fit_cursor(&pages);
    let page = pages.get(screen.cursor.page()).cloned().unwrap_or_default();
    prompt_row(screen, &page, height)
}

/// What the newsgroup selector is waiting for.
enum Mode {
    Select,
    Command(CommandPrompt),
    Results(CommandResults),
    /// `Newsgroup <group> -- subscribe? [yn]` on the `Cmd:` line.
    ConfirmSubscribe(String),
    /// The order question after `O`.
    Order,
}

impl Mode {
    /// The text that replaces the selector prompt in this mode, if any.
    fn prompt_line(&self) -> Option<String> {
        match self {
            Self::Command(prompt) => Some(group_command::prompt_text(&prompt.input)),
            Self::ConfirmSubscribe(group) => Some(group_command::subscribe_question(group)),
            Self::Order => Some(ORDER_QUESTION.to_owned()),
            Self::Select | Self::Results(_) => None,
        }
    }
}

/// Why the newsgroup selector returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GroupSelectorExit {
    Quit,
    /// Read these groups in order.
    Read(Vec<String>),
    /// `y` at `\g group`: subscribe, then show the selector again.
    Subscribe(String),
    /// Ctrl-N or Ctrl-P: switch to the next or previous configured server,
    /// which is this one again when it is the only one.
    SwitchServer(ServerStep),
}

fn group_row_y(page: &GroupPage, group_index: usize) -> Option<u16> {
    page.entries
        .iter()
        .position(|index| *index == group_index)
        .and_then(|visible_index| u16::try_from(visible_index + 2).ok())
}

/// Shown on the `Cmd:` row while the full group list is fetched.
const LOADING_GROUP_LIST: &str = "Loading newsgroup list...";

/// Runs the newsgroup selector over `subscribed`, the active rows of the
/// subscribed groups. A command that needs every group (`l`) uses
/// `full_list`, calling `fetch_full_list` to fill it on first need; it stays
/// filled for later calls. A fetch failure ends the selector with an error.
///
/// `marks` names the marked groups. They are shown marked on entry, and the
/// marks shown are written back before the selector returns, so marks on
/// groups not yet read survive a reading run. `order` works the same way:
/// the groups are shown in it, and a changed order is written back.
///
/// `server` is the server's name, else its host, shown in the header.
/// `status`, if any, is shown on the status line until the first key.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_interactive_in_session(
    subscribed: &ActiveGroupList,
    full_list: &mut Option<ActiveGroupList>,
    fetch_full_list: impl FnMut() -> Result<ActiveGroupList, String>,
    newsrc: &NewsrcState,
    marks: &mut BTreeSet<String>,
    order: &mut GroupOrder,
    server: &str,
    status: Option<String>,
    terminal: &mut TerminalSession,
) -> io::Result<GroupSelectorExit> {
    let mut groups = GroupSelector::from_active(subscribed, newsrc);
    groups.restore_marks(marks);
    let mut screen = GroupSelectorScreen::new(groups, newsrc, *order);
    screen.server = server.to_owned();
    if let Some(status) = status {
        screen.set_status(status);
    }
    let exit = run_screen(
        &mut screen,
        Mode::Select,
        full_list,
        fetch_full_list,
        newsrc,
        terminal,
    );
    *marks = screen.groups.marked_names();
    *order = screen.order;
    exit
}

fn run_screen(
    screen: &mut GroupSelectorScreen,
    mut mode: Mode,
    full_list: &mut Option<ActiveGroupList>,
    mut fetch_full_list: impl FnMut() -> Result<ActiveGroupList, String>,
    newsrc: &NewsrcState,
    terminal: &mut TerminalSession,
) -> io::Result<GroupSelectorExit> {
    // Built from `full_list` the first time a command needs it.
    let mut all_groups: Option<GroupSelector> = None;
    let no_groups = GroupSelector::default();
    let mut redraw = true;
    loop {
        if redraw {
            let (width, height) = terminal::size()?;
            match &mut mode {
                Mode::Select | Mode::Command(_) | Mode::ConfirmSubscribe(_) | Mode::Order => {
                    let pages = group_pages(&screen.groups, height);
                    screen.fit_cursor(&pages);
                    render_group_list(&mut terminal.output, screen, newsrc, &pages, width, height)?;
                    if let Some(line) = mode.prompt_line() {
                        let row = current_prompt_row(screen, height);
                        group_command::render_line_at(&mut terminal.output, row, &line, width)?;
                    }
                }
                Mode::Results(results) => {
                    results.resize(height);
                    group_command::render_results_page(&mut terminal.output, results, None, width)?;
                }
            }
            redraw = false;
        }

        let key = match event::read()? {
            Event::Resize(_, _) => {
                redraw = true;
                continue;
            }
            Event::Key(key) => key,
            _ => continue,
        };
        if screen.clear_status() {
            let (width, height) = terminal::size()?;
            selector::erase_status(&mut terminal.output, width, height)?;
        }
        match &mut mode {
            Mode::Command(prompt) => {
                match prompt.apply(group_command::prompt_operation_for_key(key)) {
                    PromptStep::Editing => {
                        let (width, height) = terminal::size()?;
                        let row = current_prompt_row(screen, height);
                        group_command::render_line_at(
                            &mut terminal.output,
                            row,
                            &group_command::prompt_text(&prompt.input),
                            width,
                        )?;
                    }
                    PromptStep::Run(command) => {
                        let (width, height) = terminal::size()?;
                        let row = current_prompt_row(screen, height);
                        let groups = if command.needs_full_list() {
                            let list = match full_list {
                                Some(list) => list,
                                None => {
                                    group_command::render_line_at(
                                        &mut terminal.output,
                                        row,
                                        LOADING_GROUP_LIST,
                                        width,
                                    )?;
                                    full_list.insert(fetch_full_list().map_err(io::Error::other)?)
                                }
                            };
                            &*all_groups
                                .get_or_insert_with(|| GroupSelector::from_active(list, newsrc))
                        } else {
                            &no_groups
                        };
                        match group_command::run_command(&command, &prompt.input, groups, height) {
                            CommandView::Results(results) => {
                                group_command::render_results_page(
                                    &mut terminal.output,
                                    &results,
                                    Some(row),
                                    width,
                                )?;
                                mode = Mode::Results(results);
                            }
                            CommandView::ConfirmSubscribe(group) => {
                                group_command::render_line_at(
                                    &mut terminal.output,
                                    row,
                                    &group_command::subscribe_question(&group),
                                    width,
                                )?;
                                mode = Mode::ConfirmSubscribe(group);
                            }
                        }
                    }
                    PromptStep::Cancel => {
                        mode = Mode::Select;
                        redraw = true;
                    }
                    PromptStep::Quit => return Ok(GroupSelectorExit::Quit),
                }
                continue;
            }
            Mode::Results(results) => {
                match results.apply(group_command::results_operation_for_key(key)) {
                    ResultsStep::ShowNextPage => {
                        let (width, _) = terminal::size()?;
                        group_command::render_results_page(
                            &mut terminal.output,
                            results,
                            None,
                            width,
                        )?;
                    }
                    ResultsStep::ShowReturnPrompt => {
                        let (width, _) = terminal::size()?;
                        group_command::render_return_prompt(&mut terminal.output, width)?;
                    }
                    ResultsStep::BackToSelector => {
                        mode = Mode::Select;
                        redraw = true;
                    }
                    ResultsStep::Quit => return Ok(GroupSelectorExit::Quit),
                    ResultsStep::Nothing => {}
                }
                continue;
            }
            Mode::ConfirmSubscribe(group) => {
                match group_command::confirm_operation_for_key(key) {
                    ConfirmOperation::Yes => {
                        return Ok(GroupSelectorExit::Subscribe(std::mem::take(group)))
                    }
                    ConfirmOperation::No => {
                        mode = Mode::Select;
                        redraw = true;
                    }
                    ConfirmOperation::Quit => return Ok(GroupSelectorExit::Quit),
                    ConfirmOperation::Ignore => {}
                }
                continue;
            }
            Mode::Order => {
                match order_operation_for_key(key) {
                    OrderOperation::Choose(sort_key) => {
                        screen.set_order(GroupOrder::forward(sort_key), newsrc);
                        mode = Mode::Select;
                        redraw = true;
                    }
                    OrderOperation::Cancel => {
                        mode = Mode::Select;
                        redraw = true;
                    }
                    OrderOperation::Quit => return Ok(GroupSelectorExit::Quit),
                    OrderOperation::Ignore => {}
                }
                continue;
            }
            Mode::Select => {}
        }
        match operation_for_key(key) {
            GroupSelectorOperation::Quit => return Ok(GroupSelectorExit::Quit),
            GroupSelectorOperation::Select(command) => {
                let (_, height) = terminal::size()?;
                let pages = group_pages(&screen.groups, height);
                screen.fit_cursor(&pages);
                let page = pages.get(screen.cursor.page()).cloned().unwrap_or_default();
                let mark = screen
                    .apply_selector(command, &page)
                    .map(|(index, marked)| group_row_y(&page, index).map(|row| (row, marked)));
                match mark {
                    // The toggled row is off screen.
                    Some(None) => redraw = true,
                    mark => selector::show_selection(
                        &mut terminal.output,
                        mark.flatten(),
                        screen.cursor_row(&page),
                    )?,
                }
            }
            GroupSelectorOperation::NextPage => {
                let (_, height) = terminal::size()?;
                redraw = screen
                    .cursor
                    .next_page(group_pages(&screen.groups, height).len());
            }
            GroupSelectorOperation::PreviousPage => {
                redraw = screen.cursor.previous_page();
            }
            GroupSelectorOperation::StartSelectedGroups => {
                let (_, height) = terminal::size()?;
                let action = screen.start_or_advance(group_pages(&screen.groups, height).len());
                match action {
                    SpaceAction::AdvancePage => redraw = true,
                    SpaceAction::StartGroups(groups) => return Ok(GroupSelectorExit::Read(groups)),
                }
            }
            GroupSelectorOperation::StartMarkedGroups => {
                if let Some(groups) = screen.start_marked() {
                    return Ok(GroupSelectorExit::Read(groups));
                }
            }
            GroupSelectorOperation::OpenCommandPrompt => {
                let (width, height) = terminal::size()?;
                let row = current_prompt_row(screen, height);
                group_command::render_line_at(
                    &mut terminal.output,
                    row,
                    &group_command::prompt_text(""),
                    width,
                )?;
                mode = Mode::Command(CommandPrompt::default());
            }
            GroupSelectorOperation::OpenOrderPrompt => {
                let (width, height) = terminal::size()?;
                let row = current_prompt_row(screen, height);
                group_command::render_line_at(&mut terminal.output, row, ORDER_QUESTION, width)?;
                mode = Mode::Order;
            }
            GroupSelectorOperation::ReverseOrder => {
                screen.set_order(screen.order.reversed(), newsrc);
                redraw = true;
            }
            GroupSelectorOperation::NextServer => {
                return Ok(GroupSelectorExit::SwitchServer(ServerStep::Next))
            }
            GroupSelectorOperation::PreviousServer => {
                return Ok(GroupSelectorExit::SwitchServer(ServerStep::Previous))
            }
            GroupSelectorOperation::Ignore => {}
        }
    }
}

pub(crate) fn render_loading_threads(output: &mut impl Write, percent: usize) -> io::Result<()> {
    let (width, height) = terminal::size()?;
    queue!(
        output,
        Clear(ClearType::All),
        crossterm::cursor::MoveTo(0, height.saturating_sub(1))
    )?;
    selector::write_line(
        output,
        &format!("Loading threads {percent}%"),
        false,
        width,
        false,
    )?;
    output.flush()
}

/// Narrowest unread-count column: five digits fit beside the letter and
/// mark, with a space before the count until it reaches five digits.
const MIN_COUNT_WIDTH: usize = 5;

/// The width of the unread-count column: [`MIN_COUNT_WIDTH`], or the digits
/// of the largest count in the whole list if wider, so every group name
/// starts in the same column on every page.
fn count_width(groups: &GroupSelector, newsrc: &NewsrcState) -> usize {
    groups
        .rows
        .iter()
        .map(|row| row.unread_count(newsrc).to_string().len())
        .max()
        .unwrap_or(0)
        .max(MIN_COUNT_WIDTH)
}

fn render_group_list(
    output: &mut impl Write,
    screen: &GroupSelectorScreen,
    newsrc: &NewsrcState,
    pages: &[GroupPage],
    width: u16,
    height: u16,
) -> io::Result<()> {
    queue!(
        output,
        Clear(ClearType::All),
        crossterm::cursor::MoveTo(0, 0)
    )?;
    let page_index = screen.cursor.page().min(pages.len().saturating_sub(1));
    let page = pages.get(page_index).cloned().unwrap_or_default();
    let label = selector::page_label(
        page_index,
        pages.len(),
        page.end_index,
        screen.groups.rows.len(),
    );
    const TITLE: &str = "Newsgroups";
    selector::write_line(output, TITLE, false, width, true)?;
    // `write_line` replaces control characters in the server name.
    let server = if screen.server.is_empty() {
        String::new()
    } else {
        format!("  {}", screen.server)
    };
    selector::write_line(
        output,
        &format!("{server}       {} groups", screen.groups.rows.len()),
        true,
        // The rest of the row after the title, so the header never wraps
        // and pushes the rows below the marks and cursor.
        width.saturating_sub(TITLE.len() as u16),
        false,
    )?;
    if height > 1 {
        output.write_all(b"\r\n")?;
    }
    if screen.groups.rows.is_empty() && height > 5 {
        selector::write_line(output, "No newsgroups", true, width, false)?;
    }
    let count_width = count_width(&screen.groups, newsrc);
    for (visible_index, group_index) in page.entries.iter().enumerate() {
        let Some(row) = screen.groups.rows.get(*group_index) else {
            continue;
        };
        let letter = selector::selection_letter(visible_index).unwrap_or(' ');
        let unread = row.unread_count(newsrc);
        selector::write_line(
            output,
            &format!(
                "{letter}{}{unread:>count_width$} {}",
                if row.marked { "+" } else { " " },
                row.name
            ),
            true,
            width,
            false,
        )?;
    }
    if height > 0 {
        queue!(
            output,
            crossterm::cursor::MoveTo(0, prompt_row(screen, &page, height))
        )?;
        selector::write_line(
            output,
            &format!(
                "-- Select a newsgroup ({}) -- {label} --  < > / Space: page  q: quit",
                screen.order.label()
            ),
            false,
            width,
            true,
        )?;
    }
    selector::write_status(output, screen.status.text(), width, height)?;
    selector::place_cursor(output, screen.cursor_row(&page))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nntp::active::{ActiveGroup, PostingStatus};
    use crate::persistence::newsrc::{ArticleRange, NewsrcEntry};
    use crate::terminal::key;
    use crossterm::event::{KeyEvent, KeyModifiers};

    fn group(name: &str, first_article: u64, last_article: u64) -> ActiveGroup {
        ActiveGroup {
            name: name.to_owned(),
            first_article,
            last_article,
            posting_status: PostingStatus::Allowed,
        }
    }

    fn groups(count: usize) -> GroupSelector {
        let active = ActiveGroupList {
            groups: (0..count)
                .map(|index| group(&format!("group.{index:02}"), 1, 10))
                .collect(),
            invalid_lines: Vec::new(),
        };
        GroupSelector::from_active(&active, &subscribed_newsrc(count))
    }

    fn subscribed_newsrc(count: usize) -> NewsrcState {
        (0..count)
            .map(|index| {
                (
                    format!("group.{index:02}"),
                    NewsrcEntry {
                        subscribed: true,
                        read_ranges: Vec::new(),
                    },
                )
            })
            .collect()
    }

    fn screen(count: usize) -> GroupSelectorScreen {
        let newsrc = subscribed_newsrc(count);
        GroupSelectorScreen::new(groups(count), &newsrc, GroupOrder::default())
    }

    impl GroupSelectorScreen {
        /// Types `letter` on page `page`.
        fn toggle_letter(&mut self, letter: char, page: &GroupPage) -> Option<(usize, bool)> {
            let slot = selector::letter_slot(letter)?;
            self.apply_selector(SelectorCommand::Select(slot), page)
        }
    }

    /// The operation for typing `letter`.
    fn toggle_key(letter: char) -> GroupSelectorOperation {
        GroupSelectorOperation::Select(SelectorCommand::Select(
            selector::letter_slot(letter).unwrap(),
        ))
    }

    #[test]
    fn group_selector_keys_are_screen_specific_and_q_is_reserved() {
        assert_eq!(operation_for_key(key(KeyCode::Char('a'))), toggle_key('a'));
        assert_eq!(operation_for_key(key(KeyCode::Char('0'))), toggle_key('0'));
        assert_eq!(
            operation_for_key(KeyEvent::new(
                KeyCode::Char('c'),
                crossterm::event::KeyModifiers::CONTROL
            )),
            GroupSelectorOperation::Quit
        );
        assert_eq!(
            operation_for_key(key(KeyCode::Char('q'))),
            GroupSelectorOperation::Quit
        );
        assert_eq!(
            operation_for_key(key(KeyCode::Char('<'))),
            GroupSelectorOperation::PreviousPage
        );
        assert_eq!(
            operation_for_key(key(KeyCode::Right)),
            GroupSelectorOperation::Ignore
        );
        assert_eq!(
            operation_for_key(key(KeyCode::Char(' '))),
            GroupSelectorOperation::StartSelectedGroups
        );
        assert_eq!(
            operation_for_key(key(KeyCode::Enter)),
            GroupSelectorOperation::StartMarkedGroups
        );
        assert_eq!(
            operation_for_key(key(KeyCode::Char('>'))),
            GroupSelectorOperation::NextPage
        );
        assert_eq!(
            operation_for_key(key(KeyCode::Esc)),
            GroupSelectorOperation::Quit
        );
        assert_eq!(operation_for_key(key(KeyCode::Char('b'))), toggle_key('b'));
        // Uppercase letters select rows too, matched case-sensitively.
        assert_eq!(operation_for_key(key(KeyCode::Char('A'))), toggle_key('A'));
        assert_eq!(operation_for_key(key(KeyCode::Char('C'))), toggle_key('C'));
        // Thread-selector commands never select a group here either.
        for letter in ['c', 'J', 'N', 'P'] {
            assert_eq!(
                operation_for_key(key(KeyCode::Char(letter))),
                GroupSelectorOperation::Ignore,
                "{letter:?}"
            );
        }
        assert_eq!(
            operation_for_key(key(KeyCode::Char('O'))),
            GroupSelectorOperation::OpenOrderPrompt
        );
        assert_eq!(
            operation_for_key(key(KeyCode::Char('R'))),
            GroupSelectorOperation::ReverseOrder
        );
        let mut release = key(KeyCode::Char('a'));
        release.kind = crossterm::event::KeyEventKind::Release;
        assert_eq!(operation_for_key(release), GroupSelectorOperation::Ignore);
    }

    #[test]
    fn rendering_leaves_the_terminal_cursor_on_the_cursor_letter() {
        let newsrc = subscribed_newsrc(3);
        let mut screen = GroupSelectorScreen::new(groups(3), &newsrc, GroupOrder::default());
        let pages = group_pages(&screen.groups, 10);
        let render = |screen: &GroupSelectorScreen| {
            let mut output = Vec::new();
            render_group_list(&mut output, screen, &newsrc, &pages, 80, 10).unwrap();
            String::from_utf8(output).unwrap()
        };

        // On arrival the cursor is on `a`, the first list row.
        assert!(render(&screen).ends_with("\u{1b}[3;1H"));
        screen.apply_selector(SelectorCommand::Up, &pages[0]);
        assert_eq!(screen.cursor_row(&pages[0]), Some(4));
        assert!(render(&screen).ends_with("\u{1b}[5;1H"));

        // With no groups the cursor stays after the prompt.
        let empty =
            GroupSelectorScreen::new(GroupSelector::default(), &newsrc, GroupOrder::default());
        let pages = group_pages(&empty.groups, 10);
        let mut output = Vec::new();
        render_group_list(&mut output, &empty, &newsrc, &pages, 80, 10).unwrap();
        assert!(String::from_utf8(output)
            .unwrap()
            .ends_with("q: quit\u{1b}[0m\u{1b}[10;1H\u{1b}[2K"));
    }

    #[test]
    fn paging_and_resizing_keep_the_cursor_on_an_existing_row() {
        let mut screen = screen(6);
        let pages = group_pages(&screen.groups, 9);
        assert_eq!(pages.len(), 2);
        screen.apply_selector(SelectorCommand::Up, &pages[0]);
        assert_eq!(screen.cursor.slot(), 3);
        assert!(screen.cursor.next_page(pages.len()));
        assert_eq!((screen.cursor.page(), screen.cursor.slot()), (1, 0));
        screen.apply_selector(SelectorCommand::Down, &pages[1]);
        assert_eq!(screen.cursor.slot(), 1);

        // A taller terminal puts every group on one page.
        let pages = group_pages(&screen.groups, 20);
        screen.fit_cursor(&pages);
        assert_eq!((screen.cursor.page(), screen.cursor.slot()), (0, 1));
        assert_eq!(screen.cursor_row(&pages[0]), Some(3));
    }

    /// One session with five one-article threads in comp.test.
    fn thread_reader() -> (
        crate::state::SessionState,
        crate::terminal::reader::ReaderState,
    ) {
        use crate::model::article::{ArticleMetadata, MessageId};
        use crate::state::thread_list::ThreadList;
        use crate::state::{LoadedArticle, SessionState};
        let mut state = SessionState::default();
        state
            .load_articles(
                "comp.test",
                (1..=5).map(|number| LoadedArticle {
                    article_number: number,
                    metadata: ArticleMetadata {
                        message_id: MessageId::parse(format!("<t{number}>").as_bytes()),
                        references: Vec::new(),
                        in_reply_to: None,
                        from: None,
                        subject: None,
                        date: None,
                        issues: Vec::new(),
                    },
                }),
            )
            .unwrap();
        let threads = ThreadList::from_session(&state, "comp.test").unwrap();
        (
            state,
            crate::terminal::reader::ReaderState::new(threads, 5, 72),
        )
    }

    #[test]
    fn both_selectors_answer_the_same_keys_the_same_way() {
        use crate::terminal::reader::{self, ReaderOperation, ReaderScreen};
        use crate::terminal::thread_selector::thread_pages;
        let mut groups = screen(5);
        let group_page = group_pages(&groups.groups, 20).remove(0);
        let (state, mut threads) = thread_reader();
        let thread_page = thread_pages(&threads.threads, &state, 20).remove(0);
        assert_eq!(group_page.entries.len(), 5);
        assert_eq!(thread_page.entries.len(), 5);

        let keys = [
            KeyCode::Down,
            KeyCode::Down,
            KeyCode::Char('.'),
            KeyCode::Char('['),
            KeyCode::Up,
            KeyCode::Char('d'),
            KeyCode::Char(']'),
            KeyCode::Char('.'),
            KeyCode::Char('f'),
            KeyCode::Up,
            KeyCode::Up,
            KeyCode::Char('.'),
            KeyCode::Char('z'),
        ];
        let mut toggles = Vec::new();
        for code in keys {
            let GroupSelectorOperation::Select(command) = operation_for_key(key(code)) else {
                panic!("{code:?} is not a selector key on the newsgroup selector");
            };
            assert_eq!(
                reader::operation_for_key(ReaderScreen::Threads, key(code)),
                ReaderOperation::Select(command),
                "{code:?}"
            );
            let group_toggle = groups.apply_selector(command, &group_page);
            let thread_toggle = threads.apply_selector(command, &thread_page);
            assert_eq!(group_toggle, thread_toggle, "{code:?}");
            assert_eq!(groups.cursor, threads.thread_cursor(), "{code:?}");
            toggles.extend(group_toggle);
        }
        // `.` on `d`, then `d`; `.` on `f`, wrapping to `a`, then `F`; `.`
        // on `e` after Up wraps; `z` names no row on a five-row page.
        assert_eq!(
            toggles,
            [(2, true), (2, false), (4, true), (4, false), (3, true)]
        );
        assert_eq!(groups.cursor.slot(), 4);
    }

    #[test]
    fn group_pagination_reserves_header_footer_and_caps_selection_letters() {
        let groups = groups(30);
        let pages = group_pages(&groups, 9);

        assert_eq!(pages.len(), 8);
        assert_eq!(pages[0].entries, [0, 1, 2, 3]);
        assert_eq!(pages[0].end_index, 4);
        assert_eq!(pages[7].entries, [28, 29]);
        assert_eq!(group_row_y(&pages[0], 0), Some(2));
        assert_eq!(selector::selection_letter(23), Some('z'));
    }

    #[test]
    fn group_pages_leave_a_blank_row_before_the_footer() {
        let groups = groups(10);
        let pages = group_pages(&groups, 9);

        assert_eq!(pages[0].entries.len(), 4);
        assert_eq!(group_row_y(&pages[0], 3), Some(5));
    }

    #[test]
    fn toggles_visible_groups_and_reads_marked_names_in_display_order() {
        let mut screen = screen(5);
        let pages = group_pages(&screen.groups, 8);

        assert_eq!(screen.toggle_letter('b', &pages[0]), Some((1, true)));
        assert_eq!(screen.toggle_letter('a', &pages[0]), Some((0, true)));
        assert_eq!(
            screen.groups_to_read(),
            ["group.00".to_owned(), "group.01".to_owned()]
        );
        assert_eq!(screen.toggle_letter('q', &pages[0]), None);
        assert_eq!(screen.toggle_letter('c', &pages[0]), None);
        // The third row gets `d`, since `c` is skipped.
        assert_eq!(screen.toggle_letter('d', &pages[0]), Some((2, true)));
    }

    #[test]
    fn space_advances_until_last_page_then_starts_all_if_none_marked() {
        let mut screen = screen(6);
        let page_count = group_pages(&screen.groups, 6).len();

        for expected_page in 1..page_count {
            assert_eq!(
                screen.start_or_advance(page_count),
                SpaceAction::AdvancePage
            );
            assert_eq!(screen.cursor.page(), expected_page);
        }
        assert_eq!(
            screen.start_or_advance(page_count),
            SpaceAction::StartGroups((0..6).map(|index| format!("group.{index:02}")).collect())
        );
    }

    #[test]
    fn space_pages_past_marks_and_starts_marked_groups_on_the_last_page() {
        let mut screen = screen(6);
        let page_count = group_pages(&screen.groups, 6).len();
        assert!(page_count > 1);
        assert_eq!(
            screen.toggle_letter('a', &group_pages(&screen.groups, 6)[0]),
            Some((0, true))
        );

        for expected_page in 1..page_count {
            assert_eq!(
                screen.start_or_advance(page_count),
                SpaceAction::AdvancePage
            );
            assert_eq!(screen.cursor.page(), expected_page);
        }
        assert_eq!(
            screen.start_or_advance(page_count),
            SpaceAction::StartGroups(vec!["group.00".to_owned()])
        );
    }

    #[test]
    fn return_starts_marked_groups_from_any_page_and_ignores_no_marks() {
        let mut screen = screen(6);
        assert_eq!(screen.start_marked(), None);
        assert_eq!(screen.cursor.page(), 0);

        let pages = group_pages(&screen.groups, 7);
        assert_eq!(screen.toggle_letter('b', &pages[0]), Some((1, true)));
        assert_eq!(screen.toggle_letter('a', &pages[0]), Some((0, true)));
        assert_eq!(
            screen.start_marked(),
            Some(vec!["group.00".to_owned(), "group.01".to_owned()])
        );
        assert_eq!(screen.cursor.page(), 0);
    }

    #[test]
    fn group_screen_rendering_shares_inverse_headers_and_page_labels() {
        let newsrc = subscribed_newsrc(2);
        let screen = GroupSelectorScreen::new(groups(2), &newsrc, GroupOrder::default());
        let pages = group_pages(&screen.groups, 8);
        let mut output = Vec::new();

        render_group_list(&mut output, &screen, &newsrc, &pages, 80, 8).unwrap();
        let rendered = String::from_utf8(output).unwrap();

        assert!(rendered.contains("\u{1b}[7mNewsgroups\u{1b}[0m"));
        assert!(rendered.contains("2 groups\r\n\r\n"));
        assert!(rendered.contains("a    10 group.00"));
        assert!(rendered.contains("\u{1b}[6;1H"));
        assert!(rendered.contains("\u{1b}[7m-- Select a newsgroup"));
        assert!(rendered.contains("All"));
    }

    #[test]
    fn ctrl_n_and_ctrl_p_switch_servers_and_other_ctrl_letters_do_nothing() {
        let control = |letter| KeyEvent::new(KeyCode::Char(letter), KeyModifiers::CONTROL);
        assert_eq!(
            operation_for_key(control('n')),
            GroupSelectorOperation::NextServer
        );
        assert_eq!(
            operation_for_key(control('p')),
            GroupSelectorOperation::PreviousServer
        );
        assert_eq!(
            operation_for_key(control('a')),
            GroupSelectorOperation::Ignore
        );
        let alt = |letter| KeyEvent::new(KeyCode::Char(letter), KeyModifiers::ALT);
        assert_eq!(operation_for_key(alt('n')), GroupSelectorOperation::Ignore);
        assert_eq!(operation_for_key(alt('a')), GroupSelectorOperation::Ignore);
        assert_eq!(
            operation_for_key(control('c')),
            GroupSelectorOperation::Quit
        );
        // The plain letters are still selection letters.
        assert_eq!(operation_for_key(key(KeyCode::Char('n'))), toggle_key('n'));
        assert_eq!(operation_for_key(key(KeyCode::Char('p'))), toggle_key('p'));
        // Ctrl with a non-character key keeps its plain meaning.
        assert_eq!(
            operation_for_key(KeyEvent::new(KeyCode::Down, KeyModifiers::CONTROL)),
            operation_for_key(key(KeyCode::Down))
        );
    }

    #[test]
    fn a_status_shows_on_the_bottom_row_below_the_prompt() {
        let newsrc = subscribed_newsrc(4);
        let mut screen = GroupSelectorScreen::new(groups(4), &newsrc, GroupOrder::default());
        let pages = group_pages(&screen.groups, 8);
        screen.set_status("Could not switch to eternal: connection failed");
        let mut output = Vec::new();
        render_group_list(&mut output, &screen, &newsrc, &pages, 80, 8).unwrap();
        let rendered = String::from_utf8(output).unwrap();

        // The full page's prompt is on row 7, the status on row 8, and the
        // cursor goes back to the `a` row.
        assert_eq!(pages[0].entries.len(), 3);
        let (_, prompt) = rendered.split_once("\u{1b}[7;1H").unwrap();
        assert!(prompt.contains("-- Select a newsgroup"));
        assert!(rendered.ends_with(
            "\u{1b}[8;1H\u{1b}[2KCould not switch to eternal: connection failed\u{1b}[3;1H"
        ));

        assert!(screen.clear_status());
        assert!(!screen.clear_status());
        let mut output = Vec::new();
        render_group_list(&mut output, &screen, &newsrc, &pages, 80, 8).unwrap();
        assert!(String::from_utf8(output)
            .unwrap()
            .ends_with("\u{1b}[8;1H\u{1b}[2K\u{1b}[3;1H"));
    }

    #[test]
    fn header_names_the_server() {
        let newsrc = subscribed_newsrc(2);
        let mut screen = GroupSelectorScreen::new(groups(2), &newsrc, GroupOrder::default());
        screen.server = "eternal\x1b".to_owned();
        let pages = group_pages(&screen.groups, 8);
        let mut output = Vec::new();

        render_group_list(&mut output, &screen, &newsrc, &pages, 80, 8).unwrap();
        let rendered = String::from_utf8(output).unwrap();

        assert!(
            rendered.contains("\u{1b}[7mNewsgroups\u{1b}[0m  eternal\u{fffd}       2 groups\r\n")
        );
    }

    #[test]
    fn a_long_server_name_does_not_wrap_the_header() {
        let newsrc = subscribed_newsrc(2);
        let mut screen = GroupSelectorScreen::new(groups(2), &newsrc, GroupOrder::default());
        screen.server = "news.a-very-long-server-name.example".to_owned();
        let pages = group_pages(&screen.groups, 8);
        for width in [5, 10, 30] {
            let mut output = Vec::new();
            render_group_list(&mut output, &screen, &newsrc, &pages, width, 8).unwrap();
            let rendered = String::from_utf8(output).unwrap();
            let header = rendered.split("\r\n").next().unwrap();
            let text = header.replace("\u{1b}[7m", "").replace("\u{1b}[0m", "");
            let text = text.rsplit('H').next().unwrap();
            assert!(
                text.chars().count() <= usize::from(width),
                "{width}: {text:?}"
            );
        }
    }

    /// One subscribed, entirely unread group per count, named `n.<count>`.
    fn counted_screen(counts: &[u64]) -> (GroupSelectorScreen, NewsrcState) {
        let newsrc = counts
            .iter()
            .map(|count| {
                (
                    format!("n.{count}"),
                    NewsrcEntry {
                        subscribed: true,
                        read_ranges: Vec::new(),
                    },
                )
            })
            .collect::<NewsrcState>();
        let groups = GroupSelector::from_groups(
            &counts
                .iter()
                .map(|count| group(&format!("n.{count}"), 1, *count))
                .collect::<Vec<_>>(),
            &newsrc,
        );
        let screen = GroupSelectorScreen::new(groups, &newsrc, GroupOrder::default());
        (screen, newsrc)
    }

    /// The rendered group rows, keyed by group name.
    fn group_rows(screen: &GroupSelectorScreen, newsrc: &NewsrcState) -> Vec<String> {
        let pages = group_pages(&screen.groups, 20);
        let mut output = Vec::new();
        render_group_list(&mut output, screen, newsrc, &pages, 80, 20).unwrap();
        String::from_utf8(output)
            .unwrap()
            .split("\r\n")
            .filter(|line| line.contains(" n."))
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn group_names_line_up_for_counts_up_to_five_digits() {
        let (mut screen, newsrc) = counted_screen(&[1, 100, 2620, 12345]);
        screen.groups.toggle(2);
        assert_eq!(
            group_rows(&screen, &newsrc),
            [
                "a     1 n.1",
                "b   100 n.100",
                "d+ 2620 n.2620",
                "e 12345 n.12345",
            ]
        );
    }

    #[test]
    fn a_count_over_five_digits_widens_the_whole_column() {
        let (screen, newsrc) = counted_screen(&[1, 123456]);
        assert_eq!(count_width(&screen.groups, &newsrc), 6);
        assert_eq!(
            group_rows(&screen, &newsrc),
            ["a      1 n.1", "b 123456 n.123456"]
        );
        assert_eq!(count_width(&GroupSelector::default(), &newsrc), 5);
        let (small, newsrc) = counted_screen(&[3, 40]);
        assert_eq!(count_width(&small.groups, &newsrc), 5);
    }

    #[test]
    fn full_group_page_keeps_one_blank_row_before_the_prompt_above_the_status_line() {
        let newsrc = subscribed_newsrc(3);
        let screen = GroupSelectorScreen::new(groups(3), &newsrc, GroupOrder::default());
        let pages = group_pages(&screen.groups, 8);
        let mut output = Vec::new();

        render_group_list(&mut output, &screen, &newsrc, &pages, 80, 8).unwrap();
        let rendered = String::from_utf8(output).unwrap();

        // Rows 3-5 list groups, row 6 is blank, row 7 is the prompt, and
        // row 8 is the empty status line.
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].entries.len(), 3);
        assert_eq!(prompt_row(&screen, &pages[0], 8), 6);
        assert!(rendered.contains("\u{1b}[7;1H\u{1b}[7m-- Select a newsgroup"));
        assert!(rendered.contains("\u{1b}[8;1H\u{1b}[2K"));
    }

    #[test]
    fn screen_shows_only_subscribed_groups_with_estimated_unread_articles() {
        let active = ActiveGroupList {
            groups: vec![
                group("sub.unread", 1, 10),
                group("sub.read", 1, 10),
                group("untracked.unread", 1, 10),
            ],
            invalid_lines: Vec::new(),
        };
        let newsrc = NewsrcState::from_iter([
            (
                "sub.unread".to_owned(),
                NewsrcEntry {
                    subscribed: true,
                    read_ranges: vec![ArticleRange { first: 1, last: 9 }],
                },
            ),
            (
                "sub.read".to_owned(),
                NewsrcEntry {
                    subscribed: true,
                    read_ranges: vec![ArticleRange { first: 1, last: 10 }],
                },
            ),
        ]);
        let screen = GroupSelectorScreen::new(
            GroupSelector::from_active(&active, &newsrc),
            &newsrc,
            GroupOrder::default(),
        );

        assert_eq!(
            screen
                .groups
                .rows
                .iter()
                .map(|row| row.name.as_str())
                .collect::<Vec<_>>(),
            ["sub.unread"]
        );

        // Startup lists only the subscribed groups; the screen is the same.
        let mut subscribed = active.clone();
        crate::nntp::active::retain_named_groups(&mut subscribed, &newsrc.subscribed_groups());
        assert_eq!(subscribed.groups.len(), 2);
        assert_eq!(
            GroupSelectorScreen::new(
                GroupSelector::from_active(&subscribed, &newsrc),
                &newsrc,
                GroupOrder::default()
            ),
            screen
        );
    }

    /// Rows `group.00`..`group.03` with unread counts 4, 1, 3, 2, subscribed
    /// in the newsrc in the order 02, 00, 03, 01.
    fn ordered_screen() -> (GroupSelectorScreen, NewsrcState) {
        let newsrc =
            NewsrcState::parse("group.02: 1\ngroup.00: \ngroup.03: 1-2\ngroup.01: 1-3\n").state;
        let groups = GroupSelector::from_groups(
            &(0..4)
                .map(|index| group(&format!("group.{index:02}"), 1, 4))
                .collect::<Vec<_>>(),
            &newsrc,
        );
        let screen = GroupSelectorScreen::new(groups, &newsrc, GroupOrder::default());
        (screen, newsrc)
    }

    fn row_names(screen: &GroupSelectorScreen) -> Vec<&str> {
        screen
            .groups
            .rows
            .iter()
            .map(|row| row.name.as_str())
            .collect()
    }

    fn rendered_prompt(screen: &GroupSelectorScreen, newsrc: &NewsrcState) -> String {
        let pages = group_pages(&screen.groups, 20);
        let mut output = Vec::new();
        render_group_list(&mut output, screen, newsrc, &pages, 120, 20).unwrap();
        let rendered = String::from_utf8(output).unwrap();
        let start = rendered.find("-- Select").unwrap();
        rendered[start..].split(" -- ").next().unwrap().to_owned()
    }

    #[test]
    fn the_selector_starts_in_the_given_order_and_names_it_in_the_prompt() {
        let (screen, newsrc) = ordered_screen();
        assert_eq!(
            row_names(&screen),
            ["group.02", "group.00", "group.03", "group.01"]
        );
        assert_eq!(
            rendered_prompt(&screen, &newsrc),
            "-- Select a newsgroup (natural order)"
        );

        let groups = screen.groups.clone();
        let order = GroupOrder::forward(GroupSortKey::Count).reversed();
        let screen = GroupSelectorScreen::new(groups, &newsrc, order);
        assert_eq!(
            row_names(&screen),
            ["group.00", "group.02", "group.03", "group.01"]
        );
        assert_eq!(
            rendered_prompt(&screen, &newsrc),
            "-- Select a newsgroup (reverse count order)"
        );
    }

    #[test]
    fn o_and_r_change_only_the_display_order() {
        let (mut screen, newsrc) = ordered_screen();
        let before = newsrc.clone();
        let pages = group_pages(&screen.groups, 20);
        screen.apply_selector(SelectorCommand::Down, &pages[0]);
        screen.toggle_letter('b', &pages[0]);

        // `R` reverses natural order and puts the cursor back on the top row.
        screen.set_order(screen.order.reversed(), &newsrc);
        assert_eq!(
            row_names(&screen),
            ["group.01", "group.03", "group.00", "group.02"]
        );
        assert_eq!((screen.cursor.page(), screen.cursor.slot()), (0, 0));
        assert_eq!(
            rendered_prompt(&screen, &newsrc),
            "-- Select a newsgroup (reverse natural order)"
        );

        // Each `[ngc]` answer picks its key forward, clearing the reverse.
        for (letter, label, names) in [
            (
                'g',
                "subject order",
                ["group.00", "group.01", "group.02", "group.03"],
            ),
            (
                'c',
                "count order",
                ["group.01", "group.03", "group.02", "group.00"],
            ),
            (
                'n',
                "natural order",
                ["group.02", "group.00", "group.03", "group.01"],
            ),
        ] {
            screen.set_order(screen.order.reversed(), &newsrc);
            let OrderOperation::Choose(sort_key) =
                order_operation_for_key(key(KeyCode::Char(letter)))
            else {
                panic!("{letter:?} picks an order");
            };
            screen.set_order(GroupOrder::forward(sort_key), &newsrc);
            assert_eq!(row_names(&screen), names, "{letter:?}");
            assert_eq!(
                rendered_prompt(&screen, &newsrc),
                format!("-- Select a newsgroup ({label})")
            );
        }
        // The mark stays on its group, and the newsrc is untouched.
        assert_eq!(screen.groups.marked_groups(), ["group.00"]);
        assert_eq!(newsrc, before);
    }

    #[test]
    fn order_question_keys() {
        for modifiers in [KeyModifiers::CONTROL, KeyModifiers::ALT] {
            assert_eq!(
                order_operation_for_key(KeyEvent::new(KeyCode::Char('n'), modifiers)),
                OrderOperation::Ignore
            );
        }
        assert_eq!(
            order_operation_for_key(key(KeyCode::Esc)),
            OrderOperation::Cancel
        );
        assert_eq!(
            order_operation_for_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            OrderOperation::Quit
        );
        for code in [
            KeyCode::Char('N'),
            KeyCode::Char('G'),
            KeyCode::Char('q'),
            KeyCode::Char('x'),
            KeyCode::Enter,
        ] {
            assert_eq!(
                order_operation_for_key(key(code)),
                OrderOperation::Ignore,
                "{code:?}"
            );
        }
        let mut release = key(KeyCode::Char('n'));
        release.kind = crossterm::event::KeyEventKind::Release;
        assert_eq!(order_operation_for_key(release), OrderOperation::Ignore);
    }

    #[test]
    fn order_question_replaces_the_select_prompt_on_its_row() {
        let (mut screen, newsrc) = ordered_screen();
        let row = current_prompt_row(&mut screen, 20);
        assert_eq!(
            Mode::Order.prompt_line().as_deref(),
            Some("Order by Newsrc, Group name, or Count? [ngc]")
        );
        let pages = group_pages(&screen.groups, 20);
        let mut output = Vec::new();
        render_group_list(&mut output, &screen, &newsrc, &pages, 80, 20).unwrap();
        group_command::render_line_at(&mut output, row, &Mode::Order.prompt_line().unwrap(), 80)
            .unwrap();
        let rendered = String::from_utf8(output).unwrap();
        assert!(rendered.ends_with(&format!(
            "\u{1b}[{};1H\u{1b}[2KOrder by Newsrc, Group name, or Count? [ngc]",
            row + 1
        )));
    }

    #[test]
    fn backslash_opens_the_command_prompt() {
        assert_eq!(
            operation_for_key(key(KeyCode::Char('\\'))),
            GroupSelectorOperation::OpenCommandPrompt
        );
    }

    #[test]
    fn restored_marks_are_drawn_on_their_rows() {
        let newsrc = subscribed_newsrc(3);
        let mut groups = groups(3);
        groups.restore_marks(&BTreeSet::from(["group.01".to_owned()]));
        let screen = GroupSelectorScreen::new(groups, &newsrc, GroupOrder::default());
        let pages = group_pages(&screen.groups, 10);
        let mut output = Vec::new();
        render_group_list(&mut output, &screen, &newsrc, &pages, 80, 10).unwrap();
        let rendered = String::from_utf8(output).unwrap();
        let line = |name: &str| {
            rendered
                .split("\r\n")
                .find(|line| line.ends_with(name))
                .unwrap()
                .to_owned()
        };
        assert!(line("group.00").starts_with("a "), "{rendered:?}");
        assert!(line("group.01").starts_with("b+"), "{rendered:?}");
        assert!(line("group.02").starts_with("d "), "{rendered:?}");
    }

    #[test]
    fn command_prompt_replaces_the_select_prompt_on_its_row() {
        let newsrc = subscribed_newsrc(2);
        let mut screen = GroupSelectorScreen::new(groups(2), &newsrc, GroupOrder::default());
        assert_eq!(current_prompt_row(&mut screen, 8), 5);
        assert_eq!(current_prompt_row(&mut screen, 4), 3);

        let pages = group_pages(&screen.groups, 8);
        let mut output = Vec::new();
        render_group_list(&mut output, &screen, &newsrc, &pages, 80, 8).unwrap();
        group_command::render_line_at(&mut output, 5, &group_command::prompt_text("l ru"), 80)
            .unwrap();
        let rendered = String::from_utf8(output).unwrap();
        let (selector, prompt) = rendered.split_once("-- Select").unwrap();
        assert!(selector.ends_with("\u{1b}[6;1H\u{1b}[7m"));
        assert!(prompt.ends_with("\u{1b}[6;1H\u{1b}[2KCmd: l ru"));
    }

    #[test]
    fn cancelling_or_finishing_a_command_redraws_the_select_prompt() {
        let newsrc = subscribed_newsrc(2);
        let mut screen = GroupSelectorScreen::new(groups(2), &newsrc, GroupOrder::default());
        let row = current_prompt_row(&mut screen, 8);
        let pages = group_pages(&screen.groups, 8);
        let mut prompt = CommandPrompt::default();
        for character in "l 01".chars() {
            prompt.apply(group_command::prompt_operation_for_key(key(KeyCode::Char(
                character,
            ))));
        }
        let PromptStep::Run(command) =
            prompt.apply(group_command::prompt_operation_for_key(key(KeyCode::Enter)))
        else {
            panic!("l 01 should run");
        };
        let all = GroupSelector::from_groups(
            &[group("group.00", 1, 2), group("other.01", 1, 2)],
            &newsrc,
        );
        let CommandView::Results(mut results) =
            group_command::run_command(&command, &prompt.input, &all, 8)
        else {
            panic!("l shows results");
        };
        let mut output = Vec::new();
        group_command::render_results_page(&mut output, &results, Some(row), 80).unwrap();
        let rendered = String::from_utf8(output).unwrap();
        assert!(rendered.starts_with("\u{1b}[6;1H\u{1b}[JCmd: l 01\r\n\r\n"));
        assert!(rendered.contains("other.01"));
        assert!(!rendered.contains("group.00"));

        assert_eq!(
            results.apply(group_command::results_operation_for_key(key(
                KeyCode::Char(' ')
            ))),
            ResultsStep::BackToSelector
        );
        let mut output = Vec::new();
        render_group_list(&mut output, &screen, &newsrc, &pages, 80, 8).unwrap();
        let rendered = String::from_utf8(output).unwrap();
        assert!(rendered.starts_with("\u{1b}[2J"));
        assert!(rendered.contains("\u{1b}[7m-- Select a newsgroup"));
        assert!(!rendered.contains("Cmd:"));
    }

    #[test]
    fn g_command_asks_to_subscribe_on_the_cmd_line() {
        let newsrc = subscribed_newsrc(2);
        let mut screen = GroupSelectorScreen::new(groups(2), &newsrc, GroupOrder::default());
        let row = current_prompt_row(&mut screen, 8);
        let mut prompt = CommandPrompt::default();
        for character in "g example.news".chars() {
            prompt.apply(group_command::prompt_operation_for_key(key(KeyCode::Char(
                character,
            ))));
        }
        let PromptStep::Run(command) =
            prompt.apply(group_command::prompt_operation_for_key(key(KeyCode::Enter)))
        else {
            panic!("g example.news should run");
        };
        let CommandView::ConfirmSubscribe(group) =
            group_command::run_command(&command, &prompt.input, &screen.groups, 8)
        else {
            panic!("g asks for confirmation");
        };
        let mode = Mode::ConfirmSubscribe(group);
        assert_eq!(
            mode.prompt_line().as_deref(),
            Some("Newsgroup example.news -- subscribe? [yn]")
        );

        let pages = group_pages(&screen.groups, 8);
        let mut output = Vec::new();
        render_group_list(&mut output, &screen, &newsrc, &pages, 80, 8).unwrap();
        group_command::render_line_at(&mut output, row, &mode.prompt_line().unwrap(), 80).unwrap();
        let rendered = String::from_utf8(output).unwrap();
        assert!(rendered.ends_with("\u{1b}[6;1H\u{1b}[2KNewsgroup example.news -- subscribe? [yn]"));
        assert_eq!(Mode::Select.prompt_line(), None);
    }

    #[test]
    fn subscribed_group_appears_in_the_selector_after_saving() {
        let active = ActiveGroupList {
            groups: vec![group("example.news", 1, 10), group("sub.news", 1, 10)],
            invalid_lines: Vec::new(),
        };
        let mut newsrc = NewsrcState::parse("example.news! 1-3\nsub.news: \n").state;
        let names = |newsrc: &NewsrcState| {
            GroupSelectorScreen::new(
                GroupSelector::from_active(&active, newsrc),
                newsrc,
                GroupOrder::default(),
            )
            .groups
            .rows
            .into_iter()
            .map(|row| row.name)
            .collect::<Vec<_>>()
        };
        assert_eq!(names(&newsrc), ["sub.news"]);

        let directory = std::env::temp_dir().join(format!(
            "btrn-selector-subscribe-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let path = directory.join("newsrc");
        assert!(newsrc.subscribe_and_save("example.news", &path).unwrap());
        let saved = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_dir_all(&directory).unwrap();

        assert_eq!(saved, "example.news: 1-3\nsub.news: \n");
        assert_eq!(names(&newsrc), ["example.news", "sub.news"]);
        let screen = GroupSelectorScreen::new(
            GroupSelector::from_active(&active, &newsrc),
            &newsrc,
            GroupOrder::default(),
        );
        assert_eq!(
            crate::state::group_selector::unread_count(1, 10, &newsrc, "example.news"),
            7
        );
        assert_eq!(
            screen.groups.rows[0].subscription,
            SubscriptionStatus::Subscribed
        );
    }

    #[test]
    fn letters_and_digits_select_group_rows_after_command_letters_are_skipped() {
        let mut screen = screen(57);
        let pages = group_pages(&screen.groups, 70);

        // 55 letters fit on a page, so the 56th group starts the next page.
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].entries.len(), 55);
        assert_eq!(pages[1].entries, [55, 56]);
        let rendered: Vec<Option<char>> = (0..pages[0].entries.len())
            .map(selector::selection_letter)
            .collect();
        assert!(rendered.iter().all(Option::is_some));
        for command in ['c', 'q', 'J', 'N', 'O', 'P', 'R'] {
            assert!(!rendered.contains(&Some(command)), "{command}");
        }

        assert_eq!(screen.toggle_letter('J', &pages[0]), None);
        assert_eq!(screen.toggle_letter('j', &pages[0]), Some((8, true)));
        assert_eq!(screen.toggle_letter('0', &pages[0]), Some((24, true)));
        assert_eq!(screen.toggle_letter('9', &pages[0]), Some((33, true)));
        assert_eq!(screen.toggle_letter('A', &pages[0]), Some((34, true)));
        assert_eq!(screen.toggle_letter('Z', &pages[0]), Some((54, true)));
        assert_eq!(screen.toggle_letter('b', &pages[1]), Some((56, true)));
        assert_eq!(screen.groups.rows[24].name, "group.24");
        assert_eq!(screen.groups.rows[54].name, "group.54");
    }
}
