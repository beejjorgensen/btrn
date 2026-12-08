# btrn NNTP specification

Status labels are defined in the [documentation index](./README.md).

## NNTP Behavior — In progress

This section specifies the server-facing behavior for the NNTP protocol implementation. It is independent of rendering and persistence, and should be testable with a fake NNTP server.

### Scope — In progress

The initial implementation should support:

* secure NNTP using an implicit TLS connection;
* plaintext NNTP only as an explicitly configured fallback;
* server greetings and capability discovery;
* group listing and selection;
* article metadata retrieval;
* filtered header and body retrieval;
* optional authentication;
* posting followups with `POST`;
* protocol errors and connection recovery;
* temporary, in-memory NNTP response data.

Article bodies and decoded article content must not be persisted. All
article content should remain in memory for the lifetime of the current
application session and be discarded on exit.

The initial implementation should not require NNTP compression,
streaming extensions, or asynchronous cancellation.

### Transport — Implemented

The protocol implementation should use CRLF line endings on the wire and should exchange only complete NNTP lines for commands.

* Use TLS and the port as configured; the defaults are in [persistence.md](./persistence.md#config--implemented).
* Never silently fall back from a configured TLS connection to plaintext.
* Keep the TLS failure separate from authentication failure.
* Apply the configured connect timeout and socket read/write inactivity timeout; no timeout is unlimited.
* The read timeout is applied independently to each read or write operation rather than as one lifetime limit for an entire response.
* A timeout or other socket read/write failure must close the connection, so a late reply is never read as the answer to a later command.
* One NNTP command and its response should be serialized at a time.

The server greeting is the first response after connecting:

* `200` means posting is allowed.
* `201` means posting is prohibited.
* Any other greeting is a connection-level failure.

For secure connections, TLS must be established before reading the server greeting. Certificate verification should use the system trust store; certificates in it that rustls cannot use are skipped, and only a store with no usable certificate is a TLS error. Plaintext connections must not load or require the trust store. Explicitly permitting a disabled certificate check is not an initial requirement.

### Session Startup — In progress

After the greeting, use this order:

1. Send `MODE READER`, unless the greeting or server capability is known to make that inappropriate.
2. Send `CAPABILITIES`.
3. Parse and retain server capabilities.
4. Authenticate if the configuration supplies credentials or a password command.
5. After successful authentication, send `CAPABILITIES` again. RFC 4643
   requires discarding earlier capabilities, and servers often list `READER`
   or `OVER` only to authenticated clients. `NntpSession::authenticate` drops
   the cached capabilities and overview format on success.
6. Verify or refresh the active reader state.

`MODE READER` is preferred over assuming a transit-only session. A server may reject it or omit it in unsupported configurations; a non-fatal rejection must be distinguishable from a connection or authentication failure. The app must not claim support for an unsupported mode.

`open_server` in `src/main.rs` accepts `200`, `201`, and `500`–`502`. A
`480` reply goes on to capability discovery and login when a username is
configured, since RFC 4643 forbids `MODE READER` after login; without one,
startup fails with a message asking for credentials.

Capabilities should be stored as protocol state, not as server-specific booleans scattered through the application. At minimum, recognize:

* `MODE-READER`;
* `AUTHINFO`;
* `READER`;
* `XOVER` and `OVER`;
* `HDR`;
* `STARTTLS`;
* `TLS`;
* `LIST ACTIVE`;
* `LISTGROUP`;
* `COMPRESS DEFLATE`.

Compression and STARTTLS are out of scope for implicit-TLS startup. A server requiring plaintext STARTTLS must not be upgraded unless that behavior is deliberately added.

### Authentication — In progress

When credentials are configured, authenticate after capability discovery,
even if the server does not list `AUTHINFO` (`open_server` in
`src/main.rs`).

For username/password authentication:

* send `AUTHINFO USER <username>`;
* send `AUTHINFO PASS <password>` only after the server accepts the username;
* never include the password in logs or errors; authentication failures report the status category only, never credential arguments or server response text;
* treat `281` as success;
* treat `381` after `AUTHINFO USER` as a prompt for `AUTHINFO PASS`;
* treat `480` as an authentication challenge;
* treat `481`, `482`, `502`, and `503` as authentication or authorization failures.

If a password command is configured:

* execute the configured executable with the configured arguments when connecting, never through a shell;
* capture stdout as the password, leaving stdin and stderr on the terminal so the command can prompt;
* remove a trailing newline;
* report a command that cannot start, exits with a failure status, or prints no password as a configuration error (`ConfigError`), not an authentication failure;
* never write the resolved password to config or newsrc.

Username and password values must be passed to NNTP as protocol arguments without shell parsing. The `password_command` array must be passed as an executable plus literal arguments. Shell expansion, pipelines, wildcards, command substitution, and redirection are not supported. If shell behavior is requested in the future, it must be a separate, explicitly named, opt-in feature; it must not be represented by `password_command`.

An unauthenticated server may expose only limited groups. This is a normal server state, not an automatic fatal error. A later `480` is returned as an authentication challenge; retrying after it is [planned](#retry-and-reconnect--planned).

### Low-Level Response Handling — Implemented

Every response is an `NntpResponse`: the numeric status code, the full
first line as bytes, and the dot-unstuffed multiline data lines (empty for a
single-line response). A response that cannot be read is a `ProtocolError`
instead (see [Failure Policy](#failure-policy--in-progress)).

Status ranges should be classified:

* `1xx`: informational or continuation;
* `2xx`: success;
* `3xx`: continuation required;
* `4xx`: temporary server or network protocol failure;
* `5xx`: permanent server or command failure.

Connection loss, malformed numeric response, missing terminator, truncated data, and invalid multiline framing are transport/protocol errors, not group or article not-found errors.

Text-line reads must enforce a maximum line size of `64 KiB` (65,536 bytes). This limit prevents unbounded memory use and distinguishes oversized input from ordinary server text.

Multiline NNTP responses must enforce a maximum total decoded size of `16 MiB` (16,777,216 bytes). This includes dot-unstuffed data bytes and line ending bytes, but excludes the terminating `.\r\n` marker. Responses exceeding this limit must produce `ProtocolError::OversizedResponse` and must close the connection rather than attempting to continue parsing.

Multiline reads must stop at an exact line containing only `.`. Dot-stuffed lines beginning with `..` must have one leading dot removed. A dot encoded as `..` is not a data marker.

UTF-8 decoding must not occur before the model or decoder boundary. NNTP text and headers may contain charset-specific bytes and malformed sequences.

### Group Operations — In progress

Start a group by sending `GROUP <name>` and process `211`:

* `<count> <first> <last> <group>`, ignoring any text the server adds after the group name;
* if count is inconsistent with the reported range, retain the range and mark count inconsistent for diagnostics.

A `411` response means that the group is unknown or unavailable. It is returned as `GroupSelectionError::UnknownGroup`, and no `GroupSelection` is created.

For group enumeration, prefer `LIST ACTIVE` over issuing repeated `GROUP` commands.

Parse `LIST ACTIVE` each line as:

* `<group-name> <last> <first> <status>`;
* `y`: posting allowed;
* `m`: moderated;
* `n`: posting prohibited.

Unknown status values should be preserved or normalized as unknown rather than mapped to posting prohibited.

The interactive newsgroup selector starts from the subscribed groups only, since a full `LIST ACTIVE` can be megabytes. `NntpSession::list_active_groups` asks for named groups with comma-joined wildmat arguments, as planned by `active::plan_named_list_commands`:

* names are joined with `,` into `LIST ACTIVE a,b,c` commands of at most 512 bytes each, CRLF included (`MAX_STANDARD_COMMAND_BYTES`, the RFC 3977 command-line limit), sent one at a time in name order;
* a name is unlistable, and never sent, when a wildmat could not match exactly it: it is not a valid single argument, contains `*`, `?`, `[`, `]`, `\`, `!`, or `,`, or does not fit in one command by itself;
* only the first row for each requested name is kept (`active::retain_named_groups`), so a server that ignores or widens the pattern still yields exactly the requested groups;
* malformed rows are reported with line numbers counted across all responses;
* with nothing to ask for, no command is sent;
* a reply other than `215` to any command is returned as `NamedActiveList::PatternRejected`. At startup the caller then fetches the full list instead and reports that it did; it must never switch silently.

The full list is fetched with plain `LIST ACTIVE` only when something needs every group; see [runtime](./runtime.md#cli-and-headless-selector-models--in-progress).

When metadata for a group is needed:

* use `XOVER <start>-<end>` when `CAPABILITIES` lists `XOVER`, else `OVER <start>-<end>` when it lists `OVER`;
* use `LISTGROUP <name> <start>-<end>` or `HDR` only if overview is unavailable and a complete article-number strategy is still needed;
* never infer article presence solely from an overview row.

Overview fields are named by `LIST OVERVIEW.FMT`, asked once per session (`NntpSession::overview_format`). A `500`-`502` reply means the standard field order below; any other reply other than `215` is an `OverviewError::UnexpectedStatus`. The standard order is:

1. `Subject`
2. `From`
3. `Date`
4. `Message-ID`
5. `References`
6. `Bytes`
7. `Lines`

For each overview row:

* article number must be a decimal integer;
* missing or malformed optional fields should not discard the article number;
* `Message-ID` should be normalized by removing only surrounding `<` and `>` characters;
* `References` should be split into ordered, normalized message IDs, on
  whitespace and between adjacent IDs written as `<a@x><b@x>`
  (`message_id_tokens` in `src/model/article.rs`, shared with article
  headers);
* malformed `References` entries may be preserved for diagnostics but should not create parent relationships;
* rows outside the requested range should be ignored;
* duplicate article numbers should resolve to the last complete row;
* no header field may be used to prove message identity except `Message-ID`.

### Initial Overview Range — In progress

Large groups can contain hundreds of thousands or millions of article numbers. Loading every overview row at startup would make startup slow, consume substantial memory, and produce more metadata than the user can view. Loading only a tiny fixed range may hide older unread threads and make navigation incomplete.

For the initial implementation:

* determine unread server article numbers for the selected group from `NewsrcState`;
* configure the number of newest unread overview rows to load in `initial_overview_limit`;
* split requests into ranges no larger than `overview_chunk_size`;
* perform older-range loads only when the user pages beyond the currently loaded range or explicitly requests a refresh;
* include the surrounding known article range when required to complete thread roots and parent relationships, then discard or release transient rows that are no longer needed for the active session;
* also load the `context_overview_limit` newest read article numbers, in the same chunks, so already-read parents are available to the thread tree; these rows change no read state;
* join touching unread and read-context ranges before splitting them into chunks, so read marks interleaved with unread articles do not turn into one request per range; the number of `OVER` requests is set by the span of article numbers, not by how fragmented the newsrc ranges are;
* build the thread tree once, after every chunk of a group load has arrived;
* never infer that articles outside the loaded range are read; they are simply not loaded.

The recommended default is `10,000` newest unread articles, requested in `1,000`-article chunks. This is a compromise that bounds startup, supports practical thread pages, and can be expanded or loaded older as the user navigates. Article numbers in a group are not assumed to be continuous; unavailable articles are skipped, and a requested range may return fewer rows.

### Article Retrieval — Implemented

Retrieve full metadata or bodies with `HEAD`, `BODY`, or `ARTICLE`.

* `HEAD <article-number>` for filtered headers;
* `BODY <article-number>` for the body;
* `ARTICLE <article-number>` only when a complete RFC 5322-style article is needed;
* `HEAD <message-id>` for a thread parent that is not loaded; the response
  carries article number `0`, so the article number in the current group is
  taken from the `Xref` header, and an article without an `Xref` entry for
  the group is treated as unavailable;
* retain server article number and group outside the article text.

Status `423` means unknown article number. `430` means unknown article or no article with that Message-ID. These statuses must remain distinguishable from network and malformed-response failures. A `430` for a parent fetched by Message-ID leaves its placeholder in the thread.

Do not retain `423`, `430`, or permanent server failures as article content. Such responses may appear only in transient operation results and must not create or update a cached article.

### Header and Body Parsing — Implemented
Raw article headers and bodies remain byte-preserving protocol data until the
decoder boundary. Parsing and MIME/charset rules are specified in
[decoding.md](./decoding.md).

### Failure Policy — In progress

Each operation returns a typed failure, defined in `src/nntp/`:

* `NntpError`, holding a `ProtocolError`: DNS, connection, TLS, socket
  read/write failure or timeout, an unexpected greeting, malformed status or
  multiline framing, oversized data, or an unexpected status where the
  operation types nothing further (such as `CAPABILITIES`);
* `AuthenticationError`: invalid arguments, a `481`, `482`, `502`, or `503`
  failure, a `480` challenge, or another status;
* `GroupSelectionError`: an invalid name, `411`, or a malformed `211`;
* `OverviewError`: an invalid range, no selected group, capabilities not
  loaded, no `OVER` or `XOVER`, or another status;
* `ArticleError`: an invalid number or Message-ID, `423` or `430` as
  `ArticleNotFound`, or another status;
* `PostError`: an article line that cannot be framed, `440`, `441`, or
  another status.

Every type except `NntpError` wraps transport failures as an `NntpError`.
Callers decide whether to show a message or change screens. Selection or
read-state mutations must not occur before a successful operation result.
`POST` is never retried automatically, either directly or after a
reconnect. The user resends from the posting menu, and the resend reuses the
article's generated `Message-ID` (see [posting.md](./posting.md)).

#### Retry and reconnect — Planned

* reconnect once after a clean or abrupt transport loss;
* do not retry permanent `5xx` or malformed protocol responses;
* retry a server temporary `4xx` no more than once;
* retry a `480` authentication challenge once after authentication;
* stop immediately on a second authentication failure;
* reconnecting must repeat greeting, capabilities, and authentication startup.

### Posting — Implemented

Posting uses the `POST` command:

1. Send `POST`. `340` means send the article; `440` means posting is not
   permitted.
2. Send the article headers, a blank line, and the body, with CRLF line
   endings. Any line beginning with `.` gets an extra leading `.`
   (dot-stuffing). End with a line containing only `.`.
3. `240` means the article was received; `441` means posting failed.

If sending the article fails partway, the connection is closed, since the
server may hold part of it and no later command could be framed reliably.

The session records whether posting is allowed from the greeting (`200`
allowed, `201` not allowed), updated by a `200` or `201` reply to
`MODE READER`. A successful login supersedes both: many servers greet
clients that have not logged in with `201` and allow posting once they
have, so afterwards `NntpSession::posting_allowed` is true and the `POST`
capability, discovered again after login, decides. `LIST ACTIVE <group>` reads one group's posting status;
a reply other than `215` means the status is unknown.

`440`, `441`, and transport failures are returned as typed results, with
the server response text kept for display. Fake-server fixtures should
cover `340`/`240` success, `440`, `441`, dot-stuffed lines, and a
disconnect during the article transfer.

### Session — Implemented

The session (`NntpSession` in `src/nntp/mod.rs`) owns the socket, the
discovered capabilities and overview format, the selected group, and whether
posting is allowed. It exposes one method per operation, each returning a
typed result:

* `connect`, `mode_reader`, `discover_capabilities`, `authenticate`;
* `list_active`, `list_active_groups`, `group_posting_status`, `select_group`;
* `overview_format`, `list_overview`;
* `article_headers`, `article_body`, `article_headers_by_id`;
* `post`.

### Logging — Planned

btrn does not log yet. What must never be logged or persisted, including a
failed `POST`'s server response text, is in [AGENTS.md](../AGENTS.md). Logs
may contain:

* server host;
* status code;
* command category;
* elapsed time;
* article/group names;
* a safe representation of malformed response data.

### Server Interoperability — In progress

The initial target is Eternal-September. Before assuming full compatibility:

* support standard `LIST ACTIVE` and XOVER/overview behavior;
* tolerate server-specific `MODE READER` and greeting behavior;
* tolerate absent optional capabilities;
* preserve unknown overview fields rather than rejecting them;
* retain unknown server status for diagnostics;
* do not rely on server article numbers being contiguous;
* do not rely on overview ordering or local-message headers;
* treat expired articles and changed server ranges as normal.

The protocol implementation should include fixtures for successful and malformed responses to:

* greeting;
* capabilities;
* authentication;
* group selection;
* group listing;
* overview;
* article head/body;
* dot-stuffed multiline data;
* timeout and disconnect.

## Rationale — not binding

Background for decisions above. Nothing here is a requirement.

### Overview range size

* **Entire unread range**
  * Pros: complete thread construction and navigation are available immediately; no lazy-loading surprises.
  * Cons: can be extremely slow and memory-heavy for active groups, can exceed the multiline response limit, and can delay startup for days or weeks.
* **Small range, such as 100–500 articles**
  * Pros: very fast startup and low memory use.
  * Cons: usually splits threads, hides many unread subjects, and requires frequent network operations while paging.
* **Medium range, such as 1,000–10,000 articles**
  * Pros: small enough for bounded startup work while usually covering a useful amount of recent activity; 10,000 rows fit the initial 16 MiB response limit in ordinary overview responses.
  * Cons: still insufficient for unusual or high-volume groups; threads may extend outside the range and may need additional metadata.
* **Time-based range**
  * Pros: avoids server numbering range issues and gives a predictable recent history.
  * Cons: requires parsing dates and sorting overview rows, and a slow or irregular server may have no usable overview date for some rows.
