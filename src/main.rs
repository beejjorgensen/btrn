mod cli;
mod config;
mod decoder;
mod group_loader;
mod model;
mod nntp;
mod persistence;
mod posting;
mod state;
mod terminal;
mod thread;

use group_loader::LoadedGroupThreads;
use nntp::active::{parse_active_groups, ActiveGroupList};
use nntp::{GroupSelection, NamedActiveList, NntpSession};
use persistence::newsrc::NewsrcState;
use posting::PostingSettings;
use state::group_selector::GroupOrder;
use state::reading_run::ReadingRun;
use state::SessionState;
use std::collections::BTreeSet;
use std::fmt::Display;
use std::fs;
use std::io;
use terminal::group_selector::GroupSelectorExit;
use terminal::session::TerminalSession;
use terminal::startup_status;

fn main() {
    let arguments = cli::Arguments::parse(std::env::args().skip(1))
        .unwrap_or_else(|message| usage_error(message));

    let mut configs = config::ServerConfigs::load().unwrap_or_else(|error| {
        eprintln!("configuration failed: {error}");
        std::process::exit(2);
    });
    let start = configs
        .start_index(arguments.server.as_deref())
        .unwrap_or_else(|message| usage_error(message));
    // The command-line overrides change the starting server's entry, so
    // they still apply after switching away and back.
    let config = &mut configs.servers[start];
    if let Some(host) = arguments.host.clone() {
        config.server = Some(host);
    }
    if arguments.plaintext {
        config.use_tls = false;
    }
    if let Some(port) = arguments.port {
        config.port = Some(port);
    }
    let config = &configs.servers[start];
    if config.server.is_none() {
        usage_error(config::ConfigError::MissingServer);
    }

    if arguments.interactive {
        startup_status::enable();
    }
    let (mut session, capabilities) = open_server(config).unwrap_or_else(|message| fail(message));

    if let Some(name) = &arguments.group {
        run_group(
            &mut session,
            config,
            &posting_settings(config),
            &arguments,
            name,
        );
        return;
    }

    print_diagnostics(&capabilities_report(&capabilities));
    if arguments.interactive {
        let active =
            ActiveServer::load(start, session, config).unwrap_or_else(|message| fail(message));
        run_group_selector(&configs, active);
        return;
    }

    let groups = fetch_full_list(&mut session).unwrap_or_else(|message| fail(message));
    print_diagnostics(&active_rows_report(&groups));
    println!("{}", groups.groups.len());
    for group in groups.groups {
        println!(
            "{} {} {} {:?}",
            group.name, group.first_article, group.last_article, group.posting_status
        );
    }
}

/// Connects to `config`'s server and logs in, showing the
/// [startup status](terminal::startup_status) lines. Returns the session
/// and the server's capabilities after any authentication.
fn open_server(config: &config::Config) -> Result<(NntpSession, nntp::ServerCapabilities), String> {
    let Some(host) = config.server.as_deref() else {
        return Err(config::ConfigError::MissingServer.to_string());
    };
    startup_status::show_with_done(&format!("Connecting to {host}..."));
    let mut session = NntpSession::connect(
        host,
        config.port(),
        config.use_tls,
        config.connect_timeout,
        config.read_timeout,
    )
    .map_err(|error| format!("connection failed: {error}"))?;

    let mode_reader = session
        .mode_reader()
        .map_err(|error| format!("MODE READER failed: {error}"))?;
    if !matches!(mode_reader.status, 200 | 201 | 500 | 501 | 502) {
        return Err(format!("MODE READER failed: status {}", mode_reader.status));
    }

    let mut capabilities = discover_capabilities(&mut session)?;

    if config.username.is_some() {
        startup_status::show("Logging in...");
    }
    if let Some(credentials) = config
        .resolve_credentials()
        .map_err(|error| format!("credentials failed: {error}"))?
    {
        session
            .authenticate(&credentials.username, &credentials.password)
            .map_err(|error| format!("authentication failed: {error}"))?;
        // Authentication discards the earlier capabilities (RFC 4643).
        capabilities = discover_capabilities(&mut session)?;
    }
    Ok((session, capabilities))
}

