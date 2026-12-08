# btrn runtime and commands specification

Status labels are defined in the [documentation index](./README.md).

## Command and Feature Expansion — In progress

Key commands and interactive features will expand substantially over
time. The implementation should make it easy to add commands and screen
behavior without rewriting each screen or scattering key checks across
rendering code.

* Define screen-specific key bindings as data or explicit dispatch
  tables, not as long chains embedded throughout renderer code.
* Translate raw terminal input into named application operations or
  commands before changing model or screen state.
* Keep key parsing separate from command execution and from terminal
  rendering.
* A command should have a small, explicit effect on `SessionState`,
  return a view/state result, or both.
* Screen dispatch should handle only keys and operations that belong to
  that screen. Global commands such as quit or resize should have a
  shared mechanism.
* Future commands may include search, marking threads or groups read,
  sorting, filtering, jumping, refresh, help, and editor integration.
* Search for threads by subject or author and thread selection should
  operate through model queries or operations rather than direct
  terminal-text matching.
* Letter selection and reserved keys must be resolved centrally enough
  that new commands can coexist with generated selection letters.
* Command help, key labels, and key dispatch should be derived from the
  same binding definitions where practical.
* A key with no binding on a screen is ignored. A command that is bound
  but unavailable shows a message rather than terminating the app.
* Avoid a general plug-in framework or large command registry. Add
  focused command handlers or a small binding table as the actual
  feature set grows.
* Grouped commands should share model operations where possible. For
  example, marking all threads read should use the same read-state
  operation as marking one thread read.
* Screen navigation and command execution should remain testable without
  a real terminal or network connection.


## CLI and Headless Selector Models — In progress

Interactive layouts and keys, including the multi-group reading run and `q`
and `Esc` on each screen, are specified only in [screens.md](./screens.md).

The headless group-selector model is derived from `LIST ACTIVE` results and
`NewsrcState`. It lists groups by name, and `GroupSelector::sort` puts them
in the newsgroup selector's display order. It distinguishes subscribed,
unsubscribed, and untracked groups, and keeps temporary read-selection marks
separate from persisted subscription state. Marked group names are returned
in display order. The screen's cursor is a separate `SelectorCursor`, which
wraps at either end. It does not perform
network requests or terminal rendering.

Command-line entry points:

* An unknown option (any argument starting with `-` that is not listed
  here) and a port of `0` are usage errors; neither is taken as the host or
  port.
