# btrn - Another trn

This is a clone of the venerable
[`trn`](https://en.wikipedia.org/wiki/Rn_(newsreader)) Usenet
newsreader.

Development directed by Brian "Beej" Hall <beej@beej.us>; coded by
Claude and Copilot. This is an experiment to gain experience with
agentic coding. See `LICENSE.md` for indemnification details.

I chose this project because I like trn but it didn't support UTF-8 or
various content transfer encodings. And the existing ancient crufty code
was just too terrible to contemplate. And it seemed like a good size to
tackle without going crazy. (Old C version is about 50K loc.)

The original trn source code was not used in the production of btrn. At
least, *I* didn't give it to the LLM. (Certainly the trn source code has
been ingested by all the frontier models, however.) I've merely stolen
the UI and UX.

This README is for humans. The authoritative specification lives in
[docs/](docs/README.md); if this file and the docs disagree, the docs
win.

## Contents

* [Usenet Info](#usenet-info)
* [Quick Start](#quick-start)
* [Important Files and Directories](#important-files-and-directories)
* [Key Commands](#key-commands)
* [config.toml](#configtoml)
* [Complete Key Reference](#complete-key-reference)
* [Command-Line Options](#command-line-options)
* [Devcontainer](#devcontainer)
* [Directory Layout](#directory-layout)

## Usenet Info

Some Usenet providers, with an eye for non-binary use:

* [Eternal September](https://www.eternal-september.org/)—No binaries,
  free.
* [NewsDemon](https://www.newsdemon.com/)—Sells non-expiring 50 GB
  blocks for $3 Should last you about 100 years if you're just reading
  text groups.
* [UsenetExpress](https://www.usenetexpress.com/)—Sells non-expiring 500
  GB blocks for $20. 1000 years of reading Usenet is someone's personal
  hell.
* [GigaNews](https://giganews.com/)—$8/mo. Binaries galore.

If you're new, [read up on
netiquette](https://www.rfc-editor.org/info/rfc1855/).

## Quick Start

1. **Create the config directory and a newsrc** listing at least one group
   to subscribe to (the `:` means "subscribed"):

   ```
   mkdir -p ~/.config/btrn
   echo 'alt.test:' > ~/.config/btrn/newsrc
   ```

   Once btrn is running you can find and subscribe to more groups from
   inside the program: `\l` lists unsubscribed groups and `\g group`
   subscribes to one. [Check out some newsgroup lists
   here](https://beej.us/usenet/).

2. **Create `~/.config/btrn/config.toml`** with your server and login.
   Replace Eternal September with your server.

   Using `pass` for the password lookup:

   ```toml
   server = "news.eternal-september.org"
   username = "loginname"
   password_command = "pass show news.eternal-september.org/loginname"
   display_name = "AI Bro"
   display_email = "aibro@example.com"
   ```

   If you don't use `pass`, you can hardcode a password with `password`
   instead of `password_command`, if you like to live dangerously:

   ```toml
   server = "news.eternal-september.org"
   username = "loginname"
   password = "4"
   display_name = "AI Bro"
   display_email = "aibro@example.com"
   ```

   If your config holds a password, make it readable only by you:
   `chmod 600 ~/.config/btrn/config.toml`.

3. **Launch it:**

   ```
   cargo run
   ```

   The host can also be given on the command line, which overrides the
   config's `server`:

   ```
   cargo run -- news.eternal-september.org
   ```

   To build a standalone binary instead, run `cargo build --release`
   and use `target/release/btrn`, or `cargo install --path .`
   and then just `btrn`.

4. **Read news.** Type a group's letter to mark it (or don't mark
   anything to read them all), press Space to read, and keep pressing
   Space to page through articles. `q` backs out; Ctrl-C exits from
   anywhere. See [Key Commands](#key-commands) below.

5. **Optional extras:**

   * To sign your posts, put a signature in `~/.config/btrn/signature`.
   * To use several servers, see [Multiple servers](#multiple-servers).
   * To pick your editor for posting, set `BTRN_EDITOR` or `EDITOR`, or
     `editor` in the config. The default is `vim`.

If you want, it can be installed with `cargo install --path . btrn`.

## Important Files and Directories

### Your files

| Path | What it is |
| --- | --- |
| `~/.config/btrn/` | btrn's config directory. Relative paths in the config are relative to here. |
| `~/.config/btrn/config.toml` | Server, login, posting identity, and tuning settings. See [config.toml](#configtoml). |
| `~/.config/btrn/newsrc` | Your subscriptions and which articles you've read. One line per group: `group: ranges` (subscribed) or `group! ranges` (unsubscribed). btrn rewrites this file, so comments in it are not kept. |
| `~/.config/btrn/newsrc-<whatever>` | Each additional server needs its own newsrc; you choose the name with the `newsrc` key. |
| `~/.config/btrn/signature` | Optional signature appended to every post you compose. Used if the config doesn't set `signature` or `signature_file`. |
| `$TMPDIR/.article.<digits>` | The temporary file your editor opens while you compose a post. It is created private to you and deleted when you send or abort the post, or when btrn exits. |

btrn never saves article text, headers, or thread structure to disk;
only the newsrc (subscriptions and read article numbers) is written.
Passwords are never written anywhere.

## Key Commands

These are the keys you'll use most. Every key is listed in the
[Complete Key Reference](#complete-key-reference).

Most keys act immediately; you don't press Return after them. Keys are
case-sensitive: `c` and `C` are different keys.

The basic flow is: **newsgroup selector** → **thread selector** →
**article view**, and back out again with `q`.

### Everywhere

* **Ctrl-C**: exit btrn immediately. Your read state is saved.

### Newsgroup selector

This is the first screen: your subscribed groups that have unread
articles, each with a letter and an unread count.

* **letter**: mark/unmark that group for reading.
* **Space**: next page; on the last page, read the marked groups (or all
  groups if none are marked).
* **Return**: read the marked groups right now, or all if none marked.
* **`\l`** then Return: list groups you aren't subscribed to.
* **`\l substring`** then Return: list groups you aren't subscribed to
  that contain substring. 
* **`\g groupname`** then Return: subscribe to a group.
* **`q`**: quit btrn.

### Thread selector

The threads in one group with unread articles.

* **letter**: mark/unmark that thread for reading.
* **Space**: next page; on the last page, read the marked threads (or
  all threads if none are marked).
* **Return**: read the marked threads right now, or all if none marked.
* **`c`**: catch up (mark everything in the group read).
* **`J`**: junk the marked threads (mark them read).
* **`N`** / **`P`**: go to the next/previous group you chose.
* **`q`**: back to the newsgroup selector.

### Article view

One article, with a little thread map in the upper right.

* **Space**: next page; at the end, the next unread article.
* **Return**: one more line at the `--MORE--` prompt.
* **`n`** / **`p`**: next / previous unread article.
* **`q`**: jump to the end of the article; at the end, back to the
  newsgroup selector.
* **Backspace** or **Esc**: back to the thread selector.
* **Arrow keys**: move around the thread map (parent, reply, and
  siblings).
* **`J`**: junk this thread (mark as read).
* **`j`**: junk this article (mark as read) at the `--MORE--` prompt.
* **`c`**: catch up the whole group.
* **`F`**: post a reply that quotes this article.
* **`f`**: post a reply without quoting, or start a new thread.
* **`u`**: unsubscribe from this group.

### Posting

After `F` or `f`, btrn asks you to confirm, opens your editor, and then
offers **`s`** (send), **`e`** (edit again), or **`a`** (abort).

## config.toml

The config file is `~/.config/btrn/config.toml`. It's standard
[TOML](https://toml.io/): `key = value`, one per line, with `#`
comments. Strings go in quotes. Only the keys below are allowed; a
misspelled key is an error (btrn reports the line number, but never
prints the value, in case it's a password).

### All keys

| Key | Meaning | Default |
| --- | --- | --- |
| `server` | News server host name. | (required) |
| `port` | Server port. | `563` with TLS, `119` without |
| `use_tls` | Use TLS from the start of the connection. Set `false` only for servers without TLS. | `true` |
| `username` | Login name. Leave out if the server needs no login. | none |
| `password` | Login password, stored in plain text. Use this *or* `password_command`. | none |
| `password_command` | A command that prints your password, such as `"pass show news/me"`. Run without a shell. | none |
| `newsrc` | This server's newsrc file. `~` means your home directory; a relative path is relative to `~/.config/btrn/`. | `~/.config/btrn/newsrc` |
| `display_name` | Your name on the `From:` line of posts. | none |
| `display_email` | Your address on the `From:` line of posts. | none |
| `organization` | The `Organization:` line of posts. | none |
| `signature` | Signature text. `\n` makes a new line. Use this *or* `signature_file`. | contents of `~/.config/btrn/signature`, if it exists |
| `signature_file` | A file containing your signature. | as above |
| `editor` | Editor for composing posts, such as `"nvim"` or `"code --wait"`. | `vim` |
| `text_width` | Column at which article text and posting screens wrap (narrower terminals wrap earlier). | `80` |
| `newsgroup_sort_order` | Starting order of the newsgroup selector: `"natural"` (newsrc order), `"subject"` (group name), or `"count"` (unread count). | `"natural"` |
| `newsgroup_sort_direction` | `"forward"` or `"reverse"`. | `"forward"` |
| `connect_timeout` | Seconds to wait when connecting. | `10` |
| `read_timeout` | Seconds to wait for the server to respond. | `30` |
| `initial_overview_limit` | How many of the newest unread articles to load when you enter a group. | `10000` |
| `context_overview_limit` | How many recently read articles to also load, so new replies show up under old parents. `0` turns this off. | `500` |
| `overview_chunk_size` | Articles requested from the server at a time while loading a group. | `1000` |
| `default_server` | (Top level only, with several servers.) The `name` or host of the server to start with. | the first server |
| `name` | (Only inside `[[servers]]`.) The server's name, shown on screen and used with `--server`. | (required there) |

`editor` and `password_command` can also be a list, so an argument may
contain spaces: `password_command = ["pass", "show", "my news"]`.

### Environment variables

These override the config for every server:

* `BTRN_EDITOR`, then `EDITOR`: the editor.
* `BTRN_ORGANIZATION`, then `ORGANIZATION`: the organization.

### Signatures

The signature is added to the bottom of every post you compose, below a
`-- ` line. You can edit or delete it in the editor before sending. Set
it in one of three ways:

* put it in `~/.config/btrn/signature`, or
* `signature_file = "~/somewhere/sig.txt"`, or
* `signature = "Your Name\nhttps://example.com/"`.

Use only one of `signature` and `signature_file` in the same place.
`signature = ""` turns the signature off.

### Multiple servers

To use several servers, list each in a `[[servers]]` entry with a
`name`. Top-level keys apply to every server unless an entry overrides
them, and each server needs its own `newsrc` file:

```toml
display_name = "AI Bro"
display_email = "aibro@example.com"
default_server = "eternal"

[[servers]]
name = "eternal"
server = "news.eternal-september.org"
username = "loginname"
password_command = "pass show news.eternal-september.org/loginname"

[[servers]]
name = "other"
server = "news.example.com"
newsrc = "~/.config/btrn/newsrc-other"
username = "loginname"
password_command = "pass show news.example.com/loginname"
read_timeout = 60
```

Choose a server at startup with `--server other`, or switch with Ctrl-N
and Ctrl-P in the newsgroup selector. Without `--server`, btrn starts
with `default_server`, or else the first entry.

### A fuller single-server example

```toml
server = "news.eternal-september.org"
username = "loginname"
password_command = "pass show news.eternal-september.org/loginname"

display_name = "AI Bro"
display_email = "aibro@example.com"
organization = "Yoyodyne Industries"

editor = "nvim"
text_width = 72
newsgroup_sort_order = "count"
newsgroup_sort_direction = "reverse"
```

The complete rules are in
[docs/persistence.md](docs/persistence.md#configuration).

## Complete Key Reference

Keys act immediately unless Return is mentioned. Keys are
case-sensitive. Unbound keys do nothing.

**Ctrl-C exits btrn from every screen**, saving your read state and
deleting any post in progress.

### Newsgroup selector

| Key | Action |
| --- | --- |
| letter or digit | Mark/unmark the group with that letter, then move the cursor to the next row |
| `.` | Mark/unmark the group under the cursor |
| Down or `]` | Move the cursor down (wraps) |
| Up or `[` | Move the cursor up (wraps) |
| Space | Next page; on the last page, read the marked groups, or all shown groups if none are marked |
| Return | Read the marked groups now; does nothing if none are marked |
| `>` | Next page |
| `<` | Previous page |
| `O` | Change the display order (see below) |
| `R` | Reverse the display order |
| `\` | Open the `Cmd:` prompt (see below) |
| Ctrl-N | Switch to the next configured server (with one server, reconnect) |
| Ctrl-P | Switch to the previous configured server (with one server, reconnect) |
| `q` or Esc | Quit btrn |
| Ctrl-C | Quit btrn |

Row letters go `a`-`z`, then `0`-`9`, then `A`-`Z`, skipping letters
that are commands (`c`, `q`, `J`, `N`, `P`, `O`, `R`).

**Order question** (after `O`): `Order by Newsrc, Group name, or Count? [ngc]`

| Key | Action |
| --- | --- |
| `n` | Newsrc (natural) order |
| `g` | Alphabetical by group name |
| `c` | By unread count |
| Esc | Cancel |

**Command prompt** (after `\`): type a command and press Return. Esc
cancels; Backspace deletes.

| Command | Action |
| --- | --- |
| `l` | List all unsubscribed groups |
| `l text` | List unsubscribed groups whose names contain `text` (ignoring case) |
| `g group.name` | Subscribe to `group.name`; answer `y` or `n` (Esc also cancels) |

While a group list is showing: Space shows the next page; `q` or Esc
skips to the end; at `[Type space to return]`, Space returns to the
selector.

### Thread selector

| Key | Action |
| --- | --- |
| letter or digit | Mark/unmark the thread with that letter, then move the cursor to the next row |
| `.` | Mark/unmark the thread under the cursor |
| Down or `]` | Move the cursor down (wraps) |
| Up or `[` | Move the cursor up (wraps) |
| Space | Next page; on the last page, read the marked threads, or all threads if none are marked |
| Return | Read the marked threads now; does nothing if none are marked |
| `>` | Next page |
| `<` | Previous page |
| `c` | Catch up: mark every article in the group read (asks `[yn]` first) |
| `J` | Junk the marked threads: mark them read and remove them from the list |
| `N` | Leave this group and read the next group you chose |
| `P` | Leave this group and read the previous group you chose |
| `q` | Back to the newsgroup selector |
| Esc | Quit btrn |
| Ctrl-C | Quit btrn |

When started with `--group name`, leaving the group in any
way exits btrn.

**Catch-up question**: `Mark everything in group as read? [yn]` — `y`
catches up and moves to the next group; `n` or Esc cancels.

### Article view

Paging and leaving:

| Key | Action |
| --- | --- |
| Space | Next page; on the last page, next unread article (back to the thread selector after the last one) |
| Return | At `--MORE--`: one more line. At the end: nothing |
| `n` | Next unread article |
| `p` | Previous unread article in this thread |
| `q` | At `--MORE--`: jump to the end of the article. At the end: back to the newsgroup selector |
| Backspace or Esc | Back to the thread selector |
| `_t` | Back to the thread selector (Backspace or Esc after `_` cancels) |
| Ctrl-C | Quit btrn |

Display:

| Key | Action |
| --- | --- |
| `r` | Redraw the screen |
| Ctrl-R | Restart the article from the top with normal headers |
| `v` | Restart the article from the top showing all headers |

Moving around the thread map (upper right; `[1]` read, `(1)` unread,
`(?)` missing):

| Key | Action |
| --- | --- |
| Left or `[` | Go to the parent article |
| Right or `]` | Go to the first reply |
| Up or `(` | Go to the article drawn above this one |
| Down or `)` | Go to the article drawn below this one |

Marking read and subscriptions:

| Key | Action |
| --- | --- |
| `J` | Junk this thread: mark it all read and go to the next thread |
| `,` | Mark this article and all replies below it read, then go to the next unread article |
| `c` | Catch up: mark every article in the group read (asks `[yn]` first) |
| `u` | Unsubscribe from this group (no question asked) and go to the next group |

Posting:

| Key | Action |
| --- | --- |
| `F` | Post a followup that quotes this article |
| `f` | Post a followup without quoting, or start a new thread in this group |

### Posting screens

After `f`: `Are you starting an unrelated topic? [ynq]`

| Key | Action |
| --- | --- |
| `y` | Start a new thread; type a subject and press Return (empty or Esc aborts) |
| `n` | Reply without quoting |
| `q` | Cancel |

Warning screen: `Are you absolutely sure that you want to do this? [ny]`

| Key | Action |
| --- | --- |
| `y` | Open the editor |
| anything else | Cancel |

After the editor closes: `Send, Edit, or Abort [sea]?` (or `Edit or
Abort [ea]?` if the headers have errors)

| Key | Action |
| --- | --- |
| `s` | Send the post |
| `e` | Edit it again |
| `a` | Throw it away |

Error and notice screens say `Press any key to continue.`

The full screen specification, with layouts, is in
[docs/screens.md](docs/screens.md) and
[docs/posting.md](docs/posting.md).

## Command-Line Options

```
btrn [host] [port] [--server <name>] [--plaintext] [--group <name>]
     [--print [--article <number> [--raw] | --thread-root <number> | --flat]]
```

With `cargo run`, put the options after `--`, as in
`cargo run -- --group comp.test`.

| Option | Meaning |
| --- | --- |
| `host`, `port` | Override the server's host and port from the config. |
| `--server <name>` | Use the configured server with this `name` or host. |
| `--group <name>` | Open that group's thread selector directly instead of the newsgroup selector. |
| `--plaintext` | Connect without TLS. Only used when you ask for it; btrn never falls back to plaintext on its own. |
| `--print` | Print plain text and exit instead of opening the screens (see below). |

With no options, btrn opens the newsgroup selector. This is the normal
way to read news, and it needs a terminal: run without one, btrn stops
and suggests `--print`.

With `--print`, btrn prints and exits instead (handy for testing a server
or for scripts):

| Command | Prints |
| --- | --- |
| `btrn --print` | Every group on the server |
| `btrn --print --group comp.test` | The group's threads with unread/total counts and subjects |
| `btrn --print --group comp.test --flat` | Article numbers and subjects, one per line |
| `btrn --print --group comp.test --article 12345` | One article as plain text (and marks it read) |
| `btrn --print --group comp.test --article 12345 --raw` | The same article exactly as the server sent it, with nothing decoded (and marks it read) |
| `btrn --print --group comp.test --thread-root 12345` | The first unread article of the thread rooted at 12345 |

`--article`, `--thread-root`, and `--flat` work only with `--print`, and
`--raw` only with `--print --article`. Raw output can contain terminal
control sequences, so send it to a file or a pager.

For example:

```sh
cargo run -- news.example.net --plaintext --print --group comp.test
```

## Devcontainer

Includes Claude. VS Code should be able to figure it out.

### CLI Usage

Starting the container:

```
devcontainer up --workspace-folder .
```

Force image rebuild:

```
devcontainer up --remove-existing-container --workspace-folder . --build-no-cache
```

Running Claude:

```
devcontainer exec --workspace-folder . claude
```

## Directory Layout

| Path | What it is |
| --- | --- |
| `src/` | The Rust source. `src/main.rs` is the entry point and `src/cli.rs` parses the command line. |
| `src/nntp/` | Talking to the news server. |
| `src/decoder/` | MIME, charset, and header decoding. |
| `src/model/`, `src/thread/`, `src/state/` | Articles, threading, and the program state behind each screen. |
| `src/persistence/`, `src/config.rs` | Reading and writing the newsrc and config. |
| `src/terminal/` | Drawing the screens and handling keys. |
| `src/posting/` | Composing and checking posts. |
| `tests/fixtures/` | Canned NNTP server conversations used by the tests. |
| `tests/e2e/` | Journeys that run btrn on a pseudo-terminal against a fake news server (`cargo test --test e2e`). |
| `docs/` | The full specification. Start with [docs/README.md](docs/README.md). Key bindings: [docs/screens.md](docs/screens.md). Config keys: [docs/persistence.md](docs/persistence.md). |
| `scripts/check-docs.py` | Checks the docs and agent instructions for broken links and stale path rules. |
| `AGENTS.md`, `CLAUDE.md`, `.github/` | Instructions and skills for the AI coding agents. |
| `.devcontainer/` | The development container (see [Devcontainer](#devcontainer)). |

