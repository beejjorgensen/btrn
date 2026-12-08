pub mod active;
mod capabilities;
mod group;
pub mod overview;
pub mod post;

use crate::model::article::MessageId;
use crate::persistence::newsrc::ArticleRange;
pub use active::NamedActiveList;
pub use capabilities::ServerCapabilities;
pub use group::GroupSelection;
pub use overview::{OverviewError, OverviewFormat, OverviewRows};
pub use post::PostError;

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

pub const MAX_LINE_BYTES: usize = 65_536;
pub const MAX_RESPONSE_BYTES: usize = 16_777_216;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NntpResponse {
    pub status: u16,
    pub first_line: Vec<u8>,
    pub data: Vec<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtocolError {
    InvalidCommand,
    UnexpectedStatus(u16),
    MalformedResponse,
    OversizedLine,
    OversizedResponse,
    MissingTerminator,
    InvalidMultiline,
    UnexpectedGreeting,
    Tls,
    Dns,
    Connection,
    Io,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NntpError {
    pub protocol: ProtocolError,
}

impl NntpError {
    fn protocol(protocol: ProtocolError) -> Self {
        Self { protocol }
    }
}

impl std::fmt::Display for ProtocolError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidCommand => formatter.write_str("invalid NNTP command"),
            Self::UnexpectedStatus(status) => write!(formatter, "unexpected status {status}"),
            Self::MalformedResponse => formatter.write_str("malformed server response"),
            Self::OversizedLine => formatter.write_str("server response line too long"),
            Self::OversizedResponse => formatter.write_str("server response too large"),
            Self::MissingTerminator => formatter.write_str("server response ended early"),
            Self::InvalidMultiline => formatter.write_str("malformed multiline server response"),
            Self::UnexpectedGreeting => formatter.write_str("unexpected server greeting"),
            Self::Tls => formatter.write_str("TLS setup or certificate verification failed"),
            Self::Dns => formatter.write_str("could not resolve the server's address"),
            Self::Connection => {
                formatter.write_str("could not connect, or the server closed the connection")
            }
            Self::Io => formatter.write_str("connection error or timeout"),
        }
    }
}

impl std::fmt::Display for NntpError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}", self.protocol)
    }
}

impl std::error::Error for NntpError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthenticationError {
    Transport(NntpError),
    InvalidArguments,
    AuthenticationFailed(u16),
    ChallengeRequired,
    UnexpectedStatus(u16),
}

impl std::fmt::Display for AuthenticationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transport(error) => write!(formatter, "{error}"),
            Self::InvalidArguments => write!(formatter, "invalid authentication arguments"),
            Self::AuthenticationFailed(status) => {
                write!(formatter, "NNTP authentication failed (status {status})")
            }
            Self::ChallengeRequired => write!(formatter, "NNTP authentication challenge required"),
            Self::UnexpectedStatus(status) => {
                write!(formatter, "unexpected authentication status {status}")
            }
        }
    }
}

impl std::error::Error for AuthenticationError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArticleError {
    Transport(NntpError),
    InvalidArticleNumber,
    InvalidMessageId,
    ArticleNotFound { status: u16, response: Vec<u8> },
    UnexpectedStatus { status: u16, response: Vec<u8> },
}

impl std::fmt::Display for ArticleError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transport(error) => write!(formatter, "{error}"),
            Self::InvalidArticleNumber => write!(formatter, "invalid article number"),
            Self::InvalidMessageId => write!(formatter, "invalid message ID"),
            Self::ArticleNotFound { status: 423, .. } => {
                write!(formatter, "article number not found")
            }
            Self::ArticleNotFound { status: 430, .. } => {
                write!(formatter, "article not found")
            }
            Self::ArticleNotFound { status, .. } => {
                write!(formatter, "article not found (status {status})")
            }
            Self::UnexpectedStatus { status, .. } => {
                write!(formatter, "unexpected article response status {status}")
            }
        }
    }
}

impl std::error::Error for ArticleError {}

enum NetworkStream {
    Plain(TcpStream),
    Tls(Box<StreamOwned<ClientConnection, TcpStream>>),
}

impl Read for NetworkStream {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Plain(stream) => stream.read(buffer),
            Self::Tls(stream) => stream.read(buffer),
        }
    }
}

impl Write for NetworkStream {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Plain(stream) => stream.write(buffer),
            Self::Tls(stream) => stream.write(buffer),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Plain(stream) => stream.flush(),
            Self::Tls(stream) => stream.flush(),
        }
    }
}

impl NetworkStream {
    fn shutdown(&self) {
        let socket = match self {
            Self::Plain(stream) => stream,
            Self::Tls(stream) => &stream.sock,
        };
        let _ = socket.shutdown(std::net::Shutdown::Both);
    }
}

pub struct NntpSession {
    stream: BufReader<NetworkStream>,
    capabilities: Option<ServerCapabilities>,
    overview_format: Option<OverviewFormat>,
    selected_group: Option<String>,
    /// Whether the greeting (or a later `MODE READER`) reported `200`
    /// (posting allowed) rather than `201`.
    posting_allowed: bool,
    /// Whether `AUTHINFO` succeeded. The greeting's posting status was
    /// given to an unauthenticated client, so it no longer applies.
    authenticated: bool,
}

impl NntpSession {
    pub fn connect(
        host: &str,
        port: u16,
        use_tls: bool,
        connect_timeout: Duration,
        io_timeout: Duration,
    ) -> Result<Self, NntpError> {
        // Plaintext sessions never verify a certificate, so they must not
        // depend on the system's certificate store.
        let root_store = if use_tls {
            root_store_from(rustls_native_certs::load_native_certs().certs)?
        } else {
            RootCertStore::empty()
        };
        Self::connect_with_roots(host, port, use_tls, connect_timeout, io_timeout, root_store)
    }

    fn connect_with_roots(
        host: &str,
        port: u16,
        use_tls: bool,
        connect_timeout: Duration,
        io_timeout: Duration,
        root_store: RootCertStore,
    ) -> Result<Self, NntpError> {
        let addresses = (host, port)
            .to_socket_addrs()
            .map_err(|_| NntpError::protocol(ProtocolError::Dns))?;

        let tcp = addresses
            .into_iter()
            .find_map(|address| TcpStream::connect_timeout(&address, connect_timeout).ok())
            .ok_or_else(|| NntpError::protocol(ProtocolError::Connection))?;
        tcp.set_read_timeout(Some(io_timeout))
            .map_err(|_| NntpError::protocol(ProtocolError::Io))?;
        tcp.set_write_timeout(Some(io_timeout))
            .map_err(|_| NntpError::protocol(ProtocolError::Io))?;

        let network = if use_tls {
            let config = ClientConfig::builder()
                .with_root_certificates(root_store)
                .with_no_client_auth();
            let server_name = ServerName::try_from(host.to_owned())
                .map_err(|_| NntpError::protocol(ProtocolError::Tls))?;
            let connection = ClientConnection::new(Arc::new(config), server_name)
                .map_err(|_| NntpError::protocol(ProtocolError::Tls))?;
            let mut tls = StreamOwned::new(connection, tcp);
            tls.conn
                .complete_io(&mut tls.sock)
                .map_err(|_| NntpError::protocol(ProtocolError::Tls))?;
            NetworkStream::Tls(Box::new(tls))
        } else {
            NetworkStream::Plain(tcp)
        };

        let mut session = Self {
            stream: BufReader::new(network),
            capabilities: None,
            overview_format: None,
            selected_group: None,
            posting_allowed: false,
            authenticated: false,
        };
        let greeting = session.read_response(false)?;
        let status = greeting.status;
        if status != 200 && status != 201 {
            return Err(NntpError::protocol(ProtocolError::UnexpectedGreeting));
        }
        session.posting_allowed = status == 200;
        Ok(session)
    }

    pub fn execute(&mut self, command: &str, multiline: bool) -> Result<NntpResponse, NntpError> {
        if command.is_empty()
            || command.len() + 2 > MAX_LINE_BYTES
            || command.contains('\r')
            || command.contains('\n')
        {
            return Err(NntpError::protocol(ProtocolError::InvalidCommand));
        }
        let stream = self.stream.get_mut();
        if stream
            .write_all(format!("{command}\r\n").as_bytes())
            .and_then(|()| stream.flush())
            .is_err()
        {
            stream.shutdown();
            return Err(NntpError::protocol(ProtocolError::Io));
        }
        self.read_response(multiline)
    }