* `--server <name>` chooses the server to use; see
  [Multiple servers](#multiple-servers--implemented). The positional host
  and port and `--plaintext` override that server's settings.
* Without `--print`, btrn is interactive: it opens the newsgroup selector,
  or with `--group <name>` that group's thread selector directly, where `q`
  exits to the shell. Interactive mode needs both standard input and
  standard output to be terminals; otherwise it is a usage error that
  suggests `--print`, reported before connecting
  (`Arguments::check_terminal` in `src/cli.rs`).
* Until the first screen opens, interactive mode prints
  [startup progress lines](./screens.md#startup-status--implemented).
* `--print` prints plain text and exits, as described below. `--article`,
  `--thread-root`, `--flat`, and `--raw` require `--print`.
* In interactive mode without `--group`, the newsgroup selector starts from the `LIST ACTIVE`
  rows of the newsrc's subscribed groups only (`load_selector_groups` in
  `src/main.rs`, using the named-group listing in
  [nntp.md](./nntp.md#group-operations--in-progress)). Subscribed names
  that cannot be asked for by name are reported and not shown. The full group
  list is fetched the first time a command needs every group (`l`, see
  `GroupCommand::needs_full_list`) and kept for the rest of the run. If the
  server rejects the named listing at startup, the full list is fetched then
  instead, with a diagnostic, and kept the same way. After `g` subscribes a
  group, its row is taken from the full list when that has been fetched, else
  asked for by name (`add_subscribed_row`).
* `--print` without `--group` prints the full `LIST ACTIVE` result: the group
  count, then one line per group.
* `--print --group <name>` prints the group's article count and range, loads
  the group's overview chunks
  (see [nntp.md](./nntp.md)) into `SessionState`, builds the headless thread
  list, and prints thread summaries with unread counts. `--flat` prints the
  article number and subject of each overview row instead. Control
  characters in server text are printed as U+FFFD.
* `--print --group <name> --article <number>` fetches, decodes, and prints one
  article as plain lines, without screen control, paging, or a prompt
  (`print_article`), so the output can be piped. It marks the article read
  only after the output has been flushed successfully, and then saves newsrc
  atomically. Decoding issues go to stderr, with control characters printed
  as U+FFFD, since they can quote article header text.
* `--print --group <name> --article <number> --raw` prints the article as the
  server sent it, with nothing decoded, filtered, or wrapped
  (`write_raw_article` in `src/cli.rs`): every `HEAD` line, a blank line,
  then every `BODY` line. The only changes are the NNTP layer's
  dot-unstuffing and LF line endings. Control characters are not replaced,
  so the output can drive a terminal; pipe it to a file or a pager. Read
  marking and the newsrc save follow the decoded case. `--raw` requires
  `--print` and `--article`.
* `--print --group <name> --thread-root <number>` opens the first unread article in a
  loaded thread, falling back to its first article when all are read. It
  reports an explicit error if the requested root is outside the loaded
  overview window. The selected article follows the normal fetch, decode,
  render, and post-flush read-marking flow; navigation alone never marks it
  read.

Option combinations that have no meaning together are rejected by
`Arguments::parse` in `src/cli.rs`, before any configuration, network, or
credential work. Diagnostics such as ignored overview rows go to standard
error; while the newsgroup selector owns the terminal they are held and
printed after the terminal is restored, including before a fatal error.

These flows are testable against the fake NNTP server without a live terminal.

## Multiple servers — Implemented

Servers are configured as specified in
[persistence.md](./persistence.md#multiple-servers--implemented).

The starting server is the one `--server` names, else the one
`default_server` names, else the first configured server
(`ServerConfigs::start_index`). `--server` matches a name or host like
`ServerConfigs::find`; a value that matches no server is a usage error. The
command-line host, port, and `--plaintext` change the starting server's
settings for the whole run, including after switching away and back.

Only one NNTP session is open at a time. The `--print` modes and
`--group` use only the starting server. In the newsgroup selector, Ctrl-N
and Ctrl-P ([keys](./screens.md#newsgroup-selector--implemented)) switch to
the next or previous configured server, wrapping at either end
(`ServerStep`); with one server, both switch to that server again, so its
connection and groups are reloaded. `run_group_selector` in `src/main.rs` handles the switch:

1. It restores the normal screen. Newsrc needs no save here, since it is
   saved after every reader and every subscription.
2. It connects, logs in, and loads the new server's newsrc and subscribed
   group rows as at startup (`ActiveServer::connect`), printing the same
   [startup status lines](./screens.md#startup-status--implemented), so a
   password command can still use the terminal.
3. On success it sends `QUIT` on the old session and replaces the old
   server's state with the new one's: its newsrc, group rows, posting
   settings, and the newsgroup order from its config. Marks start empty.
4. On failure the old session and state stay, and the newsgroup selector
   shows `Could not switch to <server>: <error>` on its
   [status line](./screens.md#selector-status-line--implemented).
5. It reopens the full screen on the newsgroup selector.

When the target is the current server (only one is configured), it instead
sends `QUIT` before connecting, since a server may allow only one connection
per account. A failure then leaves no session, so btrn prints the error and
exits, as for a failure at startup.

The session is also ended with `QUIT` when the interactive selector exits
normally.

## Multiple instances — Planned

Disallow multiple instances of btrn running at once for now.

## Posting and Editor — Implemented

See [posting.md](./posting.md) and [environment.md](./environment.md).

## Open questions — not binding

* Whether to adopt an asynchronous runtime. The current rule is in
  [AGENTS.md](../AGENTS.md): stay synchronous until terminal responsiveness
  or concurrent I/O requires otherwise.
