---
name: add-key-binding
description: "Add or change a keystroke on a btrn screen (newsgroup selector, thread selector, or article view). Use for any new command key, rebinding, or key that shows a message."
---

# Adding a key binding

Keys are translated to named operations before anything changes, and the
selectors give out letters and digits to rows. A new key therefore touches
dispatch, the screen loop, letter assignment, tests, and the screen spec.
Follow the [terminal rules](../../instructions/terminal.instructions.md).

## Where keys live

| Screen | Operation enum and mapping | Handled in |
| --- | --- | --- |
| Thread selector and article view | `ReaderOperation`, `operation_for_key(ReaderScreen, KeyEvent)` in `src/terminal/reader.rs` | the `match` in `run_interactive_in_session` |
| Newsgroup selector | `GroupSelectorOperation`, `operation_for_key(KeyEvent)` in `src/terminal/group_selector.rs` | that file's screen loop |
| Posting screens | `src/terminal/posting.rs` | that file |
| Newsgroup selector `Cmd:` prompt and command output | `CommandPromptOperation`, `ResultsOperation`, and `ConfirmOperation` in `src/terminal/group_command.rs`; new `\` commands in `parse_group_command` (`src/state/group_command.rs`) and `run_command`, which returns a `CommandView` | the `Mode` arms of the newsgroup selector loop |

Ctrl-C (`crate::terminal::is_interrupt`) is handled before the
screen-specific arms; don't rebind it. Unbound Ctrl and Alt characters are
ignored through `crate::terminal::is_modified_character`; to bind one, let it
through before that check, as the group selector does for Ctrl-N and Ctrl-P.

## Procedure

1. Check [docs/screens.md](../../../docs/screens.md) for the key on that screen and on the others. A key may mean different things on different screens, but it must not shadow an existing binding on its own screen.
2. Add a variant to the operation enum, with a `///` comment naming the key and its effect when that isn't obvious.
3. Map it in `operation_for_key`: in `reader.rs` with a `(screen, KeyCode::...)` arm, elsewhere with a `KeyCode::...` arm, placed before the final arm that hands keys to `selector::selector_command_for_key`. That function maps the keys both selectors share (row letters, `.`, `[`, `]`, Up, Down); change it, not the per-screen mappings, for a key that must mean the same on both selectors.
4. Put the behavior in a `ReaderState` (or selector-state) method that takes `&SessionState` and needs no terminal or socket. Network work goes in a separate function the loop calls, like `fetch_metadata_by_id`.
5. In the screen loop, call that method and set `redraw` only when something visible changed. For a one-line message in the article view, set `reader_state.notice`; it is shown after the prompt on the next redraw and then cleared. On a selector, use the [status line](../../../docs/screens.md#selector-status-line--implemented) (`ReaderState::set_status`, or `GroupSelectorScreen::set_status`); the next key clears it.
6. **Letters and digits on a selector screen collide with row letters.** Row letters are `a-z`, `0-9`, then `A-Z`, matched case-sensitively, so any letter or digit key on the thread or newsgroup selector, lowercase or uppercase, needs these steps:
   * add it to `COMMAND_LETTERS` in `src/terminal/selector.rs` and lower `SELECTION_LETTER_COUNT` to match; both selectors skip it in `selection_letter`, cap their pages at that count, and stop toggling it through `is_selection_letter`;
   * map the key in `operation_for_key` before the final arm, which hands the remaining keys to `selector_command_for_key`;
   * update `selection_letters_skip_command_keys`, `thread_selector_uses_digits_after_available_letters` (in `src/terminal/thread_selector.rs`), and `letters_and_digits_select_group_rows_after_command_letters_are_skipped`, and any test that names a letter by its index.

   On the article view, letters are free.
7. Never mark an article read from a key handler unless the operation is an explicit mark-read; presentation marks read on its own.
8. Test, in the `reader.rs` or `group_selector.rs` tests module:
   * dispatch: the key maps to the operation on its screen and to `Ignore` elsewhere, as in `thread_motion_keys_map_only_on_the_article_view`;
   * the state method: its result, plus unchanged read state and newsrc where relevant.

   See the `terminal-state-testing` skill.
9. Document the key in that screen's **Keys** list in [docs/screens.md](../../../docs/screens.md). If the screen's prompt lists keys, as `End of art N (of M) [npq]` does, decide whether the new key belongs there.
10. Run `cargo test terminal`, then `cargo test`, `cargo fmt --check`, and `python3 scripts/check-docs.py`.