    pub fn mode_reader(&mut self) -> Result<NntpResponse, NntpError> {
        let response = self.execute("MODE READER", false)?;
        if matches!(response.status, 200 | 201) {
            self.posting_allowed = response.status == 200;
        }
        Ok(response)
    }

    /// Whether the greeting or `MODE READER` allowed posting. After a
    /// successful login it is always true: many servers greet clients that
    /// have not logged in with `201` and allow posting once they have, so
    /// the `POST` capability, discovered again after login, decides instead.
    pub fn posting_allowed(&self) -> bool {
        self.authenticated || self.posting_allowed
    }

    /// Ends the session: sends `QUIT` and waits for its reply within the
    /// read timeout, then closes the connection. Failures are ignored,
    /// since the connection is being abandoned either way.
    pub fn quit(mut self) {
        let _ = self.execute("QUIT", false);
        self.stream.get_mut().shutdown();
    }

    fn read_response(&mut self, multiline: bool) -> Result<NntpResponse, NntpError> {
        let mut line = Vec::new();
        self.read_line(&mut line)?;
        if line.last() == Some(&b'\n') {
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            } else {
                self.stream.get_ref().shutdown();
                return Err(NntpError::protocol(ProtocolError::MalformedResponse));
            }
        } else {
            self.stream.get_ref().shutdown();
            return Err(NntpError::protocol(ProtocolError::MissingTerminator));
        }

        let Some(status) = parse_status(&line) else {
            self.stream.get_ref().shutdown();
            return Err(NntpError::protocol(ProtocolError::MalformedResponse));
        };
        let first_line = line.clone();
        let mut data = Vec::new();
        let has_multiline_data = multiline && (100..300).contains(&status);
        if has_multiline_data {
            let mut decoded_size = 0usize;
            loop {
                line.clear();
                self.read_line(&mut line).map_err(|error| {
                    if error.protocol == ProtocolError::Connection {
                        NntpError::protocol(ProtocolError::MissingTerminator)
                    } else {
                        error
                    }
                })?;
                if line.as_slice() == b".\r\n" {
                    break;
                }
                // `read_line` returns only lines ending in LF.
                line.pop();
                if line.last() != Some(&b'\r') {
                    self.stream.get_ref().shutdown();
                    return Err(NntpError::protocol(ProtocolError::InvalidMultiline));
                }
                line.pop();

                let mut decoded = std::mem::take(&mut line);
                if decoded.starts_with(b"..") {
                    decoded.remove(0);
                }
                decoded_size = decoded_size
                    .checked_add(decoded.len())
                    .and_then(|size| size.checked_add(2))
                    .ok_or_else(|| {
                        self.stream.get_ref().shutdown();
                        NntpError::protocol(ProtocolError::OversizedResponse)
                    })?;
                if decoded_size > MAX_RESPONSE_BYTES {
                    self.stream.get_ref().shutdown();
                    return Err(NntpError::protocol(ProtocolError::OversizedResponse));
                }
                data.push(decoded);
            }
        }

