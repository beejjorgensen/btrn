use crate::state::group_selector::{GroupSortKey, SortDirection};
use serde::Deserialize;
use std::num::{NonZeroU16, NonZeroU64, NonZeroUsize};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// One server's effective settings: the defaults, then the global keys of
/// `config.toml`, then that server's `[[servers]]` entry.
#[derive(Clone)]
pub struct Config {
    /// The `[[servers]]` entry's `name`; `None` for the single server of a
    /// file without `[[servers]]` entries.
    pub name: Option<String>,
    pub server: Option<String>,
    /// The explicitly configured port; see [`Config::port`] for the one used.
    pub port: Option<u16>,
    pub use_tls: bool,
    pub username: Option<String>,
    pub password: Option<String>,
    pub password_command: Option<Vec<String>>,
    /// Editor program followed by its arguments.
    pub editor: Vec<String>,
    pub display_name: Option<String>,
    pub display_email: Option<String>,
    pub organization: Option<String>,
    pub config_dir: PathBuf,
    pub newsrc_path: PathBuf,
    pub connect_timeout: Duration,
    pub read_timeout: Duration,
    pub initial_overview_limit: usize,
    /// Read articles whose overview rows are also loaded for thread context.
    pub context_overview_limit: usize,
    pub overview_chunk_size: usize,
    /// The newsgroup selector's order when the program starts.
    pub newsgroup_sort_order: GroupSortKey,
    pub newsgroup_sort_direction: SortDirection,
    /// Article bodies wrap at this column, or at the terminal width when
    /// that is narrower.
    pub text_width: usize,
    /// Where the signature comes from; read into `signature` by
    /// [`ServerConfigs::read_signatures`].
    signature_source: SignatureSource,
    /// The text appended after `-- ` to new compositions: never blank, and
    /// ending with a newline.
    pub signature: Option<String>,
}

/// Where a server's signature comes from. `entry` is the `[[servers]]`
/// entry that set it, from 1, or `None` for the top level.
#[derive(Clone, Debug, PartialEq, Eq)]
enum SignatureSource {
    /// Neither key is set: the `signature` file in the config dir, if it
    /// exists.
    Default,
    /// `signature`, with `\n` digraphs not yet replaced.
    Text(String),
    /// `signature_file`, already expanded.
    File { path: PathBuf, entry: Option<usize> },
}

/// Every configured server, in `config.toml` order. There is always at
/// least one.
pub struct ServerConfigs {
    pub servers: Vec<Config>,
    /// The global `default_server` key: a server name or host.
    default_server: Option<String>,
}

/// A move through the configured servers, wrapping at either end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerStep {
    Next,
    Previous,
}

pub struct Credentials {
    pub username: String,
    pub password: String,
}

/// Config errors. `entry` counts `[[servers]]` entries from 1; no variant
/// carries config text, since the file may hold a password.
#[derive(Debug)]
pub enum ConfigError {
    Io(std::io::Error),
    InvalidLine {
        line_number: Option<usize>,
    },
    UnknownKey {
        line_number: Option<usize>,
    },
    InvalidValue {
        line_number: Option<usize>,
    },
    MissingServer,
    MissingServerName {
        entry: usize,
    },
    DuplicateServerName {
        entry: usize,
    },
    MissingServerHost {
        entry: usize,
    },
    SharedNewsrc {
        first: usize,
        second: usize,
    },
    UnknownDefaultServer,
    /// `signature` and `signature_file` in one table.
    ConflictingSignatureSources {
        entry: Option<usize>,
    },
    SignatureFile {
        entry: Option<usize>,
        kind: std::io::ErrorKind,
    },
    SignatureNotUtf8 {
        entry: Option<usize>,
    },
    MissingUsername,
    MissingPassword,
    ConflictingPasswordSources,
    EmptyPassword,
    PasswordCommandStart,
    PasswordCommandFailed,
    PasswordNotUtf8,
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "could not read config: {error}"),
            Self::InvalidLine { line_number } => {
                write!(formatter, "invalid config syntax{}", on_line(*line_number))
            }
            Self::UnknownKey { line_number } => {
                write!(formatter, "unknown config key{}", on_line(*line_number))
            }
            Self::InvalidValue { line_number } => {
                write!(formatter, "invalid config value{}", on_line(*line_number))
            }
            Self::MissingServer => write!(
                formatter,
                "server is required (set it in config or on the command line)"
            ),
            Self::MissingServerName { entry } => {
                write!(formatter, "servers entry {entry} has an empty name")
            }
            Self::DuplicateServerName { entry } => write!(
                formatter,
                "servers entry {entry} has the same name as an earlier entry"
            ),
            Self::MissingServerHost { entry } => {
                write!(formatter, "servers entry {entry} has no server host")
            }
            Self::SharedNewsrc { first, second } => write!(
                formatter,
                "servers entries {first} and {second} use the same newsrc file; \
                 set newsrc so each server has its own"
            ),
            Self::ConflictingSignatureSources { entry } => write!(
                formatter,
                "signature and signature_file are both set {}; set only one",
                match entry {
                    Some(entry) => format!("in servers entry {entry}"),
                    None => "at the top level".to_owned(),
                }
            ),
            Self::SignatureFile { entry, kind } => write!(
                formatter,
                "could not read signature file{}: {kind}",
                for_entry(*entry)
            ),
            Self::SignatureNotUtf8 { entry } => write!(
                formatter,
                "signature file{} is not valid UTF-8",
                for_entry(*entry)
            ),
            Self::UnknownDefaultServer => {
                write!(formatter, "default_server matches no configured server")
            }
            Self::MissingUsername => write!(
                formatter,
                "username is required when a password is configured"
            ),
            Self::MissingPassword => write!(
                formatter,
                "password or password_command is required for authentication"
            ),
            Self::ConflictingPasswordSources => write!(
                formatter,
                "configure either password or password_command, not both"
            ),
            Self::EmptyPassword => write!(formatter, "resolved password is empty"),
            Self::PasswordCommandStart => write!(formatter, "could not start password command"),
            Self::PasswordCommandFailed => write!(formatter, "password command failed"),
            Self::PasswordNotUtf8 => {
                write!(formatter, "password command output is not valid UTF-8")
            }
        }
    }
}

impl std::error::Error for ConfigError {}

/// ` set in servers entry N`, or nothing for the top level or the default.
fn for_entry(entry: Option<usize>) -> String {
    entry.map_or_else(String::new, |entry| {
        format!(" set in servers entry {entry}")
    })
}

fn on_line(line_number: Option<usize>) -> String {
    line_number.map_or_else(String::new, |line| format!(" on line {line}"))
}

/// `newsgroup_sort_order` as written in `config.toml`.
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum SortOrderValue {
    Natural,
    Subject,
    Count,
}

impl From<SortOrderValue> for GroupSortKey {
    fn from(value: SortOrderValue) -> Self {
        match value {
            SortOrderValue::Natural => Self::Natural,
            SortOrderValue::Subject => Self::Subject,
            SortOrderValue::Count => Self::Count,
        }
    }
}

/// `newsgroup_sort_direction` as written in `config.toml`.
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum SortDirectionValue {
    Forward,
    Reverse,
}