fn capabilities_report(capabilities: &nntp::ServerCapabilities) -> Vec<String> {
    if capabilities.invalid_lines.is_empty() {
        Vec::new()
    } else {
        vec![format!(
            "ignored malformed CAPABILITIES lines: {:?}",
            capabilities.invalid_lines
        )]
    }
}

fn posting_settings(config: &config::Config) -> PostingSettings {
    PostingSettings {
        identity: posting::PostingIdentity {
            display_name: config.display_name.clone(),
            display_email: config.display_email.clone(),
            organization: config.organization.clone(),
            signature: config.signature.clone(),
        },
        editor: config.editor.clone(),
        text_width: config.text_width,
    }
}

/// The server the newsgroup selector is showing, with everything kept
/// between its visits. Switching servers replaces all of it.
struct ActiveServer {
    /// Its index in `ServerConfigs::servers`.
    index: usize,
    session: NntpSession,
    state: SessionState,
    subscribed: ActiveGroupList,
    full_list: Option<ActiveGroupList>,
    /// Newsgroup-selector marks, kept between visits; a group's mark is
    /// cleared when it is entered.
    group_marks: BTreeSet<String>,
    /// The newsgroup selector's order, kept between visits; it starts from
    /// the config.
    group_order: GroupOrder,
    posting_settings: PostingSettings,
}

impl ActiveServer {
    /// Reads `config`'s newsrc and the selector's starting group rows over
    /// the open `session`.
    fn load(
        index: usize,
        mut session: NntpSession,
        config: &config::Config,
    ) -> Result<Self, String> {
        let state = load_session_state(config)?;
        let (subscribed, full_list) = load_selector_groups(&mut session, &state.newsrc)?;
        Ok(Self {
            index,
            session,
            state,
            subscribed,
            full_list,
            group_marks: BTreeSet::new(),
            group_order: GroupOrder {
                key: config.newsgroup_sort_order,
                direction: config.newsgroup_sort_direction,
            },
            posting_settings: posting_settings(config),
        })
    }

    /// Connects to server `index` and loads it, as at startup.
    fn connect(configs: &config::ServerConfigs, index: usize) -> Result<Self, String> {
        let config = &configs.servers[index];
        let (session, capabilities) = open_server(config)?;
        print_diagnostics(&capabilities_report(&capabilities));
        Self::load(index, session, config)
    }
}

/// The server's full group list.
fn fetch_full_list(session: &mut NntpSession) -> Result<ActiveGroupList, String> {
    let active = session
        .list_active()
        .map_err(|error| format!("LIST ACTIVE failed: {error}"))?;
    if active.status != 215 {
        return Err(format!("LIST ACTIVE failed: status {}", active.status));
    }
    Ok(parse_active_groups(&active.data))
}

/// The newsgroup selector's starting rows: those of the subscribed groups,
/// asked for by name. When the server rejects that, the full list is fetched
/// instead and also returned, to serve the commands that need every group.
fn load_selector_groups(
    session: &mut NntpSession,
    newsrc: &NewsrcState,
) -> Result<(ActiveGroupList, Option<ActiveGroupList>), String> {
    let names = newsrc.subscribed_groups();
    startup_status::show("Loading newsgroups...");
    let listing = session
        .list_active_groups(&names)
        .map_err(|error| format!("LIST ACTIVE failed: {error}"))?;
    match listing {
        NamedActiveList::Listed { list, unlistable } => {
            print_diagnostics(&unlistable_report(&unlistable));
            print_diagnostics(&active_rows_report(&list));
            Ok((list, None))
        }
        NamedActiveList::PatternRejected { status } => {
            startup_status::end_line();
            print_diagnostics(&[format!(
                "LIST ACTIVE with group names failed with status {status}; \
                 fetching the full group list"
            )]);
            startup_status::show("Loading full newsgroup list...");
            let full = fetch_full_list(session)?;
            print_diagnostics(&active_rows_report(&full));
            let mut subscribed = full.clone();
            nntp::active::retain_named_groups(&mut subscribed, &names);
            Ok((subscribed, Some(full)))
        }
    }
}

