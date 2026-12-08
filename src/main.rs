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
#[cfg(test)]
mod test_support;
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
use std::io::{self, IsTerminal};
use terminal::group_selector::GroupSelectorExit;
use terminal::reader::ReaderExit;
use terminal::session::TerminalSession;
use terminal::startup_status;

fn main() {
    let arguments = cli::Arguments::parse(std::env::args().skip(1))
        .unwrap_or_else(|message| usage_error(message));
    arguments
        .check_terminal(io::stdin().is_terminal() && io::stdout().is_terminal())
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

    if !arguments.print {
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
    if !arguments.print {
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
            cli::printable(&group.name),
            group.first_article,
            group.last_article,
            group.posting_status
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
    match mode_reader.status {
        200 | 201 | 500 | 501 | 502 => {}
        // Some servers answer every command with 480 until a login. Since
        // RFC 4643 forbids MODE READER after one, carry on to log in.
        480 if config.username.is_some() => {}
        480 => {
            return Err("MODE READER failed: the server requires authentication \
                 (status 480); configure username and password"
                .to_owned())
        }
        status => return Err(format!("MODE READER failed: status {status}")),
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

/// The `--group` modes: the interactive reader, or with `--print` one
/// article or an overview listing.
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
    if arguments.print {
        println!(
            "{}: {} articles, range {}-{} (count consistent: {})",
            group.name,
            group.count,
            group.first_article,
            group.last_article,
            group.count_consistent
        );
    }
    startup_status::show("Loading threads...");
    let mut state = load_session_state(config).unwrap_or_else(|message| fail(message));
    if !arguments.print {
        let loaded = load_threads(session, &mut state, &group, config, name);
        let reader = terminal::reader::ReaderState::new(
            loaded.threads,
            group.last_article,
            config.text_width,
        );
        let reader_result = terminal::reader::run_interactive(
            session,
            &mut state,
            reader,
            posting_settings,
            &mut |newsrc| write_newsrc(newsrc, config),
        );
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
        if arguments.raw {
            print_raw_article(session, &mut state, config, name, article_number);
        } else {
            present_one_article(session, &mut state, config, &group, name, article_number);
        }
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
    for line in cli::decoding_issues_report(&decoded.issues) {
        eprintln!("{line}");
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
    if let Err(error) = terminal::article_view::print_article(&mut stdout, state, &context, &layout)
    {
        fail(error);
    }
    drop(stdout);
    save_newsrc(state, config).unwrap_or_else(|message| fail(message));
}

/// Fetches one article and prints its bytes undecoded (`--raw`), then
/// records it as read once the output has been flushed.
fn print_raw_article(
    session: &mut NntpSession,
    state: &mut SessionState,
    config: &config::Config,
    name: &str,
    article_number: u64,
) {
    let fetch = |session: &mut NntpSession| {
        Ok::<_, nntp::ArticleError>((
            session.article_headers(article_number)?,
            session.article_body(article_number)?,
        ))
    };
    let (headers, body) = fetch(session)
        .unwrap_or_else(|error| fail(format_args!("article {article_number} failed: {error}")));
    let mut stdout = io::stdout().lock();
    if let Err(error) = cli::write_raw_article(&mut stdout, &headers, &body) {
        fail(format_args!("could not print article: {error}"));
    }
    drop(stdout);
    if let Err(error) = state.mark_article_read(name, article_number) {
        fail(format_args!("could not update article read state: {error}"));
    }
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
    // Shown on the newsgroup selector's status line until the next key.
    let mut status = None;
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
            status.take(),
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
                            status = Some(format!(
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
        // The current group's articles that arrived while it was read, to
        // load in place of the whole group.
        let mut reload: Option<GroupSelection> = None;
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
            let reloading = reload.is_some();
            let group = match reload.take().map_or_else(|| session.select_group(name), Ok) {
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
            let mut reader = terminal::reader::ReaderState::new(
                loaded.threads,
                group.last_article,
                config.text_width,
            );
            let reader_exit = if reloading && reader.threads.rows.is_empty() {
                // The new articles were all cancelled or expired, or were
                // already read: leave without checking again.
                ReaderExit::NextGroup
            } else {
                if reloading {
                    reader.set_status(terminal::reader::NEW_ARTICLES_ARRIVED);
                }
                let reader_result = terminal::reader::run_interactive_in_session(
                    session,
                    state,
                    reader,
                    &mut terminal_session,
                    posting_settings,
                    &mut |newsrc| write_newsrc(newsrc, config),
                );
                match save_after_reader(state, config, reader_result) {
                    Ok(reader_exit) => reader_exit,
                    Err(message) => fail_in_terminal(terminal_session, &deferred, message),
                }
            };
            if reader_exit == ReaderExit::GroupRead {
                match check_for_new_articles(session, name, group.last_article) {
                    Ok(Some(new)) => {
                        reload = Some(new);
                        continue;
                    }
                    Ok(None) => {}
                    Err(message) => fail_in_terminal(terminal_session, &deferred, message),
                }
            }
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

/// Selects `name` again after its last article seen, `last_seen`, has been
/// read, and returns the part of the group holding articles that arrived
/// since (see [`group_loader::new_articles_since`]), if any.
fn check_for_new_articles(
    session: &mut NntpSession,
    name: &str,
    last_seen: u64,
) -> Result<Option<GroupSelection>, String> {
    let group = session
        .select_group(name)
        .map_err(|error| format!("GROUP {name} failed: {error}"))?;
    Ok(group_loader::new_articles_since(&group, last_seen))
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
    write_newsrc(&state.newsrc, config)
}

fn write_newsrc(newsrc: &NewsrcState, config: &config::Config) -> Result<(), String> {
    newsrc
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
        // The reader stopped because saving failed, and so did this retry.
        (Err(terminal::reader::ReaderError::Save(_)), Err(save_error)) => Err(save_error),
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
    use crate::test_support::{connect, fake_server, read_command, unique_temp_path};
    use std::io::{BufReader, Write};
    use std::net::TcpListener;
    use std::path::PathBuf;

    fn config_for(port: u16) -> config::Config {
        let mut config =
            config::Config::with_paths(PathBuf::from("/nonexistent/btrn-config"), "vim".into());
        config.server = Some("127.0.0.1".into());
        config.port = Some(port);
        config.use_tls = false;
        config
    }

    /// A fake server that greets, then answers each expected command with
    /// its reply, in order.
    fn scripted_server(
        script: &'static [(&'static str, &'static str)],
    ) -> (std::net::SocketAddr, std::thread::JoinHandle<()>) {
        fake_server(move |mut stream| {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            stream.write_all(b"200 ready\r\n").unwrap();
            for (command, reply) in script {
                read_command(&mut reader, command);
                stream.write_all(reply.as_bytes()).unwrap();
            }
        })
    }

    fn active(names: &[&str]) -> ActiveGroupList {
        let lines = names
            .iter()
            .map(|name| format!("{name} 10 1 y").into_bytes())
            .collect::<Vec<_>>();
        parse_active_groups(&lines)
    }

    fn names(list: &ActiveGroupList) -> Vec<&str> {
        list.groups
            .iter()
            .map(|group| group.name.as_str())
            .collect()
    }

    #[test]
    fn open_server_connects_and_discovers_capabilities() {
        let (address, server) = scripted_server(&[
            ("MODE READER", "200 reader\r\n"),
            (
                "CAPABILITIES",
                "101 Capability list\r\nVERSION 2\r\nREADER\r\n.\r\n",
            ),
            ("QUIT", "205 bye\r\n"),
        ]);
        let (session, capabilities) = open_server(&config_for(address.port())).unwrap();
        assert!(capabilities_report(&capabilities).is_empty());
        session.quit();
        server.join().unwrap();
    }

    #[test]
    fn open_server_logs_in_and_asks_for_capabilities_again() {
        let (address, server) = scripted_server(&[
            ("MODE READER", "200 reader\r\n"),
            (
                "CAPABILITIES",
                "101 caps\r\nVERSION 2\r\nAUTHINFO USER\r\n.\r\n",
            ),
            ("AUTHINFO USER reader", "381 password\r\n"),
            ("AUTHINFO PASS secret", "281 ok\r\n"),
            (
                "CAPABILITIES",
                "101 caps\r\nVERSION 2\r\nREADER\r\nPOST\r\n.\r\n",
            ),
        ]);
        let mut config = config_for(address.port());
        config.username = Some("reader".into());
        config.password = Some("secret".into());
        let (_session, capabilities) = open_server(&config).unwrap();
        assert!(capabilities.supports("POST"));
        server.join().unwrap();
    }

    #[test]
    fn open_server_logs_in_after_mode_reader_asks_for_authentication() {
        let (address, server) = scripted_server(&[
            ("MODE READER", "480 authentication required\r\n"),
            (
                "CAPABILITIES",
                "101 caps\r\nVERSION 2\r\nAUTHINFO USER\r\n.\r\n",
            ),
            ("AUTHINFO USER reader", "381 password\r\n"),
            ("AUTHINFO PASS secret", "281 ok\r\n"),
            (
                "CAPABILITIES",
                "101 caps\r\nVERSION 2\r\nREADER\r\nPOST\r\n.\r\n",
            ),
        ]);
        let mut config = config_for(address.port());
        config.username = Some("reader".into());
        config.password = Some("secret".into());
        let (_session, capabilities) = open_server(&config).unwrap();
        assert!(capabilities.supports("READER"));
        server.join().unwrap();
    }

    #[test]
    fn mode_reader_asking_for_authentication_without_credentials_fails() {
        let (address, server) =
            scripted_server(&[("MODE READER", "480 authentication required\r\n")]);
        let error = open_server(&config_for(address.port())).err().unwrap();
        assert!(error.contains("requires authentication"), "{error}");
        assert!(error.contains("480"), "{error}");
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
        assert_eq!(
            open_server(&without_host).err().unwrap(),
            config::ConfigError::MissingServer.to_string()
        );
    }

    #[test]
    fn selector_groups_fall_back_to_the_full_list_when_names_are_rejected() {
        let (address, server) = scripted_server(&[
            ("LIST ACTIVE a.one,b.two", "501 no patterns\r\n"),
            (
                "LIST ACTIVE",
                "215 list\r\na.one 10 1 y\r\nc.three 10 1 y\r\nb.two 10 1 y\r\n.\r\n",
            ),
        ]);
        let mut session = connect(address).unwrap();
        let newsrc = NewsrcState::parse("a.one: 1\nb.two: 1\nd.four! 1\n").state;
        let (subscribed, full) = load_selector_groups(&mut session, &newsrc).unwrap();
        assert_eq!(names(&subscribed), ["a.one", "b.two"]);
        assert_eq!(names(&full.unwrap()), ["a.one", "c.three", "b.two"]);
        server.join().unwrap();
    }

    #[test]
    fn a_subscribed_row_comes_from_the_full_list_when_it_was_fetched() {
        // No server traffic: the session is never used.
        let (address, server) = scripted_server(&[]);
        let mut session = connect(address).unwrap();
        let mut subscribed = active(&["a.one"]);
        let full = active(&["a.one", "b.two"]);
        let mut deferred = Vec::new();
        for _ in 0..2 {
            add_subscribed_row(
                &mut session,
                &mut subscribed,
                Some(&full),
                "b.two",
                &mut deferred,
            )
            .unwrap();
        }
        assert_eq!(names(&subscribed), ["a.one", "b.two"]);
        // A group the server does not list stays absent.
        add_subscribed_row(
            &mut session,
            &mut subscribed,
            Some(&full),
            "x.y",
            &mut deferred,
        )
        .unwrap();
        assert_eq!(names(&subscribed), ["a.one", "b.two"]);
        assert!(deferred.is_empty());
        drop(session);
        server.join().unwrap();
    }

    #[test]
    fn a_finished_group_is_checked_for_articles_after_the_last_seen() {
        let (address, server) = scripted_server(&[
            ("GROUP comp.test", "211 4 1 4 comp.test\r\n"),
            ("GROUP comp.test", "211 6 1 6 comp.test\r\n"),
            ("GROUP comp.test", "411 no such group\r\n"),
        ]);
        let mut session = connect(address).unwrap();

        assert_eq!(
            check_for_new_articles(&mut session, "comp.test", 4),
            Ok(None)
        );
        let new = check_for_new_articles(&mut session, "comp.test", 4)
            .unwrap()
            .unwrap();
        assert_eq!((new.first_article, new.last_article), (5, 6));
        let error = check_for_new_articles(&mut session, "comp.test", 6).unwrap_err();
        assert!(error.starts_with("GROUP comp.test failed:"), "{error}");
        server.join().unwrap();
    }

    #[test]
    fn a_subscribed_row_is_asked_for_by_name_without_the_full_list() {
        let (address, server) = scripted_server(&[
            ("LIST ACTIVE b.two", "215 list\r\nb.two 10 1 y\r\n.\r\n"),
            ("LIST ACTIVE c.three", "501 no patterns\r\n"),
        ]);
        let mut session = connect(address).unwrap();
        let mut subscribed = active(&["a.one"]);
        let mut deferred = Vec::new();
        add_subscribed_row(&mut session, &mut subscribed, None, "b.two", &mut deferred).unwrap();
        assert_eq!(names(&subscribed), ["a.one", "b.two"]);
        assert!(deferred.is_empty());

        add_subscribed_row(
            &mut session,
            &mut subscribed,
            None,
            "c.three",
            &mut deferred,
        )
        .unwrap();
        assert_eq!(names(&subscribed), ["a.one", "b.two"]);
        assert_eq!(
            deferred,
            ["LIST ACTIVE c.three failed with status 501; the group is subscribed but not shown"]
        );
        server.join().unwrap();
    }

    #[test]
    fn session_state_loads_a_missing_or_partly_invalid_newsrc() {
        let directory = unique_temp_path("main-state");
        let mut config = config_for(119);
        config.newsrc_path = directory.join("newsrc");
        assert!(load_session_state(&config).unwrap().newsrc.is_empty());

        fs::create_dir_all(&directory).unwrap();
        fs::write(&config.newsrc_path, "good: 1-3\nnot a newsrc line\n").unwrap();
        let state = load_session_state(&config).unwrap();
        assert!(state.is_read("good", 2));
        assert!(state.newsrc.entry("not").is_none());

        // A directory where the file should be cannot be read.
        config.newsrc_path = directory.clone();
        assert!(load_session_state(&config)
            .err()
            .unwrap()
            .starts_with("could not read"));
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn saving_after_the_reader_reports_both_failures() {
        let directory = unique_temp_path("main-save");
        let mut config = config_for(119);
        config.newsrc_path = directory.join("newsrc");
        let state = SessionState::default();
        let reader_error = || {
            Err::<(), _>(terminal::reader::ReaderError::Io(io::Error::other(
                "tty gone",
            )))
        };

        assert_eq!(save_after_reader(&state, &config, Ok(7)), Ok(7));
        assert!(config.newsrc_path.exists());
        assert_eq!(
            save_after_reader(&state, &config, reader_error()),
            Err("interactive reader failed: terminal I/O failed: tty gone".to_owned())
        );

        // Saving fails when the newsrc path is a directory.
        config.newsrc_path = directory.clone();
        let error = save_after_reader(&state, &config, Ok(7)).unwrap_err();
        assert!(error.starts_with("could not write"), "{error}");
        let error = save_after_reader(&state, &config, reader_error()).unwrap_err();
        let (reader, save) = error.split_once('\n').unwrap();
        assert_eq!(
            reader,
            "interactive reader failed: terminal I/O failed: tty gone"
        );
        assert!(save.starts_with("could not write"), "{save}");

        // A reader stopped by a failed save reports that failure once.
        let saving_failed = Err::<(), _>(terminal::reader::ReaderError::Save(
            "could not write newsrc".to_owned(),
        ));
        let error = save_after_reader(&state, &config, saving_failed).unwrap_err();
        assert!(!error.contains('\n'), "{error}");
        assert!(error.starts_with("could not write"), "{error}");
        fs::remove_dir_all(directory).unwrap();
    }
}
