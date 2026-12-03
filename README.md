# btrn - Another trn

Directed by Beej Jorgensen <beej@beej.us>; written by Claude and
Copilot.

This is an experiment to gain experience with agentic coding. *Use at
your own risk.* See `LICENSE.md` for details.

I chose this project because I like trn but it didn't support UTF-8 or
various content transfer encodings. And the existing ancient crufty code
was just too terrible to contemplate. And it seemed like a good size to
tackle without going crazy. (Old C version is about 50K loc.)

This is a "from-scratch" implementation made without use of the original
source. The UI is a clone.

***This program is feature-incomplete!***

***Everything is subject to change!***

***Not all paths have been human-tested!***

## Quick Start

```
mkdir -p ~/.config/btrn
echo 'alt.test:' > ~/.config/btrn/newsrc
```

(Once running, `\l` in the newsgroup selector lists unsubscribed groups
and `\g group` subscribes to one. [Check out some newsgroup lists
here](https://beej.us/usenet/).)

Also add a `~/.config/btrn/config.toml` file. Here are a couple
examples. Replace Eternal September with your server.

Using `pass` for the password lookup:

```
server = "news.eternal-september.org"
username = "loginname"
password_command = "pass show news.eternal-september.org/loginname"
display_name = "AI Bro"
display_email = "aibro@example.com"
```

If you don't use `pass`, you can hardcode a password in the config with
`password` instead of `password_command` if you like to live
dangerously:

```
server = "news.eternal-september.org"
username = "loginname"
password = "4"
display_name = "AI Bro"
display_email = "aibro@example.com"
```

Then launch with:

```
cargo run -- news.eternal-september.org --interactive
```

To use several servers, list each in a `[[servers]]` entry with a
`name`. Top-level keys apply to every server unless an entry overrides
them, and each server needs its own `newsrc` file:

```
display_name = "AI Bro"
display_email = "aibro@example.com"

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
```

To sign your posts, put a signature in `~/.config/btrn/signature`, or
set `signature` or `signature_file` in the config.

Choose a server with `--server eternal`, or switch with Ctrl-N and
Ctrl-P in the newsgroup selector. See
[docs/persistence.md](docs/persistence.md#multiple-servers--implemented).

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

## NNTP probe

List groups using implicit TLS:

```sh
cargo run -- news.example.net
```

Print a group's threads, each with its unread/total count and subject,
from the configured newest-unread overview window:

```sh
cargo run -- news.example.net --group comp.test
```

To print a flat article-number and subject listing instead:

```sh
cargo run -- news.example.net --group comp.test --flat
```

To open the first unread article from a thread, identify the root article
number from the printed thread summary:

```sh
cargo run -- news.example.net --group comp.test --thread-root 12345
```

The root must be present in the configured newest-unread overview window.

Start the minimal interactive thread reader for a group:

```sh
cargo run -- news.example.net --group comp.test --interactive
```

Start with the interactive newsgroup selector:

```sh
cargo run -- news.example.net --interactive
```

In the newsgroup selector, type a group's letter to mark it and Space or
Return to read; in the thread selector, the same for threads. `q` returns to
the newsgroup selector, and `q` there quits. The full key list for every
screen is in [docs/screens.md](docs/screens.md).

Plaintext is available only when explicitly requested:

```sh
cargo run -- news.example.net --plaintext --group comp.test
```