impl From<SortDirectionValue> for SortDirection {
    fn from(value: SortDirectionValue) -> Self {
        match value {
            SortDirectionValue::Forward => Self::Forward,
            SortDirectionValue::Reverse => Self::Reverse,
        }
    }
}

/// A command given either as one string, split on whitespace, or as an
/// array of program and arguments used as given.
#[derive(Deserialize)]
#[serde(untagged)]
enum CommandValue {
    Line(String),
    Words(Vec<String>),
}

impl CommandValue {
    fn into_words(self) -> Vec<String> {
        match self {
            Self::Line(line) => split_command(&line),
            Self::Words(words) => words,
        }
    }
}

/// Splits a command string on whitespace. No shell syntax is interpreted.
pub fn split_command(line: &str) -> Vec<String> {
    line.split_whitespace().map(str::to_owned).collect()
}

/// The first non-empty value among the named environment variables.
fn environment_value(names: &[&str]) -> Option<String> {
    names
        .iter()
        .filter_map(std::env::var_os)
        .map(|value| value.to_string_lossy().into_owned())
        .find(|value| !value.trim().is_empty())
}

const EDITOR_VARIABLES: [&str; 2] = ["BTRN_EDITOR", "EDITOR"];
const ORGANIZATION_VARIABLES: [&str; 2] = ["BTRN_ORGANIZATION", "ORGANIZATION"];

