//! A fake NNTP server for journeys. Unlike the scripted servers in the unit
//! tests, it answers whatever command arrives, since the order of commands
//! in an interactive session is incidental.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

pub struct Article {
    pub number: u64,
    /// Without angle brackets.
    pub message_id: &'static str,
    /// Without angle brackets, oldest first.
    pub references: &'static [&'static str],
    pub subject: &'static str,
    pub from: &'static str,
    pub body: &'static [&'static str],
}

pub struct Group {
    pub name: &'static str,
    pub articles: Vec<Article>,
}

impl Group {
    fn first(&self) -> u64 {
        self.articles.iter().map(|a| a.number).min().unwrap_or(1)
    }

    fn last(&self) -> u64 {
        self.articles.iter().map(|a| a.number).max().unwrap_or(0)
    }

    fn article(&self, number: u64) -> Option<&Article> {
        self.articles
            .iter()
            .find(|article| article.number == number)
    }
}

pub struct NewsData {
    pub groups: Vec<Group>,
    /// The username and password the server requires, if any.
    pub credentials: Option<(&'static str, &'static str)>,
}

pub struct NewsServer {
    pub port: u16,
    log: Arc<Mutex<Vec<String>>>,
}

impl NewsServer {
    /// Serves `data` on a free local port, each connection on its own thread.
    pub fn start(data: NewsData) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake server");
        let port = listener.local_addr().expect("fake server address").port();
        let log = Arc::new(Mutex::new(Vec::new()));
        let data = Arc::new(data);
        let connection_log = Arc::clone(&log);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let data = Arc::clone(&data);
                let log = Arc::clone(&connection_log);
                thread::spawn(move || {
                    let _ = serve(stream, &data, &log);
                });
            }
        });
        Self { port, log }
    }

    /// The commands received so far, in order, from every connection.
    /// `AUTHINFO PASS` is recorded without its argument.
    pub fn commands(&self) -> Vec<String> {
        self.log.lock().expect("command log").clone()
    }
}

struct Connection<'a> {
    data: &'a NewsData,
    authenticated: bool,
    user_accepted: bool,
    group: Option<&'a Group>,
}

fn serve(stream: TcpStream, data: &NewsData, log: &Mutex<Vec<String>>) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut writer = stream;
    writer.write_all(b"200 e2e news server ready\r\n")?;
    let mut connection = Connection {
        data,
        authenticated: data.credentials.is_none(),
        user_accepted: false,
        group: None,
    };
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let command = line.trim_end_matches(['\r', '\n']);
        let logged = if command.starts_with("AUTHINFO PASS") {
            "AUTHINFO PASS"
        } else {
            command
        };
        log.lock().expect("command log").push(logged.to_owned());
        writer.write_all(connection.respond(command).as_bytes())?;
        if command == "QUIT" {
            return Ok(());
        }
    }
}

impl<'a> Connection<'a> {
    fn respond(&mut self, command: &str) -> String {
        let (verb, argument) = command.split_once(' ').unwrap_or((command, ""));
        let verb = verb.to_ascii_uppercase();
        match verb.as_str() {
            "QUIT" => return "205 bye\r\n".to_owned(),
            "CAPABILITIES" => {
                let mut lines = vec!["VERSION 2", "READER", "OVER"];
                if self.data.credentials.is_some() {
                    lines.push("AUTHINFO USER");
                }
                return multiline("101 capabilities", lines);
            }
            "AUTHINFO" => return self.authinfo(argument),
            _ => {}
        }
        if !self.authenticated {
            return "480 authentication required\r\n".to_owned();
        }
        match verb.as_str() {
            "MODE" => "200 reader ready, posting allowed\r\n".to_owned(),
            "LIST" => self.list(argument),
            "GROUP" => self.select(argument),
            "OVER" | "XOVER" => self.overview(argument),
            "HEAD" => self.head(argument),
            "BODY" => self.body(argument),
            _ => "500 unknown command\r\n".to_owned(),
        }
    }

    fn authinfo(&mut self, argument: &str) -> String {
        let Some((user, password)) = self.data.credentials else {
            return "502 no authentication needed\r\n".to_owned();
        };
        match argument.split_once(' ') {
            Some(("USER", given)) => {
                self.user_accepted = given == user;
                "381 password required\r\n".to_owned()
            }
            Some(("PASS", given)) if self.user_accepted && given == password => {
                self.authenticated = true;
                "281 authentication accepted\r\n".to_owned()
            }
            _ => "481 authentication rejected\r\n".to_owned(),
        }
    }

