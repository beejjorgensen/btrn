# btrn persistence specification

Status labels are defined in the [documentation index](./README.md).

## Configuration

### Config — In progress

`Config` is the effective configuration after environment-variable and configuration-file handling.

* `server`: NNTP server host name.
* `port`: server port.
* `use_tls`: whether to use TLS.
* `username`, `password`: optional authentication values.
* `password_command`: optional command and argument list used to obtain a password.
* `editor`: optional editor command used when posting; the program is
  found through `PATH`. Default: `vim`.
* `config_dir`: normally `~/.config/btrn`.
* `newsrc_path`: normally `~/.config/btrn/newsrc`.
* `connect_timeout`: NNTP TCP/TLS connection timeout in seconds. Default: `10`.
* `read_timeout`: NNTP socket read/write inactivity timeout in seconds. Default: `30`.
* `initial_overview_limit`: maximum number of newest unread article numbers to load when initially entering a group. Default: `10,000`.
* `context_overview_limit`: number of newest read article numbers whose
  overview rows are also loaded when entering a group, so replies can be
  shown under parents read in earlier sessions. `0` disables it. Default:
  `500`.
* `overview_chunk_size`: maximum range requested in one XOVER call. Default: `1,000`.
* `display_name`: optional display name for the `From:` line when
  posting, for example `"Example Name"`.
* `display_email`: optional address for the `From:` line when posting,
  for example `"user@example.com"`.
* `organization`: optional `Organization:` value when posting, for
  example `"Yoyodyne Industries"`.
