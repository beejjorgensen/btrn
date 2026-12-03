pub mod article_view;
mod group_command;
pub mod group_selector;
pub(crate) mod posting;
pub mod reader;
mod selector;
pub(crate) mod session;
pub(crate) mod startup_status;
mod thread_selector;
mod wrap;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

/// Ctrl-C, which exits the program from any screen.
pub(crate) fn is_interrupt(key: &KeyEvent) -> bool {
    key.kind == KeyEventKind::Press
        && key.code == KeyCode::Char('c')
        && key.modifiers.contains(KeyModifiers::CONTROL)
}

/// A character typed with Ctrl or Alt. Key mappers ignore these unless they
/// bind the combination, so Ctrl-U is not taken for `u`.
pub(crate) fn is_modified_character(key: &KeyEvent) -> bool {
    matches!(key.code, KeyCode::Char(_))
        && key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
}

/// A key press with no modifiers, for tests.
#[cfg(test)]
pub(crate) fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}
