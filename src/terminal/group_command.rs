//! The newsgroup selector's `\` command prompt and the paged output of its
//! commands. Key translation, prompt editing, pagination, and paging state are
//! plain functions; the renderers only write to the given output.

use crate::state::group_command::{
    parse_group_command, unsubscribed_matching, GroupCommand, ParsedCommand,
};
use crate::state::group_selector::GroupSelector;
use crate::terminal::selector;
use crossterm::cursor::MoveTo;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::queue;
use crossterm::terminal::{Clear, ClearType};
use std::io::{self, Write};
use std::ops::Range;

const PROMPT: &str = "Cmd: ";
const CONTINUE_PROMPT: &str = "[Type space to continue]";
const RETURN_PROMPT: &str = "[Type space to return]";
/// `Cmd:` line, blank line, and title line at the top of the first page.
const FIRST_PAGE_HEADER_ROWS: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CommandPromptOperation {
    Type(char),
    Backspace,
    /// Return: run the typed command.
    Submit,
    /// `Esc`: back to the selector prompt.
    Cancel,
    /// Ctrl-C: exit the program.
    Quit,
    Ignore,
}

pub(crate) fn prompt_operation_for_key(key: KeyEvent) -> CommandPromptOperation {
    if key.kind != KeyEventKind::Press {
        return CommandPromptOperation::Ignore;
    }
    if crate::terminal::is_interrupt(&key) {
        return CommandPromptOperation::Quit;
    }
    if key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
    {
        return CommandPromptOperation::Ignore;
    }
    match key.code {
        KeyCode::Enter => CommandPromptOperation::Submit,
        KeyCode::Esc => CommandPromptOperation::Cancel,
        KeyCode::Backspace => CommandPromptOperation::Backspace,
        KeyCode::Char(character) if !character.is_control() => {
            CommandPromptOperation::Type(character)
        }
        _ => CommandPromptOperation::Ignore,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConfirmOperation {
    /// `y`: go ahead.
    Yes,
    /// `n` or `Esc`: change nothing.
    No,
    /// Ctrl-C: exit the program.
    Quit,
    Ignore,
}

/// Keys at a `[yn]` question; like the posting `[ynq]` prompt, letters are
/// case-sensitive and every other key is ignored.
pub(crate) fn confirm_operation_for_key(key: KeyEvent) -> ConfirmOperation {
    if key.kind != KeyEventKind::Press {
        return ConfirmOperation::Ignore;
    }
    if crate::terminal::is_interrupt(&key) {
        return ConfirmOperation::Quit;
    }
    if key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
    {
        return ConfirmOperation::Ignore;
    }
    match key.code {
        KeyCode::Char('y') => ConfirmOperation::Yes,
        KeyCode::Char('n') | KeyCode::Esc => ConfirmOperation::No,
        _ => ConfirmOperation::Ignore,
    }
}

/// The question that replaces the `Cmd:` line after `g group`.
pub(crate) fn subscribe_question(group: &str) -> String {
    format!("Newsgroup {group} -- subscribe? [yn]")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResultsOperation {
    /// Space: next page, or back to the selector at `[Type space to return]`.
    Advance,
    /// `q` or `Esc`: skip the remaining pages.
    SkipToEnd,
    /// Ctrl-C: exit the program.
    Quit,
    Ignore,
}

pub(crate) fn results_operation_for_key(key: KeyEvent) -> ResultsOperation {
    if key.kind != KeyEventKind::Press {
        return ResultsOperation::Ignore;
    }
    if crate::terminal::is_interrupt(&key) {
        return ResultsOperation::Quit;
    }
    if crate::terminal::is_modified_character(&key) {
        return ResultsOperation::Ignore;
    }
    match key.code {
        KeyCode::Char(' ') => ResultsOperation::Advance,
        KeyCode::Char('q') | KeyCode::Esc => ResultsOperation::SkipToEnd,
        _ => ResultsOperation::Ignore,
    }
}

/// The text typed so far at the `Cmd:` prompt.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct CommandPrompt {
    pub(crate) input: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PromptStep {
    /// The input changed or nothing happened; keep reading keys.
    Editing,
    Run(GroupCommand),
    /// Back to the selector prompt: `Esc`, or Return on empty input or an
    /// unknown command.
    Cancel,
    Quit,
}

impl CommandPrompt {
    pub(crate) fn apply(&mut self, operation: CommandPromptOperation) -> PromptStep {
        match operation {
            CommandPromptOperation::Type(character) => {
                self.input.push(character);
                PromptStep::Editing
            }
            CommandPromptOperation::Backspace => {
                self.input.pop();
                PromptStep::Editing
            }
            CommandPromptOperation::Submit => match parse_group_command(&self.input) {
                ParsedCommand::Command(command) => PromptStep::Run(command),
                ParsedCommand::Empty | ParsedCommand::Unknown => PromptStep::Cancel,
            },
            CommandPromptOperation::Cancel => PromptStep::Cancel,
            CommandPromptOperation::Quit => PromptStep::Quit,
            CommandPromptOperation::Ignore => PromptStep::Editing,
        }
    }
}

/// Splits `count` result rows into pages for a terminal `height` rows tall.
///
/// The first page also holds the `Cmd:` line, a blank line, and the title. A
/// page ending in `[Type space to continue]` needs one row for it; the final
/// page needs two, for a blank line and `[Type space to return]`. Each page
/// holds at least one row, and the final page is never empty unless there are
/// no results at all.
pub(crate) fn result_pages(count: usize, height: u16) -> Vec<Range<usize>> {
    let height = usize::from(height);
    let mut pages = Vec::new();
    let mut start = 0;
    loop {
        let header = if pages.is_empty() {
            FIRST_PAGE_HEADER_ROWS
        } else {
            0
        };
        let capacity = |prompt_rows: usize| height.saturating_sub(header + prompt_rows).max(1);
        let remaining = count - start;
        if remaining <= capacity(2) {
            pages.push(start..count);
            return pages;
        }
        let take = capacity(1).min(remaining - 1);
        pages.push(start..start + take);
        start += take;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ResultsStep {
    ShowNextPage,
    /// Replace `[Type space to continue]` with `[Type space to return]`.
    ShowReturnPrompt,
    BackToSelector,
    Quit,
    Nothing,
}

/// Paged output of a command, with the position of the page being shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CommandResults {
    echo: String,
    title: &'static str,
    lines: Vec<String>,
    pages: Vec<Range<usize>>,
    page_index: usize,
    /// Whether the page shown ends in `[Type space to return]`.
    at_return: bool,
}

impl CommandResults {
    fn new(echo: &str, title: &'static str, lines: Vec<String>, height: u16) -> Self {
        let pages = result_pages(lines.len(), height);
        Self {
            echo: echo.to_owned(),
            title,
            lines,
            at_return: pages.len() == 1,
            pages,
            page_index: 0,
        }
    }

    pub(crate) fn apply(&mut self, operation: ResultsOperation) -> ResultsStep {
        match operation {
            ResultsOperation::Advance if self.at_return => ResultsStep::BackToSelector,
            ResultsOperation::Advance => {
                self.page_index += 1;
                self.at_return = self.page_index + 1 >= self.pages.len();
                ResultsStep::ShowNextPage
            }
            ResultsOperation::SkipToEnd if self.at_return => ResultsStep::Nothing,
            ResultsOperation::SkipToEnd => {
                self.at_return = true;
                ResultsStep::ShowReturnPrompt
            }
            ResultsOperation::Quit => ResultsStep::Quit,
            ResultsOperation::Ignore => ResultsStep::Nothing,
        }
    }

    /// Repaginates for a new terminal height, keeping the first row shown.
    pub(crate) fn resize(&mut self, height: u16) {
        let first = self.pages.get(self.page_index).map_or(0, |page| page.start);
        self.pages = result_pages(self.lines.len(), height);
        self.page_index = self
            .pages
            .iter()
            .position(|page| page.contains(&first))
            .unwrap_or(self.pages.len() - 1);
        if self.page_index + 1 == self.pages.len() {
            self.at_return = true;
        }
    }

    fn page_lines(&self) -> &[String] {
        self.pages
            .get(self.page_index)
            .and_then(|page| self.lines.get(page.clone()))
            .unwrap_or_default()
    }
}

/// What the screen shows after a command is entered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CommandView {
    /// Paged output.
    Results(CommandResults),
    /// The `subscribe? [yn]` question for this group, on the `Cmd:` line.
    ConfirmSubscribe(String),
}

/// Runs a parsed command. `echo` is the line as typed, shown after `Cmd:`.
pub(crate) fn run_command(
    command: &GroupCommand,
    echo: &str,
    groups: &GroupSelector,
    height: u16,
) -> CommandView {
    match command {
        GroupCommand::ListUnsubscribed { pattern } => CommandView::Results(CommandResults::new(
            echo,
            "Unsubscribed newsgroups:",
            unsubscribed_matching(groups, pattern)
                .into_iter()
                .map(str::to_owned)
                .collect(),
            height,
        )),
        GroupCommand::Subscribe { group } => CommandView::ConfirmSubscribe(group.clone()),
    }
}

/// The `Cmd:` line for the text typed so far.
pub(crate) fn prompt_text(input: &str) -> String {
    format!("{PROMPT}{input}")
}

/// Replaces `row` with plain `text`, leaving the cursor after it. Used for
/// the `Cmd:` prompt and the questions that replace it.
pub(crate) fn render_line_at(
    output: &mut impl Write,
    row: u16,
    text: &str,
    width: u16,
) -> io::Result<()> {
    queue!(output, MoveTo(0, row), Clear(ClearType::CurrentLine))?;
    selector::write_line(output, text, false, width, false)?;
    output.flush()
}

/// Draws the current page. With `start_row`, the first page is drawn in
/// place from that row, over the `Cmd:` prompt; otherwise the screen is
/// cleared first. Output scrolls the terminal when it runs past the bottom.
pub(crate) fn render_results_page(
    output: &mut impl Write,
    results: &CommandResults,
    start_row: Option<u16>,
    width: u16,
) -> io::Result<()> {
    match start_row {
        Some(row) => queue!(output, MoveTo(0, row), Clear(ClearType::FromCursorDown))?,
        None => queue!(output, Clear(ClearType::All), MoveTo(0, 0))?,
    }
    if results.page_index == 0 {
        selector::write_line(
            output,
            &format!("{PROMPT}{}", results.echo),
            true,
            width,
            false,
        )?;
        output.write_all(b"\r\n")?;
        selector::write_line(output, results.title, false, width, true)?;
        output.write_all(b"\r\n")?;
    }
    for line in results.page_lines() {
        selector::write_line(output, line, true, width, false)?;
    }
    if results.at_return {
        output.write_all(b"\r\n")?;
        selector::write_line(output, RETURN_PROMPT, false, width, true)?;
    } else {
        selector::write_line(output, CONTINUE_PROMPT, false, width, true)?;
    }
    output.flush()
}

/// Replaces the `[Type space to continue]` line the cursor is on with a
/// blank line and `[Type space to return]`.
pub(crate) fn render_return_prompt(output: &mut impl Write, width: u16) -> io::Result<()> {
    output.write_all(b"\r")?;
    queue!(output, Clear(ClearType::CurrentLine))?;
    output.write_all(b"\r\n")?;
    selector::write_line(output, RETURN_PROMPT, false, width, true)?;
    output.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nntp::active::{ActiveGroup, PostingStatus};
    use crate::persistence::newsrc::NewsrcState;

    const INVERSE: &str = "\u{1b}[7m";
    const RESET: &str = "\u{1b}[0m";

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn results(count: usize, height: u16) -> CommandResults {
        CommandResults::new(
            "l rust",
            "Unsubscribed newsgroups:",
            (0..count)
                .map(|index| format!("group.{index:02}"))
                .collect(),
            height,
        )
    }

    fn rendered(results: &CommandResults, start_row: Option<u16>) -> String {
        let mut output = Vec::new();
        render_results_page(&mut output, results, start_row, 80).unwrap();
        String::from_utf8(output).unwrap()
    }

    fn type_keys(prompt: &mut CommandPrompt, text: &str) {
        for character in text.chars() {
            assert_eq!(
                prompt.apply(prompt_operation_for_key(key(KeyCode::Char(character)))),
                PromptStep::Editing
            );
        }
    }

    #[test]
    fn prompt_keys_map_to_editing_operations() {
        assert_eq!(
            prompt_operation_for_key(key(KeyCode::Enter)),
            CommandPromptOperation::Submit
        );
        assert_eq!(
            prompt_operation_for_key(key(KeyCode::Esc)),
            CommandPromptOperation::Cancel
        );
        assert_eq!(
            prompt_operation_for_key(key(KeyCode::Backspace)),
            CommandPromptOperation::Backspace
        );
        assert_eq!(
            prompt_operation_for_key(key(KeyCode::Char('q'))),
            CommandPromptOperation::Type('q')
        );
        assert_eq!(
            prompt_operation_for_key(key(KeyCode::Char(' '))),
            CommandPromptOperation::Type(' ')
        );
        assert_eq!(
            prompt_operation_for_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            CommandPromptOperation::Quit
        );
        assert_eq!(
            prompt_operation_for_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::ALT)),
            CommandPromptOperation::Ignore
        );
        assert_eq!(
            prompt_operation_for_key(key(KeyCode::Left)),
            CommandPromptOperation::Ignore
        );
    }

    #[test]
    fn results_keys_map_to_paging_operations() {
        assert_eq!(
            results_operation_for_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::ALT)),
            ResultsOperation::Ignore
        );
        assert_eq!(
            results_operation_for_key(key(KeyCode::Char(' '))),
            ResultsOperation::Advance
        );
        assert_eq!(
            results_operation_for_key(key(KeyCode::Char('q'))),
            ResultsOperation::SkipToEnd
        );
        assert_eq!(
            results_operation_for_key(key(KeyCode::Esc)),
            ResultsOperation::SkipToEnd
        );
        assert_eq!(
            results_operation_for_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            ResultsOperation::Quit
        );
        assert_eq!(
            results_operation_for_key(key(KeyCode::Enter)),
            ResultsOperation::Ignore
        );
    }

    #[test]
    fn return_or_escape_with_empty_or_partial_input_cancels() {
        let mut prompt = CommandPrompt::default();
        assert_eq!(
            prompt.apply(CommandPromptOperation::Submit),
            PromptStep::Cancel
        );

        let mut prompt = CommandPrompt::default();
        assert_eq!(
            prompt.apply(CommandPromptOperation::Cancel),
            PromptStep::Cancel
        );

        let mut prompt = CommandPrompt::default();
        type_keys(&mut prompt, "l ru");
        assert_eq!(
            prompt.apply(CommandPromptOperation::Cancel),
            PromptStep::Cancel
        );

        let mut prompt = CommandPrompt::default();
        type_keys(&mut prompt, "x");
        assert_eq!(
            prompt.apply(CommandPromptOperation::Submit),
            PromptStep::Cancel
        );
    }

    #[test]
    fn backspace_edits_and_is_harmless_on_empty_input() {
        let mut prompt = CommandPrompt::default();
        assert_eq!(
            prompt.apply(CommandPromptOperation::Backspace),
            PromptStep::Editing
        );
        assert_eq!(prompt.input, "");
        type_keys(&mut prompt, "l rusx");
        prompt.apply(CommandPromptOperation::Backspace);
        type_keys(&mut prompt, "t");
        assert_eq!(prompt.input, "l rust");
        assert_eq!(
            prompt.apply(CommandPromptOperation::Submit),
            PromptStep::Run(GroupCommand::ListUnsubscribed {
                pattern: "rust".to_owned()
            })
        );
    }

    #[test]
    fn single_page_fits_exactly_and_one_more_row_adds_a_page() {
        // Height 10: page one holds 5 rows before the blank and return prompt.
        assert_eq!(result_pages(5, 10), [0..5]);
        assert_eq!(result_pages(6, 10), [0..5, 5..6]);
        // A full continue page (6 rows) would leave an empty final page.
        assert_eq!(result_pages(7, 10), [0..6, 6..7]);
    }

    #[test]
    fn later_pages_have_no_header_and_fill_the_screen() {
        // Height 10: first continue page 6 rows, later continue 9, final 8.
        assert_eq!(result_pages(14, 10), [0..6, 6..14]);
        assert_eq!(result_pages(15, 10), [0..6, 6..14, 14..15]);
        assert_eq!(result_pages(23, 10), [0..6, 6..15, 15..23]);
    }

    #[test]
    fn zero_results_are_one_empty_page() {
        assert_eq!(result_pages(0, 10), [0..0]);
        assert_eq!(result_pages(0, 1), [0..0]);
    }

    #[test]
    fn page_size_follows_terminal_height() {
        assert_eq!(result_pages(19, 24), [0..19]);
        assert_eq!(result_pages(20, 24), [0..19, 19..20]);
        assert_eq!(result_pages(3, 6), [0..2, 2..3]);
        // Too short for the header: still one row per page.
        assert_eq!(result_pages(3, 2), [0..1, 1..2, 2..3]);
    }

    #[test]
    fn space_pages_through_results_then_returns_to_the_selector() {
        let mut results = results(15, 10);
        assert!(!results.at_return);
        assert_eq!(
            results.apply(ResultsOperation::Advance),
            ResultsStep::ShowNextPage
        );
        assert_eq!(results.page_index, 1);
        assert!(!results.at_return);
        assert_eq!(
            results.apply(ResultsOperation::Advance),
            ResultsStep::ShowNextPage
        );
        assert!(results.at_return);
        assert_eq!(
            results.apply(ResultsOperation::Advance),
            ResultsStep::BackToSelector
        );
    }

    #[test]
    fn q_or_escape_at_continue_skips_to_the_return_prompt() {
        let mut skipped = results(15, 10);
        assert_eq!(
            skipped.apply(ResultsOperation::SkipToEnd),
            ResultsStep::ShowReturnPrompt
        );
        assert!(skipped.at_return);
        assert_eq!(skipped.page_index, 0);
        assert_eq!(
            skipped.apply(ResultsOperation::SkipToEnd),
            ResultsStep::Nothing
        );
        assert_eq!(
            skipped.apply(ResultsOperation::Advance),
            ResultsStep::BackToSelector
        );
        for code in [KeyCode::Char('q'), KeyCode::Esc] {
            let mut results = results(15, 10);
            assert_eq!(
                results.apply(results_operation_for_key(key(code))),
                ResultsStep::ShowReturnPrompt
            );
        }
    }

    #[test]
    fn single_page_results_start_at_the_return_prompt() {
        let mut results = results(2, 10);
        assert!(results.at_return);
        assert_eq!(
            results.apply(ResultsOperation::Advance),
            ResultsStep::BackToSelector
        );
    }

    #[test]
    fn resize_keeps_the_first_row_shown() {
        let mut results = results(15, 10);
        results.apply(ResultsOperation::Advance);
        assert_eq!(results.page_lines()[0], "group.06");
        results.resize(30);
        assert_eq!(results.page_index, 0);
        assert!(results.at_return);
        results.resize(10);
        assert_eq!(results.page_index, 0);
    }

    #[test]
    fn list_command_selects_unsubscribed_matches() {
        let groups = GroupSelector::from_groups(
            &["alt.comp.lang.rust", "comp.lang.c"].map(|name| ActiveGroup {
                name: name.to_owned(),
                first_article: 1,
                last_article: 2,
                posting_status: PostingStatus::Allowed,
            }),
            &NewsrcState::default(),
        );
        let CommandView::Results(results) = run_command(
            &GroupCommand::ListUnsubscribed {
                pattern: "Rust".to_owned(),
            },
            "l Rust",
            &groups,
            24,
        ) else {
            panic!("l shows results");
        };
        assert_eq!(results.lines, ["alt.comp.lang.rust"]);
        assert_eq!(results.echo, "l Rust");
    }

    #[test]
    fn subscribe_command_asks_for_confirmation() {
        let mut prompt = CommandPrompt::default();
        type_keys(&mut prompt, "g   example.news ");
        let PromptStep::Run(command) = prompt.apply(CommandPromptOperation::Submit) else {
            panic!("g example.news should run");
        };
        assert_eq!(
            run_command(&command, &prompt.input, &GroupSelector::default(), 24),
            CommandView::ConfirmSubscribe("example.news".to_owned())
        );

        let mut prompt = CommandPrompt::default();
        type_keys(&mut prompt, "g");
        assert_eq!(
            prompt.apply(CommandPromptOperation::Submit),
            PromptStep::Cancel
        );
    }

    #[test]
    fn confirm_keys_are_y_n_and_escape_only() {
        let confirm = |code| confirm_operation_for_key(key(code));
        assert_eq!(confirm(KeyCode::Char('y')), ConfirmOperation::Yes);
        assert_eq!(confirm(KeyCode::Char('n')), ConfirmOperation::No);
        assert_eq!(confirm(KeyCode::Esc), ConfirmOperation::No);
        for code in [
            KeyCode::Char('x'),
            KeyCode::Char('Y'),
            KeyCode::Char('N'),
            KeyCode::Char('q'),
            KeyCode::Char(' '),
            KeyCode::Enter,
            KeyCode::Backspace,
        ] {
            assert_eq!(confirm(code), ConfirmOperation::Ignore, "{code:?}");
        }
        assert_eq!(
            confirm_operation_for_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            ConfirmOperation::Quit
        );
        let mut release = key(KeyCode::Char('y'));
        release.kind = KeyEventKind::Release;
        assert_eq!(confirm_operation_for_key(release), ConfirmOperation::Ignore);
    }

    #[test]
    fn subscribe_question_replaces_the_cmd_line_exactly() {
        assert_eq!(
            subscribe_question("example.news"),
            "Newsgroup example.news -- subscribe? [yn]"
        );
        let mut output = Vec::new();
        render_line_at(&mut output, 5, &subscribe_question("example.news"), 80).unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            "\u{1b}[6;1H\u{1b}[2KNewsgroup example.news -- subscribe? [yn]"
        );
    }

    #[test]
    fn prompt_line_replaces_the_selector_prompt_row() {
        let mut output = Vec::new();
        render_line_at(&mut output, 5, &prompt_text("l ru"), 80).unwrap();
        let rendered = String::from_utf8(output).unwrap();
        assert_eq!(rendered, "\u{1b}[6;1H\u{1b}[2KCmd: l ru");
    }

    #[test]
    fn first_page_echoes_the_command_and_ends_with_a_blank_line_and_return() {
        let mut results = results(2, 10);
        results.lines = vec![
            "alt.computer.security.web-of-trust".to_owned(),
            "alt.comp.lang.rust".to_owned(),
        ];
        let rendered = rendered(&results, Some(4));
        assert!(rendered.starts_with("\u{1b}[5;1H\u{1b}[J"));
        assert!(rendered.contains(&format!(
            "Cmd: l rust\r\n\r\n{INVERSE}Unsubscribed newsgroups:{RESET}\r\n\
             alt.computer.security.web-of-trust\r\nalt.comp.lang.rust\r\n\r\n\
             {INVERSE}[Type space to return]{RESET}"
        )));
        assert!(!rendered.contains("continue"));
    }

    #[test]
    fn continue_prompt_follows_rows_without_a_blank_line() {
        let results = results(15, 10);
        let rendered = rendered(&results, Some(0));
        assert!(rendered.contains(&format!(
            "group.05\r\n{INVERSE}[Type space to continue]{RESET}"
        )));
        assert!(!rendered.contains("group.06"));
        assert!(!rendered.contains("return"));
    }

    #[test]
    fn later_pages_clear_the_screen_and_omit_the_header() {
        let mut results = results(15, 10);
        results.apply(ResultsOperation::Advance);
        let rendered = rendered(&results, None);
        assert!(rendered.starts_with("\u{1b}[2J\u{1b}[1;1Hgroup.06\r\n"));
        assert!(!rendered.contains("Cmd:"));
        assert!(!rendered.contains("Unsubscribed"));
        assert!(rendered.ends_with(&format!(
            "group.13\r\n{INVERSE}[Type space to continue]{RESET}"
        )));
    }

    #[test]
    fn zero_results_show_header_blank_and_return() {
        let rendered = rendered(&results(0, 10), Some(3));
        assert!(rendered.contains(&format!(
            "{INVERSE}Unsubscribed newsgroups:{RESET}\r\n\r\n{INVERSE}[Type space to return]{RESET}"
        )));
    }

    #[test]
    fn return_prompt_replaces_the_continue_line_after_a_blank_line() {
        let mut output = Vec::new();
        render_return_prompt(&mut output, 80).unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            format!("\r\u{1b}[2K\r\n{INVERSE}[Type space to return]{RESET}")
        );
    }
}
