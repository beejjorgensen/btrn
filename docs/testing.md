# btrn testing specification

Status labels are defined in the [documentation index](./README.md).

## Testing — In progress

E2E testing should be feasible and valuable, but it should be layered so that terminal automation is used only for a small number of critical journeys.

### Test Layers — In progress

1. **NNTP protocol integration tests**
   * Run a small fake NNTP server in the test suite.
   * Cover greetings, TLS mode when practical, authentication, XOVER, dot-stuffing, `HEAD`, `BODY`, `ARTICLE`, and temporary/permanent errors.
   * Use realistic wire fixtures for malformed responses and transport failures.

2. **Wire-to-model tests**
   * Feed fake-server fixtures through protocol parsing and into groups, articles, threads, and read state.
   * Verify unknown parents produce `(?)` placeholders, read-context rows attach replies to already-read parents, and a parent fetched by Message-ID replaces its placeholder.
   * Verify the configured newest-unread overview window and on-demand older-range loading.

3. **Terminal state and rendering tests**
   * Separate key handling and screen-state transitions from Crossterm rendering.
   * Test pagination, selection, terminal resizing, marked groups and threads, and article navigation without requiring a live terminal.
   * Render representative frames into a byte buffer and compare the rendered strings; there is no snapshot framework.

4. **Full terminal E2E tests**
   * Launch the real binary in a pseudo-terminal against the fake NNTP server.
   * Send keystrokes through a terminal test harness.
   * Assert screen text and, when practical, inverse rendering state.
   * Keep this layer small because terminal dimensions and escape sequences can make tests brittle.

### Critical E2E Journeys — In progress

This is the only list of pseudo-terminal journeys; agent instructions and skills link here. The initial full-terminal E2E suite should cover:

* first launch and authentication (implemented);
* selecting and marking multiple groups;
* entering a large group;
* navigating a paginated thread list;
* opening an article and moving through its thread (implemented);
* placeholder `(?)` parents, and moving to a parent with `[` when it is loaded, fetched by Message-ID, or no longer on the server;
* terminal resize;
* quitting and verifying newsrc updates (implemented);
* reopening and confirming read ranges (implemented).

The journeys live in `tests/e2e/main.rs` and run with `cargo test --test e2e`
(Unix only; the test binary is empty elsewhere). Each starts the built
binary on a pseudo-terminal (`Pty` in `tests/e2e/pty.rs`) with a temporary
home directory holding its config and newsrc (`TestHome` in
`tests/e2e/env.rs`), against `NewsServer` in `tests/e2e/news_server.rs`, a
fake NNTP server that answers each command from in-memory groups rather than
following a script. `Screen` in `tests/e2e/screen.rs` feeds the output
through the `vt100` terminal emulator (a dev-dependency only). A step must
wait with `Screen::wait_for` for its screen's prompt line, which each screen
draws last, before asserting on the rest of the screen; there are no fixed
sleeps, and a step that times out fails with the screen's contents.

State operations and key handling must not require a live socket or terminal. Protocol, model, decoder, and rendering boundaries should make it possible to test each layer independently.

Do not test every protocol or rendering combination through the full terminal. Use unit, fixture, and state tests for breadth, and reserve pseudo-terminal E2E tests for a few high-value journeys.

The intended balance between these layers is in [AGENTS.md](../AGENTS.md#approximate-testing-balance).
