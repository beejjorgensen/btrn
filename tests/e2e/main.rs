//! Critical journeys run against the real binary on a pseudo-terminal with
//! a fake NNTP server. The list of journeys lives in docs/testing.md; keep
//! this layer small and use unit tests for breadth.
#![cfg(unix)]

mod env;
mod news_server;
mod pty;
mod screen;

use env::TestHome;
use news_server::{Article, Group, NewsData, NewsServer};
use pty::Pty;
use screen::Screen;
use std::time::Duration;

const COLS: u16 = 80;
const ROWS: u16 = 24;

/// A running btrn and what its terminal shows.
struct Session {
    pty: Pty,
    screen: Screen,
}

impl Session {
    fn start(home: &TestHome) -> Self {
        Self {
            pty: Pty::spawn(&[], home.path(), COLS, ROWS),
            screen: Screen::new(COLS, ROWS),
        }
    }

    fn send(&mut self, keys: &str) {
        self.pty.send(keys.as_bytes());
    }

    /// Waits until `screen`'s prompt line is drawn in full. Each screen
    /// draws its prompt last, so the rest of the screen is complete too.
    fn wait_for_prompt(&mut self, screen: &str, prompt_start: &str, prompt_end: &str) {
        self.screen.wait_for(&self.pty, screen, |current| {
            current
                .rows()
                .iter()
                .any(|row| row.contains(prompt_start) && row.ends_with(prompt_end))
        });
    }

    fn wait_for_newsgroup_selector(&mut self) {
        self.wait_for_prompt("the newsgroup selector", "-- Select a newsgroup", "q: quit");
    }

    fn wait_for_thread_selector(&mut self) {
        self.wait_for_prompt("the thread selector", "-- Select Threads", "q: quit");
    }

    /// Waits for the end-of-article prompt of `article_number`.
    fn wait_for_article_end(&mut self, article_number: u64, group_last: u64) {
        let prompt = format!("End of art {article_number} (of {group_last})");
        self.wait_for_prompt(&prompt, &prompt, "[npq]");
    }

    /// Waits for btrn to exit and checks that it succeeded.
    fn expect_clean_exit(mut self) {
        let screen = &mut self.screen;
        let status = self
            .pty
            .wait_exit(Duration::from_secs(5), |bytes| screen.process(bytes));
        assert!(
            status.success(),
            "btrn exited with {status}; screen:\n{}",
            screen.dump()
        );
    }
}

fn article(
    number: u64,
    message_id: &'static str,
    references: &'static [&'static str],
    subject: &'static str,
    body: &'static [&'static str],
) -> Article {
    Article {
        number,
        message_id,
        references,
        subject,
        from: "Ada Example <ada@example.invalid>",
        body,
    }
}

#[test]
fn first_launch_logs_in_and_shows_the_subscribed_groups() {
    let server = NewsServer::start(NewsData {
        groups: vec![
            Group {
                name: "comp.test",
                articles: vec![article(1, "one@e2e", &[], "Hello", &["Hi."])],
            },
            Group {
                name: "rec.test",
                articles: vec![article(1, "two@e2e", &[], "Hi there", &["Hey."])],
            },
            Group {
                name: "alt.unsubscribed",
                articles: vec![article(1, "three@e2e", &[], "Elsewhere", &["No."])],
            },
        ],
        credentials: Some(("reader", "secret")),
    });
    let home = TestHome::new(
        server.port,
        Some(("reader", "secret")),
        "comp.test:\nrec.test:\n",
    );

    let mut session = Session::start(&home);
    session.wait_for_newsgroup_selector();
    let screen = &session.screen;
    assert!(screen.contains("comp.test") && screen.contains("rec.test"));
    assert!(!screen.contains("alt.unsubscribed"), "{}", screen.dump());
    assert!(screen.is_inverse(0, 0), "the Newsgroups header is inverse");

    let commands = server.commands();
    let position = |wanted: &str| {
        commands
            .iter()
            .position(|command| command.starts_with(wanted))
            .unwrap_or_else(|| panic!("no {wanted} in {commands:?}"))
    };
    assert!(position("AUTHINFO USER reader") < position("AUTHINFO PASS"));
    assert!(position("AUTHINFO PASS") < position("LIST ACTIVE"));

    session.send("q");
    session.expect_clean_exit();
    assert_eq!(server.commands().last().map(String::as_str), Some("QUIT"));
}

