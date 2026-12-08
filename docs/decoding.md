# btrn decoding specification

Status labels are defined in the [documentation index](./README.md).

## Header and Body Parsing — Implemented

Full article parsing should occur after a successful multiline response:

* split at the first blank line;
* unfold continuation lines;
* preserve malformed header lines in parse diagnostics;
* preserve duplicate fields in wire order and use the last case-insensitive match for a single-value lookup;
* preserve header names, values, and body lines as bytes until the decoder boundary;
* extract typed `Message-ID`, `References`, and `In-Reply-To` values while retaining diagnostics for malformed identifiers;
* decode RFC 2047 encoded words at the decoder boundary;
* parse `References`, `In-Reply-To`, and `Message-ID` into normalized message IDs;
* preserve filtered display headers separately from raw headers.

MIME handling is not part of the NNTP protocol module:

* feed the raw header/body representation to the decoder;
* select text alternatives using MIME type and charset;
* decode quoted-printable and base64;
* normalize line endings and terminal-facing text after decoding.

The initial decoder supports `text/plain`, multipart text alternatives, RFC 2047
encoded display headers, quoted-printable and base64 transfer encodings, and
recognized character sets. Base64, in bodies and in `B` encoded words, is
decoded without requiring `=` padding and ignoring non-zero trailing bits. It returns typed diagnostics for malformed or
unsupported content rather than silently treating it as successfully decoded.
The raw article remains unchanged; callers choose how to report decoder issues.
Multipart boundary lines may end in spaces or tabs. A multipart body that ends
without its closing boundary still offers the parts that arrived, with a
`MalformedMultipart` diagnostic.
A `=?` that does not begin a well-formed encoded word, or an encoded word
that cannot be decoded, is kept as literal text with a `MalformedEncodedWord`
diagnostic, and decoding continues with any later encoded words in the
header.
After encoded-word decoding, `decode_header_value` in `src/decoder/mod.rs`
must map C1 code points U+0080–U+009F in display headers to their
Windows-1252 characters (U+0093 becomes `“`). Some clients encode cp1252 text
as if it were Latin-1. The five slots cp1252 leaves undefined (U+0081, U+008D,
U+008F, U+0090, U+009D) stay unchanged and are shown as U+FFFD like other
control characters. MIME-control and message-ID headers are not remapped.
Raw bytes 0x80–0x9F that are not part of a valid UTF-8 sequence must also map
to their Windows-1252 characters. This applies to unencoded display-header text,
to encoded words labeled UTF-8 or us-ascii, and to bodies whose charset is
us-ascii (the default), UTF-8, or unsupported. `decode_utf8_with_cp1252_c1`
does this, and `decode_entity` also applies the U+0080–U+009F mapping to
decoded bodies. The existing `InvalidCharsetData` diagnostics are still
reported. Only the 0x80–0x9F range is reinterpreted. Other invalid bytes, such
as a stray cp1252 `é` (0xE9), still become U+FFFD; this is not a general
Windows-1252 fallback.