        Ok(NntpResponse {
            status,
            first_line,
            data,
        })
    }

    fn read_line(&mut self, line: &mut Vec<u8>) -> Result<usize, NntpError> {
        loop {
            let (bytes, complete) = {
                let buffer = match self.stream.fill_buf() {
                    Ok(buffer) => buffer,
                    Err(_) => {
                        // After a timeout a late reply could otherwise be
                        // read as the answer to the next command.
                        self.stream.get_ref().shutdown();
                        return Err(NntpError::protocol(ProtocolError::Io));
                    }
                };
                if buffer.is_empty() {
                    return Err(NntpError::protocol(ProtocolError::Connection));
                }

                let end = buffer
                    .iter()
                    .position(|byte| *byte == b'\n')
                    .map_or(buffer.len(), |index| index + 1);
                let available = MAX_LINE_BYTES + 1 - line.len();
                let copied = end.min(available);
                line.extend_from_slice(&buffer[..copied]);
                (copied, copied == end && buffer[copied - 1] == b'\n')
            };
            self.stream.consume(bytes);
            if line.len() > MAX_LINE_BYTES {
                self.stream.get_ref().shutdown();
                return Err(NntpError::protocol(ProtocolError::OversizedLine));
            }
            if complete {
                return Ok(line.len());
            }
        }
    }

    pub fn capabilities(&mut self) -> Result<NntpResponse, NntpError> {
        self.execute("CAPABILITIES", true)
    }

    pub fn discover_capabilities(&mut self) -> Result<&ServerCapabilities, NntpError> {
        let response = self.capabilities()?;
        if response.status != 101 {
            return Err(NntpError::protocol(ProtocolError::UnexpectedStatus(
                response.status,
            )));
        }
        self.capabilities = Some(ServerCapabilities::parse(&response.data));
        Ok(self
            .capabilities
            .as_ref()
            .expect("capabilities were just set"))
    }

    pub fn server_capabilities(&self) -> Option<&ServerCapabilities> {
        self.capabilities.as_ref()
    }

    pub fn authenticate(
        &mut self,
        username: &str,
        password: &str,
    ) -> Result<(), AuthenticationError> {
        if username.is_empty()
            || !username.is_ascii()
            || username
                .bytes()
                .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
            || password.is_empty()
            || password.bytes().any(|byte| byte.is_ascii_control())
        {
            return Err(AuthenticationError::InvalidArguments);
        }

        let response = self
            .execute(&format!("AUTHINFO USER {username}"), false)
            .map_err(AuthenticationError::Transport)?;
        match response.status {
            281 => {
                self.forget_pre_authentication_state();
                return Ok(());
            }
            381 => {}
            480 => return Err(AuthenticationError::ChallengeRequired),
            481 | 482 | 502 | 503 => {
                return Err(AuthenticationError::AuthenticationFailed(response.status))
            }
            status => return Err(AuthenticationError::UnexpectedStatus(status)),
        }

        let response = self
            .execute(&format!("AUTHINFO PASS {password}"), false)
            .map_err(AuthenticationError::Transport)?;
        match response.status {
            281 => {
                self.forget_pre_authentication_state();
                Ok(())
            }
            480 => Err(AuthenticationError::ChallengeRequired),
            481 | 482 | 502 | 503 => {
                Err(AuthenticationError::AuthenticationFailed(response.status))
            }
            status => Err(AuthenticationError::UnexpectedStatus(status)),
        }
    }

    /// RFC 4643 section 2.5: after authenticating, capabilities learned
    /// before it may be wrong (servers often list `OVER` or `READER` only to
    /// authenticated clients), so they and the overview format are dropped
    /// and must be discovered again. The greeting's posting status is
    /// superseded the same way (see [`posting_allowed`](Self::posting_allowed)).
    fn forget_pre_authentication_state(&mut self) {
        self.authenticated = true;
        self.capabilities = None;
        self.overview_format = None;
    }

    pub fn list_active(&mut self) -> Result<NntpResponse, NntpError> {
        self.execute("LIST ACTIVE", true)
    }

    /// The `LIST ACTIVE` rows of the named groups only, asked for with
    /// comma-joined wildmat commands (see
    /// [`active::plan_named_list_commands`]). Groups the server does not list
    /// are absent; malformed row numbers count across all responses. A
    /// non-`215` answer to any command is returned as
    /// [`NamedActiveList::PatternRejected`] for the caller to handle.
    pub fn list_active_groups(&mut self, names: &[&str]) -> Result<NamedActiveList, NntpError> {
        let plan = active::plan_named_list_commands(names);
        let mut list = active::ActiveGroupList {
            groups: Vec::new(),
            invalid_lines: Vec::new(),
        };
        let mut lines_seen = 0;
        for command in &plan.commands {
            let response = self.execute(command, true)?;
            if response.status != 215 {
                return Ok(NamedActiveList::PatternRejected {
                    status: response.status,
                });
            }
            let parsed = active::parse_active_groups(&response.data);
            list.groups.extend(parsed.groups);
            list.invalid_lines
                .extend(parsed.invalid_lines.into_iter().map(|mut invalid| {
                    invalid.line_number += lines_seen;
                    invalid
                }));
            lines_seen += response.data.len();
        }
        active::retain_named_groups(&mut list, names);
        Ok(NamedActiveList::Listed {
            list,
            unlistable: plan.unlistable,
        })
    }

    /// The `LIST ACTIVE` posting status of one group, or `None` when the
    /// server does not answer the single-group form or does not list it.
    pub fn group_posting_status(
        &mut self,
        name: &str,
    ) -> Result<Option<active::PostingStatus>, NntpError> {
        if !group::is_valid_group_argument(name) {
            return Err(NntpError::protocol(ProtocolError::InvalidCommand));
        }
        let response = self.execute(&format!("LIST ACTIVE {name}"), true)?;
        if response.status != 215 {
            return Ok(None);
        }
        Ok(active::parse_active_groups(&response.data)
            .groups
            .into_iter()
            .find(|group| group.name == name)
            .map(|group| group.posting_status))
    }

    /// Posts an article given as header lines, a blank line, and body lines
    /// without line endings. Never retried automatically.
    pub fn post(&mut self, article: &[Vec<u8>]) -> Result<(), PostError> {
        let wire = post::encode_article(article)?;
        let response = self.execute("POST", false).map_err(PostError::Transport)?;
        match response.status {
            340 => {}
            440 => {
                return Err(PostError::NotPermitted {
                    response: response.first_line,
                })
            }
            status => {
                return Err(PostError::UnexpectedStatus {
                    status,
                    response: response.first_line,
                })
            }
        }
        let stream = self.stream.get_mut();
        if stream
            .write_all(&wire)
            .and_then(|()| stream.flush())
            .is_err()
        {
            // The server may hold part of the article; nothing sent later on
            // this connection could be framed reliably.
            stream.shutdown();
            return Err(PostError::Transport(NntpError::protocol(ProtocolError::Io)));
        }
        let response = self.read_response(false).map_err(PostError::Transport)?;
        match response.status {
            240 => Ok(()),
            441 => Err(PostError::Failed {
                response: response.first_line,
            }),
            status => Err(PostError::UnexpectedStatus {
                status,
                response: response.first_line,
            }),
        }
    }

    pub fn select_group(
        &mut self,
        name: &str,
    ) -> Result<GroupSelection, group::GroupSelectionError> {
        if !group::is_valid_group_argument(name) {
            return Err(group::GroupSelectionError::InvalidName);
        }
        let response = self
            .execute(&format!("GROUP {name}"), false)
            .map_err(group::GroupSelectionError::Transport)?;
        let selection = group::parse_group_response(response, name)?;
        self.selected_group = Some(selection.name.clone());
        Ok(selection)
    }

    pub fn overview_format(&mut self) -> Result<&OverviewFormat, OverviewError> {
        if self.overview_format.is_none() {
            let response = self
                .execute("LIST OVERVIEW.FMT", true)
                .map_err(OverviewError::Transport)?;
            let format = match response.status {
                215 => OverviewFormat::parse(&response.data),
                500..=502 => OverviewFormat::standard(),
                status => return Err(OverviewError::UnexpectedStatus(status)),
            };
            self.overview_format = Some(format);
        }
        Ok(self
            .overview_format
            .as_ref()
            .expect("overview format was just set"))
    }

    pub fn list_overview(&mut self, range: ArticleRange) -> Result<OverviewRows, OverviewError> {
        if range.first == 0 || range.last < range.first {
            return Err(OverviewError::InvalidRange);
        }
        if self.selected_group.is_none() {
            return Err(OverviewError::NoSelectedGroup);
        }
        let capabilities = self
            .capabilities
            .as_ref()
            .ok_or(OverviewError::CapabilitiesNotLoaded)?;
        if !capabilities.supports_overview() {
            return Err(OverviewError::Unsupported);
        }
        let command = capabilities
            .overview_command()
            .ok_or(OverviewError::Unsupported)?;
        let format = self.overview_format()?.clone();
        let response = self
            .execute(&format!("{command} {}-{}", range.first, range.last), true)
            .map_err(OverviewError::Transport)?;
        let rows = overview::ensure_overview_status(response)?;
        Ok(overview::parse_overview_rows(&rows, &format, range))
    }

    pub fn article_headers(&mut self, article_number: u64) -> Result<Vec<Vec<u8>>, ArticleError> {
        self.fetch_article_part("HEAD", article_number, 221)
    }

    pub fn article_body(&mut self, article_number: u64) -> Result<Vec<Vec<u8>>, ArticleError> {
        self.fetch_article_part("BODY", article_number, 222)
    }

    /// The headers of the article with `message_id`, which need not be in
    /// the current group.
    pub fn article_headers_by_id(
        &mut self,
        message_id: &MessageId,
    ) -> Result<Vec<Vec<u8>>, ArticleError> {
        // Message IDs never contain whitespace or controls; requiring ASCII
        // as well keeps the command line printable.
        let id = std::str::from_utf8(message_id.as_bytes())
            .ok()
            .filter(|id| id.is_ascii())
            .ok_or(ArticleError::InvalidMessageId)?;
        self.fetch_article_lines(&format!("HEAD <{id}>"), 221)
    }

    fn fetch_article_part(
        &mut self,
        command: &str,
        article_number: u64,
        success_status: u16,
    ) -> Result<Vec<Vec<u8>>, ArticleError> {
        if article_number == 0 {
            return Err(ArticleError::InvalidArticleNumber);
        }
        self.fetch_article_lines(&format!("{command} {article_number}"), success_status)
    }

    fn fetch_article_lines(
        &mut self,
        command: &str,
        success_status: u16,
    ) -> Result<Vec<Vec<u8>>, ArticleError> {
        let response = self
            .execute(command, true)
            .map_err(ArticleError::Transport)?;
        if matches!(response.status, 423 | 430) {
            return Err(ArticleError::ArticleNotFound {
                status: response.status,
                response: response.first_line,
            });
        }
        if response.status != success_status {
            return Err(ArticleError::UnexpectedStatus {
                status: response.status,
                response: response.first_line,
            });
        }
        Ok(response.data)
    }
}

/// A root store of the `certificates` rustls can use. System stores can hold
/// certificates rustls rejects; skipping them keeps the rest usable. With
/// none usable, TLS cannot verify any server.
fn root_store_from(
    certificates: Vec<rustls::pki_types::CertificateDer<'static>>,
) -> Result<RootCertStore, NntpError> {
    let mut root_store = RootCertStore::empty();
    root_store.add_parsable_certificates(certificates);
    if root_store.is_empty() {
        return Err(NntpError::protocol(ProtocolError::Tls));
    }
    Ok(root_store)
}

/// A non-empty run of ASCII digits as a number, or `None` on any other byte
/// or overflow.
pub(super) fn parse_decimal(value: &[u8]) -> Option<u64> {
    if value.is_empty() || !value.iter().all(u8::is_ascii_digit) {
        return None;
    }
    value.iter().try_fold(0u64, |number, digit| {
        number.checked_mul(10)?.checked_add(u64::from(digit - b'0'))
    })
}

