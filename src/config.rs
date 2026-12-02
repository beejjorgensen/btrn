use crate::state::group_selector::{GroupSortKey, SortDirection};
use serde::Deserialize;
use std::num::{NonZeroU16, NonZeroU64, NonZeroUsize};
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

pub struct Config {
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
}

pub struct Credentials {
    pub username: String,
    pub password: String,
}

#[derive(Debug)]
pub enum ConfigError {
    Io(std::io::Error),
    InvalidLine { line_number: Option<usize> },
    UnknownKey { line_number: Option<usize> },
    InvalidValue { line_number: Option<usize> },
    MissingServer,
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

fn on_line(line_number: Option<usize>) -> String {
    line_number.map_or_else(String::new, |line| format!(" on line {line}"))
}

/// Top-level keys accepted in `config.toml`; must match `ConfigFile`.
const KNOWN_KEYS: [&str; 18] = [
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
];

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

/// The shape of `config.toml`. Unset keys leave `Config` defaults in place.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfigFile {
    server: Option<String>,
    port: Option<NonZeroU16>,
    use_tls: Option<bool>,
    username: Option<String>,
    password: Option<String>,
    password_command: Option<CommandValue>,
    editor: Option<CommandValue>,
    // A zero timeout cannot be set on a socket, and a zero chunk size would
    // request nothing, so both must be positive.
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
    match input.parse::<toml::Table>() {
        Err(_) => ConfigError::InvalidLine { line_number },
        Ok(table) if table.keys().any(|key| !KNOWN_KEYS.contains(&key.as_str())) => {
            ConfigError::UnknownKey { line_number }
        }
        Ok(_) => ConfigError::InvalidValue { line_number },
    }
}

impl Config {
    /// Loads `config.toml`, then lets the environment override the editor and
    /// organization.
    pub fn load() -> Result<Self, ConfigError> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let mut config = Self::load_from_dir(home.join(".config/btrn"), "vim".to_owned())?;
        config.apply_environment(
            environment_value(&EDITOR_VARIABLES),
            environment_value(&ORGANIZATION_VARIABLES),
        );
        Ok(config)
    }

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

    pub fn load_from_dir(config_dir: PathBuf, editor: String) -> Result<Self, ConfigError> {
        let mut config = Self::with_paths(config_dir, editor);
        let path = config.config_dir.join("config.toml");
        match std::fs::read_to_string(path) {
            Ok(contents) => config.apply_toml(&contents)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(ConfigError::Io(error)),
        }
        Ok(config)
    }

    /// The port to connect to: the configured one, or 563 with TLS and 119
    /// without.
    pub fn port(&self) -> u16 {
        self.port.unwrap_or(if self.use_tls { 563 } else { 119 })
    }

    pub fn with_paths(config_dir: PathBuf, editor: String) -> Self {
        let newsrc_path = config_dir.join("newsrc");
        Self {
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
        }
    }

    pub fn apply_toml(&mut self, input: &str) -> Result<(), ConfigError> {
        let file: ConfigFile =
            toml::from_str(input).map_err(|error| config_error(input, &error))?;
        if let Some(server) = file.server {
            self.server = Some(server);
        }
        if let Some(port) = file.port {
            self.port = Some(port.get());
        }
        if let Some(use_tls) = file.use_tls {
            self.use_tls = use_tls;
        }
        if let Some(username) = file.username {
            self.username = Some(username);
        }
        if let Some(password) = file.password {
            self.password = Some(password);
        }
        if let Some(command) = file.password_command {
            self.password_command = Some(command.into_words());
        }
        if let Some(editor) = file.editor {
            self.editor = editor.into_words();
        }
        if let Some(name) = file.display_name {
            self.display_name = Some(name);
        }
        if let Some(email) = file.display_email {
            self.display_email = Some(email);
        }
        if let Some(organization) = file.organization {
            self.organization = Some(organization);
        }
        if let Some(seconds) = file.connect_timeout {
            self.connect_timeout = Duration::from_secs(seconds.get());
        }
        if let Some(seconds) = file.read_timeout {
            self.read_timeout = Duration::from_secs(seconds.get());
        }
        if let Some(limit) = file.initial_overview_limit {
            self.initial_overview_limit = limit;
        }
        if let Some(limit) = file.context_overview_limit {
            self.context_overview_limit = limit;
        }
        if let Some(size) = file.overview_chunk_size {
            self.overview_chunk_size = size.get();
        }
        if let Some(order) = file.newsgroup_sort_order {
            self.newsgroup_sort_order = order.into();
        }
        if let Some(direction) = file.newsgroup_sort_direction {
            self.newsgroup_sort_direction = direction.into();
        }
        if let Some(width) = file.text_width {
            self.text_width = width.get();
        }
        Ok(())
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
    let output = Command::new(program)
        .args(arguments)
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
        let mut config = Config::with_paths(PathBuf::from("/tmp/btrn-config"), "vim".into());
        config
            .apply_toml(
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

    #[test]
    fn reports_invalid_or_unknown_config_keys_by_line() {
        let mut config = Config::with_paths(PathBuf::from("/tmp/btrn-config"), "vim".into());
        assert!(matches!(
            config.apply_toml("server = 7"),
            Err(ConfigError::InvalidValue {
                line_number: Some(1)
            })
        ));
        assert!(matches!(
            config.apply_toml("mystery = true"),
            Err(ConfigError::UnknownKey {
                line_number: Some(1)
            })
        ));
    }

    fn apply(input: &str) -> Result<Config, ConfigError> {
        let mut config = Config::with_paths(PathBuf::from("/tmp/btrn-config"), "vim".into());
        config.apply_toml(input).map(|()| config)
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
            Err(ConfigError::UnknownKey { .. })
        ));
        assert!(matches!(
            apply("[server]\nhost = \"x\"\n"),
            Err(ConfigError::InvalidValue { .. })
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
        let directory =
            std::env::temp_dir().join(format!("btrn-config-test-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            directory.join("config.toml"),
            "server = \"news.example.net\"\nusername = \"reader\"\npassword = \"secret\"\n",
        )
        .unwrap();
        let config = Config::load_from_dir(directory.clone(), "vim".into()).unwrap();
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
        let mut config =
            apply("username = \"reader\"\npassword_command = \"printf secret\"").unwrap();
        config.username = Some("reader".into());
        assert_eq!(
            config.resolve_credentials().unwrap().unwrap().password,
            "secret"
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
}