/// Adds the active row of newly subscribed `name` to `subscribed`, from the
/// full list when it has been fetched, else by asking the server for it. A
/// group the server does not list stays absent.
fn add_subscribed_row(
    session: &mut NntpSession,
    subscribed: &mut ActiveGroupList,
    full_list: Option<&ActiveGroupList>,
    name: &str,
    deferred: &mut Vec<String>,
) -> Result<(), String> {
    if subscribed.groups.iter().any(|group| group.name == name) {
        return Ok(());
    }
    let rows = match full_list {
        Some(full) => full
            .groups
            .iter()
            .filter(|group| group.name == name)
            .take(1)
            .cloned()
            .collect(),
        None => match session
            .list_active_groups(&[name])
            .map_err(|error| format!("LIST ACTIVE {name} failed: {error}"))?
        {
            NamedActiveList::Listed { list, unlistable } => {
                deferred.extend(unlistable_report(&unlistable));
                deferred.extend(active_rows_report(&list));
                list.groups
            }
            NamedActiveList::PatternRejected { status } => {
                deferred.push(format!(
                    "LIST ACTIVE {name} failed with status {status}; \
                     the group is subscribed but not shown"
                ));
                Vec::new()
            }
        },
    };
    subscribed.groups.extend(rows);
    Ok(())
}

fn active_rows_report(list: &ActiveGroupList) -> Vec<String> {
    list.invalid_lines
        .iter()
        .map(|invalid| {
            format!(
                "ignoring malformed LIST ACTIVE row {}: {:?}",
                invalid.line_number, invalid.reason
            )
        })
        .collect()
}

fn unlistable_report(names: &[String]) -> Vec<String> {
    names
        .iter()
        .map(|name| {
            format!("newsrc group {name:?} cannot be requested from the server by name; not shown")
        })
        .collect()
}

fn discover_capabilities(session: &mut NntpSession) -> Result<nntp::ServerCapabilities, String> {
    session
        .discover_capabilities()
        .cloned()
        .map_err(|error| format!("CAPABILITIES failed: {error}"))
}

/// The `--group` modes: the interactive reader, one article, or an overview
/// listing.
fn run_group(
    session: &mut NntpSession,
    config: &config::Config,
    posting_settings: &PostingSettings,
    arguments: &cli::Arguments,
    name: &str,
) {
    startup_status::show(&format!("Opening {name}..."));
    let group = session
        .select_group(name)
        .unwrap_or_else(|error| fail(format_args!("GROUP {name} failed: {error}")));
    startup_status::finish();
    println!(
        "{}: {} articles, range {}-{} (count consistent: {})",
        group.name, group.count, group.first_article, group.last_article, group.count_consistent
    );
    startup_status::show("Loading threads...");
    let mut state = load_session_state(config).unwrap_or_else(|message| fail(message));
    if arguments.interactive {
        let loaded = load_threads(session, &mut state, &group, config, name);
        let reader = terminal::reader::ReaderState::new(
            loaded.threads,
            group.last_article,
            config.text_width,
        );
        let reader_result =
            terminal::reader::run_interactive(session, &mut state, reader, posting_settings);
        save_after_reader(&state, config, reader_result).unwrap_or_else(|message| fail(message));
        return;
    }
    let article_to_present = if let Some(root_article_number) = arguments.thread_root {
        let loaded = load_threads(session, &mut state, &group, config, name);
        report_ignored_rows(name, &loaded);
        Some(
            state::article_navigation::first_unread_article_for_thread_root(
                &state,
                name,
                root_article_number,
            )
            .unwrap_or_else(|error| {
                fail(format_args!(
                    "thread root {root_article_number} unavailable: {error}"
                ))
            }),
        )
    } else {
        arguments.article
    };
    if let Some(article_number) = article_to_present {
        present_one_article(session, &mut state, config, &group, name, article_number);
        return;
    }
    let loaded = load_threads(session, &mut state, &group, config, name);
    report_ignored_rows(name, &loaded);
    if arguments.flat_overview {
        print!("{}", cli::format_flat_overview(&state, name));
    } else {
        print!("{}", cli::format_thread_summary(&loaded));
    }
}