/// The user's home directory (`USERPROFILE` on Windows, `HOME` elsewhere),
/// or the current directory when there is none.
pub fn home_dir() -> PathBuf {
    std::env::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

/// A configured path: a leading `~` alone or followed by a separator means
/// `home`; another relative path is relative to `config_dir`. `~user`
/// forms are not expanded.
pub fn expand_home(path: &str, home: &Path, config_dir: &Path) -> PathBuf {
    if path == "~" {
        return home.to_path_buf();
    }
    let rest = path
        .strip_prefix("~/")
        .or_else(|| path.strip_prefix(&format!("~{}", std::path::MAIN_SEPARATOR)));
    if let Some(rest) = rest {
        return home.join(rest);
    }
    let path = PathBuf::from(path);
    if path.is_relative() {
        config_dir.join(path)
    } else {
        path
    }
}

/// The settings shared by the top level and each `[[servers]]` entry, in
/// their TOML-facing types. Unset keys leave earlier values in place.
struct Settings {
    server: Option<String>,
    port: Option<NonZeroU16>,
    use_tls: Option<bool>,
    username: Option<String>,
    password: Option<String>,
    password_command: Option<CommandValue>,
    editor: Option<CommandValue>,
    connect_timeout: Option<NonZeroU64>,
    read_timeout: Option<NonZeroU64>,
    initial_overview_limit: Option<usize>,
    context_overview_limit: Option<usize>,
    overview_chunk_size: Option<NonZeroUsize>,
    display_name: Option<String>,
    display_email: Option<String>,
    organization: Option<String>,
    newsgroup_sort_order: Option<SortOrderValue>,
    newsgroup_sort_direction: Option<SortDirectionValue>,
    text_width: Option<NonZeroUsize>,
    newsrc: Option<String>,
    signature: Option<String>,
    signature_file: Option<String>,
}

/// Declares a `config.toml` table holding its own fields plus every
/// [`Settings`] field, and `into_parts` to split them. Serde cannot combine
/// `flatten` with `deny_unknown_fields`, so the shared fields are listed
/// here once instead.
macro_rules! settings_table {
    ($(#[$attribute:meta])* struct $name:ident { $($own:ident: $own_type:ty,)* }) => {
        $(#[$attribute])*
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct $name {
            $($own: $own_type,)*
            server: Option<String>,
            port: Option<NonZeroU16>,
            use_tls: Option<bool>,
            username: Option<String>,
            password: Option<String>,
            password_command: Option<CommandValue>,
            editor: Option<CommandValue>,
            // A zero timeout cannot be set on a socket, and a zero chunk size
            // would request nothing, so both must be positive.
            connect_timeout: Option<NonZeroU64>,
            read_timeout: Option<NonZeroU64>,
            initial_overview_limit: Option<usize>,
            context_overview_limit: Option<usize>,
            overview_chunk_size: Option<NonZeroUsize>,
            display_name: Option<String>,
            display_email: Option<String>,
            organization: Option<String>,
            newsgroup_sort_order: Option<SortOrderValue>,
            newsgroup_sort_direction: Option<SortDirectionValue>,
            text_width: Option<NonZeroUsize>,
            newsrc: Option<String>,
            signature: Option<String>,
            signature_file: Option<String>,
        }

        impl $name {
            /// The shared settings, and this table's own fields in order.
            fn into_parts(self) -> (Settings, ($($own_type,)*)) {
                let settings = Settings {
                    server: self.server,
                    port: self.port,
                    use_tls: self.use_tls,
                    username: self.username,
                    password: self.password,
                    password_command: self.password_command,
                    editor: self.editor,
                    connect_timeout: self.connect_timeout,
                    read_timeout: self.read_timeout,
                    initial_overview_limit: self.initial_overview_limit,
                    context_overview_limit: self.context_overview_limit,
                    overview_chunk_size: self.overview_chunk_size,
                    display_name: self.display_name,
                    display_email: self.display_email,
                    organization: self.organization,
                    newsgroup_sort_order: self.newsgroup_sort_order,
                    newsgroup_sort_direction: self.newsgroup_sort_direction,
                    text_width: self.text_width,
                    newsrc: self.newsrc,
                    signature: self.signature,
                    signature_file: self.signature_file,
                };
                (settings, ($(self.$own,)*))
            }
        }
    };
}

settings_table! {
    /// The shape of `config.toml`: global settings, overridable per server.
    struct ConfigFile {
        default_server: Option<String>,
        servers: Option<Vec<ServerEntry>>,
    }
}

settings_table! {
    /// One `[[servers]]` entry.
    struct ServerEntry {
        name: String,
    }
}

/// Classifies a `toml` error by category and line only. The crate's own
/// messages can quote config values such as passwords, so they are never used.
fn config_error(input: &str, error: &toml::de::Error) -> ConfigError {
    let line_number = error.span().map(|span| {
        input[..span.start.min(input.len())]
            .bytes()
            .filter(|byte| *byte == b'\n')
            .count()
            + 1
    });
    if input.parse::<toml::Table>().is_err() {
        return ConfigError::InvalidLine { line_number };
    }
    // The kind must come from the same error as the line. The message is
    // only inspected here, never shown: serde's unknown-field message names
    // the key, not its value.
    if error.message().starts_with("unknown field") {
        ConfigError::UnknownKey { line_number }
    } else {
        ConfigError::InvalidValue { line_number }
    }
}

impl Settings {
    /// Applies the keys that are set, from the top level (`entry` `None`)
    /// or `[[servers]]` entry `entry`. A relative or `~` `newsrc` or
    /// `signature_file` path is resolved by [`expand_home`]. Setting both
    /// signature keys in one table is an error.
    fn apply(
        self,
        config: &mut Config,
        home: &Path,
        entry: Option<usize>,
    ) -> Result<(), ConfigError> {
        match (self.signature, self.signature_file) {
            (Some(_), Some(_)) => return Err(ConfigError::ConflictingSignatureSources { entry }),
            (Some(text), None) => config.signature_source = SignatureSource::Text(text),
            (None, Some(path)) => {
                config.signature_source = SignatureSource::File {
                    path: expand_home(&path, home, &config.config_dir),
                    entry,
                }
            }
            (None, None) => {}
        }
        if let Some(server) = self.server {
            config.server = Some(server);
        }
        if let Some(port) = self.port {
            config.port = Some(port.get());
        }
        if let Some(use_tls) = self.use_tls {
            config.use_tls = use_tls;
        }
        if let Some(username) = self.username {
            config.username = Some(username);
        }
        if let Some(password) = self.password {
            config.password = Some(password);
        }
        if let Some(command) = self.password_command {
            config.password_command = Some(command.into_words());
        }
        if let Some(editor) = self.editor {
            config.editor = editor.into_words();
        }
        if let Some(name) = self.display_name {
            config.display_name = Some(name);
        }
        if let Some(email) = self.display_email {
            config.display_email = Some(email);
        }
        if let Some(organization) = self.organization {
            config.organization = Some(organization);
        }
        if let Some(seconds) = self.connect_timeout {
            config.connect_timeout = Duration::from_secs(seconds.get());
        }
        if let Some(seconds) = self.read_timeout {
            config.read_timeout = Duration::from_secs(seconds.get());
        }
        if let Some(limit) = self.initial_overview_limit {
            config.initial_overview_limit = limit;
        }
        if let Some(limit) = self.context_overview_limit {
            config.context_overview_limit = limit;
        }
        if let Some(size) = self.overview_chunk_size {
            config.overview_chunk_size = size.get();
        }
        if let Some(order) = self.newsgroup_sort_order {
            config.newsgroup_sort_order = order.into();
        }
        if let Some(direction) = self.newsgroup_sort_direction {
            config.newsgroup_sort_direction = direction.into();
        }
        if let Some(width) = self.text_width {
            config.text_width = width.get();
        }
        if let Some(path) = self.newsrc {
            config.newsrc_path = expand_home(&path, home, &config.config_dir);
        }
        Ok(())
    }
}

impl SignatureSource {
    /// The signature text, or `None` when there is none: a blank signature
    /// counts as none, and the default file may be missing.
    fn read(&self, config_dir: &Path) -> Result<Option<String>, ConfigError> {
        let (path, entry, missing_ok) = match self {
            Self::Text(text) => return Ok(normalize_signature(text.replace("\\n", "\n"))),
            Self::File { path, entry } => (path.clone(), *entry, false),
            Self::Default => (config_dir.join("signature"), None, true),
        };
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if missing_ok && error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(None)
            }
            Err(error) => {
                return Err(ConfigError::SignatureFile {
                    entry,
                    kind: error.kind(),
                })
            }
        };
        let text = String::from_utf8(bytes).map_err(|_| ConfigError::SignatureNotUtf8 { entry })?;
        Ok(normalize_signature(text))
    }
}

/// `None` for a blank signature; otherwise `text`, ending with a newline.
fn normalize_signature(mut text: String) -> Option<String> {
    if text.trim().is_empty() {
        return None;
    }
    if !text.ends_with('\n') {
        text.push('\n');
    }
    Some(text)
}

impl ServerConfigs {
    /// Loads `~/.config/btrn/config.toml`, then lets the environment
    /// override every server's editor and organization.
    pub fn load() -> Result<Self, ConfigError> {
        let home = home_dir();
        let mut configs = Self::load_from_dir(home.join(".config/btrn"), &home, "vim".to_owned())?;
        configs.apply_environment(
            environment_value(&EDITOR_VARIABLES),
            environment_value(&ORGANIZATION_VARIABLES),
        );
        Ok(configs)
    }

    /// Loads `config_dir/config.toml`, then reads each server's signature.
    /// A missing file gives one server with the defaults.
    pub fn load_from_dir(
        config_dir: PathBuf,
        home: &Path,
        editor: String,
    ) -> Result<Self, ConfigError> {
        let defaults = Config::with_paths(config_dir, editor);
        let path = defaults.config_dir.join("config.toml");
        let mut configs = match std::fs::read_to_string(path) {
            Ok(contents) => Self::from_toml(&contents, defaults, home)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self {
                servers: vec![defaults],
                default_server: None,
            },
            Err(error) => return Err(ConfigError::Io(error)),
        };
        configs.read_signatures()?;
        Ok(configs)
    }

    /// Fills each server's `signature` from its source. Reads files, so it
    /// is kept apart from [`Self::from_toml`].
    pub fn read_signatures(&mut self) -> Result<(), ConfigError> {
        for config in &mut self.servers {
            config.signature = config.signature_source.read(&config.config_dir)?;
        }
        Ok(())
    }

    /// Parses `config.toml` over `defaults`. Each `[[servers]]` entry starts
    /// from the global settings; without entries the global settings form
    /// the one server.
    pub fn from_toml(input: &str, defaults: Config, home: &Path) -> Result<Self, ConfigError> {
        let file: ConfigFile =
            toml::from_str(input).map_err(|error| config_error(input, &error))?;
        let (globals, (default_server, entries)) = file.into_parts();
        let mut base = defaults;
        globals.apply(&mut base, home, None)?;
        let entries = entries.unwrap_or_default();
        let configs = if entries.is_empty() {
            Self {
                servers: vec![base],
                default_server,
            }
        } else {
            let servers = entries
                .into_iter()
                .enumerate()
                .map(|(index, entry)| {
                    let (settings, (name,)) = entry.into_parts();
                    let mut config = base.clone();
                    config.name = Some(name);
                    settings.apply(&mut config, home, Some(index + 1))?;
                    Ok(config)
                })
                .collect::<Result<Vec<_>, ConfigError>>()?;
            check_server_entries(&servers)?;
            Self {
                servers,
                default_server,
            }
        };
        if let Some(default_server) = &configs.default_server {
            if configs.find(default_server).is_none() {
                return Err(ConfigError::UnknownDefaultServer);
            }
        }
        Ok(configs)
    }

    /// Applies environment overrides to every server. Empty values are
    /// treated as unset by the caller.
    pub fn apply_environment(&mut self, editor: Option<String>, organization: Option<String>) {
        for config in &mut self.servers {
            config.apply_environment(editor.clone(), organization.clone());
        }
    }

    /// The first server, in config order, whose name or host is `wanted`.
    pub fn find(&self, wanted: &str) -> Option<usize> {
        self.servers.iter().position(|config| {
            config.name.as_deref() == Some(wanted) || config.server.as_deref() == Some(wanted)
        })
    }

    /// The server to start with: the one `requested` on the command line,
    /// else `default_server`, else the first. The error is a usage message.
    pub fn start_index(&self, requested: Option<&str>) -> Result<usize, String> {
        match requested {
            Some(wanted) => self
                .find(wanted)
                .ok_or_else(|| format!("no configured server matches {wanted:?}")),
            None => Ok(self
                .default_server
                .as_deref()
                .and_then(|wanted| self.find(wanted))
                .unwrap_or(0)),
        }
    }

    /// The server `step` away from `index`, wrapping at either end.
    pub fn step(&self, index: usize, step: ServerStep) -> usize {
        let count = self.servers.len().max(1);
        match step {
            ServerStep::Next => (index + 1) % count,
            ServerStep::Previous => (index + count - 1) % count,
        }
    }
}

/// Rejects `[[servers]]` entries without a usable name or host, repeated
/// names, and entries sharing a newsrc file, since article numbers belong
/// to one server.
fn check_server_entries(servers: &[Config]) -> Result<(), ConfigError> {
    for (index, config) in servers.iter().enumerate() {
        let entry = index + 1;
        let name = config.name.as_deref().unwrap_or_default();
        if name.trim().is_empty() {
            return Err(ConfigError::MissingServerName { entry });
        }
        if config
            .server
            .as_deref()
            .is_none_or(|host| host.trim().is_empty())
        {
            return Err(ConfigError::MissingServerHost { entry });
        }
        for (earlier_index, earlier) in servers[..index].iter().enumerate() {
            if earlier.name.as_deref() == Some(name) {
                return Err(ConfigError::DuplicateServerName { entry });
            }
            if earlier.newsrc_path == config.newsrc_path {
                return Err(ConfigError::SharedNewsrc {
                    first: earlier_index + 1,
                    second: entry,
                });
            }
        }
    }
    Ok(())
}

impl Config {
    /// Applies environment overrides. Empty values are treated as unset by
    /// the caller.
    pub fn apply_environment(&mut self, editor: Option<String>, organization: Option<String>) {
        if let Some(editor) = editor {
            self.editor = split_command(&editor);
        }
        if let Some(organization) = organization {
            self.organization = Some(organization);
        }
    }

    /// The server's name, else its host, for display.
    pub fn label(&self) -> &str {
        self.name
            .as_deref()
            .or(self.server.as_deref())
            .unwrap_or_default()
    }

    /// The port to connect to: the configured one, or 563 with TLS and 119
    /// without.
    pub fn port(&self) -> u16 {
        self.port.unwrap_or(if self.use_tls { 563 } else { 119 })
    }

    pub fn with_paths(config_dir: PathBuf, editor: String) -> Self {
        let newsrc_path = config_dir.join("newsrc");
        Self {
            name: None,
            server: None,
            port: None,
            use_tls: true,
            username: None,
            password: None,
            password_command: None,
            editor: split_command(&editor),
            display_name: None,
            display_email: None,
            organization: None,
            config_dir,
            newsrc_path,
            connect_timeout: Duration::from_secs(10),
            read_timeout: Duration::from_secs(30),
            initial_overview_limit: 10_000,
            context_overview_limit: 500,
            overview_chunk_size: 1_000,
            newsgroup_sort_order: GroupSortKey::Natural,
            newsgroup_sort_direction: SortDirection::Forward,
            text_width: 80,
            signature_source: SignatureSource::Default,
            signature: None,
        }
    }

    pub fn resolve_credentials(&self) -> Result<Option<Credentials>, ConfigError> {
        let has_password_source = self.password.is_some() || self.password_command.is_some();
        let Some(username) = &self.username else {
            return if has_password_source {
                Err(ConfigError::MissingUsername)
            } else {
                Ok(None)
            };
        };
        let password = match (&self.password, &self.password_command) {
            (Some(password), None) => password.clone(),
            (None, Some(command)) => resolve_password_command(command)?,
            (Some(_), Some(_)) => return Err(ConfigError::ConflictingPasswordSources),
            (None, None) => return Err(ConfigError::MissingPassword),
        };
        if password.is_empty() {
            return Err(ConfigError::EmptyPassword);
        }
        Ok(Some(Credentials {
            username: username.clone(),
            password,
        }))
    }
}

fn resolve_password_command(command: &[String]) -> Result<String, ConfigError> {
    let Some((program, arguments)) = command.split_first() else {
        return Err(ConfigError::PasswordCommandStart);
    };
    if program.is_empty() {
        return Err(ConfigError::PasswordCommandStart);
    }
    // Only stdout, the password, is captured. The command shares the
    // terminal's stdin and stderr so it can prompt, as for a passphrase.
    let output = Command::new(program)
        .args(arguments)
        .stdin(Stdio::inherit())
        .stderr(Stdio::inherit())
        .output()
        .map_err(|_| ConfigError::PasswordCommandStart)?;
    if !output.status.success() {
        return Err(ConfigError::PasswordCommandFailed);
    }
    let mut stdout = output.stdout;
    if stdout.ends_with(b"\n") {
        stdout.pop();
        if stdout.ends_with(b"\r") {
            stdout.pop();
        }
    }
    String::from_utf8(stdout).map_err(|_| ConfigError::PasswordNotUtf8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_use_secure_bounded_nntp_and_overview_settings() {
        let config = Config::with_paths(PathBuf::from("/tmp/btrn-config"), "vim".into());
        assert!(config.use_tls);
        assert_eq!(config.port(), 563);
        assert_eq!(config.connect_timeout, Duration::from_secs(10));
        assert_eq!(config.read_timeout, Duration::from_secs(30));
        assert_eq!(config.initial_overview_limit, 10_000);
        assert_eq!(config.context_overview_limit, 500);
        assert_eq!(config.overview_chunk_size, 1_000);
        assert_eq!(config.newsgroup_sort_order, GroupSortKey::Natural);
        assert_eq!(config.newsgroup_sort_direction, SortDirection::Forward);
        assert_eq!(config.text_width, 80);
        assert_eq!(config.newsrc_path, PathBuf::from("/tmp/btrn-config/newsrc"));
    }

    #[test]
    fn parses_supported_config_values_and_quoted_comments() {
        let config = apply(
            r#"
                server = "news.example.net" # server
                port = 563
                use_tls = true
                username = "reader"
                password_command = ["pass", "show", "news/#account",]
                initial_overview_limit = 5000
                context_overview_limit = 0
                overview_chunk_size = 500
                connect_timeout = 4
                read_timeout = 12
                "#,
        )
        .unwrap();
        assert_eq!(config.server.as_deref(), Some("news.example.net"));
        assert_eq!(config.username.as_deref(), Some("reader"));
        assert_eq!(
            config.password_command.as_deref(),
            Some(
                [
                    "pass".to_owned(),
                    "show".to_owned(),
                    "news/#account".to_owned()
                ]
                .as_slice()
            )
        );
        assert_eq!(config.initial_overview_limit, 5000);
        assert_eq!(config.context_overview_limit, 0);
        assert_eq!(config.connect_timeout, Duration::from_secs(4));
        assert_eq!(config.read_timeout, Duration::from_secs(12));
    }

    const HOME: &str = "/home/reader";

    fn parse_configs(input: &str) -> Result<ServerConfigs, ConfigError> {
        ServerConfigs::from_toml(
            input,
            Config::with_paths(PathBuf::from("/tmp/btrn-config"), "vim".into()),
            Path::new(HOME),
        )
    }

    /// The first configured server.
    fn apply(input: &str) -> Result<Config, ConfigError> {
        parse_configs(input).map(|configs| configs.servers.into_iter().next().unwrap())
    }

    #[test]
    fn reports_each_error_category_with_its_line() {
        let prefix = "server = \"news.example.net\"\n# comment\n";
        assert!(matches!(
            apply(&format!("{prefix}server_name = \"x\"\n")),
            Err(ConfigError::UnknownKey {
                line_number: Some(3)
            })
        ));
        assert!(matches!(
            apply(&format!("{prefix}port = \"563\"\n")),
            Err(ConfigError::InvalidValue {
                line_number: Some(3)
            })
        ));
        assert!(matches!(
            apply(&format!("{prefix}username = \n")),
            Err(ConfigError::InvalidLine {
                line_number: Some(3)
            })
        ));
        assert!(matches!(
            apply("[servers]\nhost = \"x\"\n"),
            Err(ConfigError::InvalidValue { .. })
        ));
        assert!(matches!(
            apply(&format!(
                "{prefix}[[servers]]\nname = \"a\"\nhost = \"x\"\n"
            )),
            Err(ConfigError::UnknownKey {
                line_number: Some(5)
            })
        ));
        assert!(matches!(
            apply("[server]\nhost = \"x\"\n"),
            Err(ConfigError::InvalidValue { .. })
        ));
        // With problems in two tables, the kind matches the line reported.
        let mixed =
            "[[servers]]\nname = \"a\"\nport = \"x\"\n[[servers]]\nname = \"b\"\nmystery = 1\n";
        assert!(matches!(
            apply(mixed),
            Err(ConfigError::InvalidValue {
                line_number: Some(3)
            })
        ));
    }

    #[test]
    fn rejects_out_of_range_numbers_and_duplicate_keys() {
        for input in [
            "port = 0",
            "port = 70000",
            "connect_timeout = -1",
            "connect_timeout = 0",
            "read_timeout = 0",
            "overview_chunk_size = 0",
            "use_tls = 1",
        ] {
            assert!(
                matches!(apply(input), Err(ConfigError::InvalidValue { .. })),
                "{input}"
            );
        }
        // Zero still disables read context.
        assert_eq!(
            apply("context_overview_limit = 0")
                .unwrap()
                .context_overview_limit,
            0
        );
        assert!(matches!(
            apply("server = \"a\"\nread_timeout = 0\n"),
            Err(ConfigError::InvalidValue {
                line_number: Some(2)
            })
        ));
        assert!(matches!(
            apply("server = \"a\"\nserver = \"b\"\n"),
            Err(ConfigError::InvalidLine {
                line_number: Some(2)
            })
        ));
    }

    #[test]
    fn accepts_standard_toml_string_and_array_forms() {
        let config = apply(
            "server = 'news.example.net'\npassword_command = [\n  \"pass\",\n  'show', # entry\n  \"news/\\u00e9\",\n]\n",
        )
        .unwrap();
        assert_eq!(config.server.as_deref(), Some("news.example.net"));
        assert_eq!(
            config.password_command,
            Some(vec!["pass".into(), "show".into(), "news/\u{e9}".into()])
        );
    }

    #[test]
    fn default_port_follows_use_tls_unless_a_port_is_configured() {
        let plaintext = apply("use_tls = false").unwrap();
        assert_eq!(plaintext.port(), 119);
        let explicit = apply("use_tls = false\nport = 563").unwrap();
        assert_eq!(explicit.port(), 563);
        let tls = apply("port = 8563").unwrap();
        assert_eq!(tls.port(), 8563);
    }

    #[test]
    fn unset_keys_keep_defaults() {
        let config = apply("server = \"news.example.net\"").unwrap();
        assert_eq!(config.port(), 563);
        assert!(config.use_tls);
        assert_eq!(config.editor, ["vim"]);
        assert_eq!(config.display_name, None);
        assert_eq!(config.organization, None);
        assert_eq!(config.read_timeout, Duration::from_secs(30));
        assert!(config.password.is_none());
        assert!(apply("").is_ok());
    }

    #[test]
    fn config_errors_never_echo_config_contents() {
        for input in [
            "password = 7\nusername = \"hunter2\"",
            "server = \"hunter2\" = x",
            "port = \"hunter2\"",
            "hunter2 = \"hunter2\"",
        ] {
            let message = apply(input).err().unwrap().to_string();
            assert!(!message.contains("hunter2"), "{message}");
            assert!(!message.contains('7'), "{message}");
        }
    }

    #[test]
    fn resolves_password_command_without_disclosing_failures() {
        let mut config = Config::with_paths(PathBuf::from("/tmp/btrn-config"), "vim".into());
        config.username = Some("reader".into());
        config.password_command = Some(vec!["printf".into(), "secret\\n".into()]);
        let credentials = config.resolve_credentials().unwrap().unwrap();
        assert_eq!(credentials.username, "reader");
        assert_eq!(credentials.password, "secret");
        assert_eq!(
            ConfigError::PasswordCommandFailed.to_string(),
            "password command failed"
        );
    }

    #[test]
    fn password_command_failures_are_typed_and_never_carry_its_output() {
        let resolve = |command: &[&str]| {
            let mut config = Config::with_paths(PathBuf::from("/tmp/btrn-config"), "vim".into());
            config.username = Some("reader".into());
            config.password_command = Some(command.iter().map(|word| (*word).into()).collect());
            config.resolve_credentials()
        };
        let marker = "leaked-7d2b";
        let failed = resolve(&[
            "sh",
            "-c",
            &format!("echo {marker}; echo {marker} >&2; exit 3"),
        ])
        .err()
        .unwrap();
        assert!(matches!(failed, ConfigError::PasswordCommandFailed));
        for text in [failed.to_string(), format!("{failed:?}")] {
            assert!(!text.contains(marker), "{text}");
        }
        assert!(matches!(
            resolve(&["/nonexistent/btrn-password-command"]).err(),
            Some(ConfigError::PasswordCommandStart)
        ));
        assert!(matches!(
            resolve(&[""]).err(),
            Some(ConfigError::PasswordCommandStart)
        ));
        assert!(matches!(
            resolve(&["printf", "\\377"]).err(),
            Some(ConfigError::PasswordNotUtf8)
        ));
        assert!(matches!(
            resolve(&["printf", ""]).err(),
            Some(ConfigError::EmptyPassword)
        ));
        // One trailing CRLF or LF is stripped; anything before it is kept.
        let password = |command: &[&str]| resolve(command).unwrap().unwrap().password;
        assert_eq!(password(&["printf", "secret\\r\\n"]), "secret");
        assert_eq!(password(&["printf", "secret\\n\\n"]), "secret\n");
        assert_eq!(password(&["printf", "sec ret"]), "sec ret");
    }

    #[test]
    fn loads_config_file_and_reports_missing_or_invalid_password_sources() {
        let directory = crate::test_support::unique_temp_path("config");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            directory.join("config.toml"),
            "server = \"news.example.net\"\nusername = \"reader\"\npassword = \"secret\"\n",
        )
        .unwrap();
        let config = ServerConfigs::load_from_dir(directory.clone(), Path::new(HOME), "vim".into())
            .unwrap()
            .servers
            .remove(0);
        assert_eq!(config.server.as_deref(), Some("news.example.net"));
        assert_eq!(
            config.resolve_credentials().unwrap().unwrap().password,
            "secret"
        );
        std::fs::remove_dir_all(&directory).unwrap();

        let mut config = Config::with_paths(directory, "vim".into());
        config.password = Some("secret".into());
        assert!(matches!(
            config.resolve_credentials(),
            Err(ConfigError::MissingUsername)
        ));
    }

    #[test]
    fn password_command_and_editor_accept_a_whitespace_split_string() {
        let config =
            apply("password_command = \"pass  show\tnews/account\"\neditor = \"code --wait\"\n")
                .unwrap();
        assert_eq!(
            config.password_command,
            Some(vec!["pass".into(), "show".into(), "news/account".into()])
        );
        assert_eq!(config.editor, ["code", "--wait"]);
    }

    #[test]
    fn editor_array_keeps_arguments_with_spaces() {
        let config = apply("editor = [\"my editor\", \"--title\", \"two words\"]").unwrap();
        assert_eq!(config.editor, ["my editor", "--title", "two words"]);
        assert!(matches!(
            apply("editor = 7"),
            Err(ConfigError::InvalidValue { .. })
        ));
    }

    #[test]
    fn string_password_command_runs_without_a_shell() {
        // A shell would expand `$HOME`; the literal text proves none ran.
        let config = apply("username = \"reader\"\npassword_command = \"printf $HOME\"").unwrap();
        assert_eq!(
            config.resolve_credentials().unwrap().unwrap().password,
            "$HOME"
        );
    }

    #[test]
    fn parses_newsgroup_sort_keys() {
        for (value, key) in [
            ("natural", GroupSortKey::Natural),
            ("subject", GroupSortKey::Subject),
            ("count", GroupSortKey::Count),
        ] {
            let config = apply(&format!("newsgroup_sort_order = \"{value}\"")).unwrap();
            assert_eq!(config.newsgroup_sort_order, key, "{value}");
        }
        for (value, direction) in [
            ("forward", SortDirection::Forward),
            ("reverse", SortDirection::Reverse),
        ] {
            let config = apply(&format!("newsgroup_sort_direction = \"{value}\"")).unwrap();
            assert_eq!(config.newsgroup_sort_direction, direction, "{value}");
        }
        for input in [
            "server = \"news\"\nnewsgroup_sort_order = \"Count\"",
            "server = \"news\"\nnewsgroup_sort_order = \"name\"",
            "server = \"news\"\nnewsgroup_sort_direction = \"backward\"",
            "server = \"news\"\nnewsgroup_sort_direction = 1",
        ] {
            assert!(
                matches!(
                    apply(input),
                    Err(ConfigError::InvalidValue {
                        line_number: Some(2)
                    })
                ),
                "{input:?}"
            );
        }
    }

    #[test]
    fn parses_a_positive_text_width() {
        assert_eq!(apply("text_width = 60").unwrap().text_width, 60);
        assert_eq!(apply("text_width = 1").unwrap().text_width, 1);
        for input in [
            "server = \"news\"\ntext_width = 0",
            "server = \"news\"\ntext_width = -5",
            "server = \"news\"\ntext_width = \"72\"",
        ] {
            assert!(
                matches!(
                    apply(input),
                    Err(ConfigError::InvalidValue {
                        line_number: Some(2)
                    })
                ),
                "{input:?}"
            );
        }
        assert!(matches!(
            apply("textwidth = 72"),
            Err(ConfigError::UnknownKey { .. })
        ));
    }

    #[test]
    fn parses_posting_identity_keys() {
        let config = apply(
            "display_name = \"Example Name\"\ndisplay_email = \"user@example.com\"\norganization = \"Yoyodyne\"\n",
        )
        .unwrap();
        assert_eq!(config.display_name.as_deref(), Some("Example Name"));
        assert_eq!(config.display_email.as_deref(), Some("user@example.com"));
        assert_eq!(config.organization.as_deref(), Some("Yoyodyne"));
    }

    #[test]
    fn environment_overrides_editor_and_organization() {
        let mut config = apply("editor = \"nano\"\norganization = \"File Org\"").unwrap();
        config.apply_environment(None, None);
        assert_eq!(config.editor, ["nano"]);
        assert_eq!(config.organization.as_deref(), Some("File Org"));
        config.apply_environment(Some("emacs -nw".into()), Some("Env Org".into()));
        assert_eq!(config.editor, ["emacs", "-nw"]);
        assert_eq!(config.organization.as_deref(), Some("Env Org"));
    }

    const TWO_SERVERS: &str = r#"
read_timeout = 20
display_email = "global@example.com"
newsgroup_sort_order = "count"
default_server = "second"

[[servers]]
name = "first"
server = "news.one.example"
port = 563
username = "your-account-name"
password_command = "printf secret"

[[servers]]
name = "second"
server = "news.two.example"
newsrc = "~/news/newsrc-two"
read_timeout = 60
display_email = "work@example.com"
newsgroup_sort_direction = "reverse"
"#;

    #[test]
    fn a_file_without_server_entries_is_one_unnamed_server() {
        let configs = parse_configs("server = \"news.example.net\"\nport = 119\n").unwrap();
        assert_eq!(configs.servers.len(), 1);
        let config = &configs.servers[0];
        assert_eq!(config.name, None);
        assert_eq!(config.label(), "news.example.net");
        assert_eq!(config.port(), 119);
        assert_eq!(config.newsrc_path, PathBuf::from("/tmp/btrn-config/newsrc"));
        assert_eq!(configs.start_index(None), Ok(0));
        // An empty file still gives one server with the defaults, and no
        // label to show.
        let empty = parse_configs("").unwrap();
        assert_eq!(empty.servers.len(), 1);
        assert_eq!(empty.servers[0].label(), "");
    }

    #[test]
    fn server_entries_inherit_global_settings_and_override_them() {
        let configs = parse_configs(TWO_SERVERS).unwrap();
        let [first, second] = configs.servers.as_slice() else {
            panic!("expected two servers");
        };
        assert_eq!(first.name.as_deref(), Some("first"));
        assert_eq!(first.label(), "first");
        assert_eq!(first.server.as_deref(), Some("news.one.example"));
        assert_eq!(first.read_timeout, Duration::from_secs(20));
        assert_eq!(first.display_email.as_deref(), Some("global@example.com"));
        assert_eq!(first.newsgroup_sort_order, GroupSortKey::Count);
        assert_eq!(first.newsgroup_sort_direction, SortDirection::Forward);
        assert_eq!(first.newsrc_path, PathBuf::from("/tmp/btrn-config/newsrc"));
        assert_eq!(first.username.as_deref(), Some("your-account-name"));

        assert_eq!(second.read_timeout, Duration::from_secs(60));
        assert_eq!(second.display_email.as_deref(), Some("work@example.com"));
        assert_eq!(second.newsgroup_sort_order, GroupSortKey::Count);
        assert_eq!(second.newsgroup_sort_direction, SortDirection::Reverse);
        assert_eq!(
            second.newsrc_path,
            PathBuf::from("/home/reader/news/newsrc-two")
        );
        // Credentials are not inherited from another entry.
        assert_eq!(second.username, None);
        assert_eq!(second.port(), 563);
    }

    /// Keys accepted both at the top level of `config.toml` and in each
    /// `[[servers]]` entry: the shared fields of `settings_table!`.
    const SETTING_KEYS: [&str; 21] = [
        "server",
        "port",
        "use_tls",
        "username",
        "password",
        "password_command",
        "editor",
        "connect_timeout",
        "read_timeout",
        "initial_overview_limit",
        "context_overview_limit",
        "overview_chunk_size",
        "display_name",
        "display_email",
        "organization",
        "newsgroup_sort_order",
        "newsgroup_sort_direction",
        "text_width",
        "newsrc",
        "signature",
        "signature_file",
    ];

    #[test]
    fn every_setting_key_is_accepted_globally_and_per_server() {
        for key in SETTING_KEYS {
            let value = match key {
                "use_tls" => "true",
                "port"
                | "connect_timeout"
                | "read_timeout"
                | "initial_overview_limit"
                | "context_overview_limit"
                | "overview_chunk_size"
                | "text_width" => "5",
                "newsgroup_sort_order" => "\"count\"",
                "newsgroup_sort_direction" => "\"reverse\"",
                _ => "\"x\"",
            };
            let global = format!("{key} = {value}\n");
            assert!(parse_configs(&global).is_ok(), "global {key}");
            let entry = format!(
                "[[servers]]\nname = \"a\"\nserver = \"news.example\"\n{}",
                if key == "server" {
                    String::new()
                } else {
                    global
                }
            );
            assert!(parse_configs(&entry).is_ok(), "server entry {key}");
        }
        for (input, line) in [
            ("name = \"a\"\n", 1),
            (
                "[[servers]]\nname = \"a\"\nserver = \"s\"\ndefault_server = \"a\"\n",
                4,
            ),
            (
                "[[servers]]\nname = \"a\"\nserver = \"s\"\nservers = 1\n",
                4,
            ),
        ] {
            assert!(
                matches!(
                    parse_configs(input),
                    Err(ConfigError::UnknownKey { line_number }) if line_number == Some(line)
                ),
                "{input:?}"
            );
        }
    }

    #[test]
    fn server_entries_need_a_name_and_a_host() {
        assert!(matches!(
            parse_configs("[[servers]]\nserver = \"news.example\"\n"),
            Err(ConfigError::InvalidValue { .. })
        ));
        assert!(matches!(
            parse_configs("[[servers]]\nname = \" \"\nserver = \"news.example\"\n"),
            Err(ConfigError::MissingServerName { entry: 1 })
        ));
        assert!(matches!(
            parse_configs("[[servers]]\nname = \"a\"\nserver = \"news.example\"\nnewsrc = \"a\"\n[[servers]]\nname = \"b\"\n"),
            Err(ConfigError::MissingServerHost { entry: 2 })
        ));
        // A global host is inherited.
        let configs = parse_configs(
            "server = \"news.example\"\n[[servers]]\nname = \"a\"\nnewsrc = \"a\"\n[[servers]]\nname = \"b\"\n",
        )
        .unwrap();
        assert_eq!(configs.servers[1].server.as_deref(), Some("news.example"));
        assert_eq!(
            configs.servers[0].newsrc_path,
            PathBuf::from("/tmp/btrn-config/a")
        );
    }

    #[test]
    fn rejects_repeated_names_and_shared_newsrc_files() {
        assert!(matches!(
            parse_configs("[[servers]]\nname = \"a\"\nserver = \"one\"\nnewsrc = \"n1\"\n[[servers]]\nname = \"a\"\nserver = \"two\"\n"),
            Err(ConfigError::DuplicateServerName { entry: 2 })
        ));
        // Both entries default to the same newsrc.
        assert!(matches!(
            parse_configs("[[servers]]\nname = \"a\"\nserver = \"one\"\n[[servers]]\nname = \"b\"\nserver = \"two\"\n"),
            Err(ConfigError::SharedNewsrc { first: 1, second: 2 })
        ));
        // A global newsrc is inherited by both.
        assert!(matches!(
            parse_configs("newsrc = \"shared\"\n[[servers]]\nname = \"a\"\nserver = \"one\"\n[[servers]]\nname = \"b\"\nserver = \"two\"\n[[servers]]\nname = \"c\"\nserver = \"three\"\nnewsrc = \"c\"\n"),
            Err(ConfigError::SharedNewsrc { first: 1, second: 2 })
        ));
        // The same file written two ways.
        assert!(matches!(
            parse_configs("[[servers]]\nname = \"a\"\nserver = \"one\"\nnewsrc = \"~/n\"\n[[servers]]\nname = \"b\"\nserver = \"two\"\nnewsrc = \"/home/reader/n\"\n"),
            Err(ConfigError::SharedNewsrc { first: 1, second: 2 })
        ));
    }

    #[test]
    fn finds_servers_by_name_or_host_and_chooses_where_to_start() {
        let configs = parse_configs(TWO_SERVERS).unwrap();
        assert_eq!(configs.find("first"), Some(0));
        assert_eq!(configs.find("news.two.example"), Some(1));
        assert_eq!(configs.find("missing"), None);
        // `--server`, then `default_server`.
        assert_eq!(configs.start_index(Some("first")), Ok(0));
        assert_eq!(configs.start_index(None), Ok(1));
        assert_eq!(
            configs.start_index(Some("nope")),
            Err("no configured server matches \"nope\"".to_owned())
        );
        // `default_server` may name a server by its host.
        let by_host = TWO_SERVERS.replace(
            "default_server = \"second\"",
            "default_server = \"news.two.example\"",
        );
        assert_eq!(parse_configs(&by_host).unwrap().start_index(None), Ok(1));
        // Without `default_server`, the first server.
        let without_default = TWO_SERVERS.replace("default_server = \"second\"\n", "");
        assert_eq!(
            parse_configs(&without_default).unwrap().start_index(None),
            Ok(0)
        );
        // The first entry matching by name or host wins.
        let crossed = parse_configs(
            "[[servers]]\nname = \"news.b\"\nserver = \"news.a\"\nnewsrc = \"a\"\n[[servers]]\nname = \"news.a\"\nserver = \"news.b\"\n",
        )
        .unwrap();
        assert_eq!(crossed.find("news.a"), Some(0));
        assert_eq!(crossed.find("news.b"), Some(0));
        // `default_server` must name a server.
        assert!(matches!(
            parse_configs("default_server = \"x\"\nserver = \"news.example\"\n"),
            Err(ConfigError::UnknownDefaultServer)
        ));
    }

    #[test]
    fn server_steps_wrap_in_both_directions() {
        let mut configs = parse_configs(TWO_SERVERS).unwrap();
        assert_eq!(configs.step(0, ServerStep::Next), 1);
        assert_eq!(configs.step(1, ServerStep::Next), 0);
        assert_eq!(configs.step(0, ServerStep::Previous), 1);
        configs.servers.push(configs.servers[0].clone());
        assert_eq!(configs.step(2, ServerStep::Next), 0);
        assert_eq!(configs.step(0, ServerStep::Previous), 2);
        configs.servers.truncate(1);
        assert_eq!(configs.step(0, ServerStep::Next), 0);
        assert_eq!(configs.step(0, ServerStep::Previous), 0);
    }

    #[test]
    fn expands_home_and_resolves_relative_newsrc_paths() {
        let home = Path::new("/home/reader");
        let config_dir = Path::new("/home/reader/.config/btrn");
        let expand = |path: &str| expand_home(path, home, config_dir);
        assert_eq!(expand("~"), PathBuf::from("/home/reader"));
        assert_eq!(expand("~/a/newsrc"), PathBuf::from("/home/reader/a/newsrc"));
        assert_eq!(expand("/var/newsrc"), PathBuf::from("/var/newsrc"));
        assert_eq!(
            expand("newsrc-two"),
            PathBuf::from("/home/reader/.config/btrn/newsrc-two")
        );
        assert_eq!(
            expand("~other/newsrc"),
            PathBuf::from("/home/reader/.config/btrn/~other/newsrc")
        );
    }

    #[test]
    fn environment_overrides_reach_every_server() {
        let mut configs = parse_configs(TWO_SERVERS).unwrap();
        configs.apply_environment(Some("emacs".into()), Some("Env Org".into()));
        for config in &configs.servers {
            assert_eq!(config.editor, ["emacs"]);
            assert_eq!(config.organization.as_deref(), Some("Env Org"));
        }
    }

    #[test]
    fn server_entry_errors_never_echo_config_contents() {
        for input in [
            "[[servers]]\nname = \"hunter2\"\nserver = \"hunter2\"\n[[servers]]\nname = \"hunter2\"\nserver = \"h\"\nnewsrc = \"x\"\n",
            "[[servers]]\nname = \"a\"\nserver = \"hunter2\"\n[[servers]]\nname = \"b\"\nserver = \"hunter2\"\n",
            "default_server = \"hunter2\"\n",
            "[[servers]]\nname = \"a\"\nhunter2 = \"hunter2\"\n",
        ] {
            let message = parse_configs(input).err().unwrap().to_string();
            assert!(!message.contains("hunter2"), "{message}");
        }
    }

    #[test]
    fn signature_keys_conflict_only_within_one_table() {
        for (input, expected) in [
            ("signature = \"a\"\nsignature_file = \"b\"\n", None),
            (
                "[[servers]]\nname = \"a\"\nserver = \"s\"\nsignature = \"a\"\nsignature_file = \"b\"\n",
                Some(1),
            ),
        ] {
            assert!(
                matches!(
                    parse_configs(input),
                    Err(ConfigError::ConflictingSignatureSources { entry }) if entry == expected
                ),
                "{input:?}"
            );
        }
        let message = ConfigError::ConflictingSignatureSources { entry: Some(2) }.to_string();
        assert_eq!(
            message,
            "signature and signature_file are both set in servers entry 2; set only one"
        );
    }

    #[test]
    fn a_server_signature_key_overrides_either_global_key() {
        let configs = parse_configs(
            "signature_file = \"~/global-sig\"\n\
             [[servers]]\nname = \"a\"\nserver = \"s\"\nnewsrc = \"a\"\nsignature = \"server\"\n\
             [[servers]]\nname = \"b\"\nserver = \"t\"\n",
        )
        .unwrap();
        assert_eq!(
            configs.servers[0].signature_source,
            SignatureSource::Text("server".into())
        );
        assert_eq!(
            configs.servers[1].signature_source,
            SignatureSource::File {
                path: PathBuf::from("/home/reader/global-sig"),
                entry: None
            }
        );
        let configs = parse_configs(
            "signature = \"global\"\n\
             [[servers]]\nname = \"a\"\nserver = \"s\"\nsignature_file = \"sig-a\"\n",
        )
        .unwrap();
        assert_eq!(
            configs.servers[0].signature_source,
            SignatureSource::File {
                path: PathBuf::from("/tmp/btrn-config/sig-a"),
                entry: Some(1)
            }
        );
        assert_eq!(
            apply("").unwrap().signature_source,
            SignatureSource::Default
        );
    }

    #[test]
    fn signature_text_replaces_digraphs_and_blank_means_none() {
        let read = |source: SignatureSource| source.read(Path::new("/nonexistent")).unwrap();
        assert_eq!(
            read(SignatureSource::Text("Example Name\\nexample.com".into())),
            Some("Example Name\nexample.com\n".into())
        );
        // A TOML literal string keeps the digraph for btrn to replace.
        let config = apply("signature = 'one\\ntwo'").unwrap();
        assert_eq!(read(config.signature_source), Some("one\ntwo\n".into()));
        assert_eq!(
            read(SignatureSource::Text("done\n".into())),
            Some("done\n".into())
        );
        assert_eq!(read(SignatureSource::Text(String::new())), None);
        assert_eq!(read(SignatureSource::Text(" \\n\t".into())), None);
    }

    #[test]
    fn reads_signature_files_and_the_default_file_when_present() {
        let directory = crate::test_support::unique_temp_path("signature");
        std::fs::create_dir_all(&directory).unwrap();
        let home = directory.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let load = |toml: &str| {
            std::fs::write(directory.join("config.toml"), toml).unwrap();
            ServerConfigs::load_from_dir(directory.clone(), &home, "vim".into())
        };

        // No keys and no default file: no signature.
        assert_eq!(load("").unwrap().servers[0].signature, None);
        // The default file, kept byte for byte.
        std::fs::write(directory.join("signature"), "Default sig\r\nline two\n").unwrap();
        assert_eq!(
            load("").unwrap().servers[0].signature.as_deref(),
            Some("Default sig\r\nline two\n")
        );
        // A blank `signature` turns it off.
        assert_eq!(load("signature = \"\"").unwrap().servers[0].signature, None);
        // An explicit file, with `~`, missing its final newline.
        std::fs::write(home.join("sig"), "Home sig").unwrap();
        assert_eq!(
            load("signature_file = \"~/sig\"").unwrap().servers[0]
                .signature
                .as_deref(),
            Some("Home sig\n")
        );
        // A server's file overrides a global text signature.
        assert_eq!(
            load("signature = \"global\"\n[[servers]]\nname = \"a\"\nserver = \"s\"\nsignature_file = \"~/sig\"\n")
                .unwrap()
                .servers[0]
                .signature
                .as_deref(),
            Some("Home sig\n")
        );
        // A blank file means no signature.
        std::fs::write(home.join("blank"), " \n\n").unwrap();
        assert_eq!(
            load("signature_file = \"~/blank\"").unwrap().servers[0].signature,
            None
        );
        // A missing explicit file is an error naming no path.
        let error =
            load("[[servers]]\nname = \"a\"\nserver = \"s\"\nsignature_file = \"~/hunter2\"\n")
                .err()
                .unwrap();
        assert!(matches!(
            error,
            ConfigError::SignatureFile {
                entry: Some(1),
                kind: std::io::ErrorKind::NotFound
            }
        ));
        assert!(!error.to_string().contains("hunter2"), "{error}");
        // Invalid UTF-8.
        std::fs::write(home.join("bad"), b"\xff\xfe").unwrap();
        assert!(matches!(
            load("signature_file = \"~/bad\"").err(),
            Some(ConfigError::SignatureNotUtf8 { entry: None })
        ));

        std::fs::remove_dir_all(&directory).unwrap();
    }
}