* `newsgroup_sort_order`: the newsgroup selector's starting
  [order](./screens.md#newsgroup-selector-order--implemented): `"natural"`
  (newsrc order), `"subject"` (group name), or `"count"` (unread count).
  Default: `"natural"`.
* `newsgroup_sort_direction`: `"forward"` or `"reverse"`, applied to
  `newsgroup_sort_order`. Default: `"forward"`.
* `text_width`: a positive integer, the column at which the article view
  [wraps body lines](./screens.md#article-view--implemented) when the
  terminal is wider. Default: `72`.

How missing `display_name` or `display_email` values affect the `From:`
line is specified in [posting.md](./posting.md).

Passwords should be read at connection time and should not be written to
disk. Password resolution should produce either a clear authentication
error or a usable password.

The initial configuration file is `~/.config/btrn/config.toml` and
accepts the variables listed above. The file is parsed as standard TOML
with the `toml` crate, so any TOML string form, comments, and multi-line
arrays are accepted; `port` must be 1-65535, `connect_timeout`,
`read_timeout`, and `overview_chunk_size` are positive integers, and the
other overview sizes are non-negative integers. Only these top-level keys are accepted:
unknown keys and tables are errors, and a repeated key is an error
rather than overriding the earlier value. Configuration errors report
only a category (syntax, unknown key, or invalid value) and line number;
they never include config text or values, since the file may contain a
password. The CLI host, port, and `--plaintext` option override their
file values; the environment variables listed in
[environment.md](./environment.md) override the editor and organization
values.

Credentials are configured only in the file in this initial version.
Configure exactly one of `password` and `password_command` when
`username` is set. The password command is executed directly, without a
shell, only when credentials are resolved.

For example:

```toml
server = "news.eternal-september.org"
username = "your-account-name"
password_command = "pass show usenet/eternal-september"
# or, equivalently:
# password_command = ["pass", "show", "usenet/eternal-september"]
```

After capability discovery, configured credentials trigger
authentication even if the server does not list `AUTHINFO`. `AUTHINFO
USER` status `281` completes authentication without a password; `381`
sends `AUTHINFO PASS`; `480` is returned as an authentication challenge.
Authentication failures report status categories only and never include
credential arguments or server response text.

The `editor` and `password_command` values (and the editor environment
variables) can be a string like `"code --wait"`. In that case, split the
string on whitespace, take the first field as the program to launch, and
pass the rest as arguments. In the config file, they may instead be an
array of strings, which is used as given, so arguments can contain
spaces. Do not launch either through the shell.

## Newsrc state

### NewsrcState — Implemented

`NewsrcState` is the persistent cross-session state for subscription and read-article information.

* entries: one per group, keyed by canonical group name and kept in the
  order the groups appear in the file (`NewsrcState::iter`,
  `NewsrcState::position`).
* `subscribed`: whether the entry is subscribed.
* `read_ranges`: normalized, non-overlapping ranges of server article numbers.

Newsrc parsing must distinguish a missing entry, a subscribed entry, and an unsubscribed entry. Range parsing must handle reversed ranges, duplicate ranges, out-of-order ranges, open-ended data, and malformed input without silently corrupting existing state.

A group listed on more than one line keeps the union of all its lines' read
ranges, and is subscribed if any of its lines uses `:`. Each repeated line is
reported as a `NewsrcIssue`, and the next save writes the group once, at the
position of its first line.

Saving must keep the groups in their file order. A group that is not yet in
the newsrc, whether subscribed or marked read, is added at the end. Display
order is chosen separately by the newsgroup selector.

Updates should be based on server article numbers, but article numbers from different groups must be stored separately. Writes to disk should use a same-directory temporary file, flush it, and atomically replace the destination. Persist only subscription markers and read ranges; article metadata and bodies must never be serialized. Preserve comments or formatting only if a round-trip-preserving parser is added.

The initial newsrc format is:

```text
newsgroup: already-read-list
newsgroup! already-read-list
```

`:` means subscribed and `!` means unsubscribed. The read list contains
normalized article-number ranges, for example:

```text
comp.risks: 1-918
comp.os.linux.misc: 1-100585
comp.lang.forth! 1-127386,127391
alt.folklore.computers: 1-236928,236930-2369322,236930
rec.arts.sf.written: 1-639923
```

### Catching up — Implemented

`caught_up_ranges` in `src/persistence/newsrc.rs` computes a caught-up
group's read ranges from its current ranges and highest article number `n`:
the single range `1-n`, replacing whatever ranges the group had, including
ranges past `n`. When `n` is 0 the ranges are returned unchanged, since there
is nothing to mark. `SessionState::catch_up` applies it to the group's entry,
keeping an existing `:` or `!` marker and adding a missing group as
unsubscribed, as marking one article read does. A caught-up group is saved as:

```text
example.news: 1-n
```

### Subscribing — Implemented

`NewsrcState::subscribe` marks a group subscribed, matching its name exactly
and case-sensitively:

* a group with no entry gets a new `group: ` entry with no read ranges,
  added at the end;
* a `group!` entry becomes `group:`, keeping its read ranges;
* a `group:` entry is unchanged.

`NewsrcState::subscribe_and_save` applies this to a copy and, if anything
changed, saves it with `write_atomic`, which creates a missing newsrc and its
directory. The in-memory state is replaced only after the write succeeds. An
already subscribed group causes no write at all. Like every save, the write
regenerates the whole file from `NewsrcState`: entries in file order,
normalized ranges, and no comments or malformed lines.

### Unsubscribing — Implemented

`NewsrcState::unsubscribe` marks a group unsubscribed, matching its name
exactly and case-sensitively. The entry is never removed:

* a `group:` entry becomes `group!`, keeping its read ranges and position;
* a `group!` entry is unchanged;
* a group with no entry gets a new `group! ` entry with no read ranges,
  added at the end.

`SessionState::unsubscribe` applies it for the article view's `u` key (see
[screens.md](./screens.md#article-view--implemented)); it changes no read
ranges. The newsrc is saved when the group's reader returns, as after any
other reading. For example, a group saved as `alt.test: 1-5,7` before
article 8 is shown and `u` is pressed is saved as:

```text
alt.test! 1-5,7-8
```