/// Fetches, decodes, and prints one article, then records it as read.
fn present_one_article(
    session: &mut NntpSession,
    state: &mut SessionState,
    config: &config::Config,
    group: &GroupSelection,
    name: &str,
    article_number: u64,
) {
    let decoded = terminal::reader::fetch_decoded_article(session, article_number)
        .unwrap_or_else(|error| fail(format_args!("article {article_number} failed: {error}")));
    for issue in &decoded.issues {
        eprintln!("article decoding issue: {issue}");
    }
    let width = crossterm::terminal::size().map_or(80, |(width, _)| width);
    let more_unread = state.groups.get(name).map_or(0, |group_state| {
        group_state
            .articles
            .keys()
            .filter(|number| **number != article_number && !state.is_read(name, **number))
            .count()
    });
    let context = terminal::article_view::ArticleViewContext {
        group: name,
        article_number,
        more_unread,
        group_last_article: group.last_article,
        header_mode: Default::default(),
        text_width: config.text_width,
    };
    let layout = terminal::article_view::ArticleLayout::new(&context, &decoded, width);
    let mut stdout = io::stdout().lock();
    if let Err(error) = terminal::article_view::present_article(
        &mut stdout,
        state,
        &context,
        &layout,
        width,
        layout.full_height(),
    ) {
        fail(error);
    }
    drop(stdout);
    save_newsrc(state, config).unwrap_or_else(|message| fail(message));
}

