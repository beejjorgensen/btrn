//! The cursor on a selector page: which page is shown and which lettered row
//! the cursor is on. Rows are counted as slots, the 0-based position of a
//! lettered row on its page; the screen maps slots to letters and rows.

/// A key's meaning on a selector page, in slots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectorCommand {
    /// Down arrow or `]`: the next slot, wrapping to the first.
    Down,
    /// Up arrow or `[`: the previous slot, wrapping to the last.
    Up,
    /// A row's letter: toggle that slot, then move to the next one.
    Select(usize),
    /// `.`: [`Select`](Self::Select) the slot under the cursor.
    SelectAtCursor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SelectorCursor {
    page: usize,
    slot: usize,
}

impl SelectorCursor {
    pub fn page(&self) -> usize {
        self.page
    }

    pub fn slot(&self) -> usize {
        self.slot
    }

    /// Moves to the next page, if there is one, with the cursor on its first
    /// slot. Returns whether the page changed.
    pub fn next_page(&mut self, page_count: usize) -> bool {
        if self.page + 1 >= page_count {
            return false;
        }
        self.page += 1;
        self.slot = 0;
        true
    }

    /// Moves to the previous page, if there is one, with the cursor on its
    /// first slot. Returns whether the page changed.
    pub fn previous_page(&mut self) -> bool {
        if self.page == 0 {
            return false;
        }
        self.page -= 1;
        self.slot = 0;
        true
    }

    pub fn is_last_page(&self, page_count: usize) -> bool {
        self.page + 1 >= page_count
    }

    /// Keeps the cursor on an existing page and slot after the layout or the
    /// list changes. `slots_per_page` holds each page's lettered row count.
    pub fn fit(&mut self, slots_per_page: &[usize]) {
        self.page = self.page.min(slots_per_page.len().saturating_sub(1));
        let slot_count = slots_per_page.get(self.page).copied().unwrap_or(0);
        self.slot = self.slot.min(slot_count.saturating_sub(1));
    }

    /// Applies `command` on a page of `slot_count` lettered rows. Returns the
    /// slot to toggle, if any; with no rows nothing happens.
    pub fn apply(&mut self, command: SelectorCommand, slot_count: usize) -> Option<usize> {
        if slot_count == 0 {
            return None;
        }
        match command {
            SelectorCommand::Down => {
                self.slot = (self.slot + 1) % slot_count;
                None
            }
            SelectorCommand::Up => {
                self.slot = (self.slot + slot_count - 1) % slot_count;
                None
            }
            SelectorCommand::Select(slot) => {
                if slot >= slot_count {
                    return None;
                }
                self.slot = (slot + 1) % slot_count;
                Some(slot)
            }
            SelectorCommand::SelectAtCursor => {
                self.apply(SelectorCommand::Select(self.slot), slot_count)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(page: usize, slot: usize) -> SelectorCursor {
        SelectorCursor { page, slot }
    }

    #[test]
    fn starts_on_the_first_slot_of_the_first_page() {
        let cursor = SelectorCursor::default();
        assert_eq!((cursor.page(), cursor.slot()), (0, 0));
    }

    #[test]
    fn down_and_up_wrap_at_both_ends() {
        let mut cursor = SelectorCursor::default();
        assert_eq!(cursor.apply(SelectorCommand::Up, 5), None);
        assert_eq!(cursor.slot(), 4);
        assert_eq!(cursor.apply(SelectorCommand::Down, 5), None);
        assert_eq!(cursor.slot(), 0);
        cursor.apply(SelectorCommand::Down, 5);
        cursor.apply(SelectorCommand::Down, 5);
        assert_eq!(cursor.slot(), 2);
        cursor.apply(SelectorCommand::Up, 5);
        assert_eq!(cursor.slot(), 1);
    }

    #[test]
    fn selecting_toggles_that_slot_and_moves_to_the_next_wrapping_to_the_first() {
        let mut cursor = SelectorCursor::default();
        assert_eq!(cursor.apply(SelectorCommand::Select(2), 5), Some(2));
        assert_eq!(cursor.slot(), 3);
        assert_eq!(cursor.apply(SelectorCommand::Select(4), 5), Some(4));
        assert_eq!(cursor.slot(), 0);
    }

    #[test]
    fn selecting_a_slot_not_on_the_page_changes_nothing() {
        let mut cursor = at(0, 1);
        assert_eq!(cursor.apply(SelectorCommand::Select(5), 5), None);
        assert_eq!(cursor, at(0, 1));
    }

    #[test]
    fn select_at_cursor_is_selecting_the_slot_under_the_cursor() {
        for slot in 0..5 {
            let mut by_dot = at(0, slot);
            let mut by_letter = at(0, slot);
            assert_eq!(
                by_dot.apply(SelectorCommand::SelectAtCursor, 5),
                by_letter.apply(SelectorCommand::Select(slot), 5)
            );
            assert_eq!(by_dot, by_letter);
        }
        // On the last slot, `.` toggles it and wraps to the first.
        let mut cursor = at(0, 4);
        assert_eq!(cursor.apply(SelectorCommand::SelectAtCursor, 5), Some(4));
        assert_eq!(cursor.slot(), 0);
    }

    #[test]
    fn one_slot_keeps_the_cursor_in_place() {
        let mut cursor = SelectorCursor::default();
        for command in [SelectorCommand::Down, SelectorCommand::Up] {
            assert_eq!(cursor.apply(command, 1), None);
            assert_eq!(cursor.slot(), 0);
        }
        assert_eq!(cursor.apply(SelectorCommand::SelectAtCursor, 1), Some(0));
        assert_eq!(cursor.slot(), 0);
    }

    #[test]
    fn no_slots_ignores_every_command() {
        let mut cursor = SelectorCursor::default();
        for command in [
            SelectorCommand::Down,
            SelectorCommand::Up,
            SelectorCommand::Select(0),
            SelectorCommand::SelectAtCursor,
        ] {
            assert_eq!(cursor.apply(command, 0), None);
            assert_eq!(cursor, SelectorCursor::default());
        }
    }

    #[test]
    fn a_short_page_wraps_at_its_own_last_slot() {
        let mut cursor = SelectorCursor::default();
        cursor.apply(SelectorCommand::Up, 12);
        assert_eq!(cursor.slot(), 11);
        cursor.apply(SelectorCommand::Down, 12);
        assert_eq!(cursor.slot(), 0);
    }

    #[test]
    fn paging_moves_to_the_first_slot_and_reports_a_change() {
        let mut cursor = at(0, 3);
        assert!(!cursor.previous_page());
        assert_eq!(cursor, at(0, 3));
        assert!(cursor.next_page(2));
        assert_eq!(cursor, at(1, 0));
        assert!(cursor.is_last_page(2));
        cursor.apply(SelectorCommand::Down, 4);
        assert!(!cursor.next_page(2));
        assert_eq!(cursor, at(1, 1));
        assert!(cursor.previous_page());
        assert_eq!(cursor, at(0, 0));
        assert!(!cursor.is_last_page(2));
    }

    #[test]
    fn fit_clamps_the_page_and_slot_to_the_current_layout() {
        let mut cursor = at(2, 6);
        cursor.fit(&[10, 10, 10]);
        assert_eq!(cursor, at(2, 6));
        cursor.fit(&[10, 3]);
        assert_eq!(cursor, at(1, 2));
        cursor.fit(&[0]);
        assert_eq!(cursor, at(0, 0));
        cursor.fit(&[]);
        assert_eq!(cursor, at(0, 0));
    }
}