#[test]
fn reading_a_thread_moves_from_the_root_to_its_reply() {
    let server = NewsServer::start(NewsData {
        groups: vec![Group {
            name: "comp.test",
            articles: vec![
                article(1, "root@e2e", &[], "Threads", &["Root body."]),
                article(
                    2,
                    "reply@e2e",
                    &["root@e2e"],
                    "Re: Threads",
                    &["Reply body."],
                ),
            ],
        }],
        credentials: None,
    });
    let home = TestHome::new(server.port, None, "comp.test:\n");

    let mut session = Session::start(&home);
    session.wait_for_newsgroup_selector();
    // Return reads every listed group, then every listed thread.
    session.send("\r");
    session.wait_for_thread_selector();
    assert!(session.screen.contains("Threads"));
    session.send("\r");
    session.wait_for_article_end(1, 2);
    assert!(session.screen.contains("Root body."));

    session.send(" ");
    session.wait_for_article_end(2, 2);
    assert!(session.screen.contains("Reply body."));
    // The thread window, in the rightmost 25 columns of the top rows, shows
    // the current article in inverse video.
    let window_inverse =
        (0..6).any(|row| (COLS - 25..COLS).any(|col| session.screen.is_inverse(row, col)));
    assert!(window_inverse, "thread window:\n{}", session.screen.dump());

    // Space past the last unread article finishes the group and returns to
    // the newsgroup selector.
    session.send(" ");
    session.wait_for_newsgroup_selector();
    session.send("q");
    session.expect_clean_exit();
    assert_eq!(home.read_newsrc(), "comp.test: 1-2\n");
}

#[test]
fn read_articles_are_saved_on_quit_and_hidden_after_restarting() {
    let server = NewsServer::start(NewsData {
        groups: vec![Group {
            name: "comp.test",
            articles: vec![
                article(1, "first@e2e", &[], "First topic", &["First body."]),
                article(2, "second@e2e", &[], "Second topic", &["Second body."]),
                article(3, "third@e2e", &[], "Third topic", &["Third body."]),
            ],
        }],
        credentials: None,
    });
    let home = TestHome::new(server.port, None, "comp.test:\n");
    let unread_count_is = |screen: &Screen, count: &str| {
        screen
            .row_containing("comp.test")
            .is_some_and(|(_, row)| row.contains(&format!(" {count} comp.test")))
    };

    let mut session = Session::start(&home);
    session.wait_for_newsgroup_selector();
    assert!(
        unread_count_is(&session.screen, "3"),
        "{}",
        session.screen.dump()
    );
    session.send("\r");
    session.wait_for_thread_selector();
    // Mark the first topic's thread by its letter, then read only it.
    let (_, row) = session.screen.row_containing("First topic").unwrap();
    let letter = row.chars().next().unwrap();
    session.send(&format!("{letter}\r"));
    session.wait_for_article_end(1, 3);
    // `q` at the end of an article returns to the newsgroup selector.
    session.send("q");
    session.wait_for_newsgroup_selector();
    assert!(
        unread_count_is(&session.screen, "2"),
        "{}",
        session.screen.dump()
    );
    session.send("q");
    session.expect_clean_exit();
    assert_eq!(home.read_newsrc(), "comp.test: 1\n");

    let mut session = Session::start(&home);
    session.wait_for_newsgroup_selector();
    assert!(
        unread_count_is(&session.screen, "2"),
        "{}",
        session.screen.dump()
    );
    session.send("\r");
    session.wait_for_thread_selector();
    let screen = &session.screen;
    assert!(screen.contains("Second topic") && screen.contains("Third topic"));
    assert!(!screen.contains("First topic"), "{}", screen.dump());
    session.send("q");
    session.wait_for_newsgroup_selector();
    session.send("q");
    session.expect_clean_exit();
}
