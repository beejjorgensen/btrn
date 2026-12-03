# btrn architecture

This is a from-scratch Rust USENET newsreader.

Status labels are defined in the [documentation index](./README.md).

## Goals

The rules that apply to every change (module separation, privacy, timeouts,
read marking, and what may be persisted) are in [AGENTS.md](../AGENTS.md).
They are not repeated here.

## Module boundaries

| Module | Path | Responsibility |
| --- | --- | --- |
| NNTP protocol | `src/nntp/` | Network I/O, command and response parsing, capabilities, authentication, `POST`, and typed protocol failures. |
| Group loading | `src/group_loader.rs` | Plans overview requests from newsrc and feeds the rows into session state. |
| Model | `src/model/` | Raw articles, header parsing, Message-IDs, and article metadata. |
| Threading | `src/thread/` | The thread tree, including placeholders for missing parents. |
| State | `src/state/` | Session state, read state, thread list, selector cursor, navigation, the reading run of selected groups, and the hierarchy grid. |
| Decoder | `src/decoder/` | MIME, content-transfer encodings, charsets, and text normalization. |
| Persistence | `src/persistence/`, `src/config.rs` | Configuration and newsrc parsing/writing. |
| Posting | `src/posting/` | Composition file, editor hand-off, header checks, and outgoing articles. |
| Rendering | `src/terminal/` | Terminal layout, key-to-operation mapping, and screen loops. |
| CLI | `src/main.rs`, `src/cli.rs` | Argument handling and wiring the modules together. |

## Specifications

Each subsystem's specification is listed in the
[documentation index](./README.md).

## Cross-cutting decisions

- One NNTP session is in use at a time per application instance. Switching
  to another server keeps the old session open only until the new one has
  loaded, so a failed switch can return to it
  ([runtime](./runtime.md#multiple-servers--implemented)).
- Protocol operations return typed success/failure results and do not mutate
  terminal or screen state.
- Session operations mutate state only after an operation succeeds.
- `NewsrcState` is the only persistent article-related state.