    fn list(&self, argument: &str) -> String {
        let (keyword, names) = argument.split_once(' ').unwrap_or((argument, ""));
        match keyword.to_ascii_uppercase().as_str() {
            "ACTIVE" => {
                let wanted = names
                    .split(',')
                    .filter(|name| !name.is_empty())
                    .collect::<Vec<_>>();
                let rows = self
                    .data
                    .groups
                    .iter()
                    .filter(|group| wanted.is_empty() || wanted.contains(&group.name))
                    .map(|group| format!("{} {} {} y", group.name, group.last(), group.first()));
                multiline("215 active groups follow", rows)
            }
            "OVERVIEW.FMT" => multiline(
                "215 overview format follows",
                [
                    "Subject:",
                    "From:",
                    "Date:",
                    "Message-ID:",
                    "References:",
                    ":bytes",
                    ":lines",
                ],
            ),
            _ => "501 unsupported list\r\n".to_owned(),
        }
    }

    fn select(&mut self, name: &str) -> String {
        match self.data.groups.iter().find(|group| group.name == name) {
            Some(group) => {
                self.group = Some(group);
                format!(
                    "211 {} {} {} {}\r\n",
                    group.articles.len(),
                    group.first(),
                    group.last(),
                    group.name
                )
            }
            None => "411 no such group\r\n".to_owned(),
        }
    }

    fn overview(&self, range: &str) -> String {
        let Some(group) = self.group else {
            return "412 no group selected\r\n".to_owned();
        };
        let (first, last) = parse_range(range);
        let rows = group
            .articles
            .iter()
            .filter(|article| (first..=last).contains(&article.number))
            .map(|article| {
                format!(
                    "{}\t{}\t{}\t{}\t<{}>\t{}\t100\t{}",
                    article.number,
                    article.subject,
                    article.from,
                    DATE,
                    article.message_id,
                    references(article),
                    article.body.len()
                )
            });
        multiline("224 overview follows", rows)
    }

    fn head(&self, argument: &str) -> String {
        if let Some(id) = argument
            .strip_prefix('<')
            .and_then(|rest| rest.strip_suffix('>'))
        {
            let found = self.data.groups.iter().find_map(|group| {
                group
                    .articles
                    .iter()
                    .find(|article| article.message_id == id)
                    .map(|article| (group, article))
            });
            return match found {
                Some((group, article)) => multiline(
                    &format!("221 0 <{id}> head follows"),
                    headers(group, article),
                ),
                None => "430 no such article\r\n".to_owned(),
            };
        }
        match self.numbered(argument) {
            Ok((group, article)) => multiline(
                &format!(
                    "221 {} <{}> head follows",
                    article.number, article.message_id
                ),
                headers(group, article),
            ),
            Err(response) => response,
        }
    }

    fn body(&self, argument: &str) -> String {
        match self.numbered(argument) {
            Ok((_, article)) => multiline(
                &format!(
                    "222 {} <{}> body follows",
                    article.number, article.message_id
                ),
                article.body.iter().copied(),
            ),
            Err(response) => response,
        }
    }

    fn numbered(&self, argument: &str) -> Result<(&'a Group, &'a Article), String> {
        let group = self
            .group
            .ok_or_else(|| "412 no group selected\r\n".to_owned())?;
        argument
            .parse()
            .ok()
            .and_then(|number| group.article(number))
            .map(|article| (group, article))
            .ok_or_else(|| "423 no such article number\r\n".to_owned())
    }
}

const DATE: &str = "Mon, 07 Dec 2026 12:00:00 +0000";

fn references(article: &Article) -> String {
    article
        .references
        .iter()
        .map(|id| format!("<{id}>"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn headers(group: &Group, article: &Article) -> Vec<String> {
    let mut lines = vec![
        format!("From: {}", article.from),
        format!("Newsgroups: {}", group.name),
        format!("Subject: {}", article.subject),
        format!("Date: {DATE}"),
        format!("Message-ID: <{}>", article.message_id),
    ];
    if !article.references.is_empty() {
        lines.push(format!("References: {}", references(article)));
    }
    lines.push(format!("Xref: e2e {}:{}", group.name, article.number));
    lines.push("Content-Type: text/plain; charset=utf-8".to_owned());
    lines
}

/// `first-last`, `first-`, or a single number.
fn parse_range(range: &str) -> (u64, u64) {
    let number = |text: &str, default| text.parse().unwrap_or(default);
    match range.split_once('-') {
        Some((first, last)) => (number(first, 1), number(last, u64::MAX)),
        None => {
            let single = number(range, 0);
            (single, single)
        }
    }
}

/// A multiline response: the status line, the dot-stuffed lines, and the
/// terminating dot.
fn multiline<L: AsRef<str>>(status: &str, lines: impl IntoIterator<Item = L>) -> String {
    let mut response = format!("{status}\r\n");
    for line in lines {
        let line = line.as_ref();
        if line.starts_with('.') {
            response.push('.');
        }
        response.push_str(line);
        response.push_str("\r\n");
    }
    response.push_str(".\r\n");
    response
}