/// The interactive newsgroup selector, reading each chosen group in turn,
/// starting on `active` and switching among `configs`' servers on request.
/// Diagnostics found while the terminal is in use are printed after it is
/// restored, since writing them to the full-screen display would garble it.
fn run_group_selector(configs: &config::ServerConfigs, mut active: ActiveServer) {
    let mut terminal_session = TerminalSession::enter()
        .unwrap_or_else(|error| fail(format_args!("could not initialize terminal: {error}")));
    let mut deferred = Vec::new();
    // Shown in place of the selector prompt, once.
    let mut notice = None;
    'run: loop {
        let config = &configs.servers[active.index];
        let ActiveServer {
            session,
            state,
            subscribed,
            full_list,
            group_marks,
            group_order,
            posting_settings,
            ..
        } = &mut active;
        let selected_groups = match terminal::group_selector::run_interactive_in_session(
            subscribed,
            full_list,
            || {
                let full = fetch_full_list(session)?;
                deferred.extend(active_rows_report(&full));
                Ok(full)
            },
            &state.newsrc,
            group_marks,
            group_order,
            config.label(),
            notice.take(),
            &mut terminal_session,
        ) {
            Ok(GroupSelectorExit::Read(selected_groups)) => selected_groups,
            Ok(GroupSelectorExit::Subscribe(name)) => {
                if let Err(error) = state.newsrc.subscribe_and_save(&name, &config.newsrc_path) {
                    fail_in_terminal(
                        terminal_session,
                        &deferred,
                        format_args!("could not write {}: {error}", config.newsrc_path.display()),
                    );
                }
                if let Err(message) = add_subscribed_row(
                    session,
                    subscribed,
                    full_list.as_ref(),
                    &name,
                    &mut deferred,
                ) {
                    fail_in_terminal(terminal_session, &deferred, message);
                }
                continue;
            }
            Ok(GroupSelectorExit::SwitchServer(step)) => {
                // Newsrc is already saved: after each reader and each
                // subscription. The status lines, and any password prompt,
                // use the normal screen, as at startup.
                drop(terminal_session);
                let index = configs.step(active.index, step);
                if index == active.index {
                    // The only server: close before reconnecting, since a
                    // server may allow one connection per account. A
                    // failure leaves no session to return to.
                    active.session.quit();
                    active = ActiveServer::connect(configs, index).unwrap_or_else(|message| {
                        print_diagnostics(&deferred);
                        fail(message)
                    });
                } else {
                    // Another server: keep this one until that one loads.
                    match ActiveServer::connect(configs, index) {
                        Ok(next) => std::mem::replace(&mut active, next).session.quit(),
                        Err(message) => {
                            startup_status::end_line();
                            notice = Some(format!(
                                "Could not switch to {}: {message}",
                                configs.servers[index].label()
                            ));
                        }
                    }
                }
                terminal_session = TerminalSession::enter().unwrap_or_else(|error| {
                    print_diagnostics(&deferred);
                    fail(format_args!("could not initialize terminal: {error}"))
                });
                continue;
            }
            Ok(GroupSelectorExit::Quit) => break 'run,
            Err(error) => fail_in_terminal(
                terminal_session,
                &deferred,
                format_args!("newsgroup selector failed: {error}"),
            ),
        };
        let Some(mut run) = ReadingRun::new(selected_groups) else {
            continue;
        };
        loop {
            let name = run.current().to_owned();
            let name = name.as_str();
            group_marks.remove(name);
            if let Err(error) =
                terminal::group_selector::render_loading_threads(&mut terminal_session.output, 0)
            {
                fail_in_terminal(
                    terminal_session,
                    &deferred,
                    format_args!("could not render loading screen: {error}"),
                );
            }
            let group = match session.select_group(name) {
                Ok(group) => group,
                Err(error) => fail_in_terminal(
                    terminal_session,
                    &deferred,
                    format_args!("GROUP {name} failed: {error}"),
                ),
            };
            let loaded = match group_loader::load_group_threads_with_progress(
                session,
                state,
                &group,
                overview_limits(config),
                |completed, total| {
                    let percent = if total == 0 {
                        100
                    } else {
                        completed.saturating_mul(100).div_ceil(total)
                    };
                    terminal::group_selector::render_loading_threads(
                        &mut terminal_session.output,
                        percent,
                    )
                },
            ) {
                Ok(loaded) => loaded,
                Err(error) => fail_in_terminal(
                    terminal_session,
                    &deferred,
                    format_args!("overview for {name} failed: {error}"),
                ),
            };
            deferred.extend(cli::ignored_rows_report(name, &loaded));
            let reader = terminal::reader::ReaderState::new(
                loaded.threads,
                group.last_article,
                config.text_width,
            );
            let reader_result = terminal::reader::run_interactive_in_session(
                session,
                state,
                reader,
                &mut terminal_session,
                posting_settings,
            );
            let reader_exit = match save_after_reader(state, config, reader_result) {
                Ok(reader_exit) => reader_exit,
                Err(message) => fail_in_terminal(terminal_session, &deferred, message),
            };
            match terminal::reader::after_group(reader_exit, &mut run) {
                terminal::reader::AfterGroup::QuitApplication => break 'run,
                terminal::reader::AfterGroup::ReadGroup => {}
                terminal::reader::AfterGroup::GroupSelector => break,
            }
        }
    }
    drop(terminal_session);
    print_diagnostics(&deferred);
    active.session.quit();
}

/// Session state starting from the saved newsrc, reporting any lines that
/// could not be parsed.
fn load_session_state(config: &config::Config) -> Result<SessionState, String> {
    let newsrc = match fs::read_to_string(&config.newsrc_path) {
        Ok(contents) => NewsrcState::parse(&contents),
        Err(error) if error.kind() == io::ErrorKind::NotFound => NewsrcState::parse(""),
        Err(error) => {
            return Err(format!(
                "could not read {}: {error}",
                config.newsrc_path.display()
            ))
        }
    };
    print_diagnostics(
        &newsrc
            .issues
            .iter()
            .map(|issue| format!("newsrc line {}: {}", issue.line_number, issue.message))
            .collect::<Vec<_>>(),
    );
    Ok(SessionState {
        newsrc: newsrc.state,
        ..SessionState::default()
    })
}

fn save_newsrc(state: &SessionState, config: &config::Config) -> Result<(), String> {
    state
        .newsrc
        .write_atomic(&config.newsrc_path)
        .map_err(|error| format!("could not write {}: {error}", config.newsrc_path.display()))
}

