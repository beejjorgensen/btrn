# Screen Specification

Status labels are defined in the [documentation index](./README.md).

Text inside `[[double square brackets]]` is rendered in inverse colors without
the brackets. Most keystrokes take effect immediately; pressing Return is not
required except where noted.

Widths, cuts, padding, and wrap columns on every screen count terminal
columns, not characters or bytes: East Asian wide and fullwidth characters
take two columns and combining marks none (`char_width` in
`src/terminal/wrap.rs`). A wide character that would straddle a cut is left
out.

## Startup Status — Implemented

In interactive mode, while btrn connects and loads before its first screen,
it prints one line per step on standard output:

| Step | Text |
| --- | --- |
| connecting, from before the TCP connection to the end of `CAPABILITIES` | `Connecting to <host>...` |
| resolving the password and authenticating, only when a username is configured | `Logging in...` |
| asking for the subscribed groups' `LIST ACTIVE` rows | `Loading newsgroups...` |
| fetching the full group list after that request is rejected | `Loading full newsgroup list...` |
| `--group <name>`: selecting the group | `Opening <name>...` |
| `--group <name>`: loading its overview | `Loading threads...` |

The same lines are printed, from the connecting step on, when the newsgroup
selector [switches servers](./runtime.md#multiple-servers--implemented).

Each step's line is ended when the next output starts, so the next step
starts on a new line. Only the connecting step's line gets `Done.` appended
when it succeeds (`startup_status::show_with_done`):

```
Connecting to example.com...Done.
Logging in...
Loading newsgroups...
```

The last line is ended just before the first full screen opens
(`TerminalSession::enter`), so the lines remain on the normal screen after
btrn exits. A diagnostic printed after a step succeeds ends it the same way.
A failure message, and the notice that the server rejected the
subscribed-group request, end the open line without `Done.`.

The lines are drawn in the normal screen and terminal mode, not the full
screen, so Ctrl-C still interrupts a slow connection and a password command
can use the terminal for a prompt (`src/terminal/startup_status.rs`). Step
text is fitted to leave the last terminal column free, and on the
connecting line also room for `Done.`. Control characters become U+FFFD. The lines are shown only when standard
output is a terminal, and never with `--print`. They never contain
credentials or the password command.

## Newsgroup and Thread Selector Common — Implemented

Selectors can have multiple pages. The footer indicates the current page:

* `All`: all items fit on one page.
* `Top X%`: first page, showing through X% of the items.
* `X%`: a middle page, showing through X% of the items.
* `Bot`: last page.

The selector assigns letters to the visible items on the current page. Letters
used by commands are skipped. Typing an item's letter toggles its mark.

Row letters are given out in the order lowercase `a`-`z`, digits `0`-`9`,
then uppercase `A`-`Z`, and they match case-sensitively, so `c` and `C` are
different keys. Letters that are commands on either selector are skipped:
`c`, `q`, `J`, `N`, `P`, `O`, and `R`. Their other-case forms, such as `j`,
remain row letters (`j` is a command only in the article view). A page holds at most the 55 remaining letters and digits
(`selection_letter` and `SELECTION_LETTER_COUNT` in `src/terminal/selector.rs`).
Each selector skips the other's command letters too, so both letter their
rows the same way: `a`, `b`, `d`, ..., `i`, `j`, `k`, ..., `9`, `A`, `B`, `C`,
..., `I`, `K`, `L`, `M`, `Q`, `S`, and so on.

On both selectors, the `<` and `>` keys mean the literal characters, not the
arrow keys.

### Selector Cursor — Implemented

Both selectors keep the terminal cursor on the letter of one row, over the
letter itself. The cursor's page and row are a `SelectorCursor`
(`src/state/selector_cursor.rs`), and both selectors map keys to it with
`selector_command_for_key` in `src/terminal/selector.rs`.

* When a selector is first shown, the cursor is on the first letter of the
  first page, normally `a`.
* Down or `]` moves the cursor to the next row's letter, and Up or `[` to the
  previous one. Movement wraps from the last row on the page to the first, and
  from the first to the last. `]` and `[` are the same keys as Down and Up.
* Typing a row's letter toggles its mark, then moves the cursor to the row
  after it, wrapping from the last row to the first. A letter with no row on
  the page does nothing, and the cursor stays.
* `.` acts exactly as typing the letter under the cursor: it toggles that
  row's mark and then moves the cursor to the next row, wrapping.
* The cursor stays on the current page. Changing pages with `<`, `>`, or Space
  puts it on the new page's first letter.
* A resize or a change to the list, such as returning from reading or
  junking threads, keeps the page and row when they still exist, and
  otherwise moves to the last page or the page's last row.
* A page with no rows has no cursor row; the cursor stays after the prompt.
* While the newsgroup selector's `Cmd:` prompt or the thread selector's
  catch-up question is shown, the cursor is on that line instead.

### Selector Status Line — Implemented

On both selectors the bottom row of the screen is the status line, kept free
of the list and the prompt. It is blank unless a message is set, and it shows
the message in plain video, cut to the screen width, with control characters
replaced as in other server text.

* The message is a `StatusLine` (`src/terminal/selector.rs`), held by the
  newsgroup selector's screen state and by `ReaderState` for the thread
  selector. Setting an empty message clears it.
  `ReaderState::set_status` does nothing in the article view, so a message is
  never shown over an article.
* The next key on the selector clears the message and erases the row, then
  has its usual effect. A resize redraws the message.
* Screens shorter than 5 rows have no status line; their prompt may use the
  bottom row (`status_row` in `src/terminal/selector.rs`).
* The article view is unaffected: its `--MORE--` and end-of-article prompts
  stay on the bottom row.

The newsgroup selector shows a failed server switch here (see
[switching servers](./runtime.md#multiple-servers--implemented)).

## Newsgroup Selector — Implemented

```
Newsgroups  eternal       8 groups

a     6 rec.bicycles.tech
b     1 comp.programming
d    38 comp.lang.c
e    17 comp.os.linux.misc
f     1 alt.folklore.computers
g    21 rec.arts.sf.written
h    68 rec.arts.drwho
i    16 alt.os.linux

-- Select a newsgroup (natural order) -- All --  < > / Space: page  q: quit
```

The word `Newsgroups` at the top should be in inverse text. It is followed
by the current server's `name`, or its host when it has none, then the group
count.

The entire prompt line should be in inverse text.

There should be one blank line between the `Newsgroups` header at the
top and the list of newsgroups.

There should be one blank line between the end of the list of newsgroups
and the prompt line.

The prompt line should appear one line below that blank line. It should not
be pinned to the bottom of the screen when there is unused space below it.
When the list fills the available space, the prompt is on the second-to-last
row, above the [status line](#selector-status-line--implemented).

Typing the letter beside a newsgroup marks it for reading. A `+` appears
immediately after the letter without shifting the rest of the row. Multiple
groups can be marked before starting.

Marks last for the whole session, across returns from reading. Each group's
mark is cleared as soon as the group is entered, so after a reading run that
ended early (`q`), only the groups not yet entered are still marked. A marked
group that drops out of the list (no unread articles) loses its mark.

Rows are lettered as described in
[the common rules](#newsgroup-and-thread-selector-common--implemented).

Newsgroups that have no unread threads should not appear in the newsgroup
selector.

Only subscribed newsgroups (those in the `newsrc` file with a `:` after the
name) should be listed in the newsgroup selector.

The count beside each group is the unread article-number count estimated from
the server's active range and the group's newsrc read ranges.
The count is right-aligned in a column 5 characters wide, widened to fit the
largest count in the list, so every group name starts in the same column.

The list is paginated when its contents do not fit in the available terminal
height.

Keys:

* letter: toggle the corresponding newsgroup's mark and move the cursor to
  the next row ([selector cursor](#selector-cursor--implemented))
* `.`: toggle the mark of the newsgroup under the cursor, as its letter does
* Down or `]`, Up or `[`: move the cursor to the next or previous row,
  wrapping
* `q` or `Esc`: quit
* `>`: advance to the next page; do nothing on the last page
* `<`: go to the previous page
* Space:
  * on any page but the last, advance to the next page, whether or not any
    groups are marked;
  * on the last page, start reading the marked groups in display order, or,
    if none are marked, behave as though all subscribed groups shown were selected and
    start reading them.
* Return: from any page, start reading the marked groups immediately in
  display order, or, if none are marked, all of them, as Space does on the
  last page.
* `\`: open the [command prompt](#newsgroup-selector-command-prompt--implemented)
* `O`: ask for a new [display order](#newsgroup-selector-order--implemented)
* `R`: reverse the current [display order](#newsgroup-selector-order--implemented)
* Ctrl-N, Ctrl-P: switch to the next or previous configured server,
  wrapping ([runtime](./runtime.md#multiple-servers--implemented)). With only
  one server, either key reconnects to it and reloads its groups.

On every screen, Ctrl- and Alt-character keys that are not bound do nothing;
they never act as the plain character (`is_modified_character` in
`src/terminal/mod.rs`). The bound ones are Ctrl-C everywhere, Ctrl-N and
Ctrl-P here, and Ctrl-R in the article view.

## Newsgroup Selector Order — Implemented

The newsgroup selector shows its groups in one of three orders, each of which
can be reversed. Ordering changes only the display; the newsrc keeps its own
order on disk (see [NewsrcState](./persistence.md#newsrcstate--implemented)).
The order is a `GroupOrder` and is applied by `GroupSelector::sort` in
`src/state/group_selector.rs`.

| Order | Groups are shown | Prompt name |
| --- | --- | --- |
| Natural | in the order they appear in the newsrc | `natural order` |
| Subject | by group name, ascending byte-wise | `subject order` |
| Count | by unread count, ascending | `count order` |

Groups with equal sort values keep their natural order. A reversed order
flips the whole list, ties included, and its prompt name gains a `reverse `
prefix, as in `reverse count order`. The `-- Select a newsgroup (...) --`
prompt always names the current order.

The starting order comes from the
[`newsgroup_sort_order` and `newsgroup_sort_direction`](./persistence.md#config--implemented)
config keys. The order lasts for the whole session, across returns from
reading. Marks stay with their groups when the order changes. The cursor
returns to the first row of the first page. Space and Return read groups in
the order shown.

`O` replaces the selector prompt, on the same row, with:

```
Order by Newsrc, Group name, or Count? [ngc]
```

* `n`: natural order.
* `g`: subject order.
* `c`: count order.
* `Esc`: return to the selector prompt with the order unchanged.
* Ctrl-C quits. Other keys are ignored and the question stays.

`n`, `g`, and `c` always choose the forward direction, even if the order was
reversed, then redraw the selector with its usual prompt.

`R` on the newsgroup selector reverses the current order and redraws.

`O` and `R` work only on the newsgroup selector; on the thread selector they
do nothing.

## Newsgroup Selector Command Prompt — Implemented

`\` on the newsgroup selector replaces the `-- Select a newsgroup --` prompt,
on the same row, with a plain-video `Cmd: ` prompt. Printable characters are
typed after it and Backspace deletes the last one, as at the posting subject
prompt. Ctrl-C quits from the prompt and from command output.

* Return runs the typed command.
* `Esc` cancels and redraws the selector with its usual prompt.
* Return on empty input or an unknown command also redraws the selector with
  its usual prompt. There is no beep or message, as with other unknown keys.

The first word names the command. Commands are parsed by
`parse_group_command` in `src/state/group_command.rs` and run by
`run_command` in `src/terminal/group_command.rs`.

### `l [pattern]`

`l` lists the unsubscribed newsgroups whose names contain `pattern`:

* Matching is a case-insensitive substring match on the group name. There
  are no globs or regular expressions.
* With no pattern, or only whitespace, every unsubscribed group is listed.
* Unsubscribed means every group in the server's group list that is not
  subscribed: groups marked `!` in the newsrc and groups absent from it.
  Subscribed (`:`) groups are never listed.
* Groups are listed in the same name order as `GroupSelector::from_active`.
* The newsgroup selector starts with only the subscribed groups' rows, so
  the first `l` in a run fetches the server's full group list. While it
  loads, the `Cmd:` line is replaced, on the same row and in plain video, by
  `Loading newsgroup list...`. Later `l` commands reuse that list (see
  [runtime](./runtime.md#cli-and-headless-selector-models--in-progress)).

```
Cmd: l rust

[[Unsubscribed newsgroups:]]
alt.comp.lang.rust
alt.computer.security.web-of-trust

[[[Type space to return]]]
```

The first page is drawn in place: the `Cmd:` line stays on the prompt's row,
followed by a blank line, the inverse `Unsubscribed newsgroups:` title, and
the results. If the page runs past the bottom of the screen, the terminal
scrolls. Later pages clear the screen and show only results and their
prompt.

When more results remain, the page ends with `[Type space to continue]`
directly after the last row, with no blank line. The last page ends with a
blank line and `[Type space to return]`. With no matches, the title is
followed by that blank line and prompt. Page sizes come from the terminal
height (`result_pages`): the first page reserves rows for the `Cmd:` line,
blank line, and title, every page reserves a row for its prompt, and the last
page one more for the blank line. The last page is never empty when there are
results. A resize repaginates and keeps the first row shown.

Both prompts are shown in inverse video, brackets included.

Keys at `[Type space to continue]`:

* Space: show the next page
* `q` or `Esc`: skip the remaining results and show `[Type space to return]`

Keys at `[Type space to return]`:

* Space: return to the newsgroup selector, fully redrawn

### `g group`

`g` followed by a group name subscribes to that group, for example
`g example.news`. Whitespace around the name is ignored. The name is matched
exactly, including case. `g` with no name, or with a name that has spaces,
non-ASCII or control characters, or a newsrc delimiter (`:`, `!`, `,`), is
treated as an unknown command.

Return replaces the `Cmd:` line, on the same row and in plain video, with:

```
Newsgroup example.news -- subscribe? [yn]
```

* `y`: subscribe, then redraw the newsgroup selector on its first page.
* `n` or `Esc`: change nothing and redraw the selector.
* Other keys, including `Y` and `N`, are ignored and the question stays.

Subscribing updates the in-memory newsrc and saves it; see
[subscribing](./persistence.md#subscribing--implemented) for the newsrc
changes. A name that is not in the server's group list is still subscribed,
since a new group may not have reached the list yet. The selector lists only
subscribed groups from the server's list that have unread articles, so such a
group does not appear until the server lists it with articles.

## Thread Selector — Implemented

The thread selector is shown for one newsgroup. Each visible thread has a
letter and one row per unread article. The first row of each subject group
also shows the group's unread count and subject:

```
comp.lang.c          38 articles

a  fir                  9  >[p.i.c] ships flyin and faitin
   Chris M. Thomasson
   Chris M. Thomasson
   Chris M. Thomasson
   Chris M. Thomasson
   fir
   fir
   fir
   fir
b  Keith Thompson       3  >[meta] O tempora, o mores!
   Ross Finlayson
   David Brown
d  Tristan Wibberley   26  >Inversion-of-control and dependency-injection in C
   Michael S
   Ross Finlayson
   Tristan Wibberley
   bartc
   Ross Finlayson
   Tristan Wibberley
   bartc
   Michael S
   Ross Finlayson
   bartc
   fir
   Ross Finlayson
   fir
   fir
   fir
   ... etc. [21 lines total]

[[-- Select Threads (date order) -- All --  < > / Space: page  q: quit]]
```

A thread's unread articles are grouped by subject
(`ThreadRow::subject_groups`). Subjects are compared as in the
[thread hierarchy](#thread-hierarchy--implemented): leading `Re:` prefixes
are stripped, and an article without a subject joins its parent's group. A
subject that returns later in the thread joins its earlier group. Groups are
ordered by their lowest unread server article number, so earlier subjects come
first; within a group, articles keep thread walk order. Each group starts with
a subject row: its first unread article's author, the group's unread count,
and its subject. Only the thread's first row has the letter, the `+` mark,
and the ` (?)` unresolved-parent marker. A later subject row leaves the
letter column blank but keeps the same columns:

```
a  fir                  5  is wraper on realloc good idea? maybe more wrappers?
   Ross Finlayson
   Tristan Wibberley
   fir
   Ross Finlayson
   Lawrence D'Oliv...   6  >is a wrapper on memory-allocation calls a good idea?
   Bonita Montero
   Andrey Tarasevich
   Dan Cross
   fir
   Lawrence D'Oliveiro
```

A subject row's subject is that of the group's first unread article. If that
article is the thread's root, the subject is shown
exactly as in its header. Otherwise it is a reply: every leading `Re: `, in any
letter case, is removed and a single `>` is put in front, so `Re: re: Foo`
shows as `>Foo` and a reply subject without `Re: ` shows as `>Foo` too. An
article whose parent is referenced but not loaded is a reply, not a root. A
thread whose root is unread:

```
a  John Ames            3  Early English Isekai
   bliss
   John Ames
```

After the root is read, the reply's `Re: Early English Isekai` is shown as:

```
a  bliss                2  >Early English Isekai
   John Ames
```

This applies only to the thread selector. The reply composition file and
article view show the Subject header unchanged.

The count after the newsgroup name is the number of unread articles in the
listed threads; read articles loaded only for thread context are not counted.

For the username column in the thread selector, just list their name,
not an email.

There should be one blank line between the newsgroup name header at the
top and the list of threads.

There should be one blank line between the end of the list of threads
and the prompt line.

The prompt line should appear one line below that blank line. It should not
be pinned to the bottom of the screen when there is unused space below it.
When the list fills the available space, the prompt is on the second-to-last
row, above the [status line](#selector-status-line--implemented).

Each subject row's unread count should be at column 23-25 (inclusive,
1-based), right justified.

* If the username would encroach on this, truncate the username with
  elipses leaving a space before the thread article count.
* If the thread article count is over 999, list 999 for the count.

Each thread is assigned one letter on the current page. Only the first unread
article in a thread has the letter. Typing that letter marks the thread to be
read; a `+` is added immediately after the letter without shifting the row.
The user may mark multiple threads before starting to read.

Rows are lettered as described in
[the common rules](#newsgroup-and-thread-selector-common--implemented).

Articles that have been read should not appear in the thread selector. Once an
article has been read, the next time the thread selector is viewed, that article
will not be present.

Only threads whose complete display fits on the page are normally included.
When a thread would overflow the remaining space, it starts on the next page.
If a single thread is too long to fit on an otherwise empty page, it may be
shown on the current page when at least two lines remain, truncated with
`   ... etc. [X lines total]`, where `X` is the number of unread article lines
omitted, including any subject rows.

Keys:

* letter: toggle the corresponding thread's mark and move the cursor to the
  next row ([selector cursor](#selector-cursor--implemented))
* `.`: toggle the mark of the thread under the cursor, as its letter does
* Down or `]`, Up or `[`: move the cursor to the next or previous row,
  wrapping. In the article view these keys move through the thread instead.
* `q`: end the reading run and return to the newsgroup selector
* `N`: stop reading this group and read the next group in the reading run;
  after the last one, return to the newsgroup selector
* `P`: stop reading this group and read the previous group in the reading
  run; from the first one, return to the newsgroup selector
* `Esc`: quit the app, including from a multi-group reading run
* `>`: advance to the next page; do nothing on the last page
* `<`: go to the previous page
* Space:
  * on any page but the last, advance to the next page, whether or not any
    threads are marked;
  * on the last page, start reading the marked threads in display order, or,
    if none are marked, behave as though all threads in the group were selected and
    start reading them.
* Return: from any page, start reading the marked threads immediately in
  display order, or, if none are marked, all of them, as Space does on the
  last page.
* `c`: [catch up](#catching-up--implemented) on the newsgroup, from any page
* `J`: junk the marked threads: mark every loaded article in them read and
  redraw the selector without them, on the same page or the last remaining
  one. When none remain, [leave the group](#finishing-a-group--implemented). With no
  threads marked, do nothing.

Space or Return on the newsgroup selector starts a reading run over the
groups chosen there (the marked groups, or every group shown when none are
marked), in display order. That list is fixed for the whole run: `N` and `P`
move through it even to groups already read and no longer marked, and they
do not wrap. The run ends at `q` (except at an article's `--MORE--` prompt,
where `q` goes to the end-of-article prompt), or when `N` or `P` would move past either
end; the newsgroup selector is then shown. A group unsubscribed with `u`
during the run stays in it, and `P` can still reach it. Opened with
`--group`, there is no run and every way out of the group exits the program
after saving newsrc.

### Finishing a Group — Implemented

When Space or `n` past the last unread article, `J` or `,` in the article
view, `J` on the thread selector, or skipping an article the server no longer
has leaves no loaded thread with unread articles, the reader leaves the
group as `y` at the [catch-up question](#catching-up--implemented) does:
it reads the next group in the reading run, or, after the last one, shows the
newsgroup selector again. When other threads in the group are still unread
(for example, only some threads were marked), the reader returns to the
thread selector instead. Backspace, `Esc`, and `_t` always return to the
thread selector, and a group entered with no unread threads shows `No
threads`. `ReaderState::exit_if_group_read` in `src/terminal/reader.rs` makes
this check.

Before leaving a finished group, whether by the advances above or by `y` at
the catch-up question (both give `ReaderExit::GroupRead`), the reading run
sends `GROUP` again (`check_for_new_articles` in `src/main.rs`). If the
group's last article number has grown, the reader stays in the group: only
the articles after the last one seen are loaded
(`group_loader::new_articles_since`), added to those already loaded, and
the group's thread selector is shown again with `New articles have
arrived.` on the [status line](#selector-status-line--implemented). Finishing
the group again repeats the check. When the last article number has not
grown, or the new articles give no unread threads (for example, they were
cancelled), the reader leaves the group as described above. A `GROUP`
failure here ends the program, as it does when entering a group. `q`, `N`,
`P`, `u`, and Ctrl-C leave without checking; entering a group always loads
it fresh. Opened with `--group`, there is no run and no check.

The newsgroup name at the top and the entire `Select Threads` prompt line are
rendered in inverse colors. Article rows without a letter start in the
author column of the lettered thread row
(`thread_heading` in `src/terminal/thread_selector.rs`).

## Newsgroup selector/Thread selector interstitial — Implemented

When the user moves from the Newsgroup selector to the thread selector
and NNTP commands are being issued:

* The screen should be cleared.
* The bottom line of the screen should say "Loading threads" and some
  kind of percentage or progress indicator.
  * The progress indicator should not spawn a new thread or anything
    heavy-handed. If chunks are coming back from the news server
    synchronously, updating the indicator between chunks would be a good
    place to do it.

We shouldn't leave the alternate screen for this.

## Article View — Implemented

The article view has four areas:

1. Filtered article headers in the upper left.
2. A windowed view of the thread hierarchy in the upper right.
3. The decoded article body. When the decoder produces no text because the
   article has no displayable part (an unsupported content type, a malformed
   or too deeply nested multipart, or no `text/plain` part; see
   [decoding.md](./decoding.md)), each reason is shown in its place as
   `[Cannot show the body: <reason>]`.
4. A prompt line at the bottom for keyboard input.

```
comp.lang.c #330019 (34 more)                                           --(1)--(1)--(1)+-(1)--[1]--(1)-
From: "Chris M. Thomasson" <chris.m.thomasson.1@gmail.com>                             \-[1]
[1] Re: [p.i.c] ships flyin and faitin                                  --[1]
Date: Thu Nov 19 14:11:11 PST 2026
Lines: 15

On 11/19/2026 12:22 AM, fir wrote:
> fir pisze:
>> this is overally all not hard but its such kind of things that
>> (for some not quite known for me reason) liek turns from normal coding
>> -like normally you cut through and write it - turns into 'research'
>> where you can research it for weeks or months
>>
>> (and im not saying cutthrough or research are better ways, im not sure,
>> maybe some in the middle)
>
> new version
>
> https://www.youtube.com/watch?v=T0f6Hx_KrvI

It looks good to me.
End of art 330019 (of 330052) [npq]
```

The top line shows the group, the server article number, and `(N more)`, the
count of other unread articles in the loaded group; `(N more)` is omitted when
N is zero.

The header area shows only `From`, `Subject`, `Date`, and `Lines`, in that
order, when present. `Lines` falls back to the decoded body's line count when
the header is missing. `Date` is currently shown as the decoded header value
without reformatting. The Subject header is shown as `[N] subject`, where `N`
is the subject's number in the thread hierarchy.

After `v`, the header area instead shows every header as `Name: value` in the
order received, with encoded words decoded. The Subject header has no `[N]`,
and `Lines` appears only if the article has that header. Every header row
wraps with the `+   ` prefix instead of being truncated, at the narrowed width
beside the thread window and at the full width elsewhere. This all-headers
mode lasts until Ctrl-R or until another article is shown.

The top line, headers, one blank line, and body form one continuous display
that is paged as a whole, with the prompt on the line below it. The position
is the display row at the top of the screen. Each Space scrolls the display up
a screenful and each Return one row, never past the final screenful, so the
top line and headers scroll away after the first page. The last page shows the
final screenful of rows, repeating rows already seen when the remainder is
short, so the end-of-article prompt is on the bottom line of the screen. An
article that fits on one screen shows its prompt directly after its content.
Space and Return at `--MORE--` scroll the terminal: the prompt line is
replaced by the newly revealed rows and the new prompt is written below them,
without redrawing the rest of the screen. Every other change redraws the
whole screen.
The thread hierarchy window occupies the rightmost 25 columns of the first 6
display rows and scrolls away with the headers. The top line and headers in
those rows are limited to the terminal width minus 26 columns (one column of
gap). A line that would run into the window wraps, and the rest continues on
the next row prefixed with `+   ` in the leftmost column. Wrapped rows push the
following headers and body down, and a continuation below the window rows uses
the full width. If the headers take fewer than 6 rows, blank rows pad the
window area before the body. Terminals narrower than 46 columns omit the
window, and the top line and headers use the full terminal width.
The Subject header always wraps rather than being truncated, in both header
modes and with or without the window, at the width available on each row. It
wraps at word boundaries, as the body does below, with continuation rows
prefixed with `+   `. The `Subject: ` or `[N] ` label is not a break point, so
a subject with no space of its own breaks at the column instead. Other header
rows are truncated to the terminal width, except where they wrap as described
above, and those break at the column.

In the body, tabs expand to 8-column stops counted from the start of the
line, and control characters are shown as U+FFFD. Long lines wrap at the
smaller of [`text_width`](./persistence.md#config--implemented) (default 80)
and the terminal width, counted in terminal columns:

* A line breaks at the last run of spaces that starts within the wrap
  column, and that whole run is dropped. A row may fill the column exactly.
* Leading spaces are not a break point. A row with no other space to break
  at breaks at the column, mid-word.
* Spaces left at the end of a line add no row of their own.
* Quoted lines (`>`) wrap like any other line. Continuation rows get no
  quote marker.

Wrapping is display-only. The article text is unchanged, and quoting it in a
followup or composing a post never wraps it.

While more remains, the inverse prompt is
`--MORE--(NN%)`, where NN is the percentage of the display's rows shown
through the current screen. On the last page the prompt is
`End of art N (of M) [npq]`, where M is the group's highest article number
from `GROUP`.

The article is marked read after its first page is presented. Paging, `r`,
Ctrl-R, `v`, and terminal resizes re-render the in-memory article at the new size without
fetching it again or changing read state. A resize keeps the same display row
at the top, moved up only as far as needed to keep the last screen full.

If the server reports that the article about to be shown no longer exists
(`423` or `430`, because it expired or was cancelled after the overview was
loaded), the reader must not exit. It marks the article read, since it can
never be shown, unloads it (see [model.md](./model.md)), and shows the first
unread article left in the current thread, else the next thread in the
reading run, else returns to the thread selector, or
[leaves the group](#finishing-a-group--implemented) when no unread threads remain. When an article is shown, its prompt is followed by
`Skipped an article the server no longer has.` until the next redraw.

Keys:

* Space: show the next page; on the last page, show the next unread article in
  the reading run, returning to the thread selector after the last one, or
  [leaving the group](#finishing-a-group--implemented) when no unread threads remain
* Return: at the `--MORE--` prompt, show one more row; ignored at the
  end-of-article prompt
* `n`: skip to the next unread article
* `p`: go back to the previous unread article in the current thread
* `q`: at the `--MORE--` prompt, skip to the article's last page and its
  end-of-article prompt, without changing read state; at the end-of-article
  prompt, end the reading run and return to the newsgroup selector
* Backspace or `Esc`: return to the thread selector; after `_`, cancel the
  `_` instead
* `_t`: return to the thread selector, as Backspace does. The keys are shown
  as typed, in plain video. At the end-of-article prompt `_` appears directly
  after the prompt, as `End of art N (of M) [npq]_`; at a `--MORE--` prompt
  the whole line is replaced by `_`. Any notice after the prompt is removed.
  `t` then shows `_t` briefly before the thread selector is drawn. After `_`,
  Backspace or `Esc` redraws the page with its prompt as before (the
  `--MORE--` prompt reappears), Ctrl-C exits the program, and any other key
  is ignored, leaving the `_`. Threads marked on the thread selector stay
  marked while they have unread articles.
* `r`: redraw
* Ctrl-R: restart the article from its first page with the usual headers, as
  if just arrived
* `v`: restart the article from its first page showing all headers
* `[` or Left: go to the parent of the current article, which may be on an
  earlier row of the thread hierarchy. On a thread root the prompt is followed
  by `There is no parent article prior to this one.`
* `]` or Right: go to the current article's first reply, the next node on its
  row. With no replies the prompt is followed by
  `This is the last leaf in this tree.`
* `(` or Up: go to the nearest node drawn straight above the current article:
  the closest earlier row with a node whose cell overlaps the current cell's
  columns. Connectors are passed over. With none the prompt is followed by
  `This article has no previous sibling.`
* `)` or Down: like `(`, looking at later rows. With none the prompt is
  followed by `This article has no next sibling.`

  These four keys work on every page of the article. When a move lands on a
  `(?)` placeholder, the missing article is fetched by `Message-ID` and added
  to the thread (see [model.md](./model.md)). If the server no longer has it,
  the prompt is followed by `Parent article is not available.` for `[` or
  `Article is not available.` for the others. Each notice lasts until the next
  redraw, and the current article stays selected.
* `c`: [catch up](#catching-up--implemented) on the newsgroup, at the
  `--MORE--` prompt or the end-of-article prompt
* `j`: junk the current article, at the `--MORE--` prompt: mark it read and
  skip to its last page and end-of-article prompt, past any remaining
  `--MORE--` prompts. Unlike `J` it leaves the rest of the thread unread and
  stays on the article. Ignored at the end-of-article prompt.
* `J`: junk the current thread, at the `--MORE--` prompt or the
  end-of-article prompt: mark every loaded article in it read, then show the
  next thread in the reading run, or return to the thread selector, without
  the junked thread, after the last one; or
  [leave the group](#finishing-a-group--implemented) when no unread threads remain
* `,`: catch up the subtree, at the `--MORE--` prompt or the end-of-article
  prompt: mark the current article and every loaded reply below it read, then
  show the next unread article after it in the thread, in `n`'s order and
  without wrapping. With none, show the first unread article of the next
  thread in the reading run that has one, skipping fully read threads, or
  return to the thread selector, or [leave the group](#finishing-a-group--implemented)
  when no unread threads remain. Unlike `J` it leaves the rest of the thread
  unread, and unlike `n` it marks articles read and skips fully read threads.
* `u`: unsubscribe from the newsgroup, at the `--MORE--` prompt or the
  end-of-article prompt, without asking: mark it `!` in newsrc (see
  [unsubscribing](./persistence.md#unsubscribing--implemented)), marking no
  further articles read, then leave the group as `N` on the thread selector
  does: read the next group in the reading run, or, after the last one, show
  the newsgroup selector, which no longer lists the group. Opened with
  `--group`, the program exits, as from any way out of the
  group (see [Thread Selector](#thread-selector--implemented)). On the
  thread and newsgroup selectors `u` is a row letter, not this command.
* `F`: post a followup that quotes this article (see [posting.md](./posting.md))
* `f`: post a followup without quoting this article, or start a new thread in
  this group (see [posting.md](./posting.md#followup-without-quoting--implemented))
* Ctrl-C: exit the program (on every screen), saving newsrc

## Catching Up — Implemented

`c` on the thread selector (any page) or in the article view (at the
`--MORE--` prompt or the end-of-article prompt) replaces the prompt line, on
the same row and in plain video, with:

```
Mark everything in example.news as read? [yn]
```

* `y`: mark every article from 1 through the group's highest article number
  from `GROUP` read (see
  [catching up](./persistence.md#catching-up--implemented)), then
  [finish the group](#finishing-a-group--implemented): check the server for
  new articles, which stay unread, and stay in the group if there are any;
  otherwise read the next group in the reading run, or, after the last one,
  show the newsgroup selector again.
* `n` or `Esc`: mark nothing. From the thread selector, redraw it as it was,
  on the same page with the same marks. From either article prompt, show the
  article's end-of-article prompt.
* Ctrl-C exits the program without catching up, saving newsrc.
* Other keys, including `Y`, `N`, and `c`, are ignored and the question stays,
  as at the `\g` subscribe question.

A resize redraws the screen and the question.

## Thread Hierarchy — Implemented

An example full render:

```
[1] [p.i.c] ships flyin and faitin

  (1)+-(1)+-(1)
     |    \-(1)
     |-(1)--(1)--(1)--(1)--(1)--(1)--(1)+-(1)--[1]--(1)--(1)
     |                                  \-(1)
     \-[1]--[1]--[1]--[1]--[1]
```

When multiple subject lines appear in one hierarchy, they are numbered in
order; `1` in the example identifies the subject.

Read articles use square brackets and unread articles use parentheses. The
currently viewed article is entirely inverse, including its brackets or
parentheses. The previously viewed article has only its number inverted.

A node's first reply continues on its row joined by `--`, or by `+-` when it
has more replies. Each later reply starts on a new row below the previous
reply's subtree, joined by `|-`, or by `\-` for the last one, with `|`
continuing down between them. Subjects are compared after stripping leading
`Re:` prefixes. An article without a subject uses its parent's number. The
current article is drawn as read, because presenting it marks it read.

In the article view the hierarchy is shown through a 25-column by 6-row
window. The window centers the current article (horizontally on its cell,
vertically on the third row) when possible. Near the edges of the graph it
stops at the graph's extent, and the highlight moves toward that edge of the
window. A graph smaller than the window is anchored at its top-left.

An article whose parent is missing from the loaded metadata hangs from a
placeholder, drawn as `(?)` and joined like any other node. Placeholders
chain through the `References` ancestors that are also missing, and
replies to the same missing article share its placeholder:

```
(?)+-[1]--(1)
   \-[1]
```

A placeholder has no subject number and is never highlighted. When the
missing article is loaded, its placeholder is replaced by the article; if it
remains unavailable, the placeholder stays.

## Possible improvements — not binding

* An article the user posts to the group being read counts as a new article
  when the group is [finished](#finishing-a-group--implemented), so the
  reader returns to the group to show it. Own posts could be marked read.

* A newsgroup selector key to toggle between unread-only and all groups,
  and between subscribed-only and all groups.
* A thread selector key to toggle between unread-only and all articles.
