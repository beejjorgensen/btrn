# btrn persistence specification

Status labels are defined in the [documentation index](./README.md).

## Configuration

### Config — Implemented

`Config` (`src/config.rs`) is one server's effective configuration after
environment-variable and configuration-file handling. `ServerConfigs` holds
one `Config` per configured server, in file order; there is always at least
one. How servers are configured is specified in
[Multiple servers](#multiple-servers--implemented). The keys are listed
below. `Config` also holds derived fields that are not keys, such as
`config_dir`, which is `.config/btrn` in the home directory (see
[paths](#paths-and-home-directory--implemented)).

* `name`: the server's name, from its `[[servers]]` entry; only valid there.
* `server`: NNTP server host name.
* `port`: server port. Default: `563` with TLS, `119` without.
* `use_tls`: whether to use TLS. Default: `true`. TLS is implicit, from
  connection start.
* `username`, `password`: optional authentication values.
* `password_command`: optional command and argument list used to obtain a password.
* `editor`: optional editor command used when posting; the program is
  found through `PATH`. Default: `vim`.
* `newsrc`: the server's newsrc file, held as `newsrc_path`. A leading
  `~` means the home directory, and a relative path is relative to
  `config_dir` ([paths](#paths-and-home-directory--implemented)). Default:
  `newsrc` in `config_dir`, normally `~/.config/btrn/newsrc`. Each server
  must have its own newsrc file.
* `signature`: optional signature text appended to every new
  [composition](./posting.md#signature). Each `\n` digraph (a backslash
  then `n`) becomes a newline. TOML basic strings (`"..."`) already turn
  `\n` into a newline, so the digraph matters in literal strings (`'...'`)
  or written as `"\\n"`.
* `signature_file`: optional file whose whole contents are the signature.
  `~` and relative paths are resolved as for `newsrc`
  ([paths](#paths-and-home-directory--implemented)). The file must be
  readable and valid UTF-8.

  Setting both `signature` and `signature_file` in one table (the top level
  or one `[[servers]]` entry) is an error. An entry's `signature` or
  `signature_file` overrides either top-level key. When neither key applies
  to a server, the file `signature` in `config_dir` (normally
  `~/.config/btrn/signature`) is used if it exists; a missing default file
  means no signature. A signature that is empty or only whitespace means
  none, so `signature = ""` in an entry turns off a top-level signature. A
  signature without a final newline gets one. Signatures are read once at
  startup (`ServerConfigs::read_signatures`); errors name the
  `[[servers]]` entry and the I/O error kind, never the path or contents.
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
  [wraps body lines](./screens.md#article-view--implemented) and the
  [posting screens](./posting.md#posting--implemented) wrap their text when
  the terminal is wider. Default: `80`.

How missing `display_name` or `display_email` values affect the `From:`
line is specified in [posting.md](./posting.md).

Passwords should be read at connection time and should not be written to
disk. Password resolution should produce either a clear authentication
error or a usable password.

The configuration file is `config.toml` in `config_dir` and
accepts the variables listed above, at the top level and in each
`[[servers]]` entry, plus the keys listed in
[Multiple servers](#multiple-servers--implemented). The file is parsed as standard TOML
with the `toml` crate, so any TOML string form, comments, and multi-line
arrays are accepted; `port` must be 1-65535, `connect_timeout`,
`read_timeout`, and `overview_chunk_size` are positive integers, and the
other overview sizes are non-negative integers. Only these keys are accepted,
and the only table is the `[[servers]]` array of tables:
unknown keys and other tables are errors, and a repeated key is an error
rather than overriding the earlier value. Configuration errors report
only a category (syntax, unknown key, or invalid value) and line number;
they never include config text or values, since the file may contain a
password. The CLI host, port, and `--plaintext` option override the
starting server's file values
([runtime.md](./runtime.md#cli-and-headless-selector-models--in-progress));
the environment variables listed in
[environment.md](./environment.md) override every server's editor and
organization values.

Credentials are configured only in the file in this initial version.
Like other keys, they may be set globally and are then used by every
server that does not set its own.
Configure exactly one of `password` and `password_command` when
`username` is set. How the password command is run and how credentials are
used are specified in [nntp.md](./nntp.md#authentication--in-progress).

For example:

```toml
server = "news.eternal-september.org"
username = "your-account-name"
password_command = "pass show usenet/eternal-september"
# or, equivalently:
# password_command = ["pass", "show", "usenet/eternal-september"]
```

A file with several servers is shown under
[Multiple servers](#multiple-servers--implemented).

The `editor` and `password_command` values (and the editor environment
variables) can be a string like `"code --wait"`. In that case, split the
string on whitespace, take the first field as the program to launch, and
pass the rest as arguments. In the config file, they may instead be an
array of strings, which is used as given, so arguments can contain
spaces. Do not launch either through the shell.

### Multiple servers — Implemented

Servers are listed as `[[servers]]` entries. Every `Config` key except
`name` may be set at the top level, where it applies to every server, and
in an entry, where it overrides the top-level value for that server only.
Each entry starts from the defaults, then the top-level keys, then its own
keys (`ServerConfigs::from_toml`). The `editor` and `organization`
environment variables then override every server.

* `name` (entry only, required): the server's name, shown in the newsgroup
  selector and matched by `--server`. Names must be non-empty and unique.
* `default_server` (top level only): the name or host of the server to
  start with when `--server` is not given. It must match a server.

Every entry must have a `server` host, its own or the top-level one. Two
servers must not resolve to the same `newsrc` path, since article numbers
belong to one server; with the default path, that means every server but
one must set `newsrc`. These errors name the entry by its position, from
1, never by its values.

A file without `[[servers]]` entries is one unnamed server made from the
top-level keys, as before multiple servers existed.

A server is found by name or host (`ServerConfigs::find`): the first entry,
in file order, whose `name` or `server` matches. How the starting server is
chosen and how to switch servers are specified in
[runtime.md](./runtime.md#multiple-servers--implemented).

For example:

```toml
editor = "nvim"
read_timeout = 30
display_name = "Example Name"
display_email = "user@example.com"
default_server = "eternal"

[[servers]]
name = "eternal"
server = "news.eternal-september.org"
username = "your-account-name"
password_command = "pass show usenet/eternal-september"

[[servers]]
name = "other"
server = "news.example.com"
newsrc = "~/.config/btrn/newsrc-other"
username = "your-account-name"
password_command = "pass show usenet/other"
read_timeout = 60
newsgroup_sort_direction = "reverse"
```

### Paths and home directory — Implemented

The home directory is `std::env::home_dir()` (`config::home_dir`):
`USERPROFILE` on Windows, else `HOME` or the account's home directory, else
the current directory. In a configured path (`newsrc` or `signature_file`), a leading `~` alone
or followed by a path separator (`/`, or on Windows also `\`) means the home
directory (`config::expand_home`). `~name` forms are not expanded. A
relative path is relative to `config_dir`.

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

Updates should be based on server article numbers, but article numbers from different groups must be stored separately. Writes to disk use a temporary file in the same directory, flush it, and atomically rename it over the destination (`write_atomic`). The interactive reader saves newsrc whenever read state has changed, before it waits for the next key, and again when the group's reader returns, so a hangup, kill, or crash loses at most the step in progress. A failed save while reading ends the reader with the error. A symlinked newsrc stays a symlink: its target is replaced. The new file keeps the old file's permissions. Persist only subscription markers and read ranges; article metadata and bodies must never be serialized. Preserve comments or formatting only if a round-trip-preserving parser is added.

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
alt.folklore.computers: 1-236928,236930-236932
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
ranges. The newsrc is saved as after any other reading. For example, a group saved as `alt.test: 1-5,7` before
article 8 is shown and `u` is pressed is saved as:

```text
alt.test! 1-5,7-8
```