/// Saves newsrc after an interactive reader returns, whether or not it
/// failed, so articles already read are not lost. Returns the reader's
/// result, or the failure message(s) to report.
fn save_after_reader<T>(
    state: &SessionState,
    config: &config::Config,
    reader_result: Result<T, terminal::reader::ReaderError>,
) -> Result<T, String> {
    let saved = save_newsrc(state, config);
    match (reader_result, saved) {
        (Ok(value), Ok(())) => Ok(value),
        (Ok(_), Err(save_error)) => Err(save_error),
        (Err(error), Ok(())) => Err(format!("interactive reader failed: {error}")),
        (Err(error), Err(save_error)) => {
            Err(format!("interactive reader failed: {error}\n{save_error}"))
        }
    }
}

fn load_threads(
    session: &mut NntpSession,
    state: &mut SessionState,
    group: &GroupSelection,
    config: &config::Config,
    name: &str,
) -> LoadedGroupThreads {
    group_loader::load_group_threads(session, state, group, overview_limits(config))
        .unwrap_or_else(|error| fail(format_args!("overview for {name} failed: {error}")))
}

fn report_ignored_rows(name: &str, loaded: &LoadedGroupThreads) {
    print_diagnostics(&cli::ignored_rows_report(name, loaded));
}

/// Prints diagnostics to stderr. They follow a step that succeeded, so an
/// open startup progress line is first finished as a success.
fn print_diagnostics(lines: &[String]) {
    if !lines.is_empty() {
        startup_status::finish();
    }
    for line in lines {
        eprintln!("{line}");
    }
}

fn overview_limits(config: &config::Config) -> group_loader::OverviewLimits {
    group_loader::OverviewLimits {
        unread: config.initial_overview_limit,
        read_context: config.context_overview_limit,
        chunk_size: config.overview_chunk_size,
    }
}

/// Reports a usage error and exits with status 2.
fn usage_error(message: impl Display) -> ! {
    eprintln!("{message}");
    eprintln!("{}", cli::USAGE);
    std::process::exit(2);
}

/// Reports a runtime failure and exits with status 1.
fn fail(message: impl Display) -> ! {
    startup_status::end_line();
    eprintln!("{message}");
    std::process::exit(1);
}

/// Restores the terminal before reporting deferred diagnostics and then a
/// failure, so they are visible after the screen is torn down.
fn fail_in_terminal(
    terminal_session: TerminalSession,
    deferred: &[String],
    message: impl Display,
) -> ! {
    drop(terminal_session);
    print_diagnostics(deferred);
    fail(message);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::thread;

    fn config_for(port: u16) -> config::Config {
        let mut config =
            config::Config::with_paths(PathBuf::from("/nonexistent/btrn-config"), "vim".into());
        config.server = Some("127.0.0.1".into());
        config.port = Some(port);
        config.use_tls = false;
        config
    }

    fn read_command(reader: &mut impl BufRead, expected: &str) {
        let mut command = String::new();
        reader.read_line(&mut command).unwrap();
        assert_eq!(command, format!("{expected}\r\n"));
    }

    #[test]
    fn open_server_connects_and_discovers_capabilities() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut writer = stream;
            writer.write_all(b"200 ready\r\n").unwrap();
            read_command(&mut reader, "MODE READER");
            writer.write_all(b"200 reader\r\n").unwrap();
            read_command(&mut reader, "CAPABILITIES");
            writer
                .write_all(b"101 Capability list\r\nVERSION 2\r\nREADER\r\n.\r\n")
                .unwrap();
            read_command(&mut reader, "QUIT");
            writer.write_all(b"205 bye\r\n").unwrap();
        });
        let (session, capabilities) = open_server(&config_for(port)).unwrap();
        assert!(capabilities_report(&capabilities).is_empty());
        session.quit();
        server.join().unwrap();
    }

    #[test]
    fn open_server_reports_failures_instead_of_exiting() {
        // A port that was just free has nothing listening.
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let error = open_server(&config_for(port)).err().unwrap();
        assert!(error.starts_with("connection failed"), "{error}");

        let mut without_host = config_for(port);
        without_host.server = None;
        assert!(open_server(&without_host).is_err());
    }
}