fn parse_status(line: &[u8]) -> Option<u16> {
    if line.len() < 3
        || !line[..3].iter().all(u8::is_ascii_digit)
        || (line.len() > 3 && line[3] != b' ')
    {
        return None;
    }
    let status = std::str::from_utf8(&line[..3]).ok()?.parse().ok()?;
    Some(status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{connect, fake_server, read_command};
    use active::{
        parse_active_groups, ActiveGroup, ActiveGroupList, InvalidActiveLine,
        InvalidActiveLineReason, PostingStatus,
    };
    use group::GroupSelectionError;
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::thread;

    #[test]
    fn quit_sends_quit_and_closes_the_connection() {
        let (address, server) = fake_server(|stream| {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut writer = stream;
            writer.write_all(b"200 ready\r\n").unwrap();
            read_command(&mut reader, "QUIT");
            writer.write_all(b"205 bye\r\n").unwrap();
            let mut rest = String::new();
            assert_eq!(reader.read_line(&mut rest).unwrap(), 0);
        });
        connect(address).unwrap().quit();
        server.join().unwrap();
    }

    #[test]
    fn quit_ignores_a_server_that_already_hung_up() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 ready\r\n").unwrap();
        });
        let session = connect(address).unwrap();
        server.join().unwrap();
        session.quit();
    }

    #[test]
    fn parses_status() {
        assert_eq!(parse_status(b"211 5 1 10 example"), Some(211));
        assert_eq!(parse_status(b"not a response"), None);
    }

    #[test]
    fn protocol_errors_display_readable_messages() {
        let errors = [
            ProtocolError::InvalidCommand,
            ProtocolError::UnexpectedStatus(500),
            ProtocolError::MalformedResponse,
            ProtocolError::OversizedLine,
            ProtocolError::OversizedResponse,
            ProtocolError::MissingTerminator,
            ProtocolError::InvalidMultiline,
            ProtocolError::UnexpectedGreeting,
            ProtocolError::Tls,
            ProtocolError::Dns,
            ProtocolError::Connection,
            ProtocolError::Io,
        ];
        for error in errors {
            let text = NntpError::protocol(error.clone()).to_string();
            assert!(!text.is_empty() && text != format!("{error:?}"), "{text}");
        }
        assert_eq!(
            ProtocolError::UnexpectedStatus(500).to_string(),
            "unexpected status 500"
        );
    }

    #[test]
    fn decimal_parsing_rejects_non_digits_and_overflow() {
        assert_eq!(parse_decimal(b"0"), Some(0));
        assert_eq!(parse_decimal(b"18446744073709551615"), Some(u64::MAX));
        assert_eq!(parse_decimal(b"18446744073709551616"), None);
        for bad in [&b""[..], b"-1", b"+1", b" 1", b"1a"] {
            assert_eq!(parse_decimal(bad), None);
        }
    }

    #[test]
    fn rejects_unexpected_greeting() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"400 unavailable\r\n").unwrap();
        });
        let error = connect(address).err().unwrap();
        assert_eq!(error.protocol, ProtocolError::UnexpectedGreeting);
        server.join().unwrap();
    }

    #[test]
    fn startup_sends_mode_capabilities_and_list_active() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 server ready\r\n").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());

            read_command(&mut reader, "MODE READER");
            stream
                .write_all(b"500 MODE READER unsupported\r\n")
                .unwrap();

            read_command(&mut reader, "CAPABILITIES");
            stream
                .write_all(b"101 Capability list\r\nMODE-READER\r\nLIST ACTIVE\r\n.\r\n")
                .unwrap();

            read_command(&mut reader, "LIST ACTIVE");
            stream
                .write_all(
                    b"215 Active groups\r\n\
                      misc.test 10 1 y\r\n\
                      comp.test 25 20 m\r\n\
                      legacy.group 40 30 x\r\n\
                      malformed.group bad 1 n\r\n\
                      .\r\n",
                )
                .unwrap();
        });

        let mut session = connect(address).unwrap();
        assert_eq!(session.mode_reader().unwrap().status, 500);

        let capabilities = session.capabilities().unwrap();
        assert_eq!(capabilities.status, 101);
        assert_eq!(
            capabilities.data,
            [b"MODE-READER".to_vec(), b"LIST ACTIVE".to_vec()]
        );

        let active = session.list_active().unwrap();
        assert_eq!(active.status, 215);
        assert_eq!(
            parse_active_groups(&active.data),
            ActiveGroupList {
                groups: [
                    ActiveGroup {
                        name: "misc.test".into(),
                        first_article: 1,
                        last_article: 10,
                        posting_status: PostingStatus::Allowed,
                    },
                    ActiveGroup {
                        name: "comp.test".into(),
                        first_article: 20,
                        last_article: 25,
                        posting_status: PostingStatus::Moderated,
                    },
                    ActiveGroup {
                        name: "legacy.group".into(),
                        first_article: 30,
                        last_article: 40,
                        posting_status: PostingStatus::Unknown(b"x".to_vec()),
                    },
                ]
                .to_vec(),
                invalid_lines: [InvalidActiveLine {
                    line_number: 4,
                    reason: InvalidActiveLineReason::ArticleNumber,
                }]
                .to_vec(),
            }
        );
        server.join().unwrap();
    }

    fn group_names(list: &ActiveGroupList) -> Vec<&str> {
        list.groups
            .iter()
            .map(|group| group.name.as_str())
            .collect()
    }

    #[test]
    fn lists_named_groups_in_batches_and_keeps_only_requested_rows() {
        let long = "a".repeat(480);
        let first_command = format!("LIST ACTIVE {long},misc.test");
        let (address, server) = fake_server(move |mut stream| {
            stream.write_all(b"200 server ready\r\n").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            read_command(&mut reader, &first_command);
            stream
                .write_all(
                    format!(
                        "215 list follows\r\n\
                         misc.test 10 1 y\r\n\
                         unasked.group 5 1 y\r\n\
                         bad.row x 1 y\r\n\
                         {long} 3 1 n\r\n\
                         .\r\n"
                    )
                    .as_bytes(),
                )
                .unwrap();
            read_command(&mut reader, "LIST ACTIVE comp.lang.c");
            stream
                .write_all(b"215 list follows\r\nworse.row 1\r\n.\r\n")
                .unwrap();
        });

        let long = "a".repeat(480);
        let mut session = connect(address).unwrap();
        let NamedActiveList::Listed { list, unlistable } = session
            .list_active_groups(&[&long, "misc.test", "comp.lang.c", "bad*"])
            .unwrap()
        else {
            panic!("expected a listing");
        };
        assert_eq!(group_names(&list), ["misc.test", long.as_str()]);
        assert_eq!(
            list.invalid_lines,
            [
                InvalidActiveLine {
                    line_number: 3,
                    reason: InvalidActiveLineReason::ArticleNumber,
                },
                InvalidActiveLine {
                    line_number: 5,
                    reason: InvalidActiveLineReason::FieldCount,
                },
            ]
        );
        assert_eq!(unlistable, ["bad*"]);
        server.join().unwrap();
    }

    #[test]
    fn named_group_listing_reports_a_rejected_pattern() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 server ready\r\n").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            read_command(&mut reader, "LIST ACTIVE misc.test");
            stream.write_all(b"501 syntax error\r\n").unwrap();
            // The session stays usable after the rejection.
            read_command(&mut reader, "LIST ACTIVE");
            stream
                .write_all(b"215 list follows\r\nmisc.test 10 1 y\r\n.\r\n")
                .unwrap();
        });

        let mut session = connect(address).unwrap();
        assert_eq!(
            session.list_active_groups(&["misc.test"]).unwrap(),
            NamedActiveList::PatternRejected { status: 501 }
        );
        assert_eq!(session.list_active().unwrap().status, 215);
        server.join().unwrap();
    }

    #[test]
    fn named_group_listing_sends_nothing_without_listable_names() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 server ready\r\n").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            // The next command must be the caller's own, not a LIST ACTIVE.
            read_command(&mut reader, "DATE");
            stream.write_all(b"111 20260101000000\r\n").unwrap();
        });

        let mut session = connect(address).unwrap();
        assert_eq!(
            session.list_active_groups(&[]).unwrap(),
            NamedActiveList::Listed {
                list: ActiveGroupList {
                    groups: Vec::new(),
                    invalid_lines: Vec::new(),
                },
                unlistable: Vec::new(),
            }
        );
        let NamedActiveList::Listed { unlistable, .. } =
            session.list_active_groups(&["only?wild"]).unwrap()
        else {
            panic!("expected a listing");
        };
        assert_eq!(unlistable, ["only?wild"]);
        assert_eq!(session.execute("DATE", false).unwrap().status, 111);
        server.join().unwrap();
    }

    #[test]
    fn authenticates_after_user_password_challenge() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 server ready\r\n").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            read_command(&mut reader, "AUTHINFO USER reader");
            stream.write_all(b"381 password required\r\n").unwrap();
            read_command(&mut reader, "AUTHINFO PASS secret");
            stream
                .write_all(b"281 authentication accepted\r\n")
                .unwrap();
        });
        let mut session = connect(address).unwrap();
        session.authenticate("reader", "secret").unwrap();
        server.join().unwrap();
    }

    #[test]
    fn accepts_user_only_authentication_and_rejects_bad_credentials() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 server ready\r\n").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            read_command(&mut reader, "AUTHINFO USER reader");
            stream.write_all(b"281 already authenticated\r\n").unwrap();
            read_command(&mut reader, "AUTHINFO USER rejected");
            stream
                .write_all(b"481 authentication rejected\r\n")
                .unwrap();
        });
        let mut session = connect(address).unwrap();
        session.authenticate("reader", "unused").unwrap();
        assert_eq!(
            session.authenticate("rejected", "secret"),
            Err(AuthenticationError::AuthenticationFailed(481))
        );
        server.join().unwrap();
    }

    #[test]
    fn authentication_discards_capabilities_learned_before_it() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 server ready\r\n").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            read_command(&mut reader, "CAPABILITIES");
            stream
                .write_all(b"101 before\r\nVERSION 2\r\nAUTHINFO USER\r\n.\r\n")
                .unwrap();
            read_command(&mut reader, "AUTHINFO USER reader");
            stream.write_all(b"381 password required\r\n").unwrap();
            read_command(&mut reader, "AUTHINFO PASS secret");
            stream.write_all(b"281 accepted\r\n").unwrap();
            read_command(&mut reader, "CAPABILITIES");
            stream
                .write_all(b"101 after\r\nVERSION 2\r\nREADER\r\nOVER\r\n.\r\n")
                .unwrap();
        });
        let mut session = connect(address).unwrap();
        assert!(!session.discover_capabilities().unwrap().supports_overview());
        session.authenticate("reader", "secret").unwrap();
        assert_eq!(session.server_capabilities(), None);
        assert!(session.discover_capabilities().unwrap().supports_overview());
        server.join().unwrap();
    }

    #[test]
    fn rejects_bad_password_and_reports_authentication_challenges() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 server ready\r\n").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            read_command(&mut reader, "AUTHINFO USER reader");
            stream.write_all(b"381 password required\r\n").unwrap();
            read_command(&mut reader, "AUTHINFO PASS bad");
            stream.write_all(b"481 password rejected\r\n").unwrap();
            read_command(&mut reader, "AUTHINFO USER challenged");
            stream
                .write_all(b"480 authentication required\r\n")
                .unwrap();
        });
        let mut session = connect(address).unwrap();
        assert_eq!(
            session.authenticate("reader", "bad"),
            Err(AuthenticationError::AuthenticationFailed(481))
        );
        assert_eq!(
            session.authenticate("challenged", "secret"),
            Err(AuthenticationError::ChallengeRequired)
        );
        server.join().unwrap();
    }

    #[test]
    fn authentication_errors_never_contain_the_credentials() {
        const USER: &str = "reader-name-7f3a";
        const PASS: &str = "pass-word-9c1e";
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 server ready\r\n").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            // The server echoes the credentials back in every reply.
            let user = format!("AUTHINFO USER {USER}");
            let pass = format!("AUTHINFO PASS {PASS}");
            read_command(&mut reader, &user);
            stream
                .write_all(format!("381 {USER}\r\n").as_bytes())
                .unwrap();
            read_command(&mut reader, &pass);
            stream
                .write_all(format!("481 {PASS}\r\n").as_bytes())
                .unwrap();
            read_command(&mut reader, &user);
            stream
                .write_all(format!("381 {USER}\r\n").as_bytes())
                .unwrap();
            read_command(&mut reader, &pass);
            stream
                .write_all(format!("299 {PASS}\r\n").as_bytes())
                .unwrap();
            read_command(&mut reader, &user);
            stream
                .write_all(format!("399 {USER} {PASS}\r\n").as_bytes())
                .unwrap();
            read_command(&mut reader, &user);
            stream
                .write_all(format!("381 {USER}\r\n").as_bytes())
                .unwrap();
            read_command(&mut reader, &pass);
            // Disconnect mid-exchange.
        });
        let mut session = connect(address).unwrap();
        let errors = [
            session.authenticate(USER, PASS).unwrap_err(),
            session.authenticate(USER, PASS).unwrap_err(),
            session.authenticate(USER, PASS).unwrap_err(),
            session.authenticate(USER, PASS).unwrap_err(),
            session.authenticate("bad user", PASS).unwrap_err(),
        ];
        assert_eq!(
            errors,
            [
                AuthenticationError::AuthenticationFailed(481),
                AuthenticationError::UnexpectedStatus(299),
                AuthenticationError::UnexpectedStatus(399),
                AuthenticationError::Transport(NntpError::protocol(ProtocolError::Connection)),
                AuthenticationError::InvalidArguments,
            ]
        );
        for error in &errors {
            for text in [error.to_string(), format!("{error:?}")] {
                assert!(!text.contains(USER) && !text.contains(PASS), "{text}");
            }
        }
        server.join().unwrap();
    }

    #[test]
    fn rejects_authentication_arguments_that_could_inject_commands() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 server ready\r\n").unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut byte = [0];
            assert_eq!(stream.read(&mut byte).unwrap(), 0);
        });
        let mut session = connect(address).unwrap();
        assert_eq!(
            session.authenticate("reader\r\nNOOP", "secret"),
            Err(AuthenticationError::InvalidArguments)
        );
        assert_eq!(
            session.authenticate("reader", "secret\r\nNOOP"),
            Err(AuthenticationError::InvalidArguments)
        );
        assert_eq!(
            session.authenticate("reader", "secret\tvalue"),
            Err(AuthenticationError::InvalidArguments)
        );
        drop(session);
        server.join().unwrap();
    }

    #[test]
    fn selects_group_and_parses_server_article_range() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 server ready\r\n").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            read_command(&mut reader, "GROUP comp.test");
            stream.write_all(b"211 10 101 110 comp.test\r\n").unwrap();
        });

        let mut session = connect(address).unwrap();
        let selection = session.select_group("comp.test").unwrap();
        assert_eq!(selection.name, "comp.test");
        assert_eq!(selection.count, 10);
        assert_eq!(selection.first_article, 101);
        assert_eq!(selection.last_article, 110);
        assert!(selection.count_consistent);
        server.join().unwrap();
    }

    #[test]
    fn fetches_bounded_named_overview_using_advertised_over_command() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 server ready\r\n").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());

            read_command(&mut reader, "CAPABILITIES");
            stream
                .write_all(b"101 capabilities\r\nREADER\r\nOVER\r\n.\r\n")
                .unwrap();

            read_command(&mut reader, "GROUP comp.test");
            stream.write_all(b"211 10 1 10 comp.test\r\n").unwrap();

            read_command(&mut reader, "LIST OVERVIEW.FMT");
            stream
                .write_all(
                    b"215 overview format\r\n\
                      Subject:\r\n\
                      From:\r\n\
                      Date:\r\n\
                      Message-ID:\r\n\
                      References:\r\n\
                      Xref:\r\n\
                      :bytes\r\n\
                      :lines\r\n\
                      .\r\n",
                )
                .unwrap();

            read_command(&mut reader, "OVER 4-6");
            stream
                .write_all(
                    b"224 overview follows\r\n\
                      4\tFirst\tA <a@b>\tdate\t<first@b>\t\tserver comp.test:4\t12\t2\r\n\
                      malformed\trow\r\n\
                      7\tOutside\tA <a@b>\tdate\t<outside@b>\t\tserver comp.test:7\t12\t2\r\n\
                      5\tLast\tA <a@b>\tdate\t<old@b>\t\tserver comp.test:5\t12\t2\r\n\
                      5\tLast duplicate\tA <a@b>\tdate\t<new@b>\t\tserver comp.test:5\t14\t3\r\n\
                      .\r\n",
                )
                .unwrap();
        });

        let mut session = connect(address).unwrap();
        let capabilities = session.discover_capabilities().unwrap();
        assert_eq!(capabilities.overview_command(), Some("OVER"));
        session.select_group("comp.test").unwrap();
        let rows = session
            .list_overview(ArticleRange { first: 4, last: 6 })
            .unwrap();
        assert_eq!(
            rows.articles
                .iter()
                .map(|article| article.article_number)
                .collect::<Vec<_>>(),
            [4, 5]
        );
        assert_eq!(
            rows.articles[1].subject.as_deref(),
            Some(b"Last duplicate".as_slice())
        );
        assert_eq!(
            rows.articles[1].message_id.as_deref(),
            Some(b"new@b".as_slice())
        );
        assert_eq!(rows.articles[0].unknown_fields[0].1, b"server comp.test:4");
        assert_eq!(rows.invalid_rows[0].line_number, 2);
        assert_eq!(rows.out_of_range_rows, [3]);
        server.join().unwrap();
    }

    #[test]
    fn fetches_unnamed_overview_with_xover_and_handles_empty_and_error_responses() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 server ready\r\n").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());

            read_command(&mut reader, "CAPABILITIES");
            stream
                .write_all(b"101 capabilities\r\nXOVER\r\n.\r\n")
                .unwrap();

            read_command(&mut reader, "GROUP comp.test");
            stream.write_all(b"211 10 1 10 comp.test\r\n").unwrap();

            read_command(&mut reader, "LIST OVERVIEW.FMT");
            stream.write_all(b"500 format unavailable\r\n").unwrap();

            read_command(&mut reader, "XOVER 20-25");
            stream.write_all(b"224 overview follows\r\n.\r\n").unwrap();

            read_command(&mut reader, "XOVER 26-30");
            stream.write_all(b"503 temporary failure\r\n").unwrap();
        });

        let mut session = connect(address).unwrap();
        assert_eq!(
            session.discover_capabilities().unwrap().overview_command(),
            Some("XOVER")
        );
        session.select_group("comp.test").unwrap();
        let empty = session
            .list_overview(ArticleRange {
                first: 20,
                last: 25,
            })
            .unwrap();
        assert!(empty.articles.is_empty());
        assert!(empty.invalid_rows.is_empty());
        assert_eq!(
            session.list_overview(ArticleRange {
                first: 26,
                last: 30,
            }),
            Err(OverviewError::UnexpectedStatus(503))
        );
        server.join().unwrap();
    }

    #[test]
    fn fetches_article_headers_and_dot_unstuffs_body_bytes() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 server ready\r\n").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());

            read_command(&mut reader, "HEAD 42");
            stream
                .write_all(
                    b"221 42 article headers follow\r\nSubject: test\r\nX-Raw: \xff\r\n.\r\n",
                )
                .unwrap();

            read_command(&mut reader, "BODY 42");
            stream
                .write_all(b"222 42 article body follows\r\nfirst line\r\n..leading dot\r\n\xffraw\r\n.\r\n")
                .unwrap();
        });

        let mut session = connect(address).unwrap();
        assert_eq!(
            session.article_headers(42).unwrap(),
            [b"Subject: test".to_vec(), b"X-Raw: \xff".to_vec()]
        );
        assert_eq!(
            session.article_body(42).unwrap(),
            [
                b"first line".to_vec(),
                b".leading dot".to_vec(),
                b"\xffraw".to_vec(),
            ]
        );
        server.join().unwrap();
    }

    #[test]
    fn distinguishes_missing_articles_and_rejects_article_zero() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 server ready\r\n").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());

            read_command(&mut reader, "HEAD 10");
            stream.write_all(b"423 no such article number\r\n").unwrap();

            read_command(&mut reader, "BODY 11");
            stream
                .write_all(b"430 no article with that message-id\r\n")
                .unwrap();
        });

        let mut session = connect(address).unwrap();
        assert_eq!(
            session.article_headers(0),
            Err(ArticleError::InvalidArticleNumber)
        );
        assert_eq!(
            session.article_headers(10),
            Err(ArticleError::ArticleNotFound {
                status: 423,
                response: b"423 no such article number".to_vec(),
            })
        );
        assert_eq!(
            session.article_body(11),
            Err(ArticleError::ArticleNotFound {
                status: 430,
                response: b"430 no article with that message-id".to_vec(),
            })
        );
        server.join().unwrap();
    }

    #[test]
    fn fetches_headers_by_message_id_and_reports_expired_articles() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 server ready\r\n").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            read_command(&mut reader, "HEAD <parent@example>");
            stream
                .write_all(
                    b"221 0 <parent@example>\r\n\
                      Message-ID: <parent@example>\r\n\
                      Xref: news.example comp.test:7\r\n\
                      .\r\n",
                )
                .unwrap();
            read_command(&mut reader, "HEAD <gone@example>");
            stream
                .write_all(b"430 no article with that message-id\r\n")
                .unwrap();
        });

        let mut session = connect(address).unwrap();
        let id = |value: &[u8]| crate::model::article::MessageId::parse(value).unwrap();
        assert_eq!(
            session
                .article_headers_by_id(&id(b"<parent@example>"))
                .unwrap(),
            [
                b"Message-ID: <parent@example>".to_vec(),
                b"Xref: news.example comp.test:7".to_vec()
            ]
        );
        assert_eq!(
            session.article_headers_by_id(&id(b"<gone@example>")),
            Err(ArticleError::ArticleNotFound {
                status: 430,
                response: b"430 no article with that message-id".to_vec(),
            })
        );
        assert_eq!(
            session.article_headers_by_id(&id("<caf\u{e9}@example>".as_bytes())),
            Err(ArticleError::InvalidMessageId)
        );
        server.join().unwrap();
    }

    #[test]
    fn plans_newest_unread_group_ranges_and_requests_bounded_chunks() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 server ready\r\n").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());

            read_command(&mut reader, "CAPABILITIES");
            stream
                .write_all(b"101 capabilities\r\nOVER\r\n.\r\n")
                .unwrap();

            read_command(&mut reader, "GROUP comp.test");
            stream.write_all(b"211 10 1 10 comp.test\r\n").unwrap();

            read_command(&mut reader, "LIST OVERVIEW.FMT");
            stream.write_all(b"500 no format\r\n").unwrap();

            read_command(&mut reader, "OVER 5-6");
            stream
                .write_all(b"224 overview\r\n5\tFive\r\n6\tSix\r\n.\r\n")
                .unwrap();

            read_command(&mut reader, "OVER 9-10");
            stream
                .write_all(b"224 overview\r\n9\tNine\r\n10\tTen\r\n.\r\n")
                .unwrap();
        });

        let mut session = connect(address).unwrap();
        session.discover_capabilities().unwrap();
        let group = session.select_group("comp.test").unwrap();
        let newsrc = crate::persistence::newsrc::NewsrcState::parse("comp.test: 1-4,7-8");
        // Unread articles only: no read context.
        let ranges = crate::persistence::newsrc::plan_overview_chunks(
            group.first_article,
            group.last_article,
            &newsrc.state.entry("comp.test").unwrap().read_ranges,
            4,
            0,
            2,
        );
        assert_eq!(
            ranges,
            [
                ArticleRange { first: 5, last: 6 },
                ArticleRange { first: 9, last: 10 },
            ]
        );

        let mut articles = Vec::new();
        for range in ranges {
            articles.extend(session.list_overview(range).unwrap().articles);
        }
        assert_eq!(
            articles
                .iter()
                .map(|article| article.article_number)
                .collect::<Vec<_>>(),
            [5, 6, 9, 10]
        );
        server.join().unwrap();
    }

    #[test]
    fn rejects_overview_requests_without_capabilities_or_valid_range() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 server ready\r\n").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            read_command(&mut reader, "GROUP comp.test");
            stream.write_all(b"211 1 1 1 comp.test\r\n").unwrap();
        });
        let mut session = connect(address).unwrap();
        session.select_group("comp.test").unwrap();
        assert_eq!(
            session.list_overview(ArticleRange { first: 1, last: 1 }),
            Err(OverviewError::CapabilitiesNotLoaded)
        );
        assert_eq!(
            session.list_overview(ArticleRange { first: 0, last: 1 }),
            Err(OverviewError::InvalidRange)
        );
        server.join().unwrap();
    }

    #[test]
    fn reports_unknown_group_without_constructing_a_selection() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 server ready\r\n").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            read_command(&mut reader, "GROUP missing.group");
            stream
                .write_all(b"411 no such group available\r\n")
                .unwrap();
        });

        let mut session = connect(address).unwrap();
        assert_eq!(
            session.select_group("missing.group"),
            Err(GroupSelectionError::UnknownGroup {
                response: b"411 no such group available".to_vec(),
            })
        );
        server.join().unwrap();
    }

    #[test]
    fn rejects_group_names_that_could_inject_commands() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 server ready\r\n").unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut byte = [0];
            assert_eq!(stream.read(&mut byte).unwrap(), 0);
        });
        let mut session = connect(address).unwrap();
        assert_eq!(
            session.select_group("comp.test\r\nLIST ACTIVE"),
            Err(GroupSelectionError::InvalidName)
        );
        drop(session);
        server.join().unwrap();
    }

    #[test]
    fn returns_server_error_status_without_reclassifying_it() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 server ready\r\n").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            read_command(&mut reader, "LIST ACTIVE");
            stream.write_all(b"411 no such group\r\n").unwrap();
        });

        let mut session = connect(address).unwrap();
        let response = session.execute("LIST ACTIVE", false).unwrap();
        assert_eq!(response.status, 411);
        assert_eq!(response.first_line, b"411 no such group");
        server.join().unwrap();
    }

    #[test]
    fn rejects_malformed_line_endings() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 server ready\n").unwrap();
        });
        let error = connect(address).err().unwrap();
        assert_eq!(error.protocol, ProtocolError::MalformedResponse);
        server.join().unwrap();
    }

    #[test]
    fn rejects_non_numeric_status_lines() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"abc not an NNTP response\r\n").unwrap();
        });
        let error = connect(address).err().unwrap();
        assert_eq!(error.protocol, ProtocolError::MalformedResponse);
        server.join().unwrap();
    }

    #[test]
    fn reports_disconnect_before_greeting() {
        let (address, server) = fake_server(|_stream| {});
        let error = connect(address).err().unwrap();
        assert_eq!(error.protocol, ProtocolError::Connection);
        server.join().unwrap();
    }

    #[test]
    fn rejects_commands_that_could_inject_a_second_command() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 server ready\r\n").unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut byte = [0];
            assert_eq!(stream.read(&mut byte).unwrap(), 0);
        });
        let mut session = connect(address).unwrap();
        let error = session.execute("QUIT\r\nLIST ACTIVE", false).unwrap_err();
        assert_eq!(error.protocol, ProtocolError::InvalidCommand);
        drop(session);
        server.join().unwrap();
    }

    #[test]
    fn rejects_oversized_lines_and_closes_the_connection() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 server ready\r\n").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            read_command(&mut reader, "LIST ACTIVE");
            let mut response = b"215 groups\r\n".to_vec();
            response.extend(std::iter::repeat_n(b'x', MAX_LINE_BYTES));
            response.extend_from_slice(b"\r\n");
            let _ = stream.write_all(&response);
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut byte = [0];
            assert_eq!(stream.read(&mut byte).unwrap(), 0);
        });

        let mut session = connect(address).unwrap();
        let error = session.list_active().unwrap_err();
        assert_eq!(error.protocol, ProtocolError::OversizedLine);
        assert_eq!(
            session.execute("NOOP", false).unwrap_err().protocol,
            ProtocolError::Io,
            "the connection must be closed"
        );
        server.join().unwrap();
    }

    #[test]
    fn rejects_oversized_multiline_responses_and_closes_the_connection() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 server ready\r\n").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            read_command(&mut reader, "LIST ACTIVE");

            let mut response = b"215 groups\r\n".to_vec();
            let line = vec![b'x'; 60_000];
            for _ in 0..=MAX_RESPONSE_BYTES / (line.len() + 2) {
                response.extend_from_slice(&line);
                response.extend_from_slice(b"\r\n");
            }
            let _ = stream.write_all(&response);
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut byte = [0];
            assert_eq!(stream.read(&mut byte).unwrap(), 0);
        });

        let mut session = connect(address).unwrap();
        let error = session.list_active().unwrap_err();
        assert_eq!(error.protocol, ProtocolError::OversizedResponse);
        assert_eq!(
            session.execute("NOOP", false).unwrap_err().protocol,
            ProtocolError::Io,
            "the connection must be closed"
        );
        server.join().unwrap();
    }

    #[test]
    fn reports_missing_multiline_terminator() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 server ready\r\n").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            read_command(&mut reader, "LIST ACTIVE");
            stream
                .write_all(b"215 groups\r\nmisc.test 2 1 y\r\n")
                .unwrap();
            stream.shutdown(std::net::Shutdown::Both).unwrap();
        });

        let mut session = connect(address).unwrap();
        let error = session.list_active().unwrap_err();
        assert_eq!(error.protocol, ProtocolError::MissingTerminator);
        server.join().unwrap();
    }

    #[test]
    fn rejects_multiline_data_without_crlf() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 server ready\r\n").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            read_command(&mut reader, "LIST ACTIVE");
            stream
                .write_all(b"215 groups\r\nmisc.test 2 1 y\n")
                .unwrap();
        });

        let mut session = connect(address).unwrap();
        let error = session.list_active().unwrap_err();
        assert_eq!(error.protocol, ProtocolError::InvalidMultiline);
        server.join().unwrap();
    }

    #[test]
    fn enforces_read_timeout_for_each_response() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 server ready\r\n").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            read_command(&mut reader, "NOOP");
            thread::sleep(Duration::from_millis(400));
            // A late reply must not be taken as the answer to a later command.
            let _ = stream.write_all(b"200 late reply\r\n");
            let mut rest = Vec::new();
            let _ = reader.read_to_end(&mut rest);
        });
        let mut session = NntpSession::connect(
            "127.0.0.1",
            address.port(),
            false,
            Duration::from_secs(2),
            Duration::from_millis(200),
        )
        .unwrap();
        let error = session.execute("NOOP", false).unwrap_err();
        assert_eq!(error.protocol, ProtocolError::Io);
        thread::sleep(Duration::from_millis(500));
        assert_eq!(
            session.execute("NOOP", false).unwrap_err().protocol,
            ProtocolError::Io,
            "the connection must be closed"
        );
        server.join().unwrap();
    }

    #[test]
    fn does_not_downgrade_tls_after_a_plaintext_greeting() {
        let (address, server) = fake_server(|mut stream| {
            let _ = stream.write_all(b"200 plaintext server\r\n");
        });
        let error = NntpSession::connect(
            "127.0.0.1",
            address.port(),
            true,
            Duration::from_secs(2),
            Duration::from_secs(2),
        )
        .err()
        .unwrap();
        assert_eq!(error.protocol, ProtocolError::Tls);
        server.join().unwrap();
    }

    const TLS_TEST_CERTIFICATE: &[u8] =
        include_bytes!("../../tests/fixtures/nntp/tls-test-cert.der");

    /// A TLS server presenting the test certificate (valid for 127.0.0.1).
    /// It runs `handler` on the established stream, or returns when the
    /// client abandons the handshake.
    fn tls_server(
        handler: impl FnOnce(&mut BufReader<StreamOwned<rustls::ServerConnection, TcpStream>>)
            + Send
            + 'static,
    ) -> (SocketAddr, thread::JoinHandle<()>) {
        use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
        use rustls::{ServerConfig, ServerConnection};

        let private_key = include_bytes!("../../tests/fixtures/nntp/tls-test-key.der").to_vec();
        let server_config = ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(TLS_TEST_CERTIFICATE.to_vec())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(private_key)),
            )
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let connection = ServerConnection::new(Arc::new(server_config)).unwrap();
            let mut tls = StreamOwned::new(connection, stream);
            if tls.conn.complete_io(&mut tls.sock).is_err() {
                return;
            }
            handler(&mut BufReader::new(tls));
        });
        (address, server)
    }

    fn connect_tls(
        host: &str,
        address: SocketAddr,
        roots: RootCertStore,
    ) -> Result<NntpSession, NntpError> {
        NntpSession::connect_with_roots(
            host,
            address.port(),
            true,
            Duration::from_secs(2),
            Duration::from_secs(2),
            roots,
        )
    }

    fn test_roots() -> RootCertStore {
        let mut roots = RootCertStore::empty();
        roots
            .add(rustls::pki_types::CertificateDer::from(
                TLS_TEST_CERTIFICATE.to_vec(),
            ))
            .unwrap();
        roots
    }

    #[test]
    fn root_store_skips_unusable_certificates_and_needs_one_usable() {
        use rustls::pki_types::CertificateDer;
        let garbage = || CertificateDer::from(b"not a certificate".to_vec());
        let roots = root_store_from(vec![
            garbage(),
            CertificateDer::from(TLS_TEST_CERTIFICATE.to_vec()),
        ])
        .unwrap();
        assert_eq!(roots.len(), 1);
        assert_eq!(
            root_store_from(vec![garbage()]).unwrap_err().protocol,
            ProtocolError::Tls
        );
        assert_eq!(
            root_store_from(Vec::new()).unwrap_err().protocol,
            ProtocolError::Tls
        );
    }

    #[test]
    fn connects_over_tls_and_exchanges_a_command() {
        let (address, server) = tls_server(|reader| {
            reader
                .get_mut()
                .write_all(b"200 secure server ready\r\n")
                .unwrap();
            read_command(reader, "NOOP");
            reader
                .get_mut()
                .write_all(b"250 command completed\r\n")
                .unwrap();
        });
        let mut session = connect_tls("127.0.0.1", address, test_roots()).unwrap();
        let response = session.execute("NOOP", false).unwrap();
        assert_eq!(response.status, 250);
        server.join().unwrap();
    }

    #[test]
    fn rejects_an_untrusted_tls_certificate() {
        let (address, server) = tls_server(|_| panic!("handshake must not complete"));
        let error = connect_tls("127.0.0.1", address, RootCertStore::empty())
            .err()
            .unwrap();
        assert_eq!(error.protocol, ProtocolError::Tls);
        server.join().unwrap();
    }

    #[test]
    fn rejects_a_tls_certificate_for_another_host() {
        // The certificate names only 127.0.0.1, so "localhost" must not match.
        let (address, server) = tls_server(|_| panic!("handshake must not complete"));
        let error = connect_tls("localhost", address, test_roots())
            .err()
            .unwrap();
        assert_eq!(error.protocol, ProtocolError::Tls);
        server.join().unwrap();
    }

    #[test]
    fn records_whether_the_greeting_allows_posting() {
        for (greeting, allowed) in [
            (b"200 server ready\r\n".as_slice(), true),
            (b"201 no posting\r\n", false),
        ] {
            let (address, server) = fake_server(move |mut stream| {
                stream.write_all(greeting).unwrap();
            });
            let session = connect(address).unwrap();
            assert_eq!(session.posting_allowed(), allowed);
            drop(session);
            server.join().unwrap();
        }
    }

    #[test]
    fn mode_reader_updates_posting_permission() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 transit ready\r\n").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            read_command(&mut reader, "MODE READER");
            stream.write_all(b"201 reader, no posting\r\n").unwrap();
        });
        let mut session = connect(address).unwrap();
        assert!(session.posting_allowed());
        session.mode_reader().unwrap();
        assert!(!session.posting_allowed());
        server.join().unwrap();
    }

    #[test]
    fn logging_in_supersedes_a_greeting_that_prohibits_posting() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"201 no posting until login\r\n").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            read_command(&mut reader, "AUTHINFO USER reader");
            stream.write_all(b"381 password required\r\n").unwrap();
            read_command(&mut reader, "AUTHINFO PASS secret");
            stream.write_all(b"281 ok\r\n").unwrap();
        });
        let mut session = connect(address).unwrap();
        assert!(!session.posting_allowed());
        session.authenticate("reader", "secret").unwrap();
        assert!(session.posting_allowed());
        server.join().unwrap();
    }

    #[test]
    fn a_failed_login_keeps_the_greetings_posting_status() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"201 no posting until login\r\n").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            read_command(&mut reader, "AUTHINFO USER reader");
            stream.write_all(b"381 password required\r\n").unwrap();
            read_command(&mut reader, "AUTHINFO PASS secret");
            stream.write_all(b"481 rejected\r\n").unwrap();
        });
        let mut session = connect(address).unwrap();
        assert!(session.authenticate("reader", "secret").is_err());
        assert!(!session.posting_allowed());
        server.join().unwrap();
    }

    #[test]
    fn reads_one_groups_posting_status() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 ready\r\n").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            read_command(&mut reader, "LIST ACTIVE comp.test");
            stream
                .write_all(b"215 list follows\r\ncomp.test 25 20 n\r\n.\r\n")
                .unwrap();
            read_command(&mut reader, "LIST ACTIVE misc.test");
            stream.write_all(b"501 syntax error\r\n").unwrap();
        });
        let mut session = connect(address).unwrap();
        assert_eq!(
            session.group_posting_status("comp.test").unwrap(),
            Some(PostingStatus::Prohibited)
        );
        assert_eq!(session.group_posting_status("misc.test").unwrap(), None);
        assert!(session.group_posting_status("bad group").is_err());
        server.join().unwrap();
    }

    fn sample_post() -> Vec<Vec<u8>> {
        vec![
            b"Newsgroups: comp.test".to_vec(),
            b"Subject: hello".to_vec(),
            Vec::new(),
            b".dotted".to_vec(),
            b"plain".to_vec(),
        ]
    }

    #[test]
    fn posts_a_dot_stuffed_article() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 ready\r\n").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            read_command(&mut reader, "POST");
            stream.write_all(b"340 send article\r\n").unwrap();
            let mut received = Vec::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == ".\r\n" {
                    break;
                }
                received.push(line);
            }
            assert_eq!(
                received,
                [
                    "Newsgroups: comp.test\r\n",
                    "Subject: hello\r\n",
                    "\r\n",
                    "..dotted\r\n",
                    "plain\r\n"
                ]
            );
            stream.write_all(b"240 article received\r\n").unwrap();
        });
        let mut session = connect(address).unwrap();
        session.post(&sample_post()).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn reports_post_not_permitted_and_rejected() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 ready\r\n").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            read_command(&mut reader, "POST");
            stream.write_all(b"440 posting not permitted\r\n").unwrap();
            read_command(&mut reader, "POST");
            stream.write_all(b"340 send article\r\n").unwrap();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == ".\r\n" {
                    break;
                }
            }
            stream.write_all(b"441 duplicate article\r\n").unwrap();
        });
        let mut session = connect(address).unwrap();
        let error = session.post(&sample_post()).unwrap_err();
        assert_eq!(
            error,
            PostError::NotPermitted {
                response: b"440 posting not permitted".to_vec()
            }
        );
        assert_eq!(
            error.to_string(),
            "posting not permitted: 440 posting not permitted"
        );
        assert_eq!(
            session.post(&sample_post()).unwrap_err(),
            PostError::Failed {
                response: b"441 duplicate article".to_vec()
            }
        );
        server.join().unwrap();
    }

    #[test]
    fn reports_disconnect_during_article_transfer() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 ready\r\n").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            read_command(&mut reader, "POST");
            stream.write_all(b"340 send article\r\n").unwrap();
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            drop(reader);
            drop(stream);
        });
        let mut session = connect(address).unwrap();
        assert!(matches!(
            session.post(&sample_post()),
            Err(PostError::Transport(_))
        ));
        server.join().unwrap();
    }

    #[test]
    fn a_failed_article_write_closes_the_connection() {
        use std::sync::mpsc;
        let (client_done, wait_for_client) = mpsc::channel::<()>();
        let (address, server) = fake_server(move |mut stream| {
            stream.write_all(b"200 ready\r\n").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            read_command(&mut reader, "POST");
            stream.write_all(b"340 send article\r\n").unwrap();
            // Stop reading until the client's write has timed out, then
            // drain and see whether the client closed its side.
            wait_for_client.recv().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut buffer = vec![0; 1 << 16];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(error) => panic!("connection left open: {error}"),
                }
            }
        });
        let mut session = NntpSession::connect(
            "127.0.0.1",
            address.port(),
            false,
            Duration::from_secs(2),
            Duration::from_millis(500),
        )
        .unwrap();
        // Far more than loopback socket buffers hold.
        let article = vec![vec![b'x'; 990]; 40_000];
        assert!(matches!(
            session.post(&article),
            Err(PostError::Transport(NntpError {
                protocol: ProtocolError::Io
            }))
        ));
        client_done.send(()).unwrap();
        server.join().unwrap();
        drop(session);
    }

    #[test]
    fn rejects_invalid_article_lines_before_sending_post() {
        let (address, server) = fake_server(|mut stream| {
            stream.write_all(b"200 ready\r\n").unwrap();
        });
        let mut session = connect(address).unwrap();
        assert_eq!(
            session.post(&[b"Subject: a\r\nInjected: b".to_vec()]),
            Err(PostError::InvalidArticle)
        );
        server.join().unwrap();
    }
}
